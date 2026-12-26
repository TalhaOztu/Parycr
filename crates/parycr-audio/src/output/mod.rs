//! Cross-platform audio output sink abstraction and backend probing.

use std::fmt;
use std::sync::{Arc, Mutex};

use crate::error::AudioError;

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
#[cfg(target_os = "freebsd")]
#[path = "freebsd.rs"]
mod platform;
#[cfg(target_os = "windows")]
#[path = "windows.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;

#[cfg(not(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "windows",
    target_os = "macos"
)))]
mod platform {
    use super::{AudioBackendKind, AudioError, AudioOutputConfig, AudioSink};

    pub fn probe_backends() -> Vec<AudioBackendKind> {
        Vec::new()
    }

    pub fn open_sink(
        _config: AudioOutputConfig,
        _preferred: AudioBackendKind,
    ) -> Result<Box<dyn AudioSink>, AudioError> {
        Err(AudioError::OutputUnavailable)
    }
}

/// Parameters describing an interleaved floating-point PCM playback stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioOutputConfig {
    pub sample_rate: u32,
    pub channels: u16,
    pub buffer_ms: u32,
    pub app_name: String,
    pub stream_name: String,
}

impl Default for AudioOutputConfig {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            channels: 2,
            buffer_ms: 20,
            app_name: "parycr".to_string(),
            stream_name: "Android Audio".to_string(),
        }
    }
}

impl AudioOutputConfig {
    /// Validates sample rate, channel count, and buffering duration.
    pub fn validate(&self) -> Result<(), AudioError> {
        if self.sample_rate == 0 || self.channels == 0 || self.channels > 8 || self.buffer_ms == 0 {
            return Err(AudioError::InvalidConfig);
        }
        Ok(())
    }
}

/// Available audio playback backend families across supported operating systems.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioBackendKind {
    Auto,
    PipeWire,
    PulseAudio,
    Alsa,
    Wasapi,
    CoreAudio,
    Oss,
    Sndio,
    Null,
}

impl AudioBackendKind {
    /// Short lowercase identifier suitable for CLI flags and logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::PipeWire => "pipewire",
            Self::PulseAudio => "pulseaudio",
            Self::Alsa => "alsa",
            Self::Wasapi => "wasapi",
            Self::CoreAudio => "coreaudio",
            Self::Oss => "oss",
            Self::Sndio => "sndio",
            Self::Null => "null",
        }
    }
}

impl fmt::Display for AudioBackendKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Blocking or buffered sink consuming interleaved `f32` PCM frames in `[-1.0, 1.0]`.
pub trait AudioSink: Send {
    fn backend(&self) -> AudioBackendKind;
    fn config(&self) -> &AudioOutputConfig;
    /// Writes interleaved `f32` PCM samples and returns the number of **frames** written.
    fn write_frames(&mut self, samples: &[f32]) -> Result<usize, AudioError>;
    /// Flushes any queued audio buffered inside the OS backend.
    fn drain(&mut self) -> Result<(), AudioError> {
        Ok(())
    }
}

/// Silent audio sink that accepts and discards all frames.
pub struct NullSink {
    config: AudioOutputConfig,
    frames_written: u64,
}

impl NullSink {
    pub fn new(config: AudioOutputConfig) -> Self {
        Self {
            config,
            frames_written: 0,
        }
    }

    pub fn frames_written(&self) -> u64 {
        self.frames_written
    }
}

impl AudioSink for NullSink {
    fn backend(&self) -> AudioBackendKind {
        AudioBackendKind::Null
    }

    fn config(&self) -> &AudioOutputConfig {
        &self.config
    }

    fn write_frames(&mut self, samples: &[f32]) -> Result<usize, AudioError> {
        let frames = samples.len() / usize::from(self.config.channels.max(1));
        self.frames_written = self.frames_written.saturating_add(frames as u64);
        Ok(frames)
    }
}

/// In-memory audio sink capturing interleaved `f32` PCM samples for tests and verification.
#[derive(Clone)]
pub struct CaptureSink {
    config: AudioOutputConfig,
    buffer: Arc<Mutex<Vec<f32>>>,
}

impl CaptureSink {
    pub fn new(config: AudioOutputConfig) -> Self {
        Self {
            config,
            buffer: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Creates a sink backed by a caller-retained shared sample buffer.
    pub fn with_shared_buffer(config: AudioOutputConfig, buffer: Arc<Mutex<Vec<f32>>>) -> Self {
        Self { config, buffer }
    }

    /// Returns a cloned handle to the underlying captured sample buffer.
    pub fn shared_buffer(&self) -> Arc<Mutex<Vec<f32>>> {
        Arc::clone(&self.buffer)
    }

    /// Copies all captured interleaved samples.
    pub fn snapshot(&self) -> Vec<f32> {
        self.buffer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Returns the total number of captured interleaved frames.
    pub fn frames_written(&self) -> usize {
        let len = self.buffer.lock().unwrap_or_else(|e| e.into_inner()).len();
        len / usize::from(self.config.channels.max(1))
    }

    /// Clears captured samples.
    pub fn clear(&self) {
        self.buffer.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

impl AudioSink for CaptureSink {
    fn backend(&self) -> AudioBackendKind {
        AudioBackendKind::Null
    }

    fn config(&self) -> &AudioOutputConfig {
        &self.config
    }

    fn write_frames(&mut self, samples: &[f32]) -> Result<usize, AudioError> {
        let ch = usize::from(self.config.channels.max(1));
        let frames = samples.len() / ch;
        let aligned = frames * ch;
        self.buffer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend_from_slice(&samples[..aligned]);
        Ok(frames)
    }
}

/// Probes runtime-available audio backends on the current operating system.
///
/// [`AudioBackendKind::Null`] is always appended as the final fallback.
pub fn probe_audio_backends() -> Vec<AudioBackendKind> {
    let mut list = platform::probe_backends();
    list.push(AudioBackendKind::Null);
    list
}

/// Opens an audio output sink matching `config` and `preferred`.
///
/// Returns [`AudioError::OutputUnavailable`] when no matching live audio daemon or device
/// can be opened. Pass [`AudioBackendKind::Null`] explicitly for silent playback.
pub fn open_audio_sink(
    config: AudioOutputConfig,
    preferred: AudioBackendKind,
) -> Result<Box<dyn AudioSink>, AudioError> {
    config.validate()?;
    if preferred == AudioBackendKind::Null {
        return Ok(Box::new(NullSink::new(config)));
    }
    platform::open_sink(config, preferred)
}
