//! The shared state, kept the same on both sides by applying the same messages.

use std::collections::{HashMap, HashSet};

use deskgrid_core::colour::{self, Rgb};
use deskgrid_core::minimap::{Layout, LayoutInput, WindowInput};
use deskgrid_core::{DesktopSet, Presence, Rect, WindowId};

use crate::{Icon, IconId, State, ToTap, Window};

/// What a window would be like after a drop: used to lay out the minimap while dragging.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moved {
    pub window: WindowId,
    pub rect: Rect,
    /// The only desktop it's on then, or `None` if its desktops stay the same.
    pub desktop: Option<u32>,
}

/// The app applies every message before sending it, and need not send it if nothing changed. The
/// DLL applies what it receives, and redraws if something changed.
#[derive(Debug, Clone, Default)]
pub struct Mirror {
    state: State,
    icons: HashMap<IconId, (Icon, Option<Rgb>)>,
    ready: bool,
}

/// Replaces a value and says whether that made a difference.
fn set<T: PartialEq + Clone>(slot: &mut T, value: &T) -> bool {
    let changed = slot != value;
    if changed {
        slot.clone_from(value);
    }
    changed
}

impl Mirror {
    /// Returns whether anything changed. Messages that make no sense, such as removing an unknown
    /// window, are ignored.
    pub fn apply(&mut self, message: &ToTap) -> bool {
        let state = &mut self.state;
        match message {
            ToTap::Hello { .. } | ToTap::Shutdown | ToTap::Test(_) => false,
            ToTap::Snapshot(new) => {
                let mut new = new.clone();
                let mut seen = HashSet::new();
                new.windows.retain(|w| seen.insert(w.id));
                let first = !std::mem::replace(&mut self.ready, true);
                set(state, &new) || first
            }
            ToTap::WindowUpsert(window) => {
                match state.windows.iter_mut().find(|w| w.id == window.id) {
                    Some(known) => set(known, window),
                    None => {
                        state.windows.insert(0, window.clone());
                        true
                    }
                }
            }
            ToTap::WindowRemove(id) => {
                let before = state.windows.len();
                state.windows.retain(|w| w.id != *id);
                let was_foreground = state.foreground.take_if(|f| f == id).is_some();
                was_foreground || state.windows.len() != before
            }
            ToTap::ZOrder(order) => {
                let mut rank = HashMap::new();
                for (i, id) in order.iter().enumerate() {
                    rank.entry(*id).or_insert(i);
                }
                // Windows missing from the list go to the bottom, in their old order.
                let key = |w: &Window| rank.get(&w.id).copied().unwrap_or(usize::MAX);
                let changed = !state.windows.is_sorted_by_key(key);
                state.windows.sort_by_key(key);
                changed
            }
            ToTap::Foreground(id) => set(&mut state.foreground, id),
            ToTap::CurrentDesktop(desktop) => set(&mut state.current_desktop, desktop),
            ToTap::DesktopCount(count) => set(&mut state.desktop_count, count),
            ToTap::Monitors(monitors) => set(&mut state.monitors, monitors),
            ToTap::Settings(settings) => set(&mut state.settings, settings),
            ToTap::Icon(id, icon) => {
                if self.icons.get(id).is_some_and(|(known, _)| known == icon) {
                    return false;
                }
                let main = colour::main_colour(icon.rgba());
                self.icons.insert(*id, (icon.clone(), main));
                true
            }
            ToTap::IconRemove(id) => self.icons.remove(id).is_some(),
        }
    }

    /// False until the first snapshot, when there's nothing sensible to show yet.
    pub fn is_ready(&self) -> bool {
        self.ready
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    pub fn window(&self, id: WindowId) -> Option<&Window> {
        self.state.windows.iter().find(|w| w.id == id)
    }

    pub fn icon(&self, id: IconId) -> Option<&Icon> {
        self.icons.get(&id).map(|(icon, _)| icon)
    }

    /// The icon's main colour, for the soft tint.
    pub fn icon_colour(&self, id: IconId) -> Option<Rgb> {
        self.icons.get(&id).and_then(|(_, main)| *main)
    }

    /// The messages that bring a newly connected DLL up to date, after the hellos.
    pub fn replay(&self) -> impl Iterator<Item = ToTap> {
        self.icons
            .iter()
            .map(|(id, (icon, _))| ToTap::Icon(*id, icon.clone()))
            .chain([ToTap::Snapshot(self.state.clone())])
    }

    /// Lays out the minimap for a taskbar of this height (device pixels) and scale (1.0 at 96 DPI),
    /// as if `moved` had happened already. That window is also shown on top.
    pub fn layout(&self, taskbar_height: i32, scale: f32, moved: Option<&Moved>) -> Layout {
        let shown = self.state.windows.iter().filter(|w| !w.minimized);
        let is_moved = |w: &&Window| moved.is_some_and(|m| m.window == w.id);
        let destination = moved
            .and_then(|m| m.desktop)
            .map(|d| Presence::On(DesktopSet::one(d)));
        let windows: Vec<WindowInput> = moved
            .and_then(|m| Some((m, shown.clone().find(is_moved)?)))
            .map(|(m, w)| WindowInput {
                id: w.id,
                rect: m.rect,
                presence: destination.as_ref().unwrap_or(&w.presence),
            })
            .into_iter()
            .chain(shown.filter(|w| !is_moved(w)).map(|w| WindowInput {
                id: w.id,
                rect: w.rect,
                presence: &w.presence,
            }))
            .collect();
        Layout::new(&LayoutInput {
            taskbar_height,
            scale,
            grid: self.state.settings.grid,
            size: self.state.settings.minimap.size,
            desktop_count: self.state.desktop_count,
            monitors: &self.state.monitors,
            windows: &windows,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskgrid_core::{DesktopSet, Rect};

    fn window(id: u64) -> Window {
        Window {
            id: WindowId(id),
            rect: Rect::new(0, 0, 800, 600),
            presence: Presence::On(DesktopSet::one(0)),
            minimized: false,
            icon: None,
            title: String::new(),
        }
    }

    fn mirror(ids: &[u64]) -> Mirror {
        let mut m = Mirror::default();
        assert!(!m.is_ready());
        assert!(m.apply(&ToTap::Snapshot(State {
            windows: ids.iter().map(|&i| window(i)).collect(),
            ..State::default()
        })));
        m
    }

    fn order(m: &Mirror) -> Vec<u64> {
        m.state().windows.iter().map(|w| w.id.0).collect()
    }

    #[test]
    fn diffs_report_whether_anything_changed() {
        let mut m = mirror(&[]);
        assert!(m.is_ready());
        assert!(m.apply(&ToTap::WindowUpsert(window(1))));
        assert!(!m.apply(&ToTap::WindowUpsert(window(1))));
        assert!(m.apply(&ToTap::WindowUpsert(window(2))));
        assert_eq!(order(&m), [2, 1], "new windows start on top");
        let renamed = Window {
            title: "x".into(),
            ..window(1)
        };
        assert!(m.apply(&ToTap::WindowUpsert(renamed)));
        assert_eq!(order(&m), [2, 1], "updates keep the order");
        assert!(m.apply(&ToTap::Foreground(Some(WindowId(2)))));
        assert!(m.apply(&ToTap::WindowRemove(WindowId(2))));
        assert_eq!(m.state().foreground, None);
        assert!(!m.apply(&ToTap::WindowRemove(WindowId(2))));
        assert!(!m.apply(&ToTap::CurrentDesktop(0)));
        assert!(m.apply(&ToTap::CurrentDesktop(1)));
    }

    #[test]
    fn z_order_copes_with_lists_that_do_not_match() {
        let mut m = mirror(&[1, 2, 3, 4, 2]);
        assert_eq!(order(&m), [1, 2, 3, 4], "duplicate dropped");
        let ids = |v: &[u64]| ToTap::ZOrder(v.iter().map(|&i| WindowId(i)).collect());
        assert!(m.apply(&ids(&[4, 99, 2, 4])));
        assert_eq!(order(&m), [4, 2, 1, 3]);
        assert!(!m.apply(&ids(&[4, 2, 1, 3])));
    }

    #[test]
    fn replay_reproduces_the_mirror() {
        let mut m = mirror(&[1, 2]);
        let icon = Icon::new(1, 1, vec![200, 30, 30, 255]).unwrap();
        assert!(m.apply(&ToTap::Icon(IconId(3), icon.clone())));
        assert!(!m.apply(&ToTap::Icon(IconId(3), icon.clone())));
        let mut copy = Mirror::default();
        for message in m.replay() {
            copy.apply(&message);
        }
        assert_eq!(copy.state(), m.state());
        assert_eq!(copy.icon(IconId(3)), Some(&icon));
        assert_eq!(copy.icon_colour(IconId(3)), Some(Rgb(200, 30, 30)));
    }

    #[test]
    fn minimized_windows_are_not_laid_out() {
        let mut m = mirror(&[1, 2]);
        m.apply(&ToTap::WindowUpsert(Window {
            minimized: true,
            ..window(1)
        }));
        let layout = m.layout(48, 1.0, None);
        assert_eq!(layout.cells[0].windows.len(), 1);
        assert_eq!(layout.cells[0].windows[0].id, WindowId(2));
    }

    #[test]
    fn layout_shows_where_a_dragged_window_would_end_up() {
        let m = mirror(&[1, 2]);
        let cells = |moved: Option<&Moved>| -> Vec<Vec<u64>> {
            let layout = m.layout(48, 1.0, moved);
            let ids = |c: &deskgrid_core::minimap::CellLayout| {
                c.windows.iter().map(|w| w.id.0).collect::<Vec<_>>()
            };
            layout.cells[..2].iter().map(ids).collect()
        };
        assert_eq!(cells(None), [vec![2, 1], vec![]]);
        let mut moved = Moved {
            window: WindowId(2),
            rect: Rect::new(100, 100, 900, 700),
            desktop: None,
        };
        assert_eq!(cells(Some(&moved)), [vec![1, 2], vec![]], "on top");
        moved.desktop = Some(1);
        assert_eq!(cells(Some(&moved)), [vec![1], vec![2]]);
        moved.window = WindowId(99);
        assert_eq!(cells(Some(&moved)), [vec![2, 1], vec![]]);
    }
}
