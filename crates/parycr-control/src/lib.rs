//! Input mapping and echo-suppressed bidirectional clipboard synchronization for `parycr`.

pub mod clipboard;
pub mod error;
pub mod input;
pub mod keycodes;
pub mod sync;

pub use clipboard::{
    open_host_clipboard, probe_clipboard_backend, ClipboardBackend, ClipboardBackendKind,
    MemoryClipboard,
};
pub use error::ControlError;
pub use input::{
    is_paste_shortcut, is_paste_shortcut_for, HostInputEvent, InputAction, InputMapper,
    MouseButton, ViewportGeometry, BUTTON_BACK, BUTTON_FORWARD, BUTTON_PRIMARY, BUTTON_SECONDARY,
    BUTTON_TERTIARY, MOUSE_POINTER_ID,
};
pub use keycodes::{map_host_key, map_modifiers, HostKey, KeyModifiers};
pub use sync::{ClipboardStats, ClipboardSync, ClipboardSyncConfig};

use parycr_protocol::{ControlMessage, DeviceMessage};

/// Unified router pairing [`InputMapper`] with [`ClipboardSync`] so paste shortcuts
/// automatically emit atomic clipboard sync + paste messages instead of raw `V`.
pub struct ControlRouter {
    input: InputMapper,
    clipboard: ClipboardSync,
}

impl ControlRouter {
    pub fn new(
        viewport: ViewportGeometry,
        backend: Box<dyn ClipboardBackend>,
        clipboard_config: ClipboardSyncConfig,
    ) -> Self {
        Self {
            input: InputMapper::new(viewport),
            clipboard: ClipboardSync::new(backend, clipboard_config),
        }
    }

    pub fn with_host_clipboard(
        viewport: ViewportGeometry,
        clipboard_config: ClipboardSyncConfig,
    ) -> Self {
        Self::new(viewport, open_host_clipboard(), clipboard_config)
    }

    pub fn set_macos_shortcuts(&mut self, macos_shortcuts: bool) {
        self.input.set_macos_shortcuts(macos_shortcuts);
    }

    pub fn handle_input(
        &mut self,
        event: HostInputEvent,
    ) -> Result<Option<ControlMessage>, ControlError> {
        match self.input.map_event(event) {
            InputAction::None => Ok(None),
            InputAction::Message(msg) => Ok(Some(msg)),
            InputAction::PasteRequested => self.clipboard.request_paste(),
        }
    }

    pub fn poll_clipboard(&mut self) -> Result<Option<ControlMessage>, ControlError> {
        self.clipboard.poll_host()
    }

    pub fn handle_device_message(&mut self, msg: &DeviceMessage) -> Result<bool, ControlError> {
        self.clipboard.on_device_message(msg)
    }

    pub fn set_viewport(&mut self, viewport: ViewportGeometry) {
        self.input.set_viewport(viewport);
    }

    pub fn clipboard_stats(&self) -> ClipboardStats {
        self.clipboard.stats()
    }

    pub fn pending_clipboard_acks(&self) -> usize {
        self.clipboard.pending_ack_count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keycodes::*;
    use parycr_protocol::{
        clipboard_hash, KeyAction, ProtocolError, ScreenPowerMode, TouchAction,
        MAX_CLIPBOARD_TEXT_LEN,
    };

    fn portrait_viewport(win_x: f32, win_y: f32, win_w: f32, win_h: f32) -> ViewportGeometry {
        ViewportGeometry {
            win_x,
            win_y,
            win_w,
            win_h,
            device_w: 1080,
            device_h: 2400,
            rotation: 0,
        }
    }

    fn key_event(
        key: HostKey,
        pressed: bool,
        repeat: u32,
        modifiers: KeyModifiers,
        text: Option<&str>,
    ) -> HostInputEvent {
        HostInputEvent::Key {
            key,
            pressed,
            repeat,
            modifiers,
            text: text.map(str::to_owned),
        }
    }

    #[test]
    fn keyboard_mapping_modifiers_and_text_injection() {
        assert_eq!(map_host_key(HostKey::A), Some(AKEYCODE_A));
        assert_eq!(map_host_key(HostKey::Z), Some(AKEYCODE_Z));
        assert_eq!(map_host_key(HostKey::Digit0), Some(AKEYCODE_0));
        assert_eq!(map_host_key(HostKey::Digit9), Some(AKEYCODE_9));
        assert_eq!(map_host_key(HostKey::Enter), Some(AKEYCODE_ENTER));
        assert_eq!(map_host_key(HostKey::Escape), Some(AKEYCODE_ESCAPE));
        assert_eq!(map_host_key(HostKey::Backspace), Some(AKEYCODE_DEL));
        assert_eq!(map_host_key(HostKey::Tab), Some(AKEYCODE_TAB));
        assert_eq!(map_host_key(HostKey::Space), Some(AKEYCODE_SPACE));
        assert_eq!(map_host_key(HostKey::ArrowUp), Some(AKEYCODE_DPAD_UP));
        assert_eq!(map_host_key(HostKey::ArrowRight), Some(AKEYCODE_DPAD_RIGHT));
        assert_eq!(map_host_key(HostKey::Home), Some(AKEYCODE_MOVE_HOME));
        assert_eq!(map_host_key(HostKey::End), Some(AKEYCODE_MOVE_END));
        assert_eq!(map_host_key(HostKey::PageUp), Some(AKEYCODE_PAGE_UP));
        assert_eq!(map_host_key(HostKey::PageDown), Some(AKEYCODE_PAGE_DOWN));
        assert_eq!(map_host_key(HostKey::Delete), Some(AKEYCODE_FORWARD_DEL));
        assert_eq!(map_host_key(HostKey::Insert), Some(AKEYCODE_INSERT));
        assert_eq!(map_host_key(HostKey::F1), Some(AKEYCODE_F1));
        assert_eq!(map_host_key(HostKey::F12), Some(AKEYCODE_F12));
        assert_eq!(map_host_key(HostKey::VolumeUp), Some(AKEYCODE_VOLUME_UP));
        assert_eq!(map_host_key(HostKey::VolumeDown), Some(AKEYCODE_VOLUME_DOWN));
        assert_eq!(map_host_key(HostKey::Power), Some(AKEYCODE_POWER));
        assert_eq!(map_host_key(HostKey::AndroidBack), Some(AKEYCODE_BACK));
        assert_eq!(map_host_key(HostKey::AndroidHome), Some(AKEYCODE_HOME));
        assert_eq!(
            map_host_key(HostKey::AndroidAppSwitch),
            Some(AKEYCODE_APP_SWITCH)
        );
        assert_eq!(map_host_key(HostKey::Unknown), None);

        let mods = KeyModifiers::empty()
            .with(KeyModifiers::SHIFT)
            .with(KeyModifiers::CTRL)
            .with(KeyModifiers::ALT)
            .with(KeyModifiers::META)
            .with(KeyModifiers::CAPS_LOCK)
            .with(KeyModifiers::NUM_LOCK)
            .with(KeyModifiers::SCROLL_LOCK);
        assert_eq!(
            map_modifiers(mods),
            AMETA_SHIFT_ON
                | AMETA_CTRL_ON
                | AMETA_ALT_ON
                | AMETA_META_ON
                | AMETA_CAPS_LOCK_ON
                | AMETA_NUM_LOCK_ON
                | AMETA_SCROLL_LOCK_ON
        );

        let mut mapper = InputMapper::new(portrait_viewport(0.0, 0.0, 1080.0, 2400.0));
        // Printable Unicode text uses InjectText when no shortcut modifier is held.
        assert_eq!(
            mapper.map_event(key_event(
                HostKey::Unknown,
                true,
                0,
                KeyModifiers::empty(),
                Some("merhaba ✓"),
            )),
            InputAction::Message(ControlMessage::InjectText {
                text: "merhaba ✓".into(),
            })
        );
        // Control key ignores control-character text and emits keycode instead.
        assert_eq!(
            mapper.map_event(key_event(
                HostKey::Enter,
                true,
                0,
                KeyModifiers::empty(),
                Some("\r"),
            )),
            InputAction::Message(ControlMessage::InjectKeycode {
                action: KeyAction::Down,
                keycode: AKEYCODE_ENTER,
                repeat: 0,
                metastate: 0,
            })
        );
        // Modifier combination emits InjectKeycode with AMETA_* bitmask.
        assert_eq!(
            mapper.map_event(key_event(
                HostKey::C,
                true,
                1,
                KeyModifiers::empty().with(KeyModifiers::CTRL).with(KeyModifiers::SHIFT),
                Some("C"),
            )),
            InputAction::Message(ControlMessage::InjectKeycode {
                action: KeyAction::Down,
                keycode: AKEYCODE_C,
                repeat: 1,
                metastate: AMETA_CTRL_ON | AMETA_SHIFT_ON,
            })
        );
    }

    #[test]
    fn viewport_letterbox_pillarbox_hidpi_and_rotations() {
        // Pillarbox: wide window (1000x1000) containing 1080x2400 (aspect 0.45 -> content 450x1000 at x=275).
        let pillar = portrait_viewport(0.0, 0.0, 1000.0, 1000.0);
        let (cx, cy, cw, ch) = pillar.active_rect().unwrap();
        assert!((cx - 275.0).abs() < 0.01);
        assert!((cy - 0.0).abs() < 0.01);
        assert!((cw - 450.0).abs() < 0.01);
        assert!((ch - 1000.0).abs() < 0.01);
        assert_eq!(pillar.map_point(100.0, 500.0, false), None);
        assert_eq!(pillar.map_point(100.0, 500.0, true), Some((0, 1200)));
        assert_eq!(pillar.map_point(275.0, 0.0, false), Some((0, 0)));
        assert_eq!(pillar.map_point(725.0, 1000.0, false), Some((1079, 2399)));

        // Letterbox: tall window (1080x3000) -> content 1080x2400 at y=300.
        let letter = portrait_viewport(0.0, 0.0, 1080.0, 3000.0);
        assert_eq!(letter.map_point(540.0, 150.0, false), None);
        assert_eq!(letter.map_point(540.0, 300.0, false), Some((540, 0)));
        assert_eq!(letter.map_point(540.0, 2700.0, false), Some((540, 2399)));

        // HiDPI (2x window coords with offset).
        let hidpi = portrait_viewport(100.0, 200.0, 2160.0, 4800.0);
        assert_eq!(hidpi.map_point(100.0, 200.0, false), Some((0, 0)));
        assert_eq!(hidpi.map_point(2260.0, 5000.0, false), Some((1079, 2399)));
        assert_eq!(hidpi.map_point(1180.0, 2600.0, false), Some((540, 1200)));

        // All 4 Android Surface rotations on displayed frame top-left corner (u=0, v=0)
        // and bottom-right corner (u=1, v=1).
        let r0 = ViewportGeometry {
            win_x: 0.0,
            win_y: 0.0,
            win_w: 1080.0,
            win_h: 2400.0,
            device_w: 1080,
            device_h: 2400,
            rotation: 0,
        };
        assert_eq!(r0.map_point(0.0, 0.0, false), Some((0, 0)));
        assert_eq!(r0.map_point(1080.0, 2400.0, false), Some((1079, 2399)));

        let r1 = ViewportGeometry {
            win_w: 2400.0,
            win_h: 1080.0,
            rotation: 1,
            ..r0
        };
        assert_eq!(r1.map_point(0.0, 0.0, false), Some((1079, 0)));
        assert_eq!(r1.map_point(2400.0, 0.0, false), Some((1079, 2399)));
        assert_eq!(r1.map_point(0.0, 1080.0, false), Some((0, 0)));
        assert_eq!(r1.map_point(2400.0, 1080.0, false), Some((0, 2399)));

        let r2 = ViewportGeometry { rotation: 2, ..r0 };
        assert_eq!(r2.map_point(0.0, 0.0, false), Some((1079, 2399)));
        assert_eq!(r2.map_point(1080.0, 2400.0, false), Some((0, 0)));

        let r3 = ViewportGeometry {
            win_w: 2400.0,
            win_h: 1080.0,
            rotation: 3,
            ..r0
        };
        assert_eq!(r3.map_point(0.0, 0.0, false), Some((0, 2399)));
        assert_eq!(r3.map_point(2400.0, 0.0, false), Some((0, 0)));
        assert_eq!(r3.map_point(0.0, 1080.0, false), Some((1079, 2399)));
        assert_eq!(r3.map_point(2400.0, 1080.0, false), Some((1079, 0)));

        // Degenerate geometry returns InvalidCoordinate.
        let invalid = portrait_viewport(0.0, 0.0, 0.0, 100.0);
        assert!(matches!(
            invalid.map_point_checked(0.0, 0.0, true),
            Err(ControlError::InvalidCoordinate)
        ));
        assert!(matches!(
            r0.map_point_checked(f32::NAN, 0.0, true),
            Err(ControlError::InvalidCoordinate)
        ));
    }

    #[test]
    fn pointer_drag_clamping_scroll_and_shortcuts() {
        let mut mapper = InputMapper::new(portrait_viewport(0.0, 0.0, 1000.0, 1000.0));
        // Click in left pillarbox is ignored.
        assert_eq!(
            mapper.map_event(HostInputEvent::PointerButton {
                button: MouseButton::Left,
                pressed: true,
                x: 50.0,
                y: 500.0,
            }),
            InputAction::None
        );
        // Idle move emits nothing.
        assert_eq!(
            mapper.map_event(HostInputEvent::PointerMove { x: 500.0, y: 500.0 }),
            InputAction::None
        );
        // Press inside active region starts touch.
        assert_eq!(
            mapper.map_event(HostInputEvent::PointerButton {
                button: MouseButton::Left,
                pressed: true,
                x: 500.0,
                y: 500.0,
            }),
            InputAction::Message(ControlMessage::InjectTouch {
                action: TouchAction::Down,
                pointer_id: MOUSE_POINTER_ID,
                x: 540,
                y: 1200,
                screen_w: 1080,
                screen_h: 2400,
                pressure: u16::MAX,
                buttons: BUTTON_PRIMARY,
            })
        );
        // Drag outside letterbox clamps to edge instead of returning None.
        assert_eq!(
            mapper.map_event(HostInputEvent::PointerMove { x: 999.0, y: -20.0 }),
            InputAction::Message(ControlMessage::InjectTouch {
                action: TouchAction::Move,
                pointer_id: MOUSE_POINTER_ID,
                x: 1079,
                y: 0,
                screen_w: 1080,
                screen_h: 2400,
                pressure: u16::MAX,
                buttons: BUTTON_PRIMARY,
            })
        );
        // Release outside active region finishes drag with clamped coords.
        assert_eq!(
            mapper.map_event(HostInputEvent::PointerButton {
                button: MouseButton::Left,
                pressed: false,
                x: -10.0,
                y: 1200.0,
            }),
            InputAction::Message(ControlMessage::InjectTouch {
                action: TouchAction::Up,
                pointer_id: MOUSE_POINTER_ID,
                x: 0,
                y: 2399,
                screen_w: 1080,
                screen_h: 2400,
                pressure: 0,
                buttons: 0,
            })
        );
        // Scroll inside viewport emits InjectScroll; outside returns None.
        assert_eq!(
            mapper.map_event(HostInputEvent::Scroll {
                x: 10.0,
                y: 500.0,
                dx: 0.0,
                dy: 1.0,
            }),
            InputAction::None
        );
        assert_eq!(
            mapper.map_event(HostInputEvent::Scroll {
                x: 500.0,
                y: 500.0,
                dx: -2.0,
                dy: 3.0,
            }),
            InputAction::Message(ControlMessage::InjectScroll {
                x: 540,
                y: 1200,
                screen_w: 1080,
                screen_h: 2400,
                hscroll: -2,
                vscroll: 3,
                buttons: 0,
            })
        );

        // Right-click & Back mouse button map to BackOrScreenOn.
        assert_eq!(
            mapper.map_event(HostInputEvent::PointerButton {
                button: MouseButton::Right,
                pressed: true,
                x: 500.0,
                y: 500.0,
            }),
            InputAction::Message(ControlMessage::BackOrScreenOn {
                action: KeyAction::Down,
            })
        );
        assert_eq!(
            mapper.map_event(HostInputEvent::PointerButton {
                button: MouseButton::Right,
                pressed: false,
                x: 10.0,
                y: 10.0,
            }),
            InputAction::Message(ControlMessage::BackOrScreenOn {
                action: KeyAction::Up,
            })
        );
        assert_eq!(
            mapper.map_event(HostInputEvent::PointerButton {
                button: MouseButton::Back,
                pressed: true,
                x: 500.0,
                y: 500.0,
            }),
            InputAction::Message(ControlMessage::BackOrScreenOn {
                action: KeyAction::Down,
            })
        );
        assert_eq!(
            mapper.map_event(HostInputEvent::PointerButton {
                button: MouseButton::Back,
                pressed: false,
                x: 500.0,
                y: 500.0,
            }),
            InputAction::Message(ControlMessage::BackOrScreenOn {
                action: KeyAction::Up,
            })
        );

        // Android shortcuts: Ctrl+H, Ctrl+B, Ctrl+O, Ctrl+Shift+O.
        let ctrl = KeyModifiers::empty().with(KeyModifiers::CTRL);
        let ctrl_shift = ctrl.with(KeyModifiers::SHIFT);
        assert_eq!(
            mapper.map_event(key_event(HostKey::H, true, 0, ctrl, None)),
            InputAction::Message(ControlMessage::InjectKeycode {
                action: KeyAction::Down,
                keycode: AKEYCODE_HOME,
                repeat: 0,
                metastate: 0,
            })
        );
        assert_eq!(
            mapper.map_event(key_event(HostKey::H, false, 0, KeyModifiers::empty(), None)),
            InputAction::Message(ControlMessage::InjectKeycode {
                action: KeyAction::Up,
                keycode: AKEYCODE_HOME,
                repeat: 0,
                metastate: 0,
            })
        );
        assert_eq!(
            mapper.map_event(key_event(HostKey::B, true, 0, ctrl, None)),
            InputAction::Message(ControlMessage::BackOrScreenOn {
                action: KeyAction::Down,
            })
        );
        assert_eq!(
            mapper.map_event(key_event(HostKey::B, false, 0, KeyModifiers::empty(), None)),
            InputAction::Message(ControlMessage::BackOrScreenOn {
                action: KeyAction::Up,
            })
        );
        assert_eq!(
            mapper.map_event(key_event(HostKey::O, true, 0, ctrl, None)),
            InputAction::Message(ControlMessage::SetDisplayPower {
                mode: ScreenPowerMode::Off,
            })
        );
        assert_eq!(
            mapper.map_event(key_event(HostKey::O, false, 0, ctrl, None)),
            InputAction::None
        );
        assert_eq!(
            mapper.map_event(key_event(HostKey::O, true, 0, ctrl_shift, None)),
            InputAction::Message(ControlMessage::SetDisplayPower {
                mode: ScreenPowerMode::Normal,
            })
        );
        assert_eq!(
            mapper.map_event(key_event(HostKey::O, false, 0, ctrl_shift, None)),
            InputAction::None
        );
    }

    #[test]
    fn bidirectional_clipboard_echo_suppression_and_aba_transition() {
        let mem = MemoryClipboard::new();
        let mut sync = ClipboardSync::new(Box::new(mem.clone()), ClipboardSyncConfig::default());

        // Initial empty clipboard emits nothing.
        assert_eq!(sync.poll_host().unwrap(), None);

        // Host -> Device ("A").
        mem.write("alpha").unwrap();
        let msg_a = sync.poll_host().unwrap().expect("should emit alpha");
        let seq_a = match &msg_a {
            ControlMessage::SetClipboard {
                sequence,
                content_hash,
                paste,
                text,
            } => {
                assert_eq!(*content_hash, clipboard_hash("alpha"));
                assert!(!paste);
                assert_eq!(text, "alpha");
                *sequence
            }
            other => panic!("unexpected message: {other:?}"),
        };
        assert_eq!(sync.pending_ack_count(), 1);

        // Echoed DeviceClipboard("alpha") is suppressed with zero bounce.
        let echoed = DeviceMessage::DeviceClipboard {
            sequence: 99,
            content_hash: clipboard_hash("alpha"),
            text: "alpha".into(),
        };
        assert!(!sync.on_device_message(&echoed).unwrap());
        assert_eq!(sync.stats().echoes_suppressed, 1);

        // ACK retires pending sequence.
        assert!(!sync
            .on_device_message(&DeviceMessage::AckClipboard { sequence: seq_a })
            .unwrap());
        assert_eq!(sync.pending_ack_count(), 0);
        assert_eq!(sync.stats().acks_received, 1);

        // Device -> Host ("beta"), followed by poll_host() echo suppression.
        let from_dev = DeviceMessage::DeviceClipboard {
            sequence: 100,
            content_hash: clipboard_hash("beta"),
            text: "beta".into(),
        };
        assert!(sync.on_device_message(&from_dev).unwrap());
        assert_eq!(mem.read().unwrap(), "beta");
        assert_eq!(sync.poll_host().unwrap(), None);
        assert_eq!(sync.stats().echoes_suppressed, 2);
        // Idle poll stays silent without inflating echoes_suppressed.
        assert_eq!(sync.poll_host().unwrap(), None);
        assert_eq!(sync.stats().echoes_suppressed, 2);

        // Rapid host A -> B -> A transitions all sync cleanly.
        mem.write("alpha").unwrap();
        assert!(matches!(
            sync.poll_host().unwrap(),
            Some(ControlMessage::SetClipboard { ref text, .. }) if text == "alpha"
        ));
        mem.write("beta").unwrap();
        assert!(matches!(
            sync.poll_host().unwrap(),
            Some(ControlMessage::SetClipboard { ref text, .. }) if text == "beta"
        ));
        mem.write("alpha").unwrap();
        assert!(matches!(
            sync.poll_host().unwrap(),
            Some(ControlMessage::SetClipboard { ref text, .. }) if text == "alpha"
        ));
        assert_eq!(sync.stats().sent_to_device, 4);
        assert_eq!(sync.stats().received_from_device, 1);
    }

    #[test]
    fn paste_shortcut_ctrl_v_and_cmd_v_with_autosync_on_and_off() {
        let ctrl = KeyModifiers::empty().with(KeyModifiers::CTRL);
        let cmd = KeyModifiers::empty().with(KeyModifiers::META);

        assert!(is_paste_shortcut_for(HostKey::V, ctrl, false));
        assert!(!is_paste_shortcut_for(HostKey::V, cmd, false));
        assert!(is_paste_shortcut_for(HostKey::V, cmd, true));
        assert!(!is_paste_shortcut_for(HostKey::V, ctrl, true));

        // autosync = true, non-macOS (Ctrl+V).
        let mem = MemoryClipboard::with_initial("instant-paste-✓");
        let mut router = ControlRouter::new(
            portrait_viewport(0.0, 0.0, 1080.0, 2400.0),
            Box::new(mem.clone()),
            ClipboardSyncConfig {
                autosync: true,
                max_text_len: MAX_CLIPBOARD_TEXT_LEN,
            },
        );
        router.set_macos_shortcuts(false);
        let msg = router
            .handle_input(key_event(HostKey::V, true, 0, ctrl, Some("v")))
            .unwrap()
            .expect("Ctrl+V should emit atomic SetClipboard");
        assert!(matches!(
            msg,
            ControlMessage::SetClipboard {
                paste: true,
                content_hash,
                ref text,
                ..
            } if text == "instant-paste-✓" && content_hash == clipboard_hash("instant-paste-✓")
        ));
        // Key release for consumed paste shortcut emits nothing (no stray V KeyUp).
        assert_eq!(
            router
                .handle_input(key_event(HostKey::V, false, 0, ctrl, None))
                .unwrap(),
            None
        );

        // autosync = false, macOS (Cmd+V): polling suppressed, explicit paste still emits atomic sync.
        let mem2 = MemoryClipboard::with_initial("manual-paste");
        let mut router2 = ControlRouter::new(
            portrait_viewport(0.0, 0.0, 1080.0, 2400.0),
            Box::new(mem2.clone()),
            ClipboardSyncConfig {
                autosync: false,
                max_text_len: MAX_CLIPBOARD_TEXT_LEN,
            },
        );
        router2.set_macos_shortcuts(true);
        assert_eq!(router2.poll_clipboard().unwrap(), None);
        assert_eq!(router2.clipboard_stats().sent_to_device, 0);

        let paste_msg = router2
            .handle_input(key_event(HostKey::V, true, 0, cmd, Some("v")))
            .unwrap()
            .expect("Cmd+V should paste even when autosync is disabled");
        assert!(matches!(
            paste_msg,
            ControlMessage::SetClipboard {
                paste: true,
                ref text,
                ..
            } if text == "manual-paste"
        ));
        assert_eq!(router2.clipboard_stats().paste_injections, 1);

        // Empty clipboard paste falls back to direct AKEYCODE_PASTE.
        mem2.write("").unwrap();
        let fallback_msg = router2
            .handle_input(key_event(HostKey::V, true, 0, cmd, None))
            .unwrap();
        assert_eq!(
            fallback_msg,
            Some(ControlMessage::InjectKeycode {
                action: KeyAction::Down,
                keycode: AKEYCODE_PASTE,
                repeat: 0,
                metastate: 0,
            })
        );
        assert_eq!(router2.clipboard_stats().paste_injections, 2);
    }

    #[test]
    fn ack_tracking_utf8_max_len_and_backend_probe() {
        let mem = MemoryClipboard::new();
        let mut sync = ClipboardSync::new(
            Box::new(mem.clone()),
            ClipboardSyncConfig {
                autosync: true,
                max_text_len: 8,
            },
        );

        // 3 chars of 3-byte UTF-8 = 9 bytes > 8 bytes max_text_len.
        mem.write("✓✓✓").unwrap();
        assert!(matches!(
            sync.poll_host(),
            Err(ControlError::Protocol(ProtocolError::PayloadTooLarge {
                len: 9,
                max: 8
            }))
        ));
        assert_eq!(sync.pending_ack_count(), 0);

        // Oversized DeviceClipboard is rejected without mutating host clipboard.
        let oversized = DeviceMessage::DeviceClipboard {
            sequence: 1,
            content_hash: clipboard_hash("123456789"),
            text: "123456789".into(),
        };
        assert!(matches!(
            sync.on_device_message(&oversized),
            Err(ControlError::Protocol(ProtocolError::PayloadTooLarge {
                len: 9,
                max: 8
            }))
        ));
        assert_eq!(mem.read().unwrap(), "✓✓✓");

        // Exact-limit 6-byte UTF-8 succeeds and tracks/retires ACK.
        mem.write("✓✓").unwrap();
        let seq1 = match sync.poll_host().unwrap() {
            Some(ControlMessage::SetClipboard { sequence, .. }) => sequence,
            other => panic!("expected SetClipboard, got {other:?}"),
        };
        mem.write("ok").unwrap();
        let seq2 = match sync.poll_host().unwrap() {
            Some(ControlMessage::SetClipboard { sequence, .. }) => sequence,
            other => panic!("expected SetClipboard, got {other:?}"),
        };
        assert_eq!(sync.pending_ack_count(), 2);
        // Out-of-order ACK retires seq2 only; duplicate ACK is ignored.
        assert!(!sync
            .on_device_message(&DeviceMessage::AckClipboard { sequence: seq2 })
            .unwrap());
        assert!(!sync
            .on_device_message(&DeviceMessage::AckClipboard { sequence: seq2 })
            .unwrap());
        assert_eq!(sync.pending_ack_count(), 1);
        assert_eq!(sync.stats().acks_received, 1);
        assert!(!sync
            .on_device_message(&DeviceMessage::AckClipboard { sequence: seq1 })
            .unwrap());
        assert_eq!(sync.pending_ack_count(), 0);
        assert_eq!(sync.stats().acks_received, 2);

        // Probe must return a valid backend variant without blocking or panicking.
        let kind = probe_clipboard_backend();
        assert!(matches!(
            kind,
            ClipboardBackendKind::Wayland
                | ClipboardBackendKind::X11
                | ClipboardBackendKind::Win32
                | ClipboardBackendKind::MacOsAppKit
                | ClipboardBackendKind::Memory
        ));
    }
}
