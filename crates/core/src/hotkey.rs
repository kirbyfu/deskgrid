//! Hotkeys, what they do, and the lookup used by the keyboard hook.

use std::fmt;
use std::ops::BitOr;
use std::str::FromStr;

use crate::{Direction, Grid};

/// Modifier keys, left and right alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
pub struct Mods(u8);

impl Mods {
    pub const NONE: Mods = Mods(0);
    pub const CTRL: Mods = Mods(1);
    pub const ALT: Mods = Mods(2);
    pub const SHIFT: Mods = Mods(4);
    pub const WIN: Mods = Mods(8);

    pub fn contains(self, other: Mods) -> bool {
        self.0 & other.0 == other.0
    }
}

impl BitOr for Mods {
    type Output = Mods;
    fn bitor(self, other: Mods) -> Mods {
        Mods(self.0 | other.0)
    }
}

/// Windows virtual-key codes used by name in code. Digits and letters are their ASCII codes.
pub mod vk {
    pub const LEFT: u16 = 0x25;
    pub const UP: u16 = 0x26;
    pub const RIGHT: u16 = 0x27;
    pub const DOWN: u16 = 0x28;
    pub const F1: u16 = 0x70;
    pub const F4: u16 = 0x73;
    pub const F24: u16 = 0x87;
    pub const TAB: u16 = 0x09;
    pub const NUMPAD0: u16 = 0x60;
}

/// The first name of a code is the one written out, later ones are only read. Punctuation is named
/// after the US layout.
const KEY_NAMES: &[(u16, &str)] = &[
    (vk::LEFT, "Left"),
    (vk::RIGHT, "Right"),
    (vk::UP, "Up"),
    (vk::DOWN, "Down"),
    (0x24, "Home"),
    (0x23, "End"),
    (0x21, "PageUp"),
    (0x21, "PgUp"),
    (0x22, "PageDown"),
    (0x22, "PgDn"),
    (0x2d, "Insert"),
    (0x2d, "Ins"),
    (0x2e, "Delete"),
    (0x2e, "Del"),
    (0x20, "Space"),
    (vk::TAB, "Tab"),
    (0x0d, "Enter"),
    (0x0d, "Return"),
    (0x1b, "Esc"),
    (0x1b, "Escape"),
    (0x08, "Backspace"),
    (0x13, "Pause"),
    (0x2c, "PrintScreen"),
    (0x5d, "Menu"),
    (0x6a, "NumpadMultiply"),
    (0x6b, "NumpadAdd"),
    (0x6d, "NumpadSubtract"),
    (0x6e, "NumpadDecimal"),
    (0x6f, "NumpadDivide"),
    (0xba, ";"),
    (0xbb, "="),
    (0xbb, "Plus"),
    (0xbc, ","),
    (0xbd, "-"),
    (0xbe, "."),
    (0xbf, "/"),
    (0xc0, "`"),
    (0xdb, "["),
    (0xdc, "\\"),
    (0xdd, "]"),
    (0xde, "'"),
];

/// A key with modifiers. Written as `Ctrl+Alt+Right`; keys without a name as `Ctrl+0xE2`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Hotkey {
    mods: Mods,
    vk: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyError {
    UnknownKey(String),
    NoKey,
    TwoKeys,
    /// The key alone, or with just Shift, is needed for typing.
    NeedsModifier,
    /// Ctrl+Alt+Delete and Win+L, which Windows acts on whatever a hook says.
    Reserved,
}

impl fmt::Display for HotkeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownKey(k) => write!(f, "unknown key \"{k}\""),
            Self::NoKey => write!(f, "a hotkey needs a key besides Ctrl, Alt, Shift and Win"),
            Self::TwoKeys => write!(f, "a hotkey can have only one key besides its modifiers"),
            Self::NeedsModifier => {
                write!(f, "a hotkey needs Ctrl, Alt or Win (except for F1 to F24)")
            }
            Self::Reserved => write!(f, "Windows keeps this hotkey for itself"),
        }
    }
}

impl std::error::Error for HotkeyError {}

/// No program or keyboard uses this virtual key. deskgrid presses it to keep menus from opening.
pub const UNASSIGNED_KEY: u16 = 0xe8;

impl Hotkey {
    pub fn new(mods: Mods, vk: u16) -> Result<Self, HotkeyError> {
        // 0x01-0x06 are mouse buttons; the others listed are the modifiers themselves.
        if matches!(vk, 0x10..=0x12 | 0x5b | 0x5c | 0xa0..=0xa5) {
            return Err(HotkeyError::NoKey);
        }
        if !(0x07..=0xfe).contains(&vk) || vk == UNASSIGNED_KEY {
            return Err(HotkeyError::UnknownKey(format!("0x{vk:02X}")));
        }
        if matches!(mods, Mods::NONE | Mods::SHIFT) && !(vk::F1..=vk::F24).contains(&vk) {
            return Err(HotkeyError::NeedsModifier);
        }
        if (mods == Mods::CTRL | Mods::ALT && vk == 0x2e)
            || (mods == Mods::WIN && vk == u16::from(b'L'))
        {
            return Err(HotkeyError::Reserved);
        }
        Ok(Self { mods, vk })
    }

    pub fn mods(&self) -> Mods {
        self.mods
    }

    pub fn vk(&self) -> u16 {
        self.vk
    }
}

fn parse_vk(name: &str) -> Option<u16> {
    if let [c] = name.as_bytes()
        && c.is_ascii_alphanumeric()
    {
        return Some(u16::from(c.to_ascii_uppercase()));
    }
    if let Some((vk, _)) = KEY_NAMES.iter().find(|(_, n)| n.eq_ignore_ascii_case(name)) {
        return Some(*vk);
    }
    let lower = name.to_ascii_lowercase();
    if let Some(hex) = lower.strip_prefix("0x") {
        return u16::from_str_radix(hex, 16).ok();
    }
    if let Some(n) = lower.strip_prefix("numpad") {
        let n: u16 = n.parse().ok()?;
        return (n <= 9).then_some(vk::NUMPAD0 + n);
    }
    let n: u16 = lower.strip_prefix('f')?.parse().ok()?;
    (1..=24).contains(&n).then(|| vk::F1 + n - 1)
}

impl FromStr for Hotkey {
    type Err = HotkeyError;

    fn from_str(s: &str) -> Result<Self, HotkeyError> {
        let mut mods = Mods::NONE;
        let mut key = None;
        for part in s.split('+').map(str::trim) {
            let modifier = match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => Mods::CTRL,
                "alt" => Mods::ALT,
                "shift" => Mods::SHIFT,
                "win" | "windows" => Mods::WIN,
                "" => return Err(HotkeyError::NoKey),
                _ => {
                    let vk =
                        parse_vk(part).ok_or_else(|| HotkeyError::UnknownKey(part.to_owned()))?;
                    if key.replace(vk).is_some() {
                        return Err(HotkeyError::TwoKeys);
                    }
                    continue;
                }
            };
            mods = mods | modifier;
        }
        Self::new(mods, key.ok_or(HotkeyError::NoKey)?)
    }
}

impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (m, name) in [
            (Mods::WIN, "Win+"),
            (Mods::CTRL, "Ctrl+"),
            (Mods::ALT, "Alt+"),
            (Mods::SHIFT, "Shift+"),
        ] {
            if self.mods.contains(m) {
                f.write_str(name)?;
            }
        }
        if let Some((_, name)) = KEY_NAMES.iter().find(|(vk, _)| *vk == self.vk) {
            return f.write_str(name);
        }
        match self.vk {
            0x30..=0x39 | 0x41..=0x5a => write!(f, "{}", self.vk as u8 as char),
            vk::F1..=vk::F24 => write!(f, "F{}", self.vk - vk::F1 + 1),
            0x60..=0x69 => write!(f, "Numpad{}", self.vk - vk::NUMPAD0),
            vk => write!(f, "0x{vk:02X}"),
        }
    }
}

/// What a hotkey does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    SendTo(u32),
    CopyTo(u32),
    Pin,
    JumpTo(u32),
    Switch(Direction),
    /// Switch, taking the focused window along.
    TakeAlong(Direction),
    /// Show the overview of all desktops, or hide it if it's showing.
    Overview,
    /// Keep the keys from Windows and do nothing.
    Swallow,
}

impl Action {
    /// Whether holding the key down repeats it. Not for window actions: each would hit the next
    /// window, as the last one is gone.
    pub fn repeats(self) -> bool {
        matches!(self, Self::Switch(_) | Self::TakeAlong(_))
    }
}

/// One assignable hotkey: a line in the config and a row in the settings window. Several slots can
/// have the same [`Action`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Slot {
    SendTo(u32),
    CopyTo(u32),
    Pin,
    Switch(Direction),
    JumpTo(u32),
    TakeAlong(Direction),
    /// Shows and hides the overview. Takes Win+Tab from Windows' Task View by default; unassigning
    /// it gives it back.
    Overview,
    /// Replacement for Windows' own Win+Ctrl+Left and Right.
    WinSwitchLeft,
    WinSwitchRight,
    /// Win+Ctrl+D, disabled so that it can't upset the grid. Unassigning it gives it back to Windows.
    BlockNewDesktop,
    /// Win+Ctrl+F4, likewise.
    BlockCloseDesktop,
}

fn direction_key(d: Direction) -> &'static str {
    match d {
        Direction::Left => "left",
        Direction::Right => "right",
        Direction::Up => "up",
        Direction::Down => "down",
    }
}

impl Slot {
    /// Every slot that does something in a grid of this many desktops, in display order.
    pub fn all(desktops: u32) -> impl Iterator<Item = Slot> {
        (0..desktops)
            .map(Slot::SendTo)
            .chain((0..desktops).map(Slot::CopyTo))
            .chain([Slot::Pin])
            .chain(Direction::ALL.map(Slot::Switch))
            .chain((0..desktops).map(Slot::JumpTo))
            .chain(Direction::ALL.map(Slot::TakeAlong))
            .chain([
                Slot::Overview,
                Slot::WinSwitchLeft,
                Slot::WinSwitchRight,
                Slot::BlockNewDesktop,
                Slot::BlockCloseDesktop,
            ])
    }

    pub fn action(self) -> Action {
        match self {
            Slot::SendTo(d) => Action::SendTo(d),
            Slot::CopyTo(d) => Action::CopyTo(d),
            Slot::Pin => Action::Pin,
            Slot::Switch(d) => Action::Switch(d),
            Slot::JumpTo(d) => Action::JumpTo(d),
            Slot::TakeAlong(d) => Action::TakeAlong(d),
            Slot::Overview => Action::Overview,
            Slot::WinSwitchLeft => Action::Switch(Direction::Left),
            Slot::WinSwitchRight => Action::Switch(Direction::Right),
            Slot::BlockNewDesktop | Slot::BlockCloseDesktop => Action::Swallow,
        }
    }

    /// The default hotkey. Per-desktop slots have one for the digit keys, so desktops 1 to 9;
    /// higher ones start out unassigned but can be assigned.
    pub fn default_hotkey(self) -> Option<Hotkey> {
        let arrow = |d| match d {
            Direction::Left => vk::LEFT,
            Direction::Right => vk::RIGHT,
            Direction::Up => vk::UP,
            Direction::Down => vk::DOWN,
        };
        let digit = |d: u32| (d < 9).then(|| u16::from(b'1') + d as u16);
        let (mods, vk) = match self {
            Slot::SendTo(d) => (Mods::ALT, digit(d)?),
            Slot::CopyTo(d) => (Mods::ALT | Mods::SHIFT, digit(d)?),
            Slot::Pin => (Mods::ALT | Mods::SHIFT, u16::from(b'0')),
            Slot::Switch(d) => (Mods::CTRL | Mods::ALT, arrow(d)),
            Slot::JumpTo(d) => (Mods::CTRL | Mods::ALT, digit(d)?),
            Slot::TakeAlong(d) => (Mods::CTRL | Mods::ALT | Mods::SHIFT, arrow(d)),
            Slot::Overview => (Mods::WIN, vk::TAB),
            Slot::WinSwitchLeft => (Mods::WIN | Mods::CTRL, vk::LEFT),
            Slot::WinSwitchRight => (Mods::WIN | Mods::CTRL, vk::RIGHT),
            Slot::BlockNewDesktop => (Mods::WIN | Mods::CTRL, u16::from(b'D')),
            Slot::BlockCloseDesktop => (Mods::WIN | Mods::CTRL, vk::F4),
        };
        Some(Hotkey { mods, vk })
    }

    /// The key in the config file, e.g. `send_to_1`.
    pub fn config_key(self) -> String {
        match self {
            Slot::SendTo(d) => format!("send_to_{}", d + 1),
            Slot::CopyTo(d) => format!("copy_to_{}", d + 1),
            Slot::Pin => "pin".into(),
            Slot::Switch(d) => format!("switch_{}", direction_key(d)),
            Slot::JumpTo(d) => format!("jump_to_{}", d + 1),
            Slot::TakeAlong(d) => format!("take_along_{}", direction_key(d)),
            Slot::Overview => "overview".into(),
            Slot::WinSwitchLeft => "win_switch_left".into(),
            Slot::WinSwitchRight => "win_switch_right".into(),
            Slot::BlockNewDesktop => "block_new_desktop".into(),
            Slot::BlockCloseDesktop => "block_close_desktop".into(),
        }
    }

    pub fn from_config_key(key: &str) -> Option<Slot> {
        Slot::all(Grid::MAX_DESKTOPS).find(|s| s.config_key() == key)
    }
}

/// Hotkey to action in constant time without allocating, for the keyboard hook.
#[derive(Clone)]
pub struct HotkeyTable {
    /// Index + 1 into `actions` for each (key, modifiers), 0 for none.
    index: Box<[u8; 256 * 16]>,
    actions: Vec<Action>,
}

// Every slot must fit in the u8 index.
const _: () = assert!(Grid::MAX_DESKTOPS * 3 + 14 < 256);

impl HotkeyTable {
    /// If two slots share a hotkey, the first one gets it.
    pub fn new(bindings: impl IntoIterator<Item = (Hotkey, Action)>) -> Self {
        let mut table = Self {
            index: Box::new([0; 256 * 16]),
            actions: Vec::new(),
        };
        for (hotkey, action) in bindings {
            let Some(at) = Self::position(hotkey.mods, hotkey.vk) else {
                continue;
            };
            if table.index[at] == 0 && table.actions.len() < 255 {
                table.actions.push(action);
                table.index[at] = table.actions.len() as u8;
            }
        }
        table
    }

    /// The modifiers must match exactly.
    pub fn lookup(&self, mods: Mods, vk: u16) -> Option<Action> {
        let entry = self.index[Self::position(mods, vk)?];
        self.actions
            .get(usize::from(entry).checked_sub(1)?)
            .copied()
    }

    /// Whether any hotkey has this key, whatever the modifiers.
    pub fn uses(&self, vk: u16) -> bool {
        let first = usize::from(vk) << 4;
        self.index
            .get(first..first + 16)
            .is_some_and(|keys| keys.iter().any(|&i| i != 0))
    }

    fn position(mods: Mods, vk: u16) -> Option<usize> {
        (vk < 256).then_some(usize::from(vk) << 4 | usize::from(mods.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_it_writes() {
        // Covers the recorder: whatever key gets pressed must survive a save.
        for vk in 0..=0x1ff {
            if let Ok(h) = Hotkey::new(Mods::CTRL | Mods::WIN, vk) {
                assert_eq!(h.to_string().parse(), Ok(h), "{h}");
            }
        }
        for slot in Slot::all(Grid::MAX_DESKTOPS) {
            assert_eq!(Slot::from_config_key(&slot.config_key()), Some(slot));
        }
    }

    #[test]
    fn lenient_input() {
        let h: Hotkey = " shift + CTRL+alt+pgdn ".parse().unwrap();
        assert_eq!(h.to_string(), "Ctrl+Alt+Shift+PageDown");
        assert_eq!("F13".parse::<Hotkey>().unwrap().to_string(), "F13");
    }

    #[test]
    fn rejects_unusable_hotkeys() {
        let err = |s: &str| s.parse::<Hotkey>().unwrap_err();
        assert_eq!(err("Ctrl+Rihgt"), HotkeyError::UnknownKey("Rihgt".into()));
        assert_eq!(err("Ctrl+F25"), HotkeyError::UnknownKey("F25".into()));
        assert_eq!(err("Ctrl+Alt"), HotkeyError::NoKey);
        assert_eq!(err("Ctrl+"), HotkeyError::NoKey);
        assert_eq!(err("Ctrl+0x10"), HotkeyError::NoKey);
        assert_eq!(err("Ctrl+A+B"), HotkeyError::TwoKeys);
        assert_eq!(err("A"), HotkeyError::NeedsModifier);
        assert_eq!(err("Shift+1"), HotkeyError::NeedsModifier);
        assert_eq!(err("Ctrl+Alt+Delete"), HotkeyError::Reserved);
        assert_eq!(err("Win+L"), HotkeyError::Reserved);
        assert_eq!(err("Alt+0xE8"), HotkeyError::UnknownKey("0xE8".into()));
    }

    #[test]
    fn overview_is_win_tab_and_toggles_without_repeating() {
        let win_tab: Hotkey = "Win+Tab".parse().unwrap();
        assert_eq!(win_tab, Hotkey::new(Mods::WIN, vk::TAB).unwrap());
        assert_eq!(win_tab.to_string(), "Win+Tab");
        assert_eq!(Slot::Overview.default_hotkey(), Some(win_tab));
        assert_eq!(Slot::Overview.action(), Action::Overview);
        assert_eq!(Slot::from_config_key("overview"), Some(Slot::Overview));
        assert!(Slot::all(1).any(|s| s == Slot::Overview));
        // Each press toggles; a held Tab mustn't flicker it.
        assert!(!Action::Overview.repeats());
        let t =
            HotkeyTable::new(Slot::all(6).filter_map(|s| Some((s.default_hotkey()?, s.action()))));
        assert_eq!(t.lookup(Mods::WIN, vk::TAB), Some(Action::Overview));
        assert_eq!(t.lookup(Mods::WIN | Mods::SHIFT, vk::TAB), None);
        assert_eq!(t.lookup(Mods::ALT, vk::TAB), None);
    }

    #[test]
    fn lookup_needs_exact_modifiers_and_survives_odd_codes() {
        let alt1: Hotkey = "Alt+1".parse().unwrap();
        let t = HotkeyTable::new([(alt1, Action::SendTo(0)), (alt1, Action::Pin)]);
        assert_eq!(t.lookup(Mods::ALT, 0x31), Some(Action::SendTo(0)));
        assert_eq!(t.lookup(Mods::ALT | Mods::CTRL, 0x31), None);
        assert_eq!(t.lookup(Mods::ALT, 0x131), None);
        assert_eq!(t.lookup(Mods::ALT, u16::MAX), None);
        assert!(t.uses(0x31) && !t.uses(0x30) && !t.uses(0x32) && !t.uses(u16::MAX));
    }
}
