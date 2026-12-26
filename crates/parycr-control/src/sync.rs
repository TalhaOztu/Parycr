//! Echo-suppressed bidirectional clipboard synchronization engine.

use std::collections::VecDeque;
use std::time::Instant;

use parycr_protocol::{
    clipboard_hash, ControlMessage, DeviceMessage, KeyAction, ProtocolError, MAX_CLIPBOARD_TEXT_LEN,
};

use crate::clipboard::{ClipboardBackend, ClipboardBackendKind};
use crate::error::ControlError;
use crate::keycodes::AKEYCODE_PASTE;

const MAX_PENDING_ACKS: usize = 256;

/// Configuration governing [`ClipboardSync`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipboardSyncConfig {
    /// When `true`, [`ClipboardSync::poll_host`] pushes host clipboard changes automatically.
    /// Explicit paste requests via [`ClipboardSync::request_paste`] always run regardless.
    pub autosync: bool,
    /// Maximum permitted UTF-8 byte length (clamped to [`MAX_CLIPBOARD_TEXT_LEN`]).
    pub max_text_len: usize,
}

impl Default for ClipboardSyncConfig {
    fn default() -> Self {
        Self {
            autosync: true,
            max_text_len: MAX_CLIPBOARD_TEXT_LEN,
        }
    }
}

/// Telemetry counters recorded by [`ClipboardSync`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClipboardStats {
    pub sent_to_device: u64,
    pub received_from_device: u64,
    pub echoes_suppressed: u64,
    pub acks_received: u64,
    pub paste_injections: u64,
}

/// Bidirectional clipboard synchronizer with dual-key FNV-1a echo-loop prevention.
pub struct ClipboardSync {
    backend: Box<dyn ClipboardBackend>,
    config: ClipboardSyncConfig,
    sequence: u64,
    last_local_hash: Option<u64>,
    last_remote_hash: Option<u64>,
    pending_acks: VecDeque<(u64, Instant)>,
    stats: ClipboardStats,
}

impl ClipboardSync {
    pub fn new(backend: Box<dyn ClipboardBackend>, config: ClipboardSyncConfig) -> Self {
        Self {
            backend,
            config,
            sequence: 0,
            last_local_hash: None,
            last_remote_hash: None,
            pending_acks: VecDeque::new(),
            stats: ClipboardStats::default(),
        }
    }

    pub fn config(&self) -> &ClipboardSyncConfig {
        &self.config
    }

    pub fn set_autosync(&mut self, autosync: bool) {
        self.config.autosync = autosync;
    }

    pub fn backend_kind(&self) -> ClipboardBackendKind {
        self.backend.kind()
    }

    pub fn stats(&self) -> ClipboardStats {
        self.stats
    }

    pub fn pending_ack_count(&self) -> usize {
        self.pending_acks.len()
    }

    /// Polls the host clipboard when `autosync` is enabled and emits
    /// `ControlMessage::SetClipboard { paste: false, .. }` on new non-echo content.
    pub fn poll_host(&mut self) -> Result<Option<ControlMessage>, ControlError> {
        if !self.config.autosync {
            return Ok(None);
        }

        let text = self.backend.get_text()?;
        self.validate_len(&text)?;
        let hash = clipboard_hash(&text);

        if self.last_local_hash.is_none() && self.last_remote_hash.is_none() && text.is_empty() {
            self.last_local_hash = Some(hash);
            return Ok(None);
        }

        if self.last_local_hash == Some(hash) {
            return Ok(None);
        }

        if self.last_remote_hash == Some(hash) {
            self.last_local_hash = Some(hash);
            self.stats.echoes_suppressed += 1;
            return Ok(None);
        }

        Ok(Some(self.emit_set_clipboard(text, hash, false)))
    }

    /// Immediately reads the host clipboard and returns an atomic
    /// `ControlMessage::SetClipboard { paste: true, .. }`, or a direct
    /// `AKEYCODE_PASTE` key event if the host clipboard is empty.
    ///
    /// Runs even when `autosync` is disabled.
    pub fn request_paste(&mut self) -> Result<Option<ControlMessage>, ControlError> {
        let text = self.backend.get_text()?;
        if text.is_empty() {
            self.stats.paste_injections += 1;
            return Ok(Some(ControlMessage::InjectKeycode {
                action: KeyAction::Down,
                keycode: AKEYCODE_PASTE,
                repeat: 0,
                metastate: 0,
            }));
        }

        self.validate_len(&text)?;
        let hash = clipboard_hash(&text);
        self.stats.paste_injections += 1;
        Ok(Some(self.emit_set_clipboard(text, hash, true)))
    }

    /// Processes a device-to-host message. Returns `Ok(true)` if the host clipboard
    /// was updated from a `DeviceClipboard` message, or `Ok(false)` otherwise.
    pub fn on_device_message(&mut self, msg: &DeviceMessage) -> Result<bool, ControlError> {
        match msg {
            DeviceMessage::DeviceClipboard { text, .. } => {
                self.validate_len(text)?;
                let hash = clipboard_hash(text);
                if self.last_local_hash == Some(hash) || self.last_remote_hash == Some(hash) {
                    self.stats.echoes_suppressed += 1;
                    return Ok(false);
                }

                self.backend.set_text(text)?;
                self.last_remote_hash = Some(hash);
                // Clear `last_local_hash` so the next `poll_host()` detects the remote
                // echo once and does not collide with an older local value on A->B->A.
                self.last_local_hash = None;
                self.stats.received_from_device += 1;
                Ok(true)
            }
            DeviceMessage::AckClipboard { sequence } => {
                if let Some(pos) = self
                    .pending_acks
                    .iter()
                    .position(|(pending_seq, _)| pending_seq == sequence)
                {
                    self.pending_acks.remove(pos);
                    self.stats.acks_received += 1;
                }
                Ok(false)
            }
            DeviceMessage::VideoConfigChanged { .. } | DeviceMessage::Pong { .. } => Ok(false),
        }
    }

    fn effective_max_len(&self) -> usize {
        self.config.max_text_len.min(MAX_CLIPBOARD_TEXT_LEN)
    }

    fn validate_len(&self, text: &str) -> Result<(), ControlError> {
        let max = self.effective_max_len();
        if text.len() > max {
            return Err(ControlError::Protocol(ProtocolError::PayloadTooLarge {
                len: text.len(),
                max,
            }));
        }
        Ok(())
    }

    fn emit_set_clipboard(&mut self, text: String, hash: u64, paste: bool) -> ControlMessage {
        self.sequence = self.sequence.wrapping_add(1);
        let sequence = self.sequence;

        if self.pending_acks.len() >= MAX_PENDING_ACKS {
            self.pending_acks.pop_front();
        }
        self.pending_acks.push_back((sequence, Instant::now()));

        self.last_local_hash = Some(hash);
        // Reset `last_remote_hash` so rapid local A->B->A transitions are never suppressed
        // by a stale remote echo entry.
        self.last_remote_hash = None;
        self.stats.sent_to_device += 1;

        ControlMessage::SetClipboard {
            sequence,
            content_hash: hash,
            paste,
            text,
        }
    }
}
