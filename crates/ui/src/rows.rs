//! What the hotkeys page shows.

use deskgrid_core::{
    Direction,
    config::Config,
    hotkey::{HotkeyError, Mods, Slot},
};

use crate::HotkeyRow;

/// The hotkey being recorded.
pub struct Recording {
    pub slot: Slot,
    pub recorder: crate::recorder::Recorder,
    pub problem: Option<HotkeyError>,
}

pub struct Group {
    pub title: &'static str,
    pub note: &'static str,
    /// Each with its label under this title.
    pub slots: Vec<(Slot, String)>,
}

fn direction(d: Direction) -> &'static str {
    match d {
        Direction::Left => "Left",
        Direction::Right => "Right",
        Direction::Up => "Up",
        Direction::Down => "Down",
    }
}

pub fn groups(desktops: u32) -> Vec<Group> {
    let directions = |slot: fn(Direction) -> Slot| {
        Direction::ALL
            .map(|d| (slot(d), direction(d).to_owned()))
            .to_vec()
    };
    let numbered = |slot: fn(u32) -> Slot| {
        (0..desktops)
            .map(|d| (slot(d), format!("Desktop {}", d + 1)))
            .collect()
    };
    let group = |title, note, slots| Group { title, note, slots };
    vec![
        group("Move around the grid", "", directions(Slot::Switch)),
        group(
            "Move around the grid with the current window",
            "",
            directions(Slot::TakeAlong),
        ),
        group("Go to a desktop", "", numbered(Slot::JumpTo)),
        group(
            "Send the current window to a desktop",
            "",
            numbered(Slot::SendTo),
        ),
        group(
            "Copy the current window to a desktop",
            "It shows on both desktops",
            numbered(Slot::CopyTo),
        ),
        group(
            "Pin the current window",
            "",
            vec![(Slot::Pin, "All desktops".into())],
        ),
        group(
            "Overview",
            "All desktops at once. Press again to close it",
            vec![(Slot::Overview, "Show or hide".into())],
        ),
        group(
            "Windows' own shortcuts",
            "Clear one to let Windows handle it again",
            vec![
                (Slot::WinSwitchLeft, "Move left".into()),
                (Slot::WinSwitchRight, "Move right".into()),
                (Slot::BlockNewDesktop, "Block adding a desktop".into()),
                (Slot::BlockCloseDesktop, "Block closing a desktop".into()),
            ],
        ),
    ]
}

/// What a slot does, without needing its group's title.
pub fn name(slot: Slot) -> String {
    let lower = |d| direction(d).to_lowercase();
    match slot {
        Slot::Switch(d) => format!("Move {}", lower(d)),
        Slot::TakeAlong(d) => format!("Move {} with the window", lower(d)),
        Slot::JumpTo(d) => format!("Go to desktop {}", d + 1),
        Slot::SendTo(d) => format!("Send to desktop {}", d + 1),
        Slot::CopyTo(d) => format!("Copy to desktop {}", d + 1),
        Slot::Pin => "Pin to all desktops".into(),
        Slot::Overview => "Show the overview".into(),
        Slot::WinSwitchLeft => "Move left (Windows' shortcut)".into(),
        Slot::WinSwitchRight => "Move right (Windows' shortcut)".into(),
        Slot::BlockNewDesktop => "Block adding a desktop".into(),
        Slot::BlockCloseDesktop => "Block closing a desktop".into(),
    }
}

fn problem_text(problem: &HotkeyError) -> &'static str {
    match problem {
        HotkeyError::NeedsModifier => "Hold Ctrl, Alt or Win as well",
        HotkeyError::Reserved => "Windows keeps these keys for itself",
        _ => "This key can't be used",
    }
}

fn held(mods: Mods) -> String {
    [
        (Mods::WIN, "Win+"),
        (Mods::CTRL, "Ctrl+"),
        (Mods::ALT, "Alt+"),
        (Mods::SHIFT, "Shift+"),
    ]
    .into_iter()
    .filter(|(m, _)| mods.contains(*m))
    .map(|(_, name)| name)
    .collect()
}

pub fn row(config: &Config, recording: Option<&Recording>, slot: Slot, label: &str) -> HotkeyRow {
    let hotkey = config.hotkeys.get(slot);
    let recording = recording.filter(|r| r.slot == slot);
    let (keys, warning) = match recording {
        Some(r) => (
            held(r.recorder.mods()),
            r.problem.as_ref().map(problem_text).unwrap_or("").into(),
        ),
        None => (
            hotkey.map(|h| h.to_string()).unwrap_or_default(),
            clash(config, slot).unwrap_or_default(),
        ),
    };
    HotkeyRow {
        label: label.into(),
        name: name(slot).into(),
        keys: keys.into(),
        recording: recording.is_some(),
        assigned: hotkey.is_some(),
        changed: hotkey != slot.default_hotkey(),
        warning: warning.into(),
    }
}

fn clash(config: &Config, slot: Slot) -> Option<String> {
    let hotkey = config.hotkeys.get(slot)?;
    // In this order, the first one works.
    let mut users = config
        .hotkeys
        .active(config.grid.size)
        .filter(|(_, h)| *h == hotkey)
        .map(|(s, _)| s);
    let first = users.next()?;
    if first != slot {
        return Some(format!(
            "Doesn't work: \"{}\" has the same keys",
            name(first)
        ));
    }
    let second = users.next()?;
    Some(format!("\"{}\" has the same keys", name(second)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn every_active_slot_has_one_row_and_its_own_name() {
        for desktops in [1, 6, 32] {
            let shown: Vec<Slot> = groups(desktops)
                .into_iter()
                .flat_map(|g| g.slots)
                .map(|(slot, _)| slot)
                .collect();
            let all: BTreeSet<Slot> = Slot::all(desktops).collect();
            assert_eq!(shown.len(), all.len());
            assert_eq!(shown.iter().copied().collect::<BTreeSet<_>>(), all);
            let names: BTreeSet<String> = all.into_iter().map(name).collect();
            assert_eq!(names.len(), shown.len());
        }
    }

    #[test]
    fn both_sides_of_a_clash_name_the_other() {
        let mut config = Config::default();
        config.hotkeys.set(Slot::Pin, "Alt+2".parse().ok());
        let warning = |slot| row(&config, None, slot, "").warning;
        assert_eq!(
            warning(Slot::SendTo(1)),
            "\"Pin to all desktops\" has the same keys"
        );
        assert_eq!(
            warning(Slot::Pin),
            "Doesn't work: \"Send to desktop 2\" has the same keys"
        );
        assert_eq!(warning(Slot::SendTo(0)), "");
    }
}
