//! Which desktops each window belongs to, including copies.
//!
//! Windows keeps every window on exactly one desktop (or pinned to all). A "copied" window belongs
//! to several, and is moved around so that it's always on the desktop being looked at. So for each
//! window this tracks both where it *belongs* and where it *is*.
//!
//! Methods that change where a window belongs return what to ask of Windows. After each move that
//! succeeds call [`moved`](Membership::moved), after one that fails
//! [`move_failed`](Membership::move_failed).

use std::collections::BTreeMap;

use crate::{DesktopMap, DesktopSet, Presence, WindowId};

#[derive(Debug, Clone)]
struct Entry {
    /// Never empty. For pinned windows just `{actual}`, as pinning drops the copies.
    desktops: DesktopSet,
    actual: u32,
    pinned: bool,
}

/// What to ask of Windows for one window: unpin first, then move.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Steps {
    pub unpin: bool,
    pub move_to: Option<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct Membership {
    windows: BTreeMap<WindowId, Entry>,
}

impl Membership {
    /// Reports where Windows says a window is now, and adds it if it's new.
    ///
    /// Pass a freshly queried desktop, not one from a queued event: an outdated location would
    /// look like the user moving the window.
    ///
    /// If a window turns up on another desktop, something else (Task View, the app itself) moved
    /// it, as our own moves are reported through [`moved`](Membership::moved). A normal window
    /// simply belongs there now. A copied window trades the desktop it was on for the new one and
    /// keeps its other copies.
    pub fn observe(&mut self, window: WindowId, actual: u32) {
        let entry = self.windows.entry(window).or_insert_with(|| Entry {
            desktops: DesktopSet::one(actual),
            actual,
            pinned: false,
        });
        if entry.actual == actual {
            return;
        }
        if entry.pinned {
            entry.desktops = DesktopSet::one(actual);
        } else if entry.desktops.remove(entry.actual) {
            entry.desktops.insert(actual);
        } else if !entry.desktops.contains(actual) {
            // It wasn't where it belonged to begin with: go by what Windows says.
            entry.desktops = DesktopSet::one(actual);
        }
        entry.actual = actual;
    }

    /// A move we asked for succeeded.
    pub fn moved(&mut self, window: WindowId, to: u32) {
        match self.windows.get_mut(&window) {
            Some(e) if e.desktops.contains(to) => e.actual = to,
            _ => self.observe(window, to),
        }
    }

    /// A move we asked for failed: the window belongs where it is, and nowhere else.
    pub fn move_failed(&mut self, window: WindowId) {
        if let Some(e) = self.windows.get_mut(&window) {
            e.desktops = DesktopSet::one(e.actual);
        }
    }

    /// The window was pinned or unpinned, by us or through Task View. Either way its copies end.
    pub fn set_pinned(&mut self, window: WindowId, pinned: bool) {
        if let Some(e) = self.windows.get_mut(&window)
            && e.pinned != pinned
        {
            e.pinned = pinned;
            e.desktops = DesktopSet::one(e.actual);
        }
    }

    /// Makes `desktop` the only one the window belongs to, unpinning it if needed.
    pub fn send(&mut self, window: WindowId, desktop: u32) -> Steps {
        let Some(e) = self.windows.get_mut(&window) else {
            return Steps::default();
        };
        let unpin = std::mem::take(&mut e.pinned);
        e.desktops = DesktopSet::one(desktop);
        Steps {
            unpin,
            // Where an unpinned window lands is up to Windows, so always place it explicitly.
            move_to: (unpin || e.actual != desktop).then_some(desktop),
        }
    }

    /// Adds `desktop` to the ones the window belongs to. Returns false if it was there already
    /// (or pinned, so everywhere). The window only moves once `desktop` is switched to.
    pub fn copy(&mut self, window: WindowId, desktop: u32) -> bool {
        self.windows
            .get_mut(&window)
            .is_some_and(|e| !e.pinned && e.desktops.insert(desktop))
    }

    /// The window comes along on a switch to `desktop`. A copied window moves only the copy in
    /// front of the user, the others stay. Pinned windows come along by themselves.
    pub fn take_along(&mut self, window: WindowId, desktop: u32) -> Steps {
        let Some(e) = self.windows.get_mut(&window) else {
            return Steps::default();
        };
        if e.pinned || e.actual == desktop {
            return Steps::default();
        }
        e.desktops.remove(e.actual);
        e.desktops.insert(desktop);
        Steps {
            unpin: false,
            move_to: Some(desktop),
        }
    }

    pub fn closed(&mut self, window: WindowId) {
        self.windows.remove(&window);
    }

    pub fn windows(&self) -> Vec<WindowId> {
        self.windows.keys().copied().collect()
    }

    /// The windows that belong to more than one desktop.
    pub fn copied(&self) -> Vec<WindowId> {
        self.windows
            .iter()
            .filter(|(_, e)| !e.pinned && e.desktops.as_slice().len() > 1)
            .map(|(id, _)| *id)
            .collect()
    }

    /// The windows to move to `desktop` before switching to it, or as soon as possible after
    /// Windows switched to it by itself.
    pub fn needed_on(&self, desktop: u32) -> Vec<WindowId> {
        self.windows
            .iter()
            .filter(|(_, e)| !e.pinned && e.actual != desktop && e.desktops.contains(desktop))
            .map(|(id, _)| *id)
            .collect()
    }

    /// Follows a change to Windows' desktop list. `fallback` is the desktop, in the new numbering,
    /// that took in the windows of a closed one.
    ///
    /// A window whose only desktop was closed belongs to `fallback`. A copied window just loses
    /// that copy; since Windows still puts it on `fallback`, the result lists the moves that
    /// bring such windows back to a desktop they belong to.
    ///
    /// Call this before `observe`-ing any window with the new numbering.
    pub fn remap(&mut self, map: &DesktopMap, fallback: u32) -> Vec<(WindowId, u32)> {
        let mut moves = Vec::new();
        for (id, e) in &mut self.windows {
            e.actual = map.get(e.actual).unwrap_or(fallback);
            e.desktops = e
                .desktops
                .as_slice()
                .iter()
                .filter_map(|&d| map.get(d))
                .collect();
            if e.desktops.is_empty() || e.pinned {
                e.desktops = DesktopSet::one(e.actual);
            }
            if !e.desktops.contains(e.actual) {
                moves.push((*id, e.desktops.as_slice()[0]));
            }
        }
        moves
    }

    /// Where the window belongs, or `None` if it isn't known.
    pub fn presence(&self, window: WindowId) -> Option<Presence> {
        self.windows.get(&window).map(|e| match e.pinned {
            true => Presence::Pinned,
            false => Presence::On(e.desktops.clone()),
        })
    }

    /// The one desktop the window is really on (the last known one if pinned).
    pub fn actual(&self, window: WindowId) -> Option<u32> {
        self.windows.get(&window).map(|e| e.actual)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: WindowId = WindowId(1);

    fn with_copies(actual: u32, copies: &[u32]) -> Membership {
        let mut m = Membership::default();
        m.observe(W, actual);
        for &d in copies {
            assert!(m.copy(W, d));
        }
        m
    }

    fn on(m: &Membership) -> Vec<u32> {
        match m.presence(W).unwrap() {
            Presence::On(set) => set.as_slice().to_vec(),
            Presence::Pinned => panic!("pinned"),
        }
    }

    #[test]
    fn copies_follow_switches() {
        let mut m = with_copies(0, &[2]);
        assert!(!m.copy(W, 2), "no toggling");
        assert_eq!(m.copied(), [W]);
        assert_eq!(m.needed_on(0), []);
        assert_eq!(m.needed_on(1), []);
        assert_eq!(m.needed_on(2), [W]);
        m.moved(W, 2);
        assert_eq!(on(&m), [0, 2]);
        assert_eq!(m.needed_on(2), []);
        assert_eq!(m.needed_on(0), [W]);
    }

    #[test]
    fn send_collapses_copies() {
        let mut m = with_copies(0, &[2, 3]);
        assert_eq!(m.send(W, 2).move_to, Some(2));
        m.moved(W, 2);
        assert_eq!(on(&m), [2]);
        assert_eq!(m.needed_on(0), []);
        assert_eq!(m.copied(), []);

        // Sending it to where it already is still ends the copies, but moves nothing.
        let mut m = with_copies(0, &[2]);
        assert_eq!(m.send(W, 0), Steps::default());
        assert_eq!(on(&m), [0]);
    }

    #[test]
    fn pinning() {
        let mut m = with_copies(0, &[2]);
        m.set_pinned(W, true);
        assert_eq!(m.presence(W), Some(Presence::Pinned));
        assert_eq!(m.needed_on(2), []);
        assert!(!m.copy(W, 3));
        assert_eq!(m.take_along(W, 1), Steps::default());
        let steps = m.send(W, 0);
        assert!(steps.unpin);
        assert_eq!(steps.move_to, Some(0), "placed explicitly after unpinning");
        assert_eq!(on(&m), [0]);
        // Windows' own "unpinned" event arriving afterwards changes nothing.
        m.set_pinned(W, false);
        assert_eq!(on(&m), [0]);
    }

    #[test]
    fn moved_through_task_view() {
        let mut m = with_copies(0, &[]);
        m.observe(W, 4);
        assert_eq!(on(&m), [4]);

        let mut m = with_copies(0, &[2]);
        m.observe(W, 4);
        assert_eq!(on(&m), [2, 4]);
        assert_eq!(m.needed_on(2), [W]);

        // Onto its other copy: gone from where it was.
        let mut m = with_copies(0, &[2, 3]);
        m.observe(W, 2);
        assert_eq!(on(&m), [2, 3]);
    }

    #[test]
    fn a_failed_move_leaves_no_phantom_copies() {
        let mut m = with_copies(0, &[2]);
        m.send(W, 3);
        m.observe(W, 0); // an unrelated event before the move was carried out
        assert_eq!(on(&m), [3]);
        m.move_failed(W);
        assert_eq!(on(&m), [0]);
    }

    #[test]
    fn taking_along_moves_only_the_copy_in_front() {
        let mut m = with_copies(0, &[4]);
        for d in [1, 2] {
            assert_eq!(m.take_along(W, d).move_to, Some(d));
            m.moved(W, d);
        }
        assert_eq!(on(&m), [2, 4]);
    }

    #[test]
    fn closing_a_desktop_renumbers() {
        let map = DesktopMap::between(&['a', 'b', 'c', 'd'], &['a', 'c', 'd']);

        let mut m = with_copies(3, &[]);
        assert_eq!(m.remap(&map, 0), []);
        assert_eq!((on(&m), m.actual(W)), (vec![2], Some(2)));

        let mut m = with_copies(1, &[]);
        assert_eq!(m.remap(&map, 0), []);
        assert_eq!(
            on(&m),
            [0],
            "its only desktop closed: it lives on the fallback"
        );

        let mut m = with_copies(1, &[3]);
        assert_eq!(m.remap(&map, 0), [(W, 2)]);
        assert_eq!(on(&m), [2]);
        m.observe(W, 0); // still reported on the fallback before our move
        assert_eq!(on(&m), [2]);
        m.moved(W, 2);
        assert_eq!((on(&m), m.actual(W)), (vec![2], Some(2)));
    }

    #[test]
    fn reordering_desktops() {
        let mut m = with_copies(0, &[2]);
        let map = DesktopMap::between(&['a', 'b', 'c'], &['c', 'a', 'b']);
        assert_eq!(m.remap(&map, 0), []);
        assert_eq!((on(&m), m.actual(W)), (vec![0, 1], Some(1)));
    }

    #[test]
    fn closed_windows_are_forgotten() {
        let mut m = with_copies(0, &[2]);
        m.closed(W);
        assert_eq!(m.needed_on(2), []);
        assert_eq!(m.send(W, 2), Steps::default());
        m.observe(W, 1); // handle reused
        assert_eq!(on(&m), [1]);
    }
}
