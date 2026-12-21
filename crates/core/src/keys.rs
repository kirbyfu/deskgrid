//! What the keyboard hook does with each key event. No allocation, no system calls of its own.

use crate::hotkey::{Action, HotkeyTable, Mods, UNASSIGNED_KEY};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Not ours: let Windows and the programs have it.
    Pass,
    /// Part of a hotkey, but nothing to do.
    Swallow,
    /// Swallow it and do this.
    Act(Action),
}

/// Windows repeats a held key after at most 1 s, then faster. If nothing came for longer, the
/// key-up got lost (it goes to the lock screen if that comes up in between).
const REPEAT_WITHIN_MS: u32 = 1200;

#[derive(Debug, Clone, Copy)]
struct Held {
    vk: u16,
    last_ms: u32,
}

/// Keeps a swallowed key from everyone until it's released: programs see neither its repeats nor
/// its key-up, even if the modifiers are released first.
#[derive(Debug, Default)]
pub struct KeyFilter {
    held: [Option<Held>; 8],
}

impl KeyFilter {
    /// `time_ms` is the event's own time, which may wrap around. `mods` is only asked if the key
    /// is part of any hotkey. With no `table`, hotkeys are suspended.
    pub fn key(
        &mut self,
        table: Option<&HotkeyTable>,
        vk: u16,
        down: bool,
        time_ms: u32,
        mods: impl FnOnce() -> Mods,
    ) -> Verdict {
        let held = self
            .held
            .iter_mut()
            .find(|h| h.is_some_and(|h| h.vk == vk))
            .and_then(|slot| {
                let fresh = slot
                    .is_some_and(|h| !down || time_ms.wrapping_sub(h.last_ms) <= REPEAT_WITHIN_MS);
                if !fresh || !down {
                    *slot = None;
                }
                fresh.then_some(slot)
            });
        if !down {
            return if held.is_some() {
                Verdict::Swallow
            } else {
                Verdict::Pass
            };
        }
        let action = table
            .filter(|t| t.uses(vk))
            .and_then(|t| t.lookup(mods(), vk));
        let repeat = held.is_some();
        match held {
            Some(slot) => {
                *slot = Some(Held {
                    vk,
                    last_ms: time_ms,
                })
            }
            None if action.is_none() => return Verdict::Pass,
            None => {
                self.hold(vk, time_ms);
            }
        }
        match action {
            None | Some(Action::Swallow) => Verdict::Swallow,
            Some(a) if repeat && !a.repeats() => Verdict::Swallow,
            Some(a) => Verdict::Act(a),
        }
    }

    /// Returns false if too many keys are held already.
    fn hold(&mut self, vk: u16, time_ms: u32) -> bool {
        let free = self.held.iter_mut().find(|h| h.is_none());
        let found = free.is_some();
        if let Some(free) = free {
            *free = Some(Held {
                vk,
                last_ms: time_ms,
            });
        }
        found
    }

    /// Instead of [`key`](Self::key) while a hotkey is being recorded. Every press is kept from
    /// Windows, and so is its release, even if that comes after the recording. Keys held since
    /// before are let go. Returns whether to swallow the event.
    pub fn record(&mut self, vk: u16, down: bool, time_ms: u32) -> bool {
        let held = self.held.iter_mut().find(|h| h.is_some_and(|h| h.vk == vk));
        match (held, down) {
            (Some(slot), true) => {
                *slot = Some(Held {
                    vk,
                    last_ms: time_ms,
                });
                true
            }
            (Some(slot), false) => {
                *slot = None;
                true
            }
            (None, true) => self.hold(vk, time_ms),
            (None, false) => false,
        }
    }
}

const LEFT_CTRL: u16 = 0xa2;
const RIGHT_ALT: u16 = 0xa5;

/// Which modifiers are down, as Windows sees it.
#[derive(Debug, Default, Clone, Copy)]
pub struct Down {
    pub left_ctrl: bool,
    pub right_ctrl: bool,
    pub left_alt: bool,
    pub right_alt: bool,
    pub shift: bool,
    pub win: bool,
}

/// Tells AltGr from Ctrl+Alt. On layouts that have it, Windows adds a press of the left Ctrl, but
/// with a scan code that no keyboard sends. AltGr is for typing characters, so it doesn't count as
/// a modifier of hotkeys.
#[derive(Debug, Default)]
pub struct AltGr {
    added_ctrl: bool,
    real_ctrl: bool,
}

impl AltGr {
    const ADDED_CTRL: u32 = 0x21d;

    /// To be told of every key event.
    pub fn key(&mut self, vk: u16, scan_code: u32, down: bool) {
        if vk == LEFT_CTRL {
            if scan_code == Self::ADDED_CTRL {
                self.added_ctrl = down;
            } else {
                self.real_ctrl = down;
            }
        }
    }

    /// Whether the key is AltGr or the Ctrl that comes with it.
    pub fn is_part(&self, vk: u16, scan_code: u32) -> bool {
        (vk == LEFT_CTRL && scan_code == Self::ADDED_CTRL) || (vk == RIGHT_ALT && self.added_ctrl)
    }

    pub fn mods(&self, down: Down) -> Mods {
        // A key-up can get lost, but then Windows doesn't regard the key as down.
        let altgr = self.added_ctrl && down.right_alt;
        let left_ctrl = down.left_ctrl && (!altgr || self.real_ctrl);
        [
            (left_ctrl || down.right_ctrl, Mods::CTRL),
            (down.left_alt || (down.right_alt && !altgr), Mods::ALT),
            (down.shift, Mods::SHIFT),
            (down.win, Mods::WIN),
        ]
        .into_iter()
        .filter(|(down, _)| *down)
        .fold(Mods::NONE, |all, (_, m)| all | m)
    }
}

/// Releasing Alt or Win opens a menu if no other key was pressed meanwhile, and programs don't see
/// those that are swallowed. [`UNASSIGNED_KEY`] has to come in between, which another thread presses.
/// This notices when Alt or Win gets there first.
#[derive(Debug, Default)]
pub struct MenuGuard {
    missing: bool,
}

impl MenuGuard {
    /// A hotkey was swallowed, and the other thread told.
    pub fn swallowed(&mut self) {
        self.missing = true;
    }

    /// To be told of every key event. Returns true if the key has to be pressed right now.
    pub fn key(&mut self, vk: u16, down: bool) -> bool {
        let opens_menu = !down && matches!(vk, 0x12 | 0xa4 | 0xa5 | 0x5b | 0x5c);
        let press = self.missing && opens_menu;
        if press || vk == UNASSIGNED_KEY {
            self.missing = false;
        }
        press
    }
}

/// Notices when Windows has dropped the keyboard hook, which it does without telling if the hook
/// was too slow a few times.
///
/// Every key press is also delivered as raw input, after the hook has seen it. Raw input without
/// hook calls means that the hook is gone.
#[derive(Debug, Default)]
pub struct HookHealth {
    /// Hook calls not yet matched by raw input. Swallowed keys never are, hence the limit.
    ahead: u8,
    missed: u8,
}

impl HookHealth {
    const MAX_AHEAD: u8 = 8;
    const MAX_MISSED: u8 = 4;

    pub fn hook_called(&mut self) {
        self.ahead = (self.ahead + 1).min(Self::MAX_AHEAD);
        self.missed = 0;
    }

    /// Returns true if the hook has to be installed again.
    pub fn raw_input(&mut self) -> bool {
        if self.ahead > 0 {
            self.ahead -= 1;
            return false;
        }
        self.missed += 1;
        if self.missed < Self::MAX_MISSED {
            return false;
        }
        *self = Self::default();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Direction;

    const ONE: u16 = 0x31;
    const RIGHT: u16 = 0x27;

    fn table() -> HotkeyTable {
        HotkeyTable::new(
            [
                ("Alt+1", Action::SendTo(0)),
                ("Ctrl+Alt+Right", Action::Switch(Direction::Right)),
                ("Win+Ctrl+D", Action::Swallow),
            ]
            .map(|(k, a)| (k.parse().unwrap(), a)),
        )
    }

    #[test]
    fn swallows_down_and_up_even_without_the_modifier() {
        let (t, mut f) = (table(), KeyFilter::default());
        let alt = || Mods::ALT;
        assert_eq!(
            f.key(Some(&t), ONE, true, 0, alt),
            Verdict::Act(Action::SendTo(0))
        );
        assert_eq!(f.key(Some(&t), ONE, true, 500, alt), Verdict::Swallow);
        // Alt released while 1 is still held
        let none = || Mods::NONE;
        assert_eq!(f.key(Some(&t), ONE, true, 530, none), Verdict::Swallow);
        assert_eq!(f.key(Some(&t), ONE, false, 560, none), Verdict::Swallow);
        assert_eq!(f.key(Some(&t), ONE, true, 600, none), Verdict::Pass);
        assert_eq!(f.key(Some(&t), ONE, false, 650, none), Verdict::Pass);
    }

    #[test]
    fn arrows_repeat() {
        let (t, mut f) = (table(), KeyFilter::default());
        let go = Verdict::Act(Action::Switch(Direction::Right));
        for ms in [0, 500, 533] {
            assert_eq!(
                f.key(Some(&t), RIGHT, true, ms, || Mods::CTRL | Mods::ALT),
                go
            );
        }
    }

    #[test]
    fn toggles_once_per_press_while_win_stays_down() {
        const TAB: u16 = 0x09;
        let t = HotkeyTable::new([("Win+Tab".parse().unwrap(), Action::Overview)]);
        let mut f = KeyFilter::default();
        let win = || Mods::WIN;
        let toggle = Verdict::Act(Action::Overview);
        assert_eq!(f.key(Some(&t), TAB, true, 0, win), toggle);
        assert_eq!(f.key(Some(&t), TAB, true, 500, win), Verdict::Swallow);
        assert_eq!(f.key(Some(&t), TAB, true, 533, win), Verdict::Swallow);
        assert_eq!(f.key(Some(&t), TAB, false, 560, win), Verdict::Swallow);
        assert_eq!(f.key(Some(&t), TAB, true, 700, win), toggle);
        assert_eq!(f.key(Some(&t), TAB, false, 750, win), Verdict::Swallow);
        // Unassigned, Win+Tab is Windows' again.
        let none = HotkeyTable::new([]);
        assert_eq!(f.key(Some(&none), TAB, true, 900, win), Verdict::Pass);
    }

    #[test]
    fn a_lost_key_up_does_not_swallow_typing() {
        let (t, mut f) = (table(), KeyFilter::default());
        f.key(Some(&t), ONE, true, u32::MAX - 10, || Mods::ALT);
        assert_eq!(
            f.key(Some(&t), ONE, true, 5000, || Mods::NONE),
            Verdict::Pass
        );
        assert_eq!(
            f.key(Some(&t), ONE, false, 5050, || Mods::NONE),
            Verdict::Pass
        );
    }

    #[test]
    fn recording_keeps_presses_and_their_releases() {
        const CTRL: u16 = 0xA2;
        const A: u16 = 0x41;
        let (t, mut f) = (table(), KeyFilter::default());
        assert!(!f.record(A, false, 0), "pressed before recording");
        assert!(f.record(CTRL, true, 0));
        assert!(f.record(CTRL, true, 500));
        assert!(f.record(RIGHT, true, 600));
        // Recorded. What is still held stays swallowed until it's released.
        let none = || Mods::NONE;
        assert_eq!(f.key(Some(&t), RIGHT, true, 900, none), Verdict::Swallow);
        assert_eq!(f.key(Some(&t), RIGHT, false, 950, none), Verdict::Swallow);
        assert_eq!(f.key(Some(&t), CTRL, false, 9000, none), Verdict::Swallow);
        assert_eq!(f.key(Some(&t), CTRL, true, 9100, none), Verdict::Pass);
        assert_eq!(f.key(Some(&t), CTRL, false, 9200, none), Verdict::Pass);
    }

    #[test]
    fn a_hotkey_held_into_the_recording_is_still_swallowed() {
        let (t, mut f) = (table(), KeyFilter::default());
        f.key(Some(&t), ONE, true, 0, || Mods::ALT);
        assert!(f.record(ONE, false, 50));
        assert!(!f.record(ONE, false, 60));
    }

    #[test]
    fn never_swallows_a_press_whose_release_would_get_through() {
        let mut f = KeyFilter::default();
        let keys = 0x41..0x51;
        let pressed: Vec<bool> = keys.clone().map(|vk| f.record(vk, true, 0)).collect();
        let released: Vec<bool> = keys.map(|vk| f.record(vk, false, 9)).collect();
        assert_eq!(pressed, released);
        assert!(pressed[0] && !pressed[15]);
    }

    #[test]
    fn other_keys_and_suspension() {
        let (t, mut f) = (table(), KeyFilter::default());
        assert_eq!(
            f.key(Some(&t), 0x41, true, 0, || panic!("needless")),
            Verdict::Pass
        );
        let win_ctrl = || Mods::WIN | Mods::CTRL;
        assert_eq!(f.key(Some(&t), 0x44, true, 0, win_ctrl), Verdict::Swallow);
        // Suspended in between: the rest of that press is still ours.
        assert_eq!(f.key(None, 0x44, false, 0, win_ctrl), Verdict::Swallow);
        assert_eq!(f.key(None, 0x44, true, 0, win_ctrl), Verdict::Pass);
    }

    #[test]
    fn altgr_is_not_ctrl_alt() {
        let ctrl_alt = Mods::CTRL | Mods::ALT;
        let mut a = AltGr::default();
        let left = Down {
            left_ctrl: true,
            left_alt: true,
            ..Down::default()
        };
        let right = Down {
            left_ctrl: true,
            right_alt: true,
            ..Down::default()
        };
        a.key(LEFT_CTRL, 0x1d, true);
        assert_eq!(a.mods(left), ctrl_alt);
        // Right Alt on a layout without AltGr.
        assert_eq!(a.mods(right), ctrl_alt);
        a.key(LEFT_CTRL, 0x1d, false);

        a.key(LEFT_CTRL, 0x21d, true);
        assert!(a.is_part(LEFT_CTRL, 0x21d) && a.is_part(RIGHT_ALT, 0x138));
        assert!(!a.is_part(LEFT_CTRL, 0x1d));
        assert_eq!(a.mods(right), Mods::NONE);
        // Held besides AltGr, the others count.
        let down = Down {
            right_ctrl: true,
            left_alt: true,
            ..right
        };
        assert_eq!(a.mods(down), ctrl_alt);
        a.key(LEFT_CTRL, 0x1d, true);
        assert_eq!(a.mods(right), Mods::CTRL);
        a.key(LEFT_CTRL, 0x1d, false);

        // AltGr's release got lost.
        assert_eq!(a.mods(left), ctrl_alt);
        a.key(LEFT_CTRL, 0x21d, false);
        assert_eq!(a.mods(right), ctrl_alt);
    }

    #[test]
    fn menus_stay_closed() {
        const ALT: u16 = 0xa4;
        let mut g = MenuGuard::default();
        assert!(!g.key(ALT, true) && !g.key(ALT, false));
        g.swallowed();
        assert!(!g.key(UNASSIGNED_KEY, true), "in time");
        assert!(!g.key(ALT, false));
        g.swallowed();
        assert!(!g.key(ONE, false) && !g.key(ALT, true));
        assert!(g.key(ALT, false), "too late");
        assert!(!g.key(ALT, false), "only once");
    }

    #[test]
    fn a_dropped_hook_is_noticed() {
        let mut h = HookHealth::default();
        for _ in 0..100 {
            // Two keys in quick succession reach the hook before the first raw input.
            h.hook_called();
            h.hook_called();
            assert!(!h.raw_input());
            assert!(!h.raw_input());
        }
        for _ in 0..100 {
            h.hook_called(); // swallowed, no raw input
        }
        let keys = (1..).find(|_| h.raw_input()).unwrap();
        assert_eq!(keys, 12);
        assert!(!h.raw_input(), "starts over");
    }
}
