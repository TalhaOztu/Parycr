//! Viewport coordinate mapping and host-to-Android input translation.

use parycr_protocol::{ControlMessage, KeyAction, ScreenPowerMode, TouchAction};

use crate::error::ControlError;
use crate::keycodes::{map_host_key, map_modifiers, HostKey, KeyModifiers, AKEYCODE_HOME};

/// Pointer ID assigned to host mouse touch synthesis.
pub const MOUSE_POINTER_ID: u64 = 0;

// Android `MotionEvent.BUTTON_*` bitmask constants.
pub const BUTTON_PRIMARY: u32 = 1 << 0;
pub const BUTTON_SECONDARY: u32 = 1 << 1;
pub const BUTTON_TERTIARY: u32 = 1 << 2;
pub const BUTTON_BACK: u32 = 1 << 3;
pub const BUTTON_FORWARD: u32 = 1 << 4;

/// Active host window viewport and target Android display dimensions.
///
/// `rotation` follows Android `Surface.ROTATION_*` semantics (`0` = 0°, `1` = 90° CCW,
/// `2` = 180°, `3` = 270° CCW / 90° CW), normalized modulo 4.
/// Window coordinates `(win_x, win_y, win_w, win_h)` must share the same unit space
/// (logical or HiDPI physical pixels) as incoming [`HostInputEvent`] pointer coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewportGeometry {
    pub win_x: f32,
    pub win_y: f32,
    pub win_w: f32,
    pub win_h: f32,
    pub device_w: u16,
    pub device_h: u16,
    pub rotation: u8,
}

impl ViewportGeometry {
    /// Returns the aspect-preserving content rectangle `(x, y, w, h)` inside the window,
    /// excluding letterbox or pillarbox bars.
    pub fn active_rect(&self) -> Option<(f32, f32, f32, f32)> {
        if self.device_w == 0
            || self.device_h == 0
            || !self.win_x.is_finite()
            || !self.win_y.is_finite()
            || !self.win_w.is_finite()
            || !self.win_h.is_finite()
            || self.win_w <= 0.0
            || self.win_h <= 0.0
        {
            return None;
        }

        let (eff_w, eff_h) = if self.rotation % 2 == 1 {
            (self.device_h as f32, self.device_w as f32)
        } else {
            (self.device_w as f32, self.device_h as f32)
        };

        let win_aspect = self.win_w / self.win_h;
        let dev_aspect = eff_w / eff_h;

        let (content_w, content_h) = if win_aspect > dev_aspect {
            let h = self.win_h;
            (h * dev_aspect, h)
        } else {
            let w = self.win_w;
            (w, w / dev_aspect)
        };

        let content_x = self.win_x + (self.win_w - content_w) * 0.5;
        let content_y = self.win_y + (self.win_h - content_h) * 0.5;
        Some((content_x, content_y, content_w, content_h))
    }

    /// Maps window coordinates into clamped Android pixel coordinates `(x, y)`.
    ///
    /// Returns `Err(ControlError::InvalidCoordinate)` if the viewport or input is degenerate
    /// or if `clamp` is `false` and the point falls outside the active display rectangle.
    pub fn map_point_checked(&self, x: f32, y: f32, clamp: bool) -> Result<(i32, i32), ControlError> {
        if !x.is_finite() || !y.is_finite() {
            return Err(ControlError::InvalidCoordinate);
        }
        let (cx, cy, cw, ch) = self.active_rect().ok_or(ControlError::InvalidCoordinate)?;
        if !clamp && (x < cx || x > cx + cw || y < cy || y > cy + ch) {
            return Err(ControlError::InvalidCoordinate);
        }

        let u = ((x - cx) / cw).clamp(0.0, 1.0);
        let v = ((y - cy) / ch).clamp(0.0, 1.0);
        let (du, dv) = match self.rotation % 4 {
            0 => (u, v),
            1 => (1.0 - v, u),
            2 => (1.0 - u, 1.0 - v),
            _ => (v, 1.0 - u),
        };

        let max_x = i32::from(self.device_w.saturating_sub(1));
        let max_y = i32::from(self.device_h.saturating_sub(1));
        let px = ((du * max_x as f32).round() as i32).clamp(0, max_x);
        let py = ((dv * max_y as f32).round() as i32).clamp(0, max_y);
        Ok((px, py))
    }

    /// Maps window coordinates into clamped Android pixel coordinates, returning `None`
    /// when outside the active letterbox/pillarbox area (unless `clamp` is `true`).
    pub fn map_point(&self, x: f32, y: f32, clamp: bool) -> Option<(i32, i32)> {
        self.map_point_checked(x, y, clamp).ok()
    }
}

/// Host pointer buttons supported by [`InputMapper`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

impl MouseButton {
    pub const fn to_android_button(self) -> u32 {
        match self {
            Self::Left => BUTTON_PRIMARY,
            Self::Right => BUTTON_SECONDARY,
            Self::Middle => BUTTON_TERTIARY,
            Self::Back => BUTTON_BACK,
            Self::Forward => BUTTON_FORWARD,
        }
    }
}

/// Platform-neutral host input events consumed by [`InputMapper`].
#[derive(Debug, Clone, PartialEq)]
pub enum HostInputEvent {
    Key {
        key: HostKey,
        pressed: bool,
        repeat: u32,
        modifiers: KeyModifiers,
        text: Option<String>,
    },
    PointerButton {
        button: MouseButton,
        pressed: bool,
        x: f32,
        y: f32,
    },
    PointerMove {
        x: f32,
        y: f32,
    },
    Scroll {
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
    },
}

/// Result of translating a single [`HostInputEvent`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputAction {
    /// Event ignored (outside active viewport without drag, release of consumed shortcut, etc.).
    None,
    /// Emit this wire message to the device.
    Message(ControlMessage),
    /// Host paste shortcut detected; router should perform atomic clipboard sync + paste.
    PasteRequested,
}

/// Returns `true` when `(key, modifiers)` represents the host paste shortcut
/// (`Cmd+V` on macOS, `Ctrl+V` on Linux/Windows/FreeBSD).
pub const fn is_paste_shortcut_for(key: HostKey, modifiers: KeyModifiers, is_macos: bool) -> bool {
    if !matches!(key, HostKey::V) || modifiers.alt() || modifiers.shift() {
        return false;
    }
    if is_macos {
        modifiers.meta() && !modifiers.ctrl()
    } else {
        modifiers.ctrl() && !modifiers.meta()
    }
}

/// Returns `true` when `(key, modifiers)` matches the current platform's paste shortcut.
pub const fn is_paste_shortcut(key: HostKey, modifiers: KeyModifiers) -> bool {
    is_paste_shortcut_for(key, modifiers, cfg!(target_os = "macos"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShortcutAction {
    Home,
    BackOrScreenOn,
    SwallowRelease,
}

/// Stateful mapper translating host keyboard/pointer events into `parycr` control messages.
#[derive(Debug, Clone)]
pub struct InputMapper {
    viewport: ViewportGeometry,
    pressed_buttons: u32,
    touch_active: bool,
    back_button_active: bool,
    macos_shortcuts: bool,
    active_shortcuts: Vec<(HostKey, ShortcutAction)>,
}

impl InputMapper {
    pub fn new(viewport: ViewportGeometry) -> Self {
        Self::new_with_platform(viewport, cfg!(target_os = "macos"))
    }

    pub fn new_with_platform(viewport: ViewportGeometry, macos_shortcuts: bool) -> Self {
        Self {
            viewport,
            pressed_buttons: 0,
            touch_active: false,
            back_button_active: false,
            macos_shortcuts,
            active_shortcuts: Vec::new(),
        }
    }

    pub fn viewport(&self) -> ViewportGeometry {
        self.viewport
    }

    pub fn set_viewport(&mut self, viewport: ViewportGeometry) {
        self.viewport = viewport;
    }

    pub fn set_macos_shortcuts(&mut self, macos_shortcuts: bool) {
        self.macos_shortcuts = macos_shortcuts;
    }

    pub fn pressed_buttons(&self) -> u32 {
        self.pressed_buttons
    }

    pub fn is_touch_active(&self) -> bool {
        self.touch_active
    }

    /// Maps a [`HostInputEvent`] into an [`InputAction`].
    pub fn map_event(&mut self, event: HostInputEvent) -> InputAction {
        match event {
            HostInputEvent::Key {
                key,
                pressed,
                repeat,
                modifiers,
                text,
            } => self.map_key(key, pressed, repeat, modifiers, text),
            HostInputEvent::PointerButton {
                button,
                pressed,
                x,
                y,
            } => self.map_pointer_button(button, pressed, x, y),
            HostInputEvent::PointerMove { x, y } => self.map_pointer_move(x, y),
            HostInputEvent::Scroll { x, y, dx, dy } => self.map_scroll(x, y, dx, dy),
        }
    }

    fn map_key(
        &mut self,
        key: HostKey,
        pressed: bool,
        repeat: u32,
        modifiers: KeyModifiers,
        text: Option<String>,
    ) -> InputAction {
        if !pressed {
            if let Some(pos) = self.active_shortcuts.iter().position(|(k, _)| *k == key) {
                let (_, action) = self.active_shortcuts.swap_remove(pos);
                return match action {
                    ShortcutAction::Home => InputAction::Message(ControlMessage::InjectKeycode {
                        action: KeyAction::Up,
                        keycode: AKEYCODE_HOME,
                        repeat: 0,
                        metastate: 0,
                    }),
                    ShortcutAction::BackOrScreenOn => {
                        InputAction::Message(ControlMessage::BackOrScreenOn {
                            action: KeyAction::Up,
                        })
                    }
                    ShortcutAction::SwallowRelease => InputAction::None,
                };
            }
            return match map_host_key(key) {
                Some(keycode) => InputAction::Message(ControlMessage::InjectKeycode {
                    action: KeyAction::Up,
                    keycode,
                    repeat,
                    metastate: map_modifiers(modifiers),
                }),
                None => InputAction::None,
            };
        }

        if is_paste_shortcut_for(key, modifiers, self.macos_shortcuts) {
            self.record_shortcut(key, ShortcutAction::SwallowRelease);
            return if repeat == 0 {
                InputAction::PasteRequested
            } else {
                InputAction::None
            };
        }

        if modifiers.ctrl() && !modifiers.alt() && !modifiers.meta() {
            match (key, modifiers.shift()) {
                (HostKey::H, false) => {
                    self.record_shortcut(key, ShortcutAction::Home);
                    if repeat > 0 {
                        return InputAction::None;
                    }
                    return InputAction::Message(ControlMessage::InjectKeycode {
                        action: KeyAction::Down,
                        keycode: AKEYCODE_HOME,
                        repeat: 0,
                        metastate: 0,
                    });
                }
                (HostKey::B, false) => {
                    self.record_shortcut(key, ShortcutAction::BackOrScreenOn);
                    if repeat > 0 {
                        return InputAction::None;
                    }
                    return InputAction::Message(ControlMessage::BackOrScreenOn {
                        action: KeyAction::Down,
                    });
                }
                (HostKey::O, false) => {
                    self.record_shortcut(key, ShortcutAction::SwallowRelease);
                    if repeat > 0 {
                        return InputAction::None;
                    }
                    return InputAction::Message(ControlMessage::SetDisplayPower {
                        mode: ScreenPowerMode::Off,
                    });
                }
                (HostKey::O, true) => {
                    self.record_shortcut(key, ShortcutAction::SwallowRelease);
                    if repeat > 0 {
                        return InputAction::None;
                    }
                    return InputAction::Message(ControlMessage::SetDisplayPower {
                        mode: ScreenPowerMode::Normal,
                    });
                }
                _ => {}
            }
        }

        if !modifiers.ctrl() && !modifiers.alt() && !modifiers.meta() && !key.is_control_or_modifier()
        {
            if let Some(s) = text {
                if !s.is_empty() && !s.chars().any(char::is_control) {
                    return InputAction::Message(ControlMessage::InjectText { text: s });
                }
            }
        }

        match map_host_key(key) {
            Some(keycode) => InputAction::Message(ControlMessage::InjectKeycode {
                action: KeyAction::Down,
                keycode,
                repeat,
                metastate: map_modifiers(modifiers),
            }),
            None => InputAction::None,
        }
    }

    fn record_shortcut(&mut self, key: HostKey, action: ShortcutAction) {
        if let Some((_, existing)) = self.active_shortcuts.iter_mut().find(|(k, _)| *k == key) {
            *existing = action;
        } else {
            self.active_shortcuts.push((key, action));
        }
    }

    fn map_pointer_button(
        &mut self,
        button: MouseButton,
        pressed: bool,
        x: f32,
        y: f32,
    ) -> InputAction {
        let mask = button.to_android_button();
        if matches!(button, MouseButton::Right | MouseButton::Back) {
            if pressed {
                if self.viewport.map_point(x, y, false).is_none() {
                    return InputAction::None;
                }
                self.pressed_buttons |= mask;
                self.back_button_active = true;
                return InputAction::Message(ControlMessage::BackOrScreenOn {
                    action: KeyAction::Down,
                });
            } else {
                self.pressed_buttons &= !mask;
                if self.back_button_active {
                    self.back_button_active = false;
                    return InputAction::Message(ControlMessage::BackOrScreenOn {
                        action: KeyAction::Up,
                    });
                }
                return InputAction::None;
            }
        }

        if button == MouseButton::Left {
            if pressed {
                let Some((px, py)) = self.viewport.map_point(x, y, false) else {
                    return InputAction::None;
                };
                self.pressed_buttons |= mask;
                self.touch_active = true;
                return InputAction::Message(ControlMessage::InjectTouch {
                    action: TouchAction::Down,
                    pointer_id: MOUSE_POINTER_ID,
                    x: px,
                    y: py,
                    screen_w: self.viewport.device_w,
                    screen_h: self.viewport.device_h,
                    pressure: u16::MAX,
                    buttons: self.pressed_buttons,
                });
            } else {
                self.pressed_buttons &= !mask;
                if !self.touch_active {
                    return InputAction::None;
                }
                self.touch_active = false;
                let Some((px, py)) = self.viewport.map_point(x, y, true) else {
                    return InputAction::None;
                };
                return InputAction::Message(ControlMessage::InjectTouch {
                    action: TouchAction::Up,
                    pointer_id: MOUSE_POINTER_ID,
                    x: px,
                    y: py,
                    screen_w: self.viewport.device_w,
                    screen_h: self.viewport.device_h,
                    pressure: 0,
                    buttons: self.pressed_buttons,
                });
            }
        }

        // Middle / Forward update the pressed bitmask and emit Move if a drag is active.
        if pressed {
            if !self.touch_active && self.viewport.map_point(x, y, false).is_none() {
                return InputAction::None;
            }
            self.pressed_buttons |= mask;
        } else {
            self.pressed_buttons &= !mask;
        }

        if self.touch_active {
            let Some((px, py)) = self.viewport.map_point(x, y, true) else {
                return InputAction::None;
            };
            InputAction::Message(ControlMessage::InjectTouch {
                action: TouchAction::Move,
                pointer_id: MOUSE_POINTER_ID,
                x: px,
                y: py,
                screen_w: self.viewport.device_w,
                screen_h: self.viewport.device_h,
                pressure: u16::MAX,
                buttons: self.pressed_buttons,
            })
        } else {
            InputAction::None
        }
    }

    fn map_pointer_move(&mut self, x: f32, y: f32) -> InputAction {
        if !self.touch_active {
            return InputAction::None;
        }
        let Some((px, py)) = self.viewport.map_point(x, y, true) else {
            return InputAction::None;
        };
        InputAction::Message(ControlMessage::InjectTouch {
            action: TouchAction::Move,
            pointer_id: MOUSE_POINTER_ID,
            x: px,
            y: py,
            screen_w: self.viewport.device_w,
            screen_h: self.viewport.device_h,
            pressure: u16::MAX,
            buttons: self.pressed_buttons,
        })
    }

    fn map_scroll(&mut self, x: f32, y: f32, dx: f32, dy: f32) -> InputAction {
        let Some((px, py)) = self.viewport.map_point(x, y, false) else {
            return InputAction::None;
        };
        let hscroll = clamp_scroll(dx);
        let vscroll = clamp_scroll(dy);
        if hscroll == 0 && vscroll == 0 {
            return InputAction::None;
        }
        InputAction::Message(ControlMessage::InjectScroll {
            x: px,
            y: py,
            screen_w: self.viewport.device_w,
            screen_h: self.viewport.device_h,
            hscroll,
            vscroll,
            buttons: self.pressed_buttons,
        })
    }
}

fn clamp_scroll(value: f32) -> i16 {
    if !value.is_finite() {
        return 0;
    }
    value
        .round()
        .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16
}
