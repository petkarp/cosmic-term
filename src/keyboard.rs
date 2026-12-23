//! Translate iced keyboard events for Ghostty's Kitty encoder.
use cosmic::iced::keyboard::{
    Event, Key, Modifiers,
    key::{Code, Named, Physical},
};

#[derive(Clone, Copy)]
pub struct Stroke<'a> {
    pub physical: Physical,
    pub key: &'a Key,
    pub modifiers: Modifiers,
    pub release: bool,
    repeat: bool,
    modified: &'a Key,
    text: &'a str,
}

impl<'a> Stroke<'a> {
    pub fn from_event(event: &'a Event) -> Option<Self> {
        match event {
            Event::KeyPressed {
                key,
                modified_key,
                physical_key,
                modifiers,
                text,
                repeat,
                ..
            } => Some(Self {
                physical: *physical_key,
                key,
                modifiers: *modifiers,
                release: false,
                repeat: *repeat,
                modified: modified_key,
                text: text.as_deref().unwrap_or(""),
            }),
            Event::KeyReleased {
                key,
                modified_key,
                physical_key,
                modifiers,
                ..
            } => Some(Self {
                physical: *physical_key,
                key,
                modifiers: *modifiers,
                release: true,
                repeat: false,
                modified: modified_key,
                text: "",
            }),
            Event::ModifiersChanged(_) => None,
        }
    }

    pub fn input(self) -> KeyInput<'a> {
        let mut mods = u16::from(self.modifiers.shift())
            | (u16::from(self.modifiers.control()) << 1)
            | (u16::from(self.modifiers.alt()) << 2)
            | (u16::from(self.modifiers.logo()) << 3)
            | (u16::from(self.modifiers.contains(Modifiers::CAPS_LOCK)) << 4);
        // Some window systems update the modifier state after delivering the key.
        let own = match self.key {
            Key::Named(Named::Shift) => 1,
            Key::Named(Named::Control) => 2,
            Key::Named(Named::Alt) => 4,
            Key::Named(Named::Super) => 8,
            _ => 0,
        };
        if self.release {
            mods &= !own;
        } else {
            mods |= own;
        }
        let unshifted = match self.key {
            Key::Character(s) => s.chars().next().unwrap_or_default() as u32,
            _ => 0,
        };
        // iced's text includes Ctrl transformations (e.g. Ctrl+I yields a tab).
        // Ghostty needs the printable layout text, never the control byte.
        let text = match self.modified {
            Key::Character(s)
                if self.release
                    || self.text.is_empty()
                    || self.text.chars().any(char::is_control) =>
            {
                s.as_str()
            }
            _ if self.text.chars().any(char::is_control) => "",
            _ => self.text,
        };
        let consumed = if text.is_empty() {
            0
        } else if matches!(self.modified, Key::Character(_))
            && self.modified != self.key
            && !self.text.chars().any(char::is_control)
            && !matches!((self.key, self.modified), (Key::Character(base), Key::Character(actual))
                if base.eq_ignore_ascii_case(actual))
            && self.modifiers.alt()
            && self.modifiers.control()
        {
            // AltGr layouts can present the level switch as Ctrl+Alt.
            mods & 7
        } else {
            mods & 1
        };
        KeyInput {
            text: text.as_ptr(),
            len: text.len(),
            key: physical_code(self.physical, self.key),
            action: if self.release {
                0
            } else if self.repeat {
                2
            } else {
                1
            },
            unshifted,
            mods,
            consumed,
            _borrow: std::marker::PhantomData,
        }
    }
}

// Matches KeyInput in ghostty.c. The lifetime keeps iced's text alive.
#[repr(C)]
pub struct KeyInput<'a> {
    text: *const u8,
    len: usize,
    key: u32,
    action: u32,
    unshifted: u32,
    mods: u16,
    consumed: u16,
    _borrow: std::marker::PhantomData<&'a str>,
}

// GhosttyKey values in the pinned ghostty/vt/key/event.h. The two
// libraries use different discriminants even for identically named keys.
fn physical_code(physical: Physical, logical: &Key) -> u32 {
    let Physical::Code(code) = physical else {
        return match logical {
            Key::Named(Named::Enter) => 58,
            Key::Named(Named::Tab) => 64,
            Key::Named(Named::Escape) => 120,
            Key::Named(Named::Backspace) => 53,
            _ => 0,
        };
    };
    match code {
        Code::Backquote => 1,
        Code::Backslash => 2,
        Code::BracketLeft => 3,
        Code::BracketRight => 4,
        Code::Comma => 5,
        Code::Digit0 => 6,
        Code::Digit1 => 7,
        Code::Digit2 => 8,
        Code::Digit3 => 9,
        Code::Digit4 => 10,
        Code::Digit5 => 11,
        Code::Digit6 => 12,
        Code::Digit7 => 13,
        Code::Digit8 => 14,
        Code::Digit9 => 15,
        Code::Equal => 16,
        Code::IntlBackslash => 17,
        Code::IntlRo => 18,
        Code::IntlYen => 19,
        Code::KeyA => 20,
        Code::KeyB => 21,
        Code::KeyC => 22,
        Code::KeyD => 23,
        Code::KeyE => 24,
        Code::KeyF => 25,
        Code::KeyG => 26,
        Code::KeyH => 27,
        Code::KeyI => 28,
        Code::KeyJ => 29,
        Code::KeyK => 30,
        Code::KeyL => 31,
        Code::KeyM => 32,
        Code::KeyN => 33,
        Code::KeyO => 34,
        Code::KeyP => 35,
        Code::KeyQ => 36,
        Code::KeyR => 37,
        Code::KeyS => 38,
        Code::KeyT => 39,
        Code::KeyU => 40,
        Code::KeyV => 41,
        Code::KeyW => 42,
        Code::KeyX => 43,
        Code::KeyY => 44,
        Code::KeyZ => 45,
        Code::Minus => 46,
        Code::Period => 47,
        Code::Quote => 48,
        Code::Semicolon => 49,
        Code::Slash => 50,
        Code::AltLeft => 51,
        Code::AltRight => 52,
        Code::Backspace => 53,
        Code::CapsLock => 54,
        Code::ContextMenu => 55,
        Code::ControlLeft => 56,
        Code::ControlRight => 57,
        Code::Enter => 58,
        Code::SuperLeft => 59,
        Code::SuperRight => 60,
        Code::ShiftLeft => 61,
        Code::ShiftRight => 62,
        Code::Space => 63,
        Code::Tab => 64,
        Code::Convert => 65,
        Code::KanaMode => 66,
        Code::NonConvert => 67,
        Code::Delete => 68,
        Code::End => 69,
        Code::Help => 70,
        Code::Home => 71,
        Code::Insert => 72,
        Code::PageDown => 73,
        Code::PageUp => 74,
        Code::ArrowDown => 75,
        Code::ArrowLeft => 76,
        Code::ArrowRight => 77,
        Code::ArrowUp => 78,
        Code::NumLock => 79,
        Code::Numpad0 => 80,
        Code::Numpad1 => 81,
        Code::Numpad2 => 82,
        Code::Numpad3 => 83,
        Code::Numpad4 => 84,
        Code::Numpad5 => 85,
        Code::Numpad6 => 86,
        Code::Numpad7 => 87,
        Code::Numpad8 => 88,
        Code::Numpad9 => 89,
        Code::NumpadAdd => 90,
        Code::NumpadBackspace => 91,
        Code::NumpadClear => 92,
        Code::NumpadClearEntry => 93,
        Code::NumpadComma => 94,
        Code::NumpadDecimal => 95,
        Code::NumpadDivide => 96,
        Code::NumpadEnter => 97,
        Code::NumpadEqual => 98,
        Code::NumpadMemoryAdd => 99,
        Code::NumpadMemoryClear => 100,
        Code::NumpadMemoryRecall => 101,
        Code::NumpadMemoryStore => 102,
        Code::NumpadMemorySubtract => 103,
        Code::NumpadMultiply => 104,
        Code::NumpadParenLeft => 105,
        Code::NumpadParenRight => 106,
        Code::NumpadSubtract => 107,
        Code::Escape => 120,
        Code::F1 => 121,
        Code::F2 => 122,
        Code::F3 => 123,
        Code::F4 => 124,
        Code::F5 => 125,
        Code::F6 => 126,
        Code::F7 => 127,
        Code::F8 => 128,
        Code::F9 => 129,
        Code::F10 => 130,
        Code::F11 => 131,
        Code::F12 => 132,
        Code::F13 => 133,
        Code::F14 => 134,
        Code::F15 => 135,
        Code::F16 => 136,
        Code::F17 => 137,
        Code::F18 => 138,
        Code::F19 => 139,
        Code::F20 => 140,
        Code::F21 => 141,
        Code::F22 => 142,
        Code::F23 => 143,
        Code::F24 => 144,
        Code::F25 => 145,
        Code::Fn => 146,
        Code::FnLock => 147,
        Code::PrintScreen => 148,
        Code::ScrollLock => 149,
        Code::Pause => 150,
        Code::BrowserBack => 151,
        Code::BrowserFavorites => 152,
        Code::BrowserForward => 153,
        Code::BrowserHome => 154,
        Code::BrowserRefresh => 155,
        Code::BrowserSearch => 156,
        Code::BrowserStop => 157,
        Code::Eject => 158,
        Code::LaunchApp1 => 159,
        Code::LaunchApp2 => 160,
        Code::LaunchMail => 161,
        Code::MediaPlayPause => 162,
        Code::MediaSelect => 163,
        Code::MediaStop => 164,
        Code::MediaTrackNext => 165,
        Code::MediaTrackPrevious => 166,
        Code::Power => 167,
        Code::Sleep => 168,
        Code::AudioVolumeDown => 169,
        Code::AudioVolumeMute => 170,
        Code::AudioVolumeUp => 171,
        Code::WakeUp => 172,
        Code::Copy => 173,
        Code::Cut => 174,
        Code::Paste => 175,
        _ => 0,
    }
}
