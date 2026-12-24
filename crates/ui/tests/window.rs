//! Drives the real window through Slint's testing backend, the way a user or a screen reader would.

use std::{cell::RefCell, rc::Rc};

use deskgrid_core::{
    Direction, Grid,
    colour::Rgb,
    config::{Config, FocusElsewhere},
    hotkey::{Hotkey, Slot},
    minimap::{Background, Opacity, Taskbars, Tint},
};
use deskgrid_ui::{Event, Settings, Status, generated};
use i_slint_backend_testing::{self as testing, ElementHandle, mock_elapsed_time};
use slint::{
    ComponentHandle,
    platform::{Key, WindowEvent, duration_until_next_timer_update},
};

const CTRL: u16 = 0xa2;
const WIN: u16 = 0x5b;
const ESCAPE: u16 = 0x1b;
const LEFT: u16 = 0x25;
const A: u16 = 0x41;

struct Test {
    settings: Settings,
    events: Rc<RefCell<Vec<Event>>>,
}

fn key(text: &str) -> Hotkey {
    text.parse().unwrap()
}

fn settle() {
    mock_elapsed_time(std::time::Duration::from_millis(300));
}

impl Test {
    /// Open, on the given page.
    fn new(page: i32) -> Self {
        testing::init_no_event_loop();
        let events = Rc::new(RefCell::new(Vec::new()));
        let log = events.clone();
        let settings =
            Settings::new(&Config::default(), move |e| log.borrow_mut().push(e)).unwrap();
        settings.window().set_page(page);
        settings.show();
        // Elements that are scrolled out of sight can't be found.
        let size = slint::LogicalSize::new(820., 6000.);
        settings.window().window().set_size(size);
        // The testing backend has no window manager to do it.
        let active = WindowEvent::WindowActiveChanged(true);
        settings.window().window().dispatch_event(active);
        settle();
        Self { settings, events }
    }

    fn labels(&self, label: &str) -> usize {
        settle();
        ElementHandle::find_by_accessible_label(self.settings.window(), label).count()
    }

    fn find(&self, label: &str) -> ElementHandle {
        settle();
        let mut found = ElementHandle::find_by_accessible_label(self.settings.window(), label);
        let first = found.next().unwrap_or_else(|| panic!("no {label:?}"));
        assert!(found.next().is_none(), "several {label:?}");
        first
    }

    fn press(&self, label: &str) {
        self.find(label).invoke_accessible_default_action();
        settle();
    }

    fn keys(&self, keys: &[(u16, bool)]) {
        for (vk, down) in keys {
            self.settings.key_event(*vk, *down);
        }
        settle();
    }

    fn type_key(&self, key: Key) {
        let window = self.settings.window().window();
        let text: slint::SharedString = key.into();
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
        settle();
    }

    fn events(&self) -> Vec<Event> {
        self.events.take()
    }

    /// The config from the last event, which has to be the only one of its kind.
    fn changed(&self) -> Config {
        match &self.events()[..] {
            [Event::Config(config)] => (**config).clone(),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn records_a_combination_windows_would_take() {
    let t = Test::new(1);
    t.press("Move up, Ctrl+Alt+Up");
    assert_eq!(t.events(), [Event::Recording(true)]);
    t.keys(&[(CTRL, true), (WIN, true)]);
    assert_eq!(t.events(), [], "modifiers alone");
    t.keys(&[(LEFT, true)]);
    let mut expected = Config::default();
    expected
        .hotkeys
        .set(Slot::Switch(Direction::Up), Some(key("Win+Ctrl+Left")));
    assert_eq!(
        t.events(),
        [Event::Recording(false), Event::Config(Box::new(expected))]
    );
    t.find("Move up, Win+Ctrl+Left");
    t.keys(&[(A, true)]);
    assert_eq!(t.events(), [], "not recording any more");
}

#[test]
fn escape_cancels_and_typing_keys_are_refused() {
    let t = Test::new(1);
    t.press("Pin to all desktops, Alt+Shift+0");
    t.keys(&[(A, true), (A, false)]);
    t.find("Hold Ctrl, Alt or Win as well");
    t.keys(&[(ESCAPE, true)]);
    assert_eq!(
        t.events(),
        [Event::Recording(true), Event::Recording(false)]
    );
    t.find("Pin to all desktops, Alt+Shift+0");
    assert_eq!(t.labels("Hold Ctrl, Alt or Win as well"), 0);
}

#[test]
fn recording_moves_to_another_field() {
    let t = Test::new(1);
    t.press("Move up, Ctrl+Alt+Up");
    t.press("Move down, Ctrl+Alt+Down");
    t.find("Move up, Ctrl+Alt+Up");
    t.find("Move down, press keys");
    assert_eq!(t.events(), [Event::Recording(true)]);
    t.press("Move down, press keys");
    assert_eq!(t.events(), [Event::Recording(false)]);
}

#[test]
fn recording_ends_with_the_focus_the_page_and_the_window() {
    let t = Test::new(1);
    let start = || {
        t.press("Move up, Ctrl+Alt+Up");
        assert_eq!(t.events(), [Event::Recording(true)]);
    };
    let window = t.settings.window().window();

    start();
    window.dispatch_event(WindowEvent::WindowActiveChanged(false));
    settle();
    assert_eq!(t.events(), [Event::Recording(false)]);
    window.dispatch_event(WindowEvent::WindowActiveChanged(true));

    start();
    t.press("Grid");
    assert_eq!(t.events(), [Event::Recording(false)]);

    t.press("Hotkeys");
    start();
    window.dispatch_event(WindowEvent::CloseRequested);
    settle();
    assert_eq!(t.events(), [Event::Recording(false), Event::Closed]);
    assert!(!t.settings.is_visible());
}

#[test]
fn a_forgotten_recording_ends() {
    let t = Test::new(1);
    let wait = |s| mock_elapsed_time(std::time::Duration::from_secs(s));
    t.press("Move up, Ctrl+Alt+Up");
    assert_eq!(t.events(), [Event::Recording(true)]);
    wait(10);
    t.settings.key_event(CTRL, true);
    wait(10);
    assert_eq!(t.events(), [], "counted from the last key");
    wait(6);
    assert_eq!(t.events(), [Event::Recording(false)]);
}

#[test]
fn keyboard_starts_a_recording() {
    let t = Test::new(1);
    // To the list of pages, then to the first field.
    t.type_key(Key::Tab);
    t.type_key(Key::Tab);
    t.type_key(Key::Return);
    assert_eq!(t.events(), [Event::Recording(true)]);
    t.find("Move left, press keys");
}

#[test]
fn clash_is_shown_on_both_until_cleared() {
    let t = Test::new(1);
    t.press("Send to desktop 2, Alt+2");
    t.keys(&[(0xa4, true), (0x33, true)]);
    let winner = "\"Send to desktop 3\" has the same keys";
    let loser = "Doesn't work: \"Send to desktop 2\" has the same keys";
    t.find(winner);
    t.find(loser);
    t.events();

    t.press("Clear Send to desktop 3");
    assert_eq!(t.changed().hotkeys.get(Slot::SendTo(2)), None);
    t.find("Send to desktop 3, not set");
    assert_eq!(t.labels(winner) + t.labels(loser), 0);

    t.press("Reset Send to desktop 2");
    t.events();
    t.press("Reset Send to desktop 3");
    assert_eq!(t.changed(), Config::default());
}

#[test]
fn rows_follow_the_grid() {
    let t = Test::new(0);
    t.find("Rows").invoke_accessible_increment_action();
    settle();
    let config = t.changed();
    assert_eq!(config.grid.size, Grid::new(3, 3).unwrap());
    t.press("Hotkeys");
    t.find("Send to desktop 9, Alt+9");

    t.press("Grid");
    t.find("Columns").invoke_accessible_decrement_action();
    t.press("Hotkeys");
    t.find("Send to desktop 6, Alt+6");
    assert_eq!(t.labels("Send to desktop 7, Alt+7"), 0);
}

#[test]
fn the_grid_cannot_exceed_the_limit() {
    let t = Test::new(0);
    let mut config = Config::default();
    config.grid.size = Grid::new(3, 10).unwrap();
    t.settings.set_config(&config);
    t.find("Rows").invoke_accessible_increment_action();
    settle();
    assert_eq!(t.events(), []);
}

#[test]
fn other_settings() {
    let t = Test::new(0);
    t.press("Wrap around");
    assert!(!t.changed().grid.wrap);
    t.press("General");
    t.press("Start when I sign in");
    let events = t.events();
    assert!(
        matches!(&events[..], [Event::Config(c), Event::StartAtLogon(false)]
        if !c.general.start_at_logon && !c.grid.wrap)
    );

    // Its list has nothing a test can pick by name.
    let values = t.settings.window().global::<generated::Settings>();
    for (index, choice) in [
        (2, FocusElsewhere::Switch),
        (1, FocusElsewhere::Move),
        (0, FocusElsewhere::Copy),
    ] {
        values.set_focus_elsewhere(index);
        values.invoke_focus_elsewhere_edited();
        settle();
        assert_eq!(t.changed().general.focus_elsewhere, choice);
        assert_eq!(values.get_focus_elsewhere(), index);
    }

    t.settings.set_status(&[Status {
        id: "minimap-off",
        text: "The minimap is off.".into(),
        action: Some("Turn on".into()),
    }]);
    t.press("Turn on");
    assert_eq!(t.events(), [Event::StatusAction("minimap-off")]);
}

#[test]
fn background_colour() {
    let t = Test::new(2);
    assert_eq!(t.labels("Colour"), 0, "only for a colour of one's own");
    // Its list has nothing a test can pick by name.
    let values = t.settings.window().global::<generated::Settings>();
    values.set_background(2);
    values.invoke_minimap_edited();
    settle();
    assert_eq!(
        t.changed().minimap.background,
        Background::Colour(Rgb(0x20, 0x20, 0x20))
    );
    // Half typed changes nothing; done, it applies.
    t.find("Colour").set_accessible_value("#1a2b");
    assert_eq!(t.events(), []);
    t.find("Colour").set_accessible_value("#1A2B3C");
    let changed = t.changed();
    assert_eq!(
        changed.minimap.background,
        Background::Colour(Rgb(0x1a, 0x2b, 0x3c))
    );
    assert_eq!(
        t.find("Colour").accessible_value().unwrap(),
        "#1A2B3C",
        "left as typed"
    );
    assert_eq!(changed.minimap.opacity, Opacity::default());

    let mut config = changed;
    config.minimap.background = Background::Classic;
    config.minimap.opacity = Opacity::new(30).unwrap();
    t.settings.set_config(&config);
    assert_eq!(
        t.find("Background").accessible_value().unwrap(),
        "Classic grey"
    );
    assert_eq!(t.labels("Colour"), 0);
}

#[test]
fn external_changes_update_the_window_but_not_the_recording() {
    let t = Test::new(1);
    t.press("Move up, Ctrl+Alt+Up");
    t.keys(&[(CTRL, true)]);
    t.events();

    let mut config = Config::default();
    config.grid.size = Grid::new(3, 3).unwrap();
    config.minimap.taskbars = Taskbars::All;
    config.minimap.tint = Tint::Neutral;
    config.debug.latency_overlay = true;
    config.hotkeys.set(Slot::Pin, None);
    t.settings.set_config(&config);
    t.find("Send to desktop 9, Alt+9");
    t.find("Pin to all desktops, not set");
    t.find("Move up, press keys");
    assert_eq!(t.events(), [], "no echo");

    t.keys(&[(0x4b, true)]);
    config
        .hotkeys
        .set(Slot::Switch(Direction::Up), Some(key("Ctrl+K")));
    let expected = [Event::Recording(false), Event::Config(Box::new(config))];
    assert_eq!(t.events(), expected, "with the external change");
}

#[test]
fn recording_ends_when_its_desktop_goes() {
    let t = Test::new(1);
    t.press("Send to desktop 6, Alt+6");
    t.events();
    let mut config = Config::default();
    config.grid.size = Grid::new(1, 2).unwrap();
    t.settings.set_config(&config);
    assert_eq!(t.events(), [Event::Recording(false)]);
}

#[test]
fn late_echoes_do_not_undo_newer_changes() {
    let t = Test::new(0);
    t.press("Wrap around");
    let first = t.changed();
    t.find("Rows").invoke_accessible_increment_action();
    let second = t.changed();
    t.settings.set_config(&first);
    t.settings.set_config(&second);
    assert_eq!(t.events(), []);
    t.press("Wrap around");
    let third = t.changed();
    assert_eq!(third.grid.size, second.grid.size);
    assert!(third.grid.wrap);
}

#[test]
fn nothing_runs_while_hidden() {
    let t = Test::new(0);
    // Into the first text field, where the cursor blinks.
    t.type_key(Key::Tab);
    t.type_key(Key::Tab);
    assert!(duration_until_next_timer_update().is_some(), "no cursor");
    t.settings.hide();
    for _ in 0..10 {
        settle();
    }
    assert_eq!(duration_until_next_timer_update(), None);
    assert!(!t.settings.window().window().has_active_animations());
}
