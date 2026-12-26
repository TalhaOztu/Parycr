//! Android `AKEYCODE_*` / `AMETA_*` constants and host key mapping.

// Android meta-state bitmask constants (`android/keycodes.h`).
pub const AMETA_NONE: u32 = 0;
pub const AMETA_ALT_ON: u32 = 0x0000_0002;
pub const AMETA_ALT_LEFT_ON: u32 = 0x0000_0010;
pub const AMETA_ALT_RIGHT_ON: u32 = 0x0000_0020;
pub const AMETA_SHIFT_ON: u32 = 0x0000_0001;
pub const AMETA_SHIFT_LEFT_ON: u32 = 0x0000_0040;
pub const AMETA_SHIFT_RIGHT_ON: u32 = 0x0000_0080;
pub const AMETA_SYM_ON: u32 = 0x0000_0004;
pub const AMETA_FUNCTION_ON: u32 = 0x0000_0008;
pub const AMETA_CTRL_ON: u32 = 0x0000_1000;
pub const AMETA_CTRL_LEFT_ON: u32 = 0x0000_2000;
pub const AMETA_CTRL_RIGHT_ON: u32 = 0x0000_4000;
pub const AMETA_META_ON: u32 = 0x0001_0000;
pub const AMETA_META_LEFT_ON: u32 = 0x0002_0000;
pub const AMETA_META_RIGHT_ON: u32 = 0x0004_0000;
pub const AMETA_CAPS_LOCK_ON: u32 = 0x0010_0000;
pub const AMETA_NUM_LOCK_ON: u32 = 0x0020_0000;
pub const AMETA_SCROLL_LOCK_ON: u32 = 0x0040_0000;

// Android keycode constants (`android/keycodes.h`).
pub const AKEYCODE_UNKNOWN: u32 = 0;
pub const AKEYCODE_HOME: u32 = 3;
pub const AKEYCODE_BACK: u32 = 4;
pub const AKEYCODE_0: u32 = 7;
pub const AKEYCODE_1: u32 = 8;
pub const AKEYCODE_2: u32 = 9;
pub const AKEYCODE_3: u32 = 10;
pub const AKEYCODE_4: u32 = 11;
pub const AKEYCODE_5: u32 = 12;
pub const AKEYCODE_6: u32 = 13;
pub const AKEYCODE_7: u32 = 14;
pub const AKEYCODE_8: u32 = 15;
pub const AKEYCODE_9: u32 = 16;
pub const AKEYCODE_DPAD_UP: u32 = 19;
pub const AKEYCODE_DPAD_DOWN: u32 = 20;
pub const AKEYCODE_DPAD_LEFT: u32 = 21;
pub const AKEYCODE_DPAD_RIGHT: u32 = 22;
pub const AKEYCODE_VOLUME_UP: u32 = 24;
pub const AKEYCODE_VOLUME_DOWN: u32 = 25;
pub const AKEYCODE_POWER: u32 = 26;
pub const AKEYCODE_A: u32 = 29;
pub const AKEYCODE_B: u32 = 30;
pub const AKEYCODE_C: u32 = 31;
pub const AKEYCODE_D: u32 = 32;
pub const AKEYCODE_E: u32 = 33;
pub const AKEYCODE_F: u32 = 34;
pub const AKEYCODE_G: u32 = 35;
pub const AKEYCODE_H: u32 = 36;
pub const AKEYCODE_I: u32 = 37;
pub const AKEYCODE_J: u32 = 38;
pub const AKEYCODE_K: u32 = 39;
pub const AKEYCODE_L: u32 = 40;
pub const AKEYCODE_M: u32 = 41;
pub const AKEYCODE_N: u32 = 42;
pub const AKEYCODE_O: u32 = 43;
pub const AKEYCODE_P: u32 = 44;
pub const AKEYCODE_Q: u32 = 45;
pub const AKEYCODE_R: u32 = 46;
pub const AKEYCODE_S: u32 = 47;
pub const AKEYCODE_T: u32 = 48;
pub const AKEYCODE_U: u32 = 49;
pub const AKEYCODE_V: u32 = 50;
pub const AKEYCODE_W: u32 = 51;
pub const AKEYCODE_X: u32 = 52;
pub const AKEYCODE_Y: u32 = 53;
pub const AKEYCODE_Z: u32 = 54;
pub const AKEYCODE_COMMA: u32 = 55;
pub const AKEYCODE_PERIOD: u32 = 56;
pub const AKEYCODE_ALT_LEFT: u32 = 57;
pub const AKEYCODE_ALT_RIGHT: u32 = 58;
pub const AKEYCODE_SHIFT_LEFT: u32 = 59;
pub const AKEYCODE_SHIFT_RIGHT: u32 = 60;
pub const AKEYCODE_TAB: u32 = 61;
pub const AKEYCODE_SPACE: u32 = 62;
pub const AKEYCODE_ENTER: u32 = 66;
pub const AKEYCODE_DEL: u32 = 67;
pub const AKEYCODE_GRAVE: u32 = 68;
pub const AKEYCODE_MINUS: u32 = 69;
pub const AKEYCODE_EQUALS: u32 = 70;
pub const AKEYCODE_LEFT_BRACKET: u32 = 71;
pub const AKEYCODE_RIGHT_BRACKET: u32 = 72;
pub const AKEYCODE_BACKSLASH: u32 = 73;
pub const AKEYCODE_SEMICOLON: u32 = 74;
pub const AKEYCODE_APOSTROPHE: u32 = 75;
pub const AKEYCODE_SLASH: u32 = 76;
pub const AKEYCODE_PAGE_UP: u32 = 92;
pub const AKEYCODE_PAGE_DOWN: u32 = 93;
pub const AKEYCODE_ESCAPE: u32 = 111;
pub const AKEYCODE_FORWARD_DEL: u32 = 112;
pub const AKEYCODE_CTRL_LEFT: u32 = 113;
pub const AKEYCODE_CTRL_RIGHT: u32 = 114;
pub const AKEYCODE_META_LEFT: u32 = 117;
pub const AKEYCODE_META_RIGHT: u32 = 118;
pub const AKEYCODE_MOVE_HOME: u32 = 122;
pub const AKEYCODE_MOVE_END: u32 = 123;
pub const AKEYCODE_INSERT: u32 = 124;
pub const AKEYCODE_F1: u32 = 131;
pub const AKEYCODE_F2: u32 = 132;
pub const AKEYCODE_F3: u32 = 133;
pub const AKEYCODE_F4: u32 = 134;
pub const AKEYCODE_F5: u32 = 135;
pub const AKEYCODE_F6: u32 = 136;
pub const AKEYCODE_F7: u32 = 137;
pub const AKEYCODE_F8: u32 = 138;
pub const AKEYCODE_F9: u32 = 139;
pub const AKEYCODE_F10: u32 = 140;
pub const AKEYCODE_F11: u32 = 141;
pub const AKEYCODE_F12: u32 = 142;
pub const AKEYCODE_APP_SWITCH: u32 = 187;
pub const AKEYCODE_CUT: u32 = 277;
pub const AKEYCODE_COPY: u32 = 278;
pub const AKEYCODE_PASTE: u32 = 279;

/// Platform-neutral host keyboard keys mapped to Android keycodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HostKey {
    // Letters
    A,
    B,
    C,
    D,
    E,
    F,
    G,
    H,
    I,
    J,
    K,
    L,
    M,
    N,
    O,
    P,
    Q,
    R,
    S,
    T,
    U,
    V,
    W,
    X,
    Y,
    Z,
    // Digits
    Digit0,
    Digit1,
    Digit2,
    Digit3,
    Digit4,
    Digit5,
    Digit6,
    Digit7,
    Digit8,
    Digit9,
    // Punctuation
    Minus,
    Equals,
    LeftBracket,
    RightBracket,
    Backslash,
    Semicolon,
    Apostrophe,
    Grave,
    Comma,
    Period,
    Slash,
    // Editing and whitespace
    Enter,
    Escape,
    Backspace,
    Tab,
    Space,
    Delete,
    Insert,
    // Navigation
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    Home,
    End,
    PageUp,
    PageDown,
    // Function keys
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    // Modifiers
    ShiftLeft,
    ShiftRight,
    ControlLeft,
    ControlRight,
    AltLeft,
    AltRight,
    MetaLeft,
    MetaRight,
    // Device hardware keys
    VolumeUp,
    VolumeDown,
    Power,
    // Android navigation keys
    AndroidBack,
    AndroidHome,
    AndroidAppSwitch,
    // Unmapped host key
    Unknown,
}

impl HostKey {
    /// Returns `true` for keys whose primary role is non-printable control/navigation/modifier input.
    pub const fn is_control_or_modifier(self) -> bool {
        matches!(
            self,
            Self::Enter
                | Self::Escape
                | Self::Backspace
                | Self::Tab
                | Self::Delete
                | Self::Insert
                | Self::ArrowUp
                | Self::ArrowDown
                | Self::ArrowLeft
                | Self::ArrowRight
                | Self::Home
                | Self::End
                | Self::PageUp
                | Self::PageDown
                | Self::F1
                | Self::F2
                | Self::F3
                | Self::F4
                | Self::F5
                | Self::F6
                | Self::F7
                | Self::F8
                | Self::F9
                | Self::F10
                | Self::F11
                | Self::F12
                | Self::ShiftLeft
                | Self::ShiftRight
                | Self::ControlLeft
                | Self::ControlRight
                | Self::AltLeft
                | Self::AltRight
                | Self::MetaLeft
                | Self::MetaRight
                | Self::VolumeUp
                | Self::VolumeDown
                | Self::Power
                | Self::AndroidBack
                | Self::AndroidHome
                | Self::AndroidAppSwitch
        )
    }
}

/// Bitflag set describing active host keyboard modifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct KeyModifiers(u32);

impl KeyModifiers {
    pub const SHIFT: u32 = 1 << 0;
    pub const CTRL: u32 = 1 << 1;
    pub const ALT: u32 = 1 << 2;
    pub const META: u32 = 1 << 3;
    pub const CAPS_LOCK: u32 = 1 << 4;
    pub const NUM_LOCK: u32 = 1 << 5;
    pub const SCROLL_LOCK: u32 = 1 << 6;

    pub const fn empty() -> Self {
        Self(0)
    }

    pub const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn with(self, flag: u32) -> Self {
        Self(self.0 | flag)
    }

    pub const fn contains(self, flag: u32) -> bool {
        (self.0 & flag) != 0
    }

    pub const fn shift(self) -> bool {
        self.contains(Self::SHIFT)
    }

    pub const fn ctrl(self) -> bool {
        self.contains(Self::CTRL)
    }

    pub const fn alt(self) -> bool {
        self.contains(Self::ALT)
    }

    pub const fn meta(self) -> bool {
        self.contains(Self::META)
    }

    pub const fn caps_lock(self) -> bool {
        self.contains(Self::CAPS_LOCK)
    }

    pub const fn num_lock(self) -> bool {
        self.contains(Self::NUM_LOCK)
    }

    pub const fn scroll_lock(self) -> bool {
        self.contains(Self::SCROLL_LOCK)
    }
}

/// Maps a [`HostKey`] to its corresponding Android `AKEYCODE_*` constant.
pub const fn map_host_key(key: HostKey) -> Option<u32> {
    match key {
        HostKey::A => Some(AKEYCODE_A),
        HostKey::B => Some(AKEYCODE_B),
        HostKey::C => Some(AKEYCODE_C),
        HostKey::D => Some(AKEYCODE_D),
        HostKey::E => Some(AKEYCODE_E),
        HostKey::F => Some(AKEYCODE_F),
        HostKey::G => Some(AKEYCODE_G),
        HostKey::H => Some(AKEYCODE_H),
        HostKey::I => Some(AKEYCODE_I),
        HostKey::J => Some(AKEYCODE_J),
        HostKey::K => Some(AKEYCODE_K),
        HostKey::L => Some(AKEYCODE_L),
        HostKey::M => Some(AKEYCODE_M),
        HostKey::N => Some(AKEYCODE_N),
        HostKey::O => Some(AKEYCODE_O),
        HostKey::P => Some(AKEYCODE_P),
        HostKey::Q => Some(AKEYCODE_Q),
        HostKey::R => Some(AKEYCODE_R),
        HostKey::S => Some(AKEYCODE_S),
        HostKey::T => Some(AKEYCODE_T),
        HostKey::U => Some(AKEYCODE_U),
        HostKey::V => Some(AKEYCODE_V),
        HostKey::W => Some(AKEYCODE_W),
        HostKey::X => Some(AKEYCODE_X),
        HostKey::Y => Some(AKEYCODE_Y),
        HostKey::Z => Some(AKEYCODE_Z),
        HostKey::Digit0 => Some(AKEYCODE_0),
        HostKey::Digit1 => Some(AKEYCODE_1),
        HostKey::Digit2 => Some(AKEYCODE_2),
        HostKey::Digit3 => Some(AKEYCODE_3),
        HostKey::Digit4 => Some(AKEYCODE_4),
        HostKey::Digit5 => Some(AKEYCODE_5),
        HostKey::Digit6 => Some(AKEYCODE_6),
        HostKey::Digit7 => Some(AKEYCODE_7),
        HostKey::Digit8 => Some(AKEYCODE_8),
        HostKey::Digit9 => Some(AKEYCODE_9),
        HostKey::Minus => Some(AKEYCODE_MINUS),
        HostKey::Equals => Some(AKEYCODE_EQUALS),
        HostKey::LeftBracket => Some(AKEYCODE_LEFT_BRACKET),
        HostKey::RightBracket => Some(AKEYCODE_RIGHT_BRACKET),
        HostKey::Backslash => Some(AKEYCODE_BACKSLASH),
        HostKey::Semicolon => Some(AKEYCODE_SEMICOLON),
        HostKey::Apostrophe => Some(AKEYCODE_APOSTROPHE),
        HostKey::Grave => Some(AKEYCODE_GRAVE),
        HostKey::Comma => Some(AKEYCODE_COMMA),
        HostKey::Period => Some(AKEYCODE_PERIOD),
        HostKey::Slash => Some(AKEYCODE_SLASH),
        HostKey::Enter => Some(AKEYCODE_ENTER),
        HostKey::Escape => Some(AKEYCODE_ESCAPE),
        HostKey::Backspace => Some(AKEYCODE_DEL),
        HostKey::Tab => Some(AKEYCODE_TAB),
        HostKey::Space => Some(AKEYCODE_SPACE),
        HostKey::Delete => Some(AKEYCODE_FORWARD_DEL),
        HostKey::Insert => Some(AKEYCODE_INSERT),
        HostKey::ArrowUp => Some(AKEYCODE_DPAD_UP),
        HostKey::ArrowDown => Some(AKEYCODE_DPAD_DOWN),
        HostKey::ArrowLeft => Some(AKEYCODE_DPAD_LEFT),
        HostKey::ArrowRight => Some(AKEYCODE_DPAD_RIGHT),
        HostKey::Home => Some(AKEYCODE_MOVE_HOME),
        HostKey::End => Some(AKEYCODE_MOVE_END),
        HostKey::PageUp => Some(AKEYCODE_PAGE_UP),
        HostKey::PageDown => Some(AKEYCODE_PAGE_DOWN),
        HostKey::F1 => Some(AKEYCODE_F1),
        HostKey::F2 => Some(AKEYCODE_F2),
        HostKey::F3 => Some(AKEYCODE_F3),
        HostKey::F4 => Some(AKEYCODE_F4),
        HostKey::F5 => Some(AKEYCODE_F5),
        HostKey::F6 => Some(AKEYCODE_F6),
        HostKey::F7 => Some(AKEYCODE_F7),
        HostKey::F8 => Some(AKEYCODE_F8),
        HostKey::F9 => Some(AKEYCODE_F9),
        HostKey::F10 => Some(AKEYCODE_F10),
        HostKey::F11 => Some(AKEYCODE_F11),
        HostKey::F12 => Some(AKEYCODE_F12),
        HostKey::ShiftLeft => Some(AKEYCODE_SHIFT_LEFT),
        HostKey::ShiftRight => Some(AKEYCODE_SHIFT_RIGHT),
        HostKey::ControlLeft => Some(AKEYCODE_CTRL_LEFT),
        HostKey::ControlRight => Some(AKEYCODE_CTRL_RIGHT),
        HostKey::AltLeft => Some(AKEYCODE_ALT_LEFT),
        HostKey::AltRight => Some(AKEYCODE_ALT_RIGHT),
        HostKey::MetaLeft => Some(AKEYCODE_META_LEFT),
        HostKey::MetaRight => Some(AKEYCODE_META_RIGHT),
        HostKey::VolumeUp => Some(AKEYCODE_VOLUME_UP),
        HostKey::VolumeDown => Some(AKEYCODE_VOLUME_DOWN),
        HostKey::Power => Some(AKEYCODE_POWER),
        HostKey::AndroidBack => Some(AKEYCODE_BACK),
        HostKey::AndroidHome => Some(AKEYCODE_HOME),
        HostKey::AndroidAppSwitch => Some(AKEYCODE_APP_SWITCH),
        HostKey::Unknown => None,
    }
}

/// Converts [`KeyModifiers`] into Android `AMETA_*` bitmask flags.
pub const fn map_modifiers(mods: KeyModifiers) -> u32 {
    let mut meta = AMETA_NONE;
    if mods.shift() {
        meta |= AMETA_SHIFT_ON;
    }
    if mods.ctrl() {
        meta |= AMETA_CTRL_ON;
    }
    if mods.alt() {
        meta |= AMETA_ALT_ON;
    }
    if mods.meta() {
        meta |= AMETA_META_ON;
    }
    if mods.caps_lock() {
        meta |= AMETA_CAPS_LOCK_ON;
    }
    if mods.num_lock() {
        meta |= AMETA_NUM_LOCK_ON;
    }
    if mods.scroll_lock() {
        meta |= AMETA_SCROLL_LOCK_ON;
    }
    meta
}
