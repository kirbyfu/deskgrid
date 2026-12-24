//! The config file. Missing fields take their defaults and unknown ones are ignored.

use std::collections::BTreeMap;
use std::fmt;

use serde::de::{self, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::Grid;
use crate::hotkey::{Action, Hotkey, HotkeyTable, Slot};
use crate::minimap::MinimapSettings;
use crate::wallpaper::Wallpapers;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub grid: GridConfig,
    pub minimap: MinimapSettings,
    pub general: General,
    pub debug: Debug,
    pub hotkeys: Hotkeys,
    pub wallpaper: Wallpapers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawGrid", into = "RawGrid")]
pub struct GridConfig {
    pub size: Grid,
    pub wrap: bool,
}

impl Default for GridConfig {
    fn default() -> Self {
        Self {
            size: Grid::default(),
            wrap: true,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct RawGrid {
    rows: u32,
    cols: u32,
    wrap: bool,
}

impl Default for RawGrid {
    fn default() -> Self {
        GridConfig::default().into()
    }
}

impl From<GridConfig> for RawGrid {
    fn from(g: GridConfig) -> Self {
        Self {
            rows: g.size.rows(),
            cols: g.size.cols(),
            wrap: g.wrap,
        }
    }
}

impl TryFrom<RawGrid> for GridConfig {
    type Error = crate::grid::InvalidGrid;
    fn try_from(raw: RawGrid) -> Result<Self, Self::Error> {
        Ok(Self {
            size: Grid::new(raw.rows, raw.cols)?,
            wrap: raw.wrap,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct General {
    pub start_at_logon: bool,
    pub focus_elsewhere: FocusElsewhere,
}

/// What to do when a window on another desktop gets the focus without the user going there, as
/// when a program that is already running is launched again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FocusElsewhere {
    /// Show it on the current desktop as well.
    #[default]
    Copy,
    /// Move it to the current desktop.
    Move,
    /// Go to its desktop, as Windows does.
    Switch,
}

impl Default for General {
    fn default() -> Self {
        Self {
            start_at_logon: true,
            focus_elsewhere: FocusElsewhere::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Debug {
    /// Show the time from key press to the new desktop being drawn.
    pub latency_overlay: bool,
}

/// The hotkey of every slot. In the file this is one line per slot, with `""` for unassigned.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Hotkeys {
    /// Only what differs from the defaults.
    changed: BTreeMap<Slot, Option<Hotkey>>,
}

impl Hotkeys {
    pub fn get(&self, slot: Slot) -> Option<Hotkey> {
        match self.changed.get(&slot) {
            Some(changed) => *changed,
            None => slot.default_hotkey(),
        }
    }

    /// `None` leaves the slot without a hotkey.
    pub fn set(&mut self, slot: Slot, hotkey: Option<Hotkey>) {
        if hotkey == slot.default_hotkey() {
            self.changed.remove(&slot);
        } else {
            self.changed.insert(slot, hotkey);
        }
    }

    /// Hotkeys in use within `grid`. Slots for desktops beyond it are left out, so that for
    /// example Alt+7 stays available to other programs in a 2x3 grid.
    pub fn active(&self, grid: Grid) -> impl Iterator<Item = (Slot, Hotkey)> {
        Slot::all(grid.desktops()).filter_map(|s| Some((s, self.get(s)?)))
    }

    /// Hotkeys assigned to more than one active slot. The first slot listed is the one that works.
    pub fn clashes(&self, grid: Grid) -> Vec<(Hotkey, Vec<Slot>)> {
        let mut users: BTreeMap<Hotkey, Vec<Slot>> = BTreeMap::new();
        for (slot, hotkey) in self.active(grid) {
            users.entry(hotkey).or_default().push(slot);
        }
        users.into_iter().filter(|(_, s)| s.len() > 1).collect()
    }

    pub fn table(&self, grid: Grid) -> HotkeyTable {
        HotkeyTable::new(
            self.active(grid)
                .map(|(slot, hotkey)| -> (Hotkey, Action) { (hotkey, slot.action()) }),
        )
    }
}

impl Serialize for Hotkeys {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut map = s.serialize_map(None)?;
        for slot in Slot::all(Grid::MAX_DESKTOPS) {
            let hotkey = self.get(slot);
            // Slots that are unassigned by default only add noise.
            if hotkey.is_some() || slot.default_hotkey().is_some() {
                let text = hotkey.map(|h| h.to_string()).unwrap_or_default();
                map.serialize_entry(&slot.config_key(), &text)?;
            }
        }
        map.end()
    }
}

struct HotkeyText(Option<Hotkey>);

impl<'de> Deserialize<'de> for HotkeyText {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        if text.trim().is_empty() {
            return Ok(Self(None));
        }
        text.parse()
            .map(|h| Self(Some(h)))
            .map_err(|e| de::Error::custom(format!("invalid hotkey \"{text}\": {e}")))
    }
}

impl<'de> Deserialize<'de> for Hotkeys {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Hotkeys;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a table of hotkeys")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Hotkeys, A::Error> {
                let mut hotkeys = Hotkeys::default();
                while let Some(key) = map.next_key::<String>()? {
                    match Slot::from_config_key(&key) {
                        Some(slot) => hotkeys.set(slot, map.next_value::<HotkeyText>()?.0),
                        None => drop(map.next_value::<de::IgnoredAny>()?),
                    }
                }
                Ok(hotkeys)
            }
        }
        d.deserialize_map(V)
    }
}

/// Says what is wrong and where, on a single line.
#[derive(Debug, Clone)]
pub struct ConfigError(String);

impl ConfigError {
    fn new(error: &toml::de::Error, text: &str) -> Self {
        let what = error.message().lines().collect::<Vec<_>>().join(", ");
        Self(match error.span().and_then(|span| text.get(..span.start)) {
            Some(before) => format!("line {}: {what}", before.matches('\n').count() + 1),
            None => what,
        })
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for ConfigError {}

impl Config {
    pub fn from_toml(text: &str) -> Result<Self, ConfigError> {
        // Some Windows editors start files with a byte order mark.
        let text = text.trim_start_matches('\u{feff}');
        toml::from_str(text).map_err(|e| ConfigError::new(&e, text))
    }

    pub fn to_toml(&self) -> String {
        toml::to_string(self).expect("the config only holds values TOML can represent")
    }

    /// Brings a config file up to date with this, changing only the values that differ, so that
    /// comments, order and spelling stay. `None` if `text` isn't a usable config file.
    pub fn update_toml(&self, text: &str) -> Option<String> {
        let parse = |text: &str| text.parse::<toml_edit::DocumentMut>().ok();
        let old = Self::from_toml(text).ok()?;
        let mut file = parse(text.trim_start_matches('\u{feff}'))?;
        let (old, new) = (parse(&old.to_toml())?, parse(&self.to_toml())?);
        for (name, new) in new.iter() {
            let new = new.as_table_like()?;
            let old = old.get(name)?.as_table_like()?;
            let get = |table: &dyn toml_edit::TableLike, key| table.get(key).map(value_text);
            let mut keys: Vec<&str> = new.iter().chain(old.iter()).map(|(key, _)| key).collect();
            keys.retain(|key| get(old, key) != get(new, key));
            if keys.is_empty() {
                continue;
            }
            let table = file
                .entry(name)
                .or_insert_with(toml_edit::table)
                .as_table_like_mut()?;
            for key in keys {
                let Some(item) = new.get(key) else {
                    table.remove(key);
                    continue;
                };
                // Tables within, like `[[wallpaper.picture]]`, are replaced as a whole.
                let Some(value) = item.as_value() else {
                    table.insert(key, item.clone());
                    continue;
                };
                let mut value = value.clone();
                match table.get_mut(key).and_then(|item| item.as_value_mut()) {
                    Some(there) => {
                        *value.decor_mut() = there.decor().clone();
                        *there = value;
                    }
                    None => {
                        table.insert(key, toml_edit::Item::Value(value));
                    }
                }
            }
        }
        let updated = file.to_string();
        // Whatever the file looked like, saving it must have the intended effect.
        (Self::from_toml(&updated).ok()? == *self).then_some(updated)
    }
}

fn value_text(item: &toml_edit::Item) -> String {
    item.to_string().trim().to_owned()
}

/// What became of the config file after it changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reload {
    /// Nothing that matters, or a save that isn't finished.
    Unchanged,
    New(Box<Config>),
    /// Unusable, with the reason. The last good config stays in force.
    Bad(String),
}

/// Follows the config file through saves.
#[derive(Debug, Clone)]
pub struct Reloader {
    current: Config,
    /// The unusable text last reported, so as to complain only once about it.
    bad: Option<String>,
    /// The user believes that the file can't be used, so the next usable one is news in any case.
    failed: bool,
}

impl Reloader {
    /// `failed` if `current` only stands in for a file that couldn't be used.
    pub fn new(current: Config, failed: bool) -> Self {
        Self {
            current,
            bad: None,
            failed,
        }
    }

    /// `text` is what the file contains now. An empty file is taken for one that an editor is
    /// about to fill.
    pub fn read(&mut self, text: &str) -> Reload {
        if text.trim_matches('\u{feff}').trim().is_empty() || self.bad.as_deref() == Some(text) {
            return Reload::Unchanged;
        }
        match Config::from_toml(text) {
            Ok(config) => {
                self.bad = None;
                if !std::mem::take(&mut self.failed) && config == self.current {
                    return Reload::Unchanged;
                }
                self.current = config.clone();
                Reload::New(Box::new(config))
            }
            Err(e) => {
                self.bad = Some(text.to_owned());
                self.failed = true;
                Reload::Bad(e.to_string())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Direction;
    use crate::colour::Rgb;
    use crate::hotkey::Mods;
    use crate::minimap::{Background, Opacity, Size, Taskbars, Tint};

    fn key(s: &str) -> Hotkey {
        s.parse().unwrap()
    }

    #[test]
    fn defaults_match_the_plan() {
        let c = Config::from_toml("").unwrap();
        assert_eq!(c, Config::default());
        assert_eq!((c.grid.size.rows(), c.grid.size.cols()), (2, 3));
        assert!(c.grid.wrap && c.general.start_at_logon && !c.debug.latency_overlay);
        assert_eq!(c.general.focus_elsewhere, FocusElsewhere::Copy);
        assert_eq!(c.minimap.taskbars, Taskbars::Primary);
        assert_eq!(c.minimap.tint, Tint::Soft);
        assert_eq!(c.minimap.background, Background::Taskbar);
        assert_eq!(c.minimap.opacity.percent(), 100);
        assert!(c.hotkeys.clashes(c.grid.size).is_empty());
        for (slot, expected) in [
            (Slot::SendTo(0), "Alt+1"),
            (Slot::CopyTo(5), "Alt+Shift+6"),
            (Slot::Pin, "Alt+Shift+0"),
            (Slot::Switch(Direction::Up), "Ctrl+Alt+Up"),
            (Slot::JumpTo(2), "Ctrl+Alt+3"),
            (Slot::TakeAlong(Direction::Left), "Ctrl+Alt+Shift+Left"),
            (Slot::WinSwitchRight, "Win+Ctrl+Right"),
            (Slot::BlockNewDesktop, "Win+Ctrl+D"),
            (Slot::BlockCloseDesktop, "Win+Ctrl+F4"),
        ] {
            assert_eq!(c.hotkeys.get(slot), Some(key(expected)), "{slot:?}");
        }
    }

    #[test]
    fn saving_keeps_what_the_user_wrote() {
        let text = "\
# mine
[hotkeys] # all of them
send_to_2 = \"alt + 2\"   # spelled my way
send_to_1 = \"Alt+1\"  # gets changed

[grid]
rows = 3
unknown = [1, 2]
";
        let mut config = Config::from_toml(text).unwrap();
        assert_eq!(config.update_toml(text).as_deref(), Some(text));

        config.grid.wrap = false;
        config.general.start_at_logon = false;
        config
            .hotkeys
            .set(Slot::SendTo(0), Some(key("Ctrl+Alt+F1")));
        config.hotkeys.set(Slot::Pin, None);
        let updated = config.update_toml(text).unwrap();
        assert_eq!(Config::from_toml(&updated).unwrap(), config);
        for kept in [
            "# mine\n[hotkeys] # all of them\n",
            "send_to_2 = \"alt + 2\"   # spelled my way",
            "send_to_1 = \"Ctrl+Alt+F1\"  # gets changed",
            "unknown = [1, 2]",
        ] {
            assert!(updated.contains(kept), "{kept} in {updated}");
        }
        assert!(!updated.contains("send_to_3"), "only what changed");

        // Back to the defaults, and a slot without a default hotkey.
        config.hotkeys.set(Slot::Pin, Slot::Pin.default_hotkey());
        config.hotkeys.set(Slot::SendTo(11), Some(key("Win+F5")));
        let updated = config.update_toml(&updated).unwrap();
        assert_eq!(Config::from_toml(&updated).unwrap(), config);
        config.hotkeys.set(Slot::SendTo(11), None);
        let updated = config.update_toml(&updated).unwrap();
        assert!(!updated.contains("send_to_12"));

        assert_eq!(config.update_toml("grid = 3"), None);
        assert!(config.update_toml("").is_some());
        let inline = config.update_toml("grid = { rows = 1 }").unwrap();
        assert!(inline.contains("grid = {"), "{inline}");
    }

    #[test]
    fn saving_wallpapers() {
        use crate::wallpaper::{Fit, Picture, Spot};
        let text = "# mine\n[grid]\nrows = 3 # kept\n";
        let mut config = Config::from_toml(text).unwrap();
        config.wallpaper.enabled = true;
        let picture = |path: &str| Picture {
            path: path.into(),
            fit: Fit::Fill,
        };
        config.wallpaper.set(
            Spot::new(Some(1), Some(r"\\?\DISPLAY#X")),
            Some(picture(r"C:\a b\c.jpg")),
        );
        config
            .wallpaper
            .set(Spot::new(None, None), Some(picture("d.png")));
        let updated = config.update_toml(text).unwrap();
        assert!(updated.contains("rows = 3 # kept"), "{updated}");
        assert_eq!(Config::from_toml(&updated).unwrap(), config, "{updated}");
        config.wallpaper.set(Spot::new(None, None), None);
        let updated = config.update_toml(&updated).unwrap();
        assert_eq!(Config::from_toml(&updated).unwrap(), config, "{updated}");
        assert!(!updated.contains("d.png"));
        config.wallpaper = Default::default();
        let updated = config.update_toml(&updated).unwrap();
        assert!(!updated.contains("picture"), "{updated}");
    }

    #[test]
    fn partial_files_keep_other_defaults() {
        let c = Config::from_toml(
            "\u{feff}future = 1\n[grid]\ncols = 4\n[minimap]\ntint = \"neutral\"\nshiny = true\n\
             [hotkeys]\npin = \"\"\nsend_to_2 = \"Win+F2\"\nsend_to_99 = \"Alt+P\"\nnew_thing = 3\n",
        )
        .unwrap();
        assert_eq!((c.grid.size.rows(), c.grid.size.cols()), (2, 4));
        assert!(c.grid.wrap);
        assert_eq!(c.minimap.tint, Tint::Neutral);
        assert_eq!(c.minimap.size, Size::default());
        assert_eq!(c.hotkeys.get(Slot::Pin), None);
        assert_eq!(c.hotkeys.get(Slot::SendTo(1)), Some(key("Win+F2")));
        assert_eq!(c.hotkeys.get(Slot::SendTo(0)), Some(key("Alt+1")));
    }

    #[test]
    fn round_trips() {
        let mut c = Config::default();
        c.grid.size = Grid::new(3, 4).unwrap();
        c.grid.wrap = false;
        c.minimap.taskbars = Taskbars::All;
        c.minimap.size = Size::new(150).unwrap();
        c.minimap.background = Background::Colour(Rgb(0x18, 0x27, 0x3b));
        c.minimap.opacity = Opacity::new(60).unwrap();
        c.general.focus_elsewhere = FocusElsewhere::Switch;
        c.debug.latency_overlay = true;
        c.hotkeys.set(Slot::Pin, None);
        c.hotkeys.set(Slot::JumpTo(11), Some(key("Ctrl+Alt+-")));
        let text = c.to_toml();
        assert!(text.contains("pin = \"\""), "{text}");
        assert!(text.contains("background = \"#18273b\""), "{text}");
        assert_eq!(Config::from_toml(&text).unwrap(), c, "{text}");
        let classic = Config::from_toml("[minimap]\nbackground = \"classic\"").unwrap();
        assert_eq!(classic.minimap.background, Background::Classic);
    }

    #[test]
    fn errors_say_what_and_where() {
        for (text, what, line) in [
            (
                "[hotkeys]\npin = \"Ctrl+Foo\"",
                "unknown key \"Foo\"",
                "line 2",
            ),
            ("[grid]\nrows = 0", "0 rows x 3 columns", "line 1"),
            ("[minimap]\nsize = 1000", "50 to 300", "line 2"),
            ("[minimap]\ntint = \"loud\"", "neutral", "line 2"),
            ("[minimap]\nbackground = \"blue\"", "#202020", "line 2"),
            ("[minimap]\nopacity = 101", "0 to 100", "line 2"),
            ("[grid]\nwrap = \"yes\"", "boolean", "line 2"),
            ("[general]\nfocus_elsewhere = \"stay\"", "copy", "line 2"),
        ] {
            let e = Config::from_toml(text).unwrap_err().to_string();
            assert!(e.contains(what) && e.contains(line), "{e}");
        }
    }

    #[test]
    fn only_desktops_in_the_grid_take_hotkeys() {
        let mut c = Config::default();
        let table = c.hotkeys.table(c.grid.size);
        assert_eq!(table.lookup(Mods::ALT, 0x36), Some(Action::SendTo(5)));
        assert_eq!(table.lookup(Mods::ALT, 0x37), None);
        assert_eq!(
            table.lookup(Mods::WIN | Mods::CTRL, 0x25),
            Some(Action::Switch(Direction::Left))
        );

        c.grid.size = Grid::new(3, 4).unwrap();
        c.hotkeys.set(Slot::SendTo(11), Some(key("Alt+F12")));
        let table = c.hotkeys.table(c.grid.size);
        assert_eq!(table.lookup(Mods::ALT, 0x39), Some(Action::SendTo(8)));
        assert_eq!(table.lookup(Mods::ALT, 0x7b), Some(Action::SendTo(11)));
    }

    #[test]
    fn clashes_ignore_inactive_and_unassigned_slots() {
        let mut c = Config::default();
        c.hotkeys.set(Slot::Pin, Some(key("Alt+7")));
        assert!(c.hotkeys.clashes(c.grid.size).is_empty());
        let big = Grid::new(3, 3).unwrap();
        assert_eq!(
            c.hotkeys.clashes(big),
            [(key("Alt+7"), vec![Slot::SendTo(6), Slot::Pin])]
        );
        c.hotkeys.set(Slot::SendTo(6), None);
        c.hotkeys.set(Slot::Pin, None);
        assert!(c.hotkeys.clashes(big).is_empty());
    }

    #[test]
    fn reloading() {
        let mut r = Reloader::new(Config::default(), false);
        assert_eq!(r.read(&Config::default().to_toml()), Reload::Unchanged);
        assert_eq!(r.read(""), Reload::Unchanged, "truncated by an editor");
        let bad = "[grid]\nrows = 0";
        assert!(matches!(r.read(bad), Reload::Bad(_)));
        assert_eq!(r.read(bad), Reload::Unchanged, "already reported");
        let Reload::New(c) = r.read("[grid]\nwrap = false") else {
            panic!()
        };
        assert!(!c.grid.wrap);
        assert!(matches!(r.read(bad), Reload::Bad(_)));
        // Back to the config in force, but the user has to know that all is well again.
        let same = "[grid]\nwrap = false";
        assert!(matches!(r.read(same), Reload::New(_)));
        assert_eq!(r.read(same), Reload::Unchanged);
        assert!(matches!(r.read(bad), Reload::Bad(_)), "reported anew");

        let mut r = Reloader::new(Config::default(), true);
        let repaired = Config::default().to_toml();
        assert!(matches!(r.read(&repaired), Reload::New(_)));
    }
}
