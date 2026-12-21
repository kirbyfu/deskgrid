//! The state behind the minimap, and what to tell it.
//!
//! Events from Windows only mark what to look at again. [`Model::flush`] then looks, at most every
//! [`INTERVAL`], so a window being dragged costs no more than one look for each step the minimap
//! shows. Nothing is due while nothing happens.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use deskgrid_core::{Presence, Rect, WindowId};
use deskgrid_ipc::{Icon, IconId, Settings, State, ToTap, Window};

use crate::filter::{Facts, Verdict, is_suspended, judge};

pub const INTERVAL: Duration = Duration::from_millis(33);
/// Titles only show in the tooltip, and some change all the time.
pub const TITLE_INTERVAL: Duration = Duration::from_secs(1);
/// Nothing tells when a window's icon changes, so it's fetched again on certain occasions, if the
/// last time is this long ago.
const ICON_AGE: Duration = Duration::from_secs(10);
/// A new window can exist before the shell knows which desktop it's on.
const LOCATE_AGAIN: [Duration; 3] = [
    Duration::from_millis(250),
    Duration::from_secs(1),
    Duration::from_secs(4),
];
/// Store apps' windows are there before it's known whose they are. Counted from the last try.
const ICON_AGAIN: [Duration; 3] = LOCATE_AGAIN;

/// What happened to a top-level window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Shown, uncloaked or restored.
    Appeared,
    /// Hidden, cloaked or minimized.
    Vanished,
    /// The handle is invalid from now on, and may be used again.
    Destroyed,
    Moved,
    Renamed,
    Activated,
    /// The stacking order changed, whatever the window.
    Reordered,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Foreground {
    Window(WindowId),
    /// The taskbar, the Start menu and the like. The user will be back.
    Shell,
    /// The wallpaper, or nothing.
    Nothing,
}

/// How to look at the real windows. Must not wait for other programs.
pub trait Look {
    /// `None` if it doesn't exist.
    fn facts(&self, window: WindowId) -> Option<Facts>;
    /// All top-level windows, also hidden ones, topmost first.
    fn order(&self) -> Vec<WindowId>;
    fn foreground(&self) -> Foreground;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    Tell(ToTap),
    /// Find out which desktops it's on, for [`Model::set_presence`].
    Locate(WindowId),
    /// For those who track windows by handle.
    Closed(WindowId),
    /// For [`Model::set_icon`].
    FetchIcon(WindowId),
}

#[derive(Debug)]
struct Tracked {
    facts: Facts,
    verdict: Verdict,
    /// The last one while it wasn't minimized.
    rect: Rect,
    presence: Option<Presence>,
    /// When to ask for it again, and how often that happened.
    locate: Option<(Instant, usize)>,
    icon: Option<IconId>,
    icon_asked: Option<Instant>,
    /// When to ask for it again, as there was none.
    icon_again: Option<Instant>,
    icon_tries: usize,
    /// What the minimap knows.
    sent: Option<Window>,
}

pub struct Model {
    windows: HashMap<WindowId, Tracked>,
    /// Those whose end others want to know of.
    located: HashSet<WindowId>,
    icons: Vec<(IconId, Icon)>,
    next_icon: u32,

    order: Vec<WindowId>,
    foreground: Option<WindowId>,
    settings: Settings,
    monitors: Vec<Rect>,
    /// The current one and how many. Until this is known there's nothing to show.
    desktops: Option<(u32, u32)>,

    dirty: HashSet<WindowId>,
    renamed: HashSet<WindowId>,
    order_dirty: bool,
    due: Option<Instant>,
    titles_due: Option<Instant>,
    last: Option<Instant>,
    last_titles: Option<Instant>,

    out: Vec<Output>,
}

impl Model {
    pub fn new(settings: Settings) -> Self {
        Self {
            windows: HashMap::new(),
            located: HashSet::new(),
            icons: Vec::new(),
            next_icon: 0,
            order: Vec::new(),
            foreground: None,
            settings,
            monitors: Vec::new(),
            desktops: None,
            dirty: HashSet::new(),
            renamed: HashSet::new(),
            order_dirty: false,
            due: None,
            titles_due: None,
            last: None,
            last_titles: None,
            out: Vec::new(),
        }
    }

    /// The windows whose moves and titles matter. Events about others can be spared.
    pub fn tracked(&self) -> impl Iterator<Item = WindowId> {
        self.windows.keys().copied()
    }

    /// Looks at everything again, at the start and after big changes.
    pub fn rescan(&mut self, now: Instant, look: &impl Look) {
        self.dirty.extend(look.order());
        self.dirty.extend(self.windows.keys());
        self.order_dirty = true;
        self.due = Some(now);
    }

    pub fn event(&mut self, event: Event, window: WindowId, now: Instant) {
        let tracked = self.windows.contains_key(&window);
        match event {
            Event::Destroyed => return self.destroyed(window),
            Event::Reordered => self.order_dirty = true,
            Event::Appeared | Event::Activated => {
                self.dirty.insert(window);
                self.order_dirty = true;
            }
            // Tooltips and menus come and go all the time.
            _ if !tracked => return,
            Event::Vanished | Event::Moved => {
                self.dirty.insert(window);
            }
            Event::Renamed => {
                self.renamed.insert(window);
                let due = self
                    .last_titles
                    .map_or(now, |t| now.max(t + TITLE_INTERVAL));
                self.titles_due.get_or_insert(due);
                return;
            }
        }
        let due = self.last.map_or(now, |t| now.max(t + INTERVAL));
        self.due.get_or_insert(due);
    }

    /// The engine found out, or something changed. `None` if the shell doesn't know the window.
    pub fn set_presence(&mut self, window: WindowId, presence: Option<Presence>) {
        let Some(tracked) = self.windows.get_mut(&window) else {
            return;
        };
        if presence.is_some() {
            tracked.locate = None;
        }
        tracked.presence = presence;
        self.publish_and_place(window);
    }

    pub fn set_desktops(&mut self, current: u32, count: u32) {
        let before = self.desktops.replace((current, count));
        if before.is_none() {
            self.snapshot();
            return;
        }
        self.tell(ToTap::DesktopCount(count));
        self.tell(ToTap::CurrentDesktop(current));
        // Store apps come and go with it.
        let ids: Vec<WindowId> = self.tracked().collect();
        for id in ids {
            self.publish_and_place(id);
        }
    }

    pub fn set_settings(&mut self, settings: Settings) {
        self.settings = settings;
        if self.desktops.is_some() {
            self.tell(ToTap::Settings(settings));
        }
    }

    pub fn set_monitors(&mut self, monitors: Vec<Rect>) {
        if self.monitors != monitors {
            self.monitors.clone_from(&monitors);
            if self.desktops.is_some() {
                self.tell(ToTap::Monitors(monitors));
            }
        }
    }

    /// `None` if it has none, or didn't answer: then it keeps the one it had.
    pub fn set_icon(&mut self, window: WindowId, icon: Option<Icon>) {
        let Some(tracked) = self.windows.get_mut(&window) else {
            return;
        };
        let Some(icon) = icon else {
            if tracked.icon.is_none()
                && let Some(asked) = tracked.icon_asked
                && let Some(wait) = ICON_AGAIN.get(tracked.icon_tries)
            {
                tracked.icon_again = Some(asked + *wait);
                tracked.icon_tries += 1;
            }
            return;
        };
        let known = self.icons.iter().find(|(_, i)| *i == icon);
        let id = match known.map(|(id, _)| *id) {
            Some(id) => id,
            None => {
                let id = IconId(self.next_icon);
                self.next_icon = self.next_icon.wrapping_add(1);
                self.icons.push((id, icon.clone()));
                self.tell(ToTap::Icon(id, icon));
                id
            }
        };
        if let Some(tracked) = self.windows.get_mut(&window) {
            tracked.icon = Some(id);
        }
        self.publish_and_place(window);
        self.drop_unused_icons();
    }

    /// Everything told so far, for someone who starts listening now: the icons, then a
    /// [`ToTap::Snapshot`]. Nothing until the desktops are known, as nothing has been told then.
    pub fn replay(&self) -> Vec<ToTap> {
        let Some((current_desktop, desktop_count)) = self.desktops else {
            return Vec::new();
        };
        let icons = self.icons.iter();
        let mut out: Vec<ToTap> = icons.map(|(id, i)| ToTap::Icon(*id, i.clone())).collect();
        let order = self.sent_order();
        let windows = order.iter().filter_map(|id| self.windows.get(id)?.sent.clone());
        out.push(ToTap::Snapshot(State {
            settings: self.settings,
            current_desktop,
            desktop_count,
            monitors: self.monitors.clone(),
            foreground: self.sent_foreground(),
            windows: windows.collect(),
        }));
        out
    }

    /// When to call [`flush`](Self::flush) next, if nothing else happens.
    pub fn deadline(&self) -> Option<Instant> {
        let locate = self.windows.values().filter_map(|t| t.locate);
        let icons = self.windows.values().filter_map(|t| t.icon_again);
        locate
            .map(|(at, _)| at)
            .chain(icons)
            .chain(self.due)
            .chain(self.titles_due)
            .min()
    }

    /// Does what is due, and returns all that came up since the last time.
    pub fn flush(&mut self, now: Instant, look: &impl Look) -> Vec<Output> {
        if self.due.is_some_and(|due| due <= now) {
            self.due = None;
            self.last = Some(now);
            let dirty = std::mem::take(&mut self.dirty);
            for window in dirty {
                self.inspect(window, now, look);
            }
            if std::mem::take(&mut self.order_dirty) {
                self.reorder(look.order());
            }
            self.activated(now, look.foreground());
        }
        if self.titles_due.is_some_and(|due| due <= now) {
            self.titles_due = None;
            self.last_titles = Some(now);
            for window in std::mem::take(&mut self.renamed) {
                self.inspect(window, now, look);
                self.refresh_icon(window, now);
            }
        }
        for (window, tracked) in &mut self.windows {
            if let Some((at, tries)) = tracked.locate
                && at <= now
            {
                tracked.locate = LOCATE_AGAIN.get(tries).map(|wait| (now + *wait, tries + 1));
                self.out.push(Output::Locate(*window));
            }
            if tracked.icon_again.is_some_and(|at| at <= now) {
                tracked.icon_again = None;
                tracked.icon_asked = Some(now);
                self.out.push(Output::FetchIcon(*window));
            }
        }
        std::mem::take(&mut self.out)
    }

    fn tell(&mut self, message: ToTap) {
        self.out.push(Output::Tell(message));
    }

    fn inspect(&mut self, window: WindowId, now: Instant, look: &impl Look) {
        let Some(facts) = look.facts(window) else {
            return self.destroyed(window);
        };
        let verdict = judge(&facts);
        if verdict == Verdict::No {
            return self.forget(window);
        }
        match self.windows.get_mut(&window) {
            Some(tracked) => {
                if !facts.minimized {
                    tracked.rect = facts.rect;
                }
                tracked.facts = facts;
                tracked.verdict = verdict;
                if tracked.presence.is_none() && tracked.locate.is_none() {
                    // It gave up, but things have changed since.
                    tracked.locate = Some((now + LOCATE_AGAIN[2], LOCATE_AGAIN.len()));
                }
            }
            None => {
                let tracked = Tracked {
                    rect: facts.rect,
                    facts,
                    verdict,
                    presence: None,
                    locate: Some((now + LOCATE_AGAIN[0], 1)),
                    icon: None,
                    icon_asked: None,
                    icon_again: None,
                    icon_tries: 0,
                    sent: None,
                };
                self.windows.insert(window, tracked);
                self.located.insert(window);
                self.out.push(Output::Locate(window));
            }
        }
        if verdict == Verdict::Yes
            && let Some(tracked) = self.windows.get_mut(&window)
            && tracked.icon_asked.is_none()
        {
            tracked.icon_asked = Some(now);
            self.out.push(Output::FetchIcon(window));
        }
        self.publish_and_place(window);
    }

    fn refresh_icon(&mut self, window: WindowId, now: Instant) {
        if let Some(tracked) = self.windows.get_mut(&window)
            && tracked.icon_asked.is_some_and(|t| now >= t + ICON_AGE)
        {
            tracked.icon_asked = Some(now);
            self.out.push(Output::FetchIcon(window));
        }
    }

    /// No longer a window, though it may become one again.
    fn forget(&mut self, window: WindowId) {
        if let Some(tracked) = self.windows.remove(&window) {
            if tracked.sent.is_some() {
                self.tell(ToTap::WindowRemove(window));
            }
            self.drop_unused_icons();
        }
    }

    fn destroyed(&mut self, window: WindowId) {
        self.dirty.remove(&window);
        self.renamed.remove(&window);
        self.forget(window);
        if self.located.remove(&window) {
            self.out.push(Output::Closed(window));
        }
    }

    fn reorder(&mut self, order: Vec<WindowId>) {
        // Should an event have got lost.
        let existing: HashSet<WindowId> = order.iter().copied().collect();
        let gone: Vec<WindowId> = self.located.difference(&existing).copied().collect();
        for window in gone {
            self.destroyed(window);
        }
        let before = self.sent_order();
        self.order = order;
        let after = self.sent_order();
        if before != after {
            self.tell(ToTap::ZOrder(after));
        }
    }

    /// The windows the minimap shows, topmost first. New ones come before those whose place is
    /// known.
    fn sent_order(&self) -> Vec<WindowId> {
        let is_sent = |id: &&WindowId| self.windows.get(id).is_some_and(|t| t.sent.is_some());
        let known: HashSet<&WindowId> = self.order.iter().collect();
        let mut new: Vec<WindowId> = self
            .windows
            .keys()
            .filter(|id| !known.contains(id))
            .filter(is_sent)
            .copied()
            .collect();
        new.sort();
        new.extend(self.order.iter().filter(is_sent));
        new
    }

    fn activated(&mut self, now: Instant, foreground: Foreground) {
        let foreground = match foreground {
            Foreground::Window(id) => Some(id),
            Foreground::Nothing => None,
            Foreground::Shell => return,
        };
        if self.foreground == foreground {
            return;
        }
        self.foreground = foreground;
        self.tell_foreground();
        if let Some(id) = foreground {
            self.refresh_icon(id, now);
        }
    }

    fn sent_foreground(&self) -> Option<WindowId> {
        self.foreground
            .filter(|id| self.windows.get(id).is_some_and(|t| t.sent.is_some()))
    }

    fn tell_foreground(&mut self) {
        if self.desktops.is_some() {
            self.tell(ToTap::Foreground(self.sent_foreground()));
        }
    }

    /// What the minimap should show for a window, if anything.
    fn describe(&self, id: WindowId) -> Option<Window> {
        let (current, _) = self.desktops?;
        let Tracked {
            facts,
            verdict,
            rect,
            presence,
            icon,
            ..
        } = self.windows.get(&id)?;
        let presence = presence.clone()?;
        let shown = *verdict == Verdict::Yes && !is_suspended(facts, &presence, current);
        shown.then(|| Window {
            id,
            rect: *rect,
            presence,
            minimized: facts.minimized,
            icon: *icon,
            title: facts.title.clone(),
        })
    }

    /// Tells the minimap if it doesn't know yet. Returns whether the window is new to it.
    fn publish(&mut self, id: WindowId) -> bool {
        if self.desktops.is_none() {
            return false;
        }
        let new = self.describe(id);
        let Some(tracked) = self.windows.get_mut(&id) else {
            return false;
        };
        if tracked.sent == new {
            return false;
        }
        let before = std::mem::replace(&mut tracked.sent, new.clone());
        let added = before.is_none();
        self.tell(match new {
            Some(window) => ToTap::WindowUpsert(window),
            None => ToTap::WindowRemove(id),
        });
        added
    }

    fn publish_and_place(&mut self, id: WindowId) {
        if self.publish(id) {
            let order = self.sent_order();
            // New ones start on top anyway.
            if order.first() != Some(&id) {
                self.tell(ToTap::ZOrder(order));
            }
            if self.foreground == Some(id) {
                self.tell_foreground();
            }
        }
    }

    fn snapshot(&mut self) {
        let Some((current_desktop, desktop_count)) = self.desktops else {
            return;
        };
        let ids: Vec<WindowId> = self.tracked().collect();
        for id in ids {
            let window = self.describe(id);
            if let Some(tracked) = self.windows.get_mut(&id) {
                tracked.sent = window;
            }
        }
        let order = self.sent_order();
        let windows = order.iter().filter_map(|id| self.describe(*id)).collect();
        self.tell(ToTap::Snapshot(State {
            settings: self.settings,
            current_desktop,
            desktop_count,
            monitors: self.monitors.clone(),
            foreground: self.sent_foreground(),
            windows,
        }));
    }

    fn drop_unused_icons(&mut self) {
        let used: HashSet<IconId> = self.windows.values().filter_map(|t| t.icon).collect();
        let out = &mut self.out;
        self.icons.retain(|(id, _)| {
            let keep = used.contains(id);
            if !keep {
                out.push(Output::Tell(ToTap::IconRemove(*id)));
            }
            keep
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filter::Cloak;
    use deskgrid_core::DesktopSet;
    use deskgrid_ipc::Mirror;

    /// A made-up desktop. Counts the looks.
    #[derive(Default)]
    struct Fake {
        windows: Vec<(WindowId, Facts)>,
        foreground: Option<WindowId>,
        shell: bool,
        looks: std::cell::Cell<usize>,
    }

    impl Look for Fake {
        fn facts(&self, window: WindowId) -> Option<Facts> {
            self.looks.set(self.looks.get() + 1);
            let found = self.windows.iter().find(|(id, _)| *id == window);
            found.map(|(_, f)| f.clone())
        }
        fn order(&self) -> Vec<WindowId> {
            self.windows.iter().map(|(id, _)| *id).collect()
        }
        fn foreground(&self) -> Foreground {
            match self.foreground {
                _ if self.shell => Foreground::Shell,
                Some(id) => Foreground::Window(id),
                None => Foreground::Nothing,
            }
        }
    }

    struct Test {
        model: Model,
        fake: Fake,
        now: Instant,
        mirror: Mirror,
        /// What came out last, without the messages.
        asked: Vec<Output>,
        told: Vec<ToTap>,
    }

    fn on(desktop: u32) -> Option<Presence> {
        Some(Presence::On(DesktopSet::one(desktop)))
    }

    fn facts(title: &str) -> Facts {
        Facts {
            class: "App".into(),
            title: title.into(),
            rect: Rect::new(0, 0, 800, 600),
            visible: true,
            caption: true,
            ..Facts::default()
        }
    }

    const A: WindowId = WindowId(1);
    const B: WindowId = WindowId(2);

    impl Test {
        /// Two windows on desktop 0, A on top.
        fn new() -> Self {
            let mut t = Self {
                model: Model::new(Settings::default()),
                fake: Fake {
                    windows: vec![(A, facts("a")), (B, facts("b"))],
                    ..Fake::default()
                },
                now: Instant::now(),
                mirror: Mirror::default(),
                asked: vec![],
                told: vec![],
            };
            t.model.rescan(t.now, &t.fake);
            t.flush();
            assert_eq!(t.asked.len(), 4, "desktop and icon of each");
            assert!(t.told.is_empty(), "the desktops aren't known yet");
            t.model.set_presence(A, on(0));
            t.model.set_presence(B, on(0));
            t.model.set_desktops(0, 6);
            t.flush();
            assert!(matches!(t.told[..], [ToTap::Snapshot(_)]));
            assert_eq!(t.order(), [A, B]);
            t
        }

        fn flush(&mut self) {
            self.told.clear();
            self.asked.clear();
            for output in self.model.flush(self.now, &self.fake) {
                match output {
                    Output::Tell(message) => {
                        self.mirror.apply(&message);
                        self.told.push(message);
                    }
                    other => self.asked.push(other),
                }
            }
        }

        fn event(&mut self, event: Event, window: WindowId) {
            self.model.event(event, window, self.now);
        }

        /// Until the next deadline, if there is one.
        fn sleep(&mut self) -> Option<Duration> {
            let deadline = self.model.deadline()?;
            let slept = deadline.saturating_duration_since(self.now);
            self.now += slept;
            self.flush();
            Some(slept)
        }

        fn rest(&mut self) {
            self.now += Duration::from_secs(60);
            self.flush();
            assert_eq!(self.model.deadline(), None, "idle");
        }

        fn facts(&mut self, window: WindowId) -> &mut Facts {
            let mut windows = self.fake.windows.iter_mut();
            &mut windows.find(|(id, _)| *id == window).unwrap().1
        }

        fn order(&self) -> Vec<WindowId> {
            self.mirror.state().windows.iter().map(|w| w.id).collect()
        }
    }

    #[test]
    fn dragging_a_window_is_coalesced() {
        let mut t = Test::new();
        t.rest();
        t.fake.looks.set(0);
        let start = t.now;
        let mut told = 0;
        for i in 0..1000 {
            t.now = start + Duration::from_millis(i);
            t.facts(A).rect = Rect::new(i as i32, 0, 2000, 600);
            t.event(Event::Moved, A);
            t.flush();
            told += t.told.len();
        }
        assert!((25..35).contains(&told), "{told}");
        assert_eq!(t.fake.looks.get(), told);
        t.sleep();
        assert_eq!(t.mirror.window(A).unwrap().rect.left, 999, "the last one");
        assert_eq!(t.model.deadline(), None);
    }

    #[test]
    fn nothing_is_told_if_nothing_changed() {
        let mut t = Test::new();
        t.rest();
        for event in [Event::Moved, Event::Appeared, Event::Reordered] {
            t.event(event, A);
        }
        t.sleep();
        assert!(t.told.is_empty() && t.asked.is_empty());
        t.event(Event::Moved, WindowId(99));
        t.event(Event::Renamed, WindowId(99));
        t.event(Event::Vanished, WindowId(99));
        assert_eq!(t.model.deadline(), None, "nobody we know");
    }

    #[test]
    fn titles_change_slowly() {
        let mut t = Test::new();
        t.rest();
        t.facts(A).title = "1".into();
        t.event(Event::Renamed, A);
        assert_eq!(t.sleep(), Some(Duration::ZERO), "the first at once");
        assert_eq!(t.mirror.window(A).unwrap().title, "1");
        assert_eq!(t.asked, [Output::FetchIcon(A)], "maybe that changed too");
        t.facts(A).title = "2".into();
        t.event(Event::Renamed, A);
        assert_eq!(t.sleep(), Some(TITLE_INTERVAL));
        assert_eq!(t.mirror.window(A).unwrap().title, "2");
        assert!(t.asked.is_empty());
    }

    #[test]
    fn new_window() {
        let mut t = Test::new();
        t.rest();
        let c = WindowId(3);
        // Under A.
        t.fake.windows.insert(1, (c, facts("c")));
        t.event(Event::Appeared, c);
        t.sleep();
        assert_eq!(t.asked, [Output::Locate(c), Output::FetchIcon(c)]);
        assert!(t.told.is_empty());
        t.model.set_presence(c, None);
        t.sleep();
        assert_eq!(t.asked, [Output::Locate(c)], "asked again");
        t.model.set_presence(c, on(2));
        t.flush();
        assert_eq!(t.order(), [A, c, B]);
        t.rest();

        t.fake.windows.remove(1);
        t.event(Event::Destroyed, c);
        t.flush();
        assert_eq!(t.asked, [Output::Closed(c)]);
        assert_eq!(t.order(), [A, B]);
    }

    #[test]
    fn unlocatable_windows_are_given_up() {
        let mut t = Test::new();
        let c = WindowId(3);
        t.fake.windows.push((c, facts("c")));
        t.event(Event::Appeared, c);
        let mut asked = 0;
        while t.sleep().is_some() {
            asked += t.asked.iter().filter(|o| **o == Output::Locate(c)).count();
            assert!(asked < 10);
        }
        assert_eq!(asked, 1 + LOCATE_AGAIN.len());
    }

    #[test]
    fn lost_destroy_events() {
        let mut t = Test::new();
        t.fake.windows.remove(0);
        t.event(Event::Reordered, B);
        t.sleep();
        assert_eq!(t.asked, [Output::Closed(A)]);
        assert_eq!(t.order(), [B]);
    }

    #[test]
    fn hidden_is_not_closed() {
        let mut t = Test::new();
        t.facts(A).visible = false;
        t.event(Event::Vanished, A);
        t.sleep();
        assert!(t.asked.is_empty());
        assert_eq!(t.order(), [B]);
        t.event(Event::Destroyed, A);
        t.flush();
        assert_eq!(t.asked, [Output::Closed(A)]);
    }

    #[test]
    fn stacking_order_and_focus() {
        let mut t = Test::new();
        t.fake.windows.reverse();
        t.fake.foreground = Some(B);
        t.event(Event::Activated, B);
        t.sleep();
        assert_eq!(t.order(), [B, A]);
        assert_eq!(t.mirror.state().foreground, Some(B));
        t.fake.shell = true;
        t.event(Event::Activated, WindowId(50));
        t.sleep();
        assert_eq!(t.mirror.state().foreground, Some(B), "still");
        (t.fake.shell, t.fake.foreground) = (false, Some(WindowId(51)));
        t.event(Event::Activated, WindowId(51));
        t.sleep();
        assert_eq!(t.mirror.state().foreground, None, "nobody we know");
    }

    #[test]
    fn focus_of_a_new_window_is_told_once_it_is_shown() {
        let mut t = Test::new();
        let c = WindowId(3);
        t.fake.windows.insert(0, (c, facts("c")));
        t.fake.foreground = Some(c);
        t.event(Event::Activated, c);
        t.sleep();
        assert_eq!(t.mirror.state().foreground, None);
        t.model.set_presence(c, on(0));
        t.flush();
        assert_eq!(t.mirror.state().foreground, Some(c));
    }

    #[test]
    fn minimized_windows_keep_their_place() {
        let mut t = Test::new();
        let rect = t.facts(A).rect;
        (t.facts(A).rect, t.facts(A).minimized) = (Rect::new(-32000, -32000, -31840, -31972), true);
        t.event(Event::Vanished, A);
        t.sleep();
        let w = t.mirror.window(A).unwrap();
        assert!(w.minimized && w.rect == rect);
    }

    #[test]
    fn a_missing_icon_is_asked_for_again_a_few_times() {
        let mut t = Test::new();
        t.rest();
        let mut tries = 0;
        t.model.set_icon(A, None);
        while t.sleep().is_some() {
            assert_eq!(t.asked, [Output::FetchIcon(A)]);
            tries += 1;
            t.model.set_icon(A, None);
        }
        assert_eq!(tries, 3);
    }

    #[test]
    fn icons_are_shared_and_dropped() {
        let mut t = Test::new();
        let icon = |c| Some(Icon::new(1, 1, vec![c, 0, 0, 255]).unwrap());
        t.model.set_icon(A, icon(1));
        t.model.set_icon(B, icon(1));
        t.flush();
        let shared = t.mirror.window(A).unwrap().icon.unwrap();
        assert_eq!(t.mirror.window(B).unwrap().icon, Some(shared));
        let sent = |t: &Test| {
            t.told
                .iter()
                .filter(|m| matches!(m, ToTap::Icon(..)))
                .count()
        };
        assert_eq!(sent(&t), 1);

        t.model.set_icon(A, icon(2));
        t.model.set_icon(B, None);
        t.flush();
        assert_eq!(t.mirror.window(B).unwrap().icon, Some(shared), "kept");
        t.event(Event::Destroyed, B);
        t.flush();
        assert!(t.told.contains(&ToTap::IconRemove(shared)));
        assert!(t.mirror.icon(shared).is_none());
        t.model.set_icon(WindowId(99), icon(3));
        t.flush();
        assert_eq!(sent(&t), 0);
    }

    #[test]
    fn replayed_to_a_late_listener() {
        let mut t = Test::new();
        let late = |t: &Test| {
            let mut mirror = Mirror::default();
            for message in t.model.replay() {
                mirror.apply(&message);
            }
            mirror
        };
        assert!(Model::new(Settings::default()).replay().is_empty());
        t.model.set_icon(A, Some(Icon::new(1, 1, vec![1, 2, 3, 255]).unwrap()));
        t.fake.foreground = Some(B);
        t.event(Event::Activated, B);
        t.facts(B).minimized = true;
        t.event(Event::Vanished, B);
        t.model.set_desktops(2, 6);
        t.sleep();
        let mirror = late(&t);
        assert_eq!(mirror.state(), t.mirror.state());
        let icon = mirror.window(A).unwrap().icon.unwrap();
        assert_eq!(mirror.icon(icon), t.mirror.icon(icon));
        assert_eq!(mirror.state().current_desktop, 2);
    }

    #[test]
    fn store_apps_vanish_when_suspended() {
        let mut t = Test::new();
        let facts = t.facts(A);
        (facts.class, facts.cloak) = (crate::filter::STORE_APP.into(), Cloak::Shell);
        t.event(Event::Vanished, A);
        t.sleep();
        assert_eq!(t.order(), [B]);
        t.model.set_desktops(1, 6);
        t.flush();
        assert_eq!(t.order(), [A, B], "can't tell from here, and in place");
    }

    #[test]
    fn title_makes_it_a_window() {
        let mut t = Test::new();
        let c = WindowId(3);
        let nameless = Facts {
            caption: false,
            ..facts("")
        };
        t.fake.windows.push((c, nameless));
        t.event(Event::Appeared, c);
        t.sleep();
        t.model.set_presence(c, on(0));
        t.flush();
        assert_eq!(t.order(), [A, B]);
        t.facts(c).title = "now".into();
        t.event(Event::Renamed, c);
        t.sleep();
        assert_eq!(t.order(), [A, B, c]);
    }
}
