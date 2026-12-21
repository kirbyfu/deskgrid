//! Which window to focus after a switch.

use std::collections::HashMap;

use crate::{DesktopMap, WindowId};

/// Remembers the last active window of each desktop. Sending or copying a window to a desktop, or
/// taking it along, counts as activating it there; pinning it doesn't.
#[derive(Debug, Clone, Default)]
pub struct FocusMemory {
    last: HashMap<u32, WindowId>,
}

impl FocusMemory {
    /// `window` became active while `desktop` was current.
    pub fn activated(&mut self, desktop: u32, window: WindowId) {
        self.last.insert(desktop, window);
    }

    /// Must be called: Windows reuses window handles.
    pub fn closed(&mut self, window: WindowId) {
        self.last.retain(|_, w| *w != window);
    }

    /// The window to focus on `desktop`: the last active one, otherwise the topmost.
    ///
    /// `candidates` are the windows on that desktop that can take focus (not minimized), topmost
    /// first. A remembered window that isn't among them has been moved away or minimized, and is
    /// passed over but not forgotten.
    pub fn pick(&self, desktop: u32, candidates: &[WindowId]) -> Option<WindowId> {
        self.last
            .get(&desktop)
            .filter(|w| candidates.contains(w))
            .or_else(|| candidates.first())
            .copied()
    }

    pub fn remap(&mut self, map: &DesktopMap) {
        self.last = std::mem::take(&mut self.last)
            .into_iter()
            .filter_map(|(d, w)| Some((map.get(d)?, w)))
            .collect();
    }
}

/// What has the focus right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focused {
    /// A program's window the user can see. For dialogs, the window they belong to.
    Window(WindowId),
    /// The Start menu, Quick Settings and the like: they keep the focus while they are open.
    Popup,
    /// The wallpaper, the taskbar or nothing.
    Shell,
    /// A window on another desktop.
    Hidden,
}

/// Why the focus may have to change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum After {
    /// One of our switches, also with a window taken along. That one is the remembered window.
    Switch,
    /// The focused window was sent away.
    Send,
}

/// The focus policy: which window to focus, or `None` to leave the focus alone.
///
/// Like Dexpot (see `docs/dexpot-focus.md` in the git history), each desktop gets its remembered window focused on
/// arrival, even if a window that is on several desktops had the focus before the switch or the
/// shell prefers another one. Unlike Dexpot, if that window is gone or minimised, or the focused
/// one was sent away, the topmost takes its place, as keys would otherwise go nowhere.
///
/// `candidates` as for [`FocusMemory::pick`].
pub fn correction(
    after: After,
    focused: Focused,
    memory: &FocusMemory,
    desktop: u32,
    candidates: &[WindowId],
) -> Option<WindowId> {
    match focused {
        Focused::Popup => None,
        Focused::Window(window) => memory
            .last
            .get(&desktop)
            .filter(|w| after == After::Switch && **w != window && candidates.contains(w))
            .copied(),
        Focused::Shell | Focused::Hidden => memory.pick(desktop, candidates),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: WindowId = WindowId(1);
    const B: WindowId = WindowId(2);

    #[test]
    fn last_active_then_topmost() {
        let mut f = FocusMemory::default();
        assert_eq!(f.pick(0, &[A, B]), Some(A));
        f.activated(0, B);
        assert_eq!(f.pick(0, &[A, B]), Some(B));
        assert_eq!(f.pick(0, &[A]), Some(A), "B moved away");
        assert_eq!(f.pick(0, &[]), None);
        assert_eq!(f.pick(1, &[A, B]), Some(A), "other desktops are unaffected");
        f.closed(B);
        assert_eq!(f.pick(0, &[A, B]), Some(A), "a reused handle isn't B");
    }

    #[test]
    fn follows_renumbering() {
        let mut f = FocusMemory::default();
        f.activated(1, A);
        f.activated(2, B);
        f.remap(&DesktopMap::between(&['a', 'b', 'c'], &['a', 'c']));
        assert_eq!(f.pick(1, &[A, B]), Some(B));
    }

    #[test]
    fn steps_in_only_when_the_focus_is_lost() {
        let mut f = FocusMemory::default();
        f.activated(0, B);
        for after in [After::Switch, After::Send] {
            let fix = |focused, candidates| correction(after, focused, &f, 0, candidates);
            assert_eq!(fix(Focused::Window(B), &[A, B]), None);
            assert_eq!(fix(Focused::Popup, &[A, B]), None);
            assert_eq!(fix(Focused::Shell, &[A, B]), Some(B));
            assert_eq!(fix(Focused::Hidden, &[A]), Some(A));
            assert_eq!(fix(Focused::Hidden, &[]), None);
        }
    }

    #[test]
    fn the_remembered_window_beats_a_shared_one_after_a_switch() {
        let mut f = FocusMemory::default();
        f.activated(0, B);
        let on_a = Focused::Window(A);
        assert_eq!(correction(After::Switch, on_a, &f, 0, &[A, B]), Some(B));
        assert_eq!(correction(After::Send, on_a, &f, 0, &[A, B]), None);
        assert_eq!(
            correction(After::Switch, on_a, &f, 0, &[A]),
            None,
            "B was minimised"
        );
        assert_eq!(
            correction(After::Switch, on_a, &f, 1, &[A, B]),
            None,
            "no memory"
        );
    }
}
