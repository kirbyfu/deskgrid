//! Turns key presses into a hotkey.

use deskgrid_core::hotkey::{Hotkey, HotkeyError, Mods, vk};

const ESCAPE: u16 = 0x1b;

/// What a key event led to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Heard {
    Nothing,
    /// Other modifiers are held now.
    Mods(Mods),
    Cancelled,
    /// Can't be a hotkey. Recording goes on.
    Rejected(HotkeyError),
    Hotkey(Hotkey),
}

/// Keeps track of the modifiers itself: the system doesn't know them when the keyboard hook keeps
/// the keys for us.
#[derive(Debug, Default)]
pub struct Recorder {
    /// Key codes, as the left and right key count as one modifier.
    held: Vec<u16>,
}

fn modifier(vk: u16) -> Option<Mods> {
    match vk {
        0x11 | 0xa2 | 0xa3 => Some(Mods::CTRL),
        0x12 | 0xa4 | 0xa5 => Some(Mods::ALT),
        0x10 | 0xa0 | 0xa1 => Some(Mods::SHIFT),
        0x5b | 0x5c => Some(Mods::WIN),
        _ => None,
    }
}

impl Recorder {
    pub fn mods(&self) -> Mods {
        self.held
            .iter()
            .filter_map(|vk| modifier(*vk))
            .fold(Mods::NONE, |all, m| all | m)
    }

    pub fn key(&mut self, vk: u16, down: bool) -> Heard {
        if modifier(vk).is_some() {
            let before = self.mods();
            self.held.retain(|held| *held != vk);
            if down {
                self.held.push(vk);
            }
            let mods = self.mods();
            return if mods == before {
                Heard::Nothing
            } else {
                Heard::Mods(mods)
            };
        }
        if !down {
            return Heard::Nothing;
        }
        if vk == ESCAPE {
            return Heard::Cancelled;
        }
        match Hotkey::new(self.mods(), vk) {
            Ok(hotkey) => Heard::Hotkey(hotkey),
            Err(e) => Heard::Rejected(e),
        }
    }
}

/// The Windows key code of a key as winit names it, by its place on a US keyboard.
pub fn vk_of(key: slint::winit_030::winit::keyboard::KeyCode) -> Option<u16> {
    use slint::winit_030::winit::keyboard::KeyCode as K;
    const LETTERS: [K; 26] = [
        K::KeyA,
        K::KeyB,
        K::KeyC,
        K::KeyD,
        K::KeyE,
        K::KeyF,
        K::KeyG,
        K::KeyH,
        K::KeyI,
        K::KeyJ,
        K::KeyK,
        K::KeyL,
        K::KeyM,
        K::KeyN,
        K::KeyO,
        K::KeyP,
        K::KeyQ,
        K::KeyR,
        K::KeyS,
        K::KeyT,
        K::KeyU,
        K::KeyV,
        K::KeyW,
        K::KeyX,
        K::KeyY,
        K::KeyZ,
    ];
    const DIGITS: [K; 10] = [
        K::Digit0,
        K::Digit1,
        K::Digit2,
        K::Digit3,
        K::Digit4,
        K::Digit5,
        K::Digit6,
        K::Digit7,
        K::Digit8,
        K::Digit9,
    ];
    const NUMPAD: [K; 10] = [
        K::Numpad0,
        K::Numpad1,
        K::Numpad2,
        K::Numpad3,
        K::Numpad4,
        K::Numpad5,
        K::Numpad6,
        K::Numpad7,
        K::Numpad8,
        K::Numpad9,
    ];
    const FUNCTION: [K; 24] = [
        K::F1,
        K::F2,
        K::F3,
        K::F4,
        K::F5,
        K::F6,
        K::F7,
        K::F8,
        K::F9,
        K::F10,
        K::F11,
        K::F12,
        K::F13,
        K::F14,
        K::F15,
        K::F16,
        K::F17,
        K::F18,
        K::F19,
        K::F20,
        K::F21,
        K::F22,
        K::F23,
        K::F24,
    ];
    for (keys, first) in [
        (&LETTERS[..], u16::from(b'A')),
        (&DIGITS[..], u16::from(b'0')),
        (&NUMPAD[..], vk::NUMPAD0),
        (&FUNCTION[..], vk::F1),
    ] {
        if let Some(i) = keys.iter().position(|k| *k == key) {
            return Some(first + i as u16);
        }
    }
    Some(match key {
        K::ControlLeft => 0xa2,
        K::ControlRight => 0xa3,
        K::AltLeft => 0xa4,
        K::AltRight => 0xa5,
        K::ShiftLeft => 0xa0,
        K::ShiftRight => 0xa1,
        K::SuperLeft => 0x5b,
        K::SuperRight => 0x5c,
        K::ArrowLeft => vk::LEFT,
        K::ArrowRight => vk::RIGHT,
        K::ArrowUp => vk::UP,
        K::ArrowDown => vk::DOWN,
        K::Home => 0x24,
        K::End => 0x23,
        K::PageUp => 0x21,
        K::PageDown => 0x22,
        K::Insert => 0x2d,
        K::Delete => 0x2e,
        K::Space => 0x20,
        K::Tab => 0x09,
        K::Enter | K::NumpadEnter => 0x0d,
        K::Escape => ESCAPE,
        K::Backspace => 0x08,
        K::Pause => 0x13,
        K::PrintScreen => 0x2c,
        K::ContextMenu => 0x5d,
        K::NumpadMultiply => 0x6a,
        K::NumpadAdd => 0x6b,
        K::NumpadSubtract => 0x6d,
        K::NumpadDecimal => 0x6e,
        K::NumpadDivide => 0x6f,
        K::Semicolon => 0xba,
        K::Equal => 0xbb,
        K::Comma => 0xbc,
        K::Minus => 0xbd,
        K::Period => 0xbe,
        K::Slash => 0xbf,
        K::Backquote => 0xc0,
        K::BracketLeft => 0xdb,
        K::Backslash => 0xdc,
        K::BracketRight => 0xdd,
        K::Quote => 0xde,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(keys: &[(u16, bool)]) -> Heard {
        let mut recorder = Recorder::default();
        keys.iter()
            .fold(Heard::Nothing, |_, (vk, down)| recorder.key(*vk, *down))
    }

    #[test]
    fn modifiers_alone_never_count() {
        let held = record(&[(0xa2, true), (0x5b, true)]);
        assert_eq!(held, Heard::Mods(Mods::CTRL | Mods::WIN));
        let released = record(&[(0xa2, true), (0xa2, false)]);
        assert_eq!(released, Heard::Mods(Mods::NONE));
    }

    #[test]
    fn left_and_right_modifiers_are_one() {
        let hotkey = record(&[(0xa2, true), (0xa3, true), (0xa2, false), (vk::LEFT, true)]);
        assert_eq!(hotkey, Heard::Hotkey("Ctrl+Left".parse().unwrap()));
    }

    #[test]
    fn released_modifiers_and_repeats_do_not_count() {
        let keys = [
            (0xa4, true),
            (0xa0, true),
            (0xa0, true),
            (0xa0, false),
            (0x31, true),
        ];
        assert_eq!(record(&keys), Heard::Hotkey("Alt+1".parse().unwrap()));
    }

    #[test]
    fn escape_cancels_whatever_is_held() {
        assert_eq!(record(&[(ESCAPE, true)]), Heard::Cancelled);
        assert_eq!(record(&[(0xa2, true), (ESCAPE, true)]), Heard::Cancelled);
    }

    #[test]
    fn keys_needed_for_typing_are_rejected() {
        let rejected = Heard::Rejected(HotkeyError::NeedsModifier);
        assert_eq!(record(&[(0x41, true)]), rejected);
        assert_eq!(record(&[(0xa0, true), (0x41, true)]), rejected);
        assert_eq!(
            record(&[(vk::F1, true)]),
            Heard::Hotkey("F1".parse().unwrap())
        );
    }
}
