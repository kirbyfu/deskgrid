//! The overview's state: what's shown, what the pointer and the keys are doing, and what the app
//! has to do about it.
//!
//! A click acts on release: on a window it switches to that cell's desktop and focuses the window,
//! anywhere else in a cell it switches to that desktop. Either closes the overview. Dragging a
//! window and dropping it on a cell moves it there (see [`moves`](crate::moves)); the overview
//! stays open and shows it there at once. A right click switches between spread out and as they
//! really are, on every monitor.
//!
//! The arrow keys move a highlight across the windows (see [`nav`](crate::nav)), starting from
//! the window that had the focus, and Enter acts on it as a click would. Escape ends a drag, or
//! else closes the overview.

use deskgrid_core::{Direction, Point, Presence, Rect, WindowId};

use crate::{
    Hit, Input, Layout, Mode,
    moves::{self, Dropped, Move},
    nav,
};

/// How far a press may wander and still be a click, at 100%. Same as Windows' default.
const THRESHOLD: f64 = 4.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Arrow(Direction),
    Enter,
    Escape,
}

/// What the app should do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Only draw the layout again.
    Redraw,
    /// Switch to the desktop, focus the window there, and close the overview.
    Activate {
        window: WindowId,
        desktop: u32,
    },
    /// Switch to the desktop and close the overview.
    SwitchTo(u32),
    /// Carry it out and keep the overview open. It already shows the window there.
    Move(Move),
    Close,
}

/// The window being dragged, which follows the pointer above everything else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Drag {
    pub window: WindowId,
    /// Its monitor and desktop.
    pub from: (usize, u32),
    /// Its tile where the pointer has taken it.
    pub caption: Rect,
    pub thumbnail: Rect,
    /// The cell it would be dropped on: monitor and desktop.
    pub target: Option<(usize, u32)>,
    /// Shift is held and dropping would copy the window.
    pub copy: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Grab {
    at: Point,
    hit: Hit,
    /// The pressed tile's caption and thumbnail.
    tile: Option<(Rect, Rect)>,
    /// From the window's top-left corner to the point pressed, in screen pixels.
    offset: (i32, i32),
    threshold: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
enum Phase {
    #[default]
    Idle,
    Pressed(Grab),
    Dragging {
        grab: Grab,
        at: Point,
        copy: bool,
    },
}

#[derive(Debug, Clone)]
pub struct Overview {
    input: Input,
    layout: Layout,
    phase: Phase,
    selected: Option<Hit>,
}

impl Overview {
    /// Spread out, as it always opens.
    pub fn new(input: Input) -> Self {
        let layout = Layout::new(&input, Mode::Spread);
        Self {
            input,
            layout,
            phase: Phase::Idle,
            selected: None,
        }
    }

    /// Something changed while it's open. Ends a drag if the window is gone.
    pub fn set_input(&mut self, input: Input) {
        self.input = input;
        self.relayout(self.layout.mode);
        let grabbed = match &self.phase {
            Phase::Pressed(grab) | Phase::Dragging { grab, .. } => grab.hit.window(),
            Phase::Idle => None,
        };
        if grabbed.is_some_and(|id| self.input.window(id).is_none()) {
            self.phase = Phase::Idle;
        }
    }

    pub fn input(&self) -> &Input {
        &self.input
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    pub fn mode(&self) -> Mode {
        self.layout.mode
    }

    /// Highlighted with the arrow keys.
    pub fn selected(&self) -> Option<Hit> {
        self.selected
    }

    pub fn drag(&self) -> Option<Drag> {
        let Phase::Dragging { grab, at, copy } = self.phase else {
            return None;
        };
        let (caption, thumbnail) = grab.tile?;
        let window = grab.hit.window()?;
        let target = self.layout.drop_target(at);
        let will_copy = copy
            && self.input.window(window).is_some_and(|w| {
                w.presence != Presence::Pinned && target.is_none_or(|t| !w.presence.includes(t.1))
            });
        let (dx, dy) = (
            at.x.saturating_sub(grab.at.x),
            at.y.saturating_sub(grab.at.y),
        );
        let shift = |r: Rect| {
            Rect::new(
                r.left.saturating_add(dx),
                r.top.saturating_add(dy),
                r.right.saturating_add(dx),
                r.bottom.saturating_add(dy),
            )
        };
        Some(Drag {
            window,
            from: grab.hit.cell(),
            caption: shift(caption),
            thumbnail: shift(thumbnail),
            target,
            copy: will_copy,
        })
    }

    /// The left button went down.
    pub fn press(&mut self, at: Point) {
        self.phase = match self.layout.hit(at) {
            Some(hit) => Phase::Pressed(self.grab(hit, at)),
            None => Phase::Idle,
        };
    }

    /// The pointer moved with the left button held. Returns whether the picture changes.
    pub fn moved(&mut self, at: Point, shift: bool) -> bool {
        match self.phase {
            Phase::Pressed(grab) => {
                let far = |a: i32, b: i32| f64::from(a.abs_diff(b)) >= grab.threshold;
                if grab.tile.is_none() || !(far(at.x, grab.at.x) || far(at.y, grab.at.y)) {
                    return false;
                }
                self.phase = Phase::Dragging {
                    grab,
                    at,
                    copy: shift,
                };
                true
            }
            Phase::Dragging { grab, .. } => {
                self.phase = Phase::Dragging {
                    grab,
                    at,
                    copy: shift,
                };
                true
            }
            Phase::Idle => false,
        }
    }

    /// The left button went up.
    pub fn release(&mut self, at: Point, shift: bool) -> Option<Outcome> {
        self.moved(at, shift);
        match std::mem::take(&mut self.phase) {
            Phase::Idle => None,
            Phase::Pressed(grab) => {
                let same = self
                    .layout
                    .hit(at)
                    .is_some_and(|hit| hit.cell() == grab.hit.cell());
                same.then(|| activate(grab.hit))
            }
            Phase::Dragging { grab, at, copy } => {
                let dropped = self.dropped(&grab, at, copy);
                let Some(m) = dropped.and_then(|d| moves::resolve(&self.input, &d)) else {
                    return Some(Outcome::Redraw);
                };
                moves::apply(&mut self.input, &m);
                self.relayout(self.layout.mode);
                Some(Outcome::Move(m))
            }
        }
    }

    /// A right click, anywhere: switches the mode.
    pub fn right_click(&mut self) -> Outcome {
        self.phase = Phase::Idle;
        self.relayout(self.layout.mode.toggled());
        Outcome::Redraw
    }

    /// The pointer is lost.
    pub fn cancel(&mut self) {
        self.phase = Phase::Idle;
    }

    pub fn key(&mut self, key: Key) -> Option<Outcome> {
        match key {
            Key::Escape if self.phase != Phase::Idle => {
                let dragging = matches!(self.phase, Phase::Dragging { .. });
                self.phase = Phase::Idle;
                dragging.then_some(Outcome::Redraw)
            }
            Key::Escape => Some(Outcome::Close),
            Key::Enter => self.selected.or_else(|| self.start()).map(activate),
            Key::Arrow(direction) => {
                let from = self.selected.or_else(|| self.start())?;
                let to = nav::step(&self.layout, from, direction).unwrap_or(from);
                if self.selected == Some(to) {
                    return None;
                }
                self.selected = Some(to);
                self.layout.select(self.selected);
                Some(Outcome::Redraw)
            }
        }
    }

    fn relayout(&mut self, mode: Mode) {
        self.layout = Layout::new(&self.input, mode);
        self.selected = self.selected.filter(|hit| self.layout.has(*hit));
        self.layout.select(self.selected);
    }

    /// Where the highlight starts: the window that had the focus, or else the current desktop,
    /// falling back to the first window or cell when the current desktop is outside the grid.
    fn start(&self) -> Option<Hit> {
        let mut pool: Vec<(Hit, bool)> = self
            .layout
            .items()
            .filter(|(_, cell, _)| cell.current)
            .map(|(hit, _, tile)| (hit, tile.is_some_and(|t| t.focused)))
            .collect();
        if pool.is_empty() {
            pool = self
                .layout
                .items()
                .map(|(hit, _, tile)| (hit, tile.is_some_and(|t| t.focused)))
                .collect();
        }
        let focused = pool.iter().find(|(_, focused)| *focused);
        // The topmost window of the first cell that has any.
        let first = pool
            .iter()
            .find_map(|(hit, _)| hit.window().map(|_| hit.cell()));
        let topmost = pool
            .iter()
            .rev()
            .find(|(hit, _)| hit.window().is_some() && Some(hit.cell()) == first);
        focused.or(topmost).or(pool.first()).map(|(hit, _)| *hit)
    }

    fn grab(&self, hit: Hit, at: Point) -> Grab {
        let threshold = THRESHOLD
            * self
                .input
                .monitors
                .get(hit.cell().0)
                .map_or(1.0, |m| m.factor());
        let tile = self.layout.tile(hit);
        let window = hit.window().and_then(|id| self.input.window(id));
        let offset = match (tile, window) {
            (Some(t), Some(w)) => {
                let (monitor, desktop) = hit.cell();
                match self.layout.mode {
                    // Exact, so that a window dropped where it was picked up doesn't move.
                    Mode::Real => self
                        .layout
                        .to_screen(monitor, desktop, at)
                        .map_or((0, 0), |p| {
                            (
                                p.x.saturating_sub(w.rect.left),
                                p.y.saturating_sub(w.rect.top),
                            )
                        }),
                    Mode::Spread => {
                        let part = |v: i32, lo: i32, len: i64, real: i64| {
                            (f64::from(v.saturating_sub(lo)) * real as f64 / len.max(1) as f64)
                                .round() as i32
                        };
                        let th = &t.thumbnail;
                        (
                            part(at.x, th.left, th.width(), w.rect.width()),
                            part(at.y, th.top, th.height(), w.rect.height()),
                        )
                    }
                }
            }
            _ => (0, 0),
        };
        Grab {
            at,
            hit,
            tile: tile.map(|t| (t.caption, t.thumbnail)),
            offset,
            threshold,
        }
    }

    fn dropped(&self, grab: &Grab, at: Point, copy: bool) -> Option<Dropped> {
        let to = self.layout.drop_target(at)?;
        let corner = match self.layout.mode {
            Mode::Spread => None,
            Mode::Real => {
                let p = self.layout.to_screen(to.0, to.1, at)?;
                Some(Point {
                    x: p.x.saturating_sub(grab.offset.0),
                    y: p.y.saturating_sub(grab.offset.1),
                })
            }
        };
        Some(Dropped {
            window: grab.hit.window()?,
            from: grab.hit.cell(),
            to,
            corner,
            copy,
        })
    }
}

fn activate(hit: Hit) -> Outcome {
    match hit {
        Hit::Tile {
            desktop, window, ..
        } => Outcome::Activate { window, desktop },
        Hit::Cell { desktop, .. } => Outcome::SwitchTo(desktop),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::tests::{centre, ids, input, on};
    use Direction::*;

    const A: WindowId = WindowId(1);
    const B: WindowId = WindowId(2);

    fn overview() -> Overview {
        Overview::new(input())
    }

    fn thumbnail(o: &Overview, monitor: usize, desktop: u32, id: WindowId) -> Rect {
        let cell = o.layout().cell(monitor, desktop).unwrap();
        cell.tiles
            .iter()
            .find(|t| t.window == id)
            .unwrap()
            .thumbnail
    }

    fn in_cell(o: &Overview, monitor: usize, desktop: u32) -> Point {
        centre(&o.layout().cell(monitor, desktop).unwrap().rect)
    }

    fn offset(p: Point, x: i32, y: i32) -> Point {
        Point {
            x: p.x + x,
            y: p.y + y,
        }
    }

    fn click(o: &mut Overview, at: Point) -> Option<Outcome> {
        o.press(at);
        assert!(!o.moved(offset(at, 3, -3), false), "still a click");
        o.release(offset(at, 3, -3), false)
    }

    #[test]
    fn opens_spread_out() {
        let o = overview();
        assert_eq!(o.mode(), Mode::Spread);
        assert_eq!(o.selected(), None);
        assert_eq!(o.drag(), None);
    }

    #[test]
    fn clicks() {
        let mut o = overview();
        let a = centre(&thumbnail(&o, 0, 0, A));
        assert_eq!(
            click(&mut o, a),
            Some(Outcome::Activate {
                window: A,
                desktop: 0
            })
        );
        // The pinned window on desktop 4.
        let d = centre(&thumbnail(&o, 0, 4, WindowId(4)));
        assert_eq!(
            click(&mut o, d),
            Some(Outcome::Activate {
                window: WindowId(4),
                desktop: 4
            })
        );
        let empty = in_cell(&o, 1, 5);
        assert_eq!(click(&mut o, empty), Some(Outcome::SwitchTo(5)));
        let corner = o.layout().cell(0, 2).unwrap().rect;
        let corner = Point {
            x: corner.right - 8,
            y: corner.top + 8,
        };
        assert_eq!(click(&mut o, corner), Some(Outcome::SwitchTo(2)));
        assert_eq!(click(&mut o, Point { x: 2, y: 2 }), None, "between cells");
        // Released in another cell.
        o.press(in_cell(&o, 1, 5));
        assert!(!o.moved(in_cell(&o, 1, 2), false), "cells aren't dragged");
        assert_eq!(o.release(in_cell(&o, 1, 2), false), None);
    }

    #[test]
    fn drag_to_another_desktop() {
        let mut o = overview();
        let a = thumbnail(&o, 0, 0, A);
        o.press(centre(&a));
        let to = in_cell(&o, 0, 4);
        assert!(o.moved(to, false));
        let drag = o.drag().unwrap();
        assert_eq!(
            (drag.window, drag.from, drag.target),
            (A, (0, 0), Some((0, 4)))
        );
        let (dx, dy) = (to.x - centre(&a).x, to.y - centre(&a).y);
        assert_eq!(
            drag.thumbnail,
            Rect::new(a.left + dx, a.top + dy, a.right + dx, a.bottom + dy)
        );
        assert!(!drag.copy);
        assert!(o.moved(offset(to, 1, 0), true));
        assert!(o.drag().unwrap().copy);

        let done = o.release(to, false);
        assert_eq!(
            done,
            Some(Outcome::Move(Move {
                window: A,
                desktop: Some(4),
                copy: false,
                monitor: 0,
                rect: Rect::new(100, 100, 900, 700),
            }))
        );
        assert_eq!(o.drag(), None);
        // Shown there already.
        assert_eq!(ids(o.layout().cell(0, 0).unwrap()), [4, 2]);
        assert_eq!(ids(o.layout().cell(0, 4).unwrap()), [4, 1]);
    }

    #[test]
    fn shift_drag_copies() {
        let mut o = overview();
        o.press(centre(&thumbnail(&o, 0, 0, B)));
        o.moved(in_cell(&o, 1, 3), true);
        let Some(Outcome::Move(m)) = o.release(in_cell(&o, 1, 3), true) else {
            panic!()
        };
        assert_eq!((m.desktop, m.copy, m.monitor), (Some(3), true, 1));
        assert_eq!(o.input().window(B).unwrap().presence, on(&[0, 3]));
        assert_eq!(
            ids(o.layout().cell(1, 0).unwrap()),
            [3, 2],
            "moved to the other monitor"
        );
        assert_eq!(ids(o.layout().cell(1, 3).unwrap()), [5, 2]);
    }

    #[test]
    fn drop_where_it_was() {
        let mut o = overview();
        let a = centre(&thumbnail(&o, 0, 0, A));
        o.press(a);
        o.moved(in_cell(&o, 0, 1), false);
        assert_eq!(
            o.release(offset(a, 5, 5), false),
            Some(Outcome::Redraw),
            "spread: same cell"
        );
        // Gaps count as the nearest cell; off every monitor does nothing.
        o.press(a);
        o.moved(Point { x: -50, y: 10 }, false);
        assert_eq!(o.drag().unwrap().target, None);
        assert_eq!(
            o.release(Point { x: -50, y: 10 }, false),
            Some(Outcome::Redraw)
        );
    }

    #[test]
    fn real_drags_move_on_the_screen() {
        let mut o = overview();
        assert_eq!(o.right_click(), Outcome::Redraw);
        assert_eq!(o.mode(), Mode::Real);
        let a = thumbnail(&o, 0, 0, A);
        let at = Point {
            x: a.left + 10,
            y: a.top + 10,
        };
        o.press(at);
        let to = offset(at, 20, 10);
        assert!(o.moved(to, false));
        let Some(Outcome::Move(m)) = o.release(to, false) else {
            panic!()
        };
        assert_eq!(m.desktop, None);
        // A cell is a third of the screen.
        let r = m.rect;
        assert!(
            (r.left - 160).abs() <= 3 && (r.top - 130).abs() <= 3,
            "{r:?}"
        );
        assert_eq!((r.width(), r.height()), (800, 600));
        // And back where it was picked up.
        let a = thumbnail(&o, 0, 0, A);
        let at = Point {
            x: a.left + 10,
            y: a.top + 10,
        };
        o.press(at);
        o.moved(offset(at, 30, 30), false);
        let Some(Outcome::Move(back)) = o.release(offset(at, -20, -10), false) else {
            panic!()
        };
        let r = back.rect;
        assert!(
            (r.left - 100).abs() <= 3 && (r.top - 100).abs() <= 3,
            "{r:?}"
        );
        o.press(at);
        o.moved(offset(at, 30, 30), false);
        assert_eq!(o.release(at, false), Some(Outcome::Redraw), "nothing to do");
    }

    #[test]
    fn escape_ends_a_drag_then_closes() {
        let mut o = overview();
        let a = centre(&thumbnail(&o, 0, 0, A));
        o.press(a);
        o.moved(in_cell(&o, 0, 4), false);
        assert_eq!(o.key(Key::Escape), Some(Outcome::Redraw));
        assert_eq!(o.drag(), None);
        assert_eq!(o.release(in_cell(&o, 0, 4), false), None);
        assert_eq!(o.key(Key::Escape), Some(Outcome::Close));
    }

    #[test]
    fn drags_end_when_the_window_goes() {
        let mut o = overview();
        o.press(centre(&thumbnail(&o, 0, 0, A)));
        o.moved(in_cell(&o, 0, 4), false);
        let mut i = input();
        i.windows[1].rect = Rect::new(0, 0, 600, 400);
        o.set_input(i.clone());
        assert!(o.drag().is_some(), "another window changed");
        i.windows.remove(0);
        o.set_input(i);
        assert_eq!(o.drag(), None);
        assert_eq!(o.release(in_cell(&o, 0, 4), false), None);
    }

    #[test]
    fn keys() {
        let mut o = overview();
        // Starts at B, which had the focus.
        assert_eq!(o.key(Key::Arrow(Right)), Some(Outcome::Redraw));
        let d = Hit::Tile {
            monitor: 0,
            desktop: 0,
            window: WindowId(4),
        };
        assert_eq!(o.selected(), Some(d));
        let cell = o.layout().cell(0, 0).unwrap();
        let marked: Vec<u64> = cell
            .tiles
            .iter()
            .filter(|t| t.selected)
            .map(|t| t.window.0)
            .collect();
        assert_eq!(marked, [4]);
        assert_eq!(o.key(Key::Arrow(Left)), Some(Outcome::Redraw));
        assert_eq!(o.selected().and_then(|h| h.window()), Some(B));
        o.key(Key::Arrow(Right));
        assert_eq!(
            o.key(Key::Enter),
            Some(Outcome::Activate {
                window: WindowId(4),
                desktop: 0
            })
        );
        // Kept as long as it's there, also in the other mode.
        o.right_click();
        assert_eq!(o.selected(), Some(d));
        assert!(
            o.layout()
                .cell(0, 0)
                .unwrap()
                .tiles
                .iter()
                .any(|t| t.selected)
        );
        let mut i = input();
        i.windows[3].presence = on(&[2]);
        o.set_input(i);
        assert_eq!(o.selected(), None);
    }

    #[test]
    fn enter_at_once_goes_back() {
        let mut o = overview();
        assert_eq!(
            o.key(Key::Enter),
            Some(Outcome::Activate {
                window: B,
                desktop: 0
            })
        );
        // Without a focused window, the topmost on the current desktop.
        let mut i = input();
        i.focused = None;
        let mut o = Overview::new(i.clone());
        assert_eq!(
            o.key(Key::Enter),
            Some(Outcome::Activate {
                window: A,
                desktop: 0
            })
        );
        // And without any, the current desktop.
        i.windows.clear();
        i.current_desktop = 3;
        let mut o = Overview::new(i);
        assert_eq!(o.key(Key::Enter), Some(Outcome::SwitchTo(3)));
        assert_eq!(o.key(Key::Arrow(Right)), Some(Outcome::Redraw));
        assert_eq!(
            o.selected(),
            Some(Hit::Cell {
                monitor: 0,
                desktop: 4
            })
        );
        assert!(o.layout().cell(0, 4).unwrap().selected);
    }

    #[test]
    fn pinned_windows_unpin_when_dragged() {
        let mut o = overview();
        let d = centre(&thumbnail(&o, 0, 2, WindowId(4)));
        o.press(d);
        o.moved(in_cell(&o, 0, 5), false);
        let Some(Outcome::Move(m)) = o.release(in_cell(&o, 0, 5), false) else {
            panic!()
        };
        assert_eq!((m.desktop, m.copy), (Some(5), false));
        assert_eq!(o.input().window(WindowId(4)).unwrap().presence, on(&[5]));
        assert_ne!(
            o.input().window(WindowId(4)).unwrap().presence,
            Presence::Pinned
        );
    }

    #[test]
    fn keys_when_current_desktop_is_outside_grid() {
        // Extra desktop outside the 3x2 grid: falls back to the topmost window on the first
        // monitor that has any.
        let mut i = input();
        i.current_desktop = 9;
        let mut o = Overview::new(i.clone());
        assert_eq!(
            o.key(Key::Enter),
            Some(Outcome::Activate {
                window: A,
                desktop: 0
            })
        );
        assert_eq!(o.key(Key::Arrow(Right)), Some(Outcome::Redraw));
        assert!(o.selected().is_some());

        // When no windows exist anywhere, falls back to the first cell.
        i.windows.clear();
        let mut o = Overview::new(i);
        assert_eq!(o.key(Key::Enter), Some(Outcome::SwitchTo(0)));
        assert_eq!(o.key(Key::Arrow(Right)), Some(Outcome::Redraw));
        assert_eq!(
            o.selected(),
            Some(Hit::Cell {
                monitor: 0,
                desktop: 1
            })
        );
    }

    #[test]
    fn right_click_cancels_active_drag() {
        let mut o = overview();
        let a = centre(&thumbnail(&o, 0, 0, A));
        o.press(a);
        assert!(o.moved(in_cell(&o, 0, 4), false));
        assert!(o.drag().is_some());

        assert_eq!(o.right_click(), Outcome::Redraw);
        assert_eq!(o.mode(), Mode::Real);
        assert_eq!(o.drag(), None);
        assert_eq!(o.release(in_cell(&o, 0, 4), false), None);
    }

    #[test]
    fn drag_copy_cue_reflects_whether_drop_would_copy() {
        let mut i = input();
        i.windows[0].presence = on(&[0, 3]);
        let mut o = Overview::new(i);

        // Window A is on desktops 0 and 3: Shift-dragging over 3 or 0 doesn't copy; over 4 or
        // off-screen does.
        let a = centre(&thumbnail(&o, 0, 0, A));
        o.press(a);
        assert!(o.moved(in_cell(&o, 0, 3), true));
        assert!(!o.drag().unwrap().copy, "already on desktop 3");
        assert!(o.moved(in_cell(&o, 0, 0), true));
        assert!(!o.drag().unwrap().copy, "already on desktop 0");
        assert!(o.moved(in_cell(&o, 0, 4), true));
        assert!(o.drag().unwrap().copy, "not on desktop 4");
        assert!(o.moved(Point { x: -50, y: 10 }, true));
        assert!(o.drag().unwrap().copy, "off-screen target is None");
        // Dropping on desktop 3 with Shift does nothing.
        assert_eq!(o.release(in_cell(&o, 0, 3), true), Some(Outcome::Redraw));

        // Pinned window D never shows the copy cue, over a cell or off-screen.
        let d = centre(&thumbnail(&o, 0, 2, WindowId(4)));
        o.press(d);
        assert!(o.moved(in_cell(&o, 0, 5), true));
        assert!(!o.drag().unwrap().copy, "pinned over cell");
        assert!(o.moved(Point { x: -50, y: 10 }, true));
        assert!(!o.drag().unwrap().copy, "pinned off-screen");
    }
}
