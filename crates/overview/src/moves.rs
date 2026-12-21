//! What dropping a dragged window on a cell does.
//!
//! The cell picks the desktop and the monitor. A plain drop sends the window to that desktop only,
//! like Alt+N, which also unpins it; with Shift it's copied there as well, like Alt+Shift+N, which
//! does nothing to a pinned window. Dropped on another monitor's cell of the same desktop it only
//! changes monitor.
//!
//! Where it goes on the screen depends on the mode. Spread out, the cells say nothing about places:
//! it stays where it is, or goes to the same place on the other monitor, made to fit. As they
//! really are, the drop point is where it goes, as when dragging in the minimap. A maximized
//! window stays maximized either way, on the monitor of the cell.

use deskgrid_core::{Point, Presence, Rect, WindowId};
use deskgrid_tracker::place;

use crate::Input;

/// What the app should do with a dropped window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Move {
    pub window: WindowId,
    /// The desktop to send or copy it to, or `None` to leave it on the desktops it's on.
    pub desktop: Option<u32>,
    /// Copy to `desktop` rather than send.
    pub copy: bool,
    /// The monitor whose grid it ends up in.
    pub monitor: usize,
    /// Its visible frame from now on, if that changes. For a maximized window, the work area of
    /// the monitor to maximize it on.
    pub rect: Rect,
}

/// A window let go of over a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dropped {
    pub window: WindowId,
    /// The monitor and desktop of the cell it was dragged from.
    pub from: (usize, u32),
    /// And of the cell it was dropped on.
    pub to: (usize, u32),
    /// Only in [`Mode::Real`](crate::Mode::Real): the top-left corner the drop point stands for.
    pub corner: Option<Point>,
    pub copy: bool,
}

/// `None` if nothing changes.
pub fn resolve(input: &Input, dropped: &Dropped) -> Option<Move> {
    let window = input.window(dropped.window)?;
    let monitors = input.place_monitors();
    let (from, to) = (monitors.get(dropped.from.0)?, monitors.get(dropped.to.0)?);
    let same_monitor = dropped.from.0 == dropped.to.0;
    let (rect, monitor) = match dropped.corner {
        _ if window.maximized => (
            if same_monitor { window.rect } else { to.work },
            dropped.to.0,
        ),
        Some(corner) => {
            let rect = moved(
                &window.rect,
                place::reachable(&window.rect, corner, &monitors),
            );
            let monitor = place::monitor_of(&rect, &monitors).unwrap_or(dropped.to.0);
            (rect, monitor)
        }
        None if same_monitor => (window.rect, dropped.to.0),
        None => (
            place::restored_on(&window.rect, &from.work, &to.work),
            dropped.to.0,
        ),
    };
    let desktop = (dropped.to.1 != dropped.from.1
        && !(dropped.copy && window.presence.includes(dropped.to.1)))
    .then_some(dropped.to.1);
    let changes = desktop.is_some() || rect != window.rect;
    changes.then_some(Move {
        window: window.id,
        desktop,
        copy: dropped.copy && desktop.is_some(),
        monitor,
        rect,
    })
}

/// Does to the input what the app is going to do to the window, so that the overview shows it at
/// once.
pub fn apply(input: &mut Input, m: &Move) {
    let Some(window) = input.windows.iter_mut().find(|w| w.id == m.window) else {
        return;
    };
    window.rect = m.rect;
    match (m.desktop, &mut window.presence) {
        (None, _) => {}
        (Some(d), Presence::On(set)) if m.copy => {
            set.insert(d);
        }
        (Some(_), Presence::Pinned) if m.copy => {}
        (Some(d), presence) => *presence = Presence::On([d].into_iter().collect()),
    }
}

fn moved(r: &Rect, to: Point) -> Rect {
    let (dx, dy) = (to.x.saturating_sub(r.left), to.y.saturating_sub(r.top));
    Rect::new(
        to.x,
        to.y,
        r.right.saturating_add(dx),
        r.bottom.saturating_add(dy),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::tests::{RIGHT, input, on};

    const A: WindowId = WindowId(1);

    fn drop(from: (usize, u32), to: (usize, u32), corner: Option<Point>, copy: bool) -> Dropped {
        Dropped {
            window: A,
            from,
            to,
            corner,
            copy,
        }
    }

    fn a(input: &Input) -> Rect {
        input.window(A).unwrap().rect
    }

    #[test]
    fn spread_drops_pick_the_desktop() {
        let i = input();
        let m = resolve(&i, &drop((0, 0), (0, 4), None, false)).unwrap();
        assert_eq!(
            m,
            Move {
                window: A,
                desktop: Some(4),
                copy: false,
                monitor: 0,
                rect: a(&i),
            }
        );
        let m = resolve(&i, &drop((0, 0), (0, 4), None, true)).unwrap();
        assert!(m.copy);
        assert_eq!(
            resolve(&i, &drop((0, 0), (0, 0), None, false)),
            None,
            "where it was"
        );
        assert_eq!(resolve(&i, &drop((0, 0), (0, 0), None, true)), None);
    }

    #[test]
    fn to_the_same_place_on_another_monitor() {
        let i = input();
        let m = resolve(&i, &drop((0, 0), (1, 0), None, false)).unwrap();
        assert_eq!(m.desktop, None, "same desktop");
        assert_eq!(m.monitor, 1);
        assert_eq!(m.rect, Rect::new(2020, 100, 2820, 700));
        // Made to fit.
        let mut i = input();
        i.windows[0].rect = Rect::new(100, 100, 1900, 1000);
        let m = resolve(&i, &drop((0, 0), (1, 2), None, false)).unwrap();
        assert_eq!(m.desktop, Some(2));
        assert_eq!(m.rect, Rect::new(1920, 100, 3000, 1000));
    }

    #[test]
    fn maximized_stays_maximized() {
        let mut i = input();
        i.windows[0].rect = i.monitors[0].work;
        i.windows[0].maximized = true;
        let corner = Some(Point { x: 2500, y: 500 });
        for c in [None, corner] {
            let m = resolve(&i, &drop((0, 0), (1, 0), c, false)).unwrap();
            assert_eq!(m.rect, i.monitors[1].work);
            assert_eq!(m.monitor, 1);
        }
        let to_3 = resolve(
            &i,
            &drop((0, 0), (0, 3), Some(Point { x: 600, y: 0 }), false),
        );
        assert_eq!(to_3.unwrap().rect, i.monitors[0].work, "stays where it is");
        assert_eq!(resolve(&i, &drop((0, 0), (0, 0), corner, false)), None);
    }

    #[test]
    fn real_drops_go_where_dropped() {
        let i = input();
        let m = resolve(
            &i,
            &drop((0, 0), (0, 0), Some(Point { x: 300, y: 200 }), false),
        );
        assert_eq!(
            m,
            Some(Move {
                window: A,
                desktop: None,
                copy: false,
                monitor: 0,
                rect: Rect::new(300, 200, 1100, 800),
            })
        );
        // Not out of reach, and onto the other monitor.
        let m = resolve(
            &i,
            &drop((0, 0), (1, 5), Some(Point { x: 2500, y: 5000 }), false),
        );
        let m = m.unwrap();
        assert_eq!((m.rect.left, m.rect.top), (2500, RIGHT.bottom - 72 - 40));
        assert_eq!((m.desktop, m.monitor), (Some(5), 1));
        let back = Some(Point { x: 100, y: 100 });
        assert_eq!(resolve(&i, &drop((0, 0), (0, 0), back, false)), None);
    }

    #[test]
    fn pinned_windows() {
        let mut i = input();
        i.windows[0].presence = Presence::Pinned;
        let m = resolve(&i, &drop((0, 2), (0, 4), None, false)).unwrap();
        assert_eq!(m.desktop, Some(4), "unpinned and sent");
        assert_eq!(resolve(&i, &drop((0, 2), (0, 4), None, true)), None, "copy");
        let m = resolve(&i, &drop((0, 2), (1, 4), None, true)).unwrap();
        assert_eq!((m.desktop, m.copy, m.monitor), (None, false, 1));
    }

    #[test]
    fn shift_drop_on_already_copied_desktop() {
        let mut i = input();
        i.windows[0].presence = on(&[0, 4]);
        // Already on desktop 4: Shift-dropping onto desktop 4 on the same monitor is a no-op.
        assert_eq!(resolve(&i, &drop((0, 0), (0, 4), None, true)), None);
        // On another monitor, it only moves monitors without emitting a copy desktop move.
        let m = resolve(&i, &drop((0, 0), (1, 4), None, true)).unwrap();
        assert_eq!((m.desktop, m.copy, m.monitor), (None, false, 1));
        // Plain drop onto desktop 4 still consolidates it to only desktop 4.
        let m = resolve(&i, &drop((0, 0), (0, 4), None, false)).unwrap();
        assert_eq!((m.desktop, m.copy), (Some(4), false));
    }

    #[test]
    fn applied_at_once() {
        let mut i = input();
        let m = resolve(&i, &drop((0, 0), (1, 3), None, true)).unwrap();
        apply(&mut i, &m);
        assert_eq!(i.window(A).unwrap().presence, on(&[0, 3]));
        assert_eq!(i.monitor_of(i.window(A).unwrap()), Some(1));
        let m = resolve(&i, &drop((1, 3), (1, 5), None, false)).unwrap();
        apply(&mut i, &m);
        assert_eq!(i.window(A).unwrap().presence, on(&[5]));
        i.windows[0].presence = Presence::Pinned;
        apply(&mut i, &Move { copy: true, ..m });
        assert_eq!(i.window(A).unwrap().presence, Presence::Pinned);
        apply(&mut i, &m);
        assert_eq!(i.window(A).unwrap().presence, on(&[5]));
        apply(
            &mut i,
            &Move {
                window: WindowId(99),
                ..m
            },
        );
    }

    #[test]
    fn unknown_windows_and_monitors() {
        let i = input();
        let gone = Dropped {
            window: WindowId(99),
            ..drop((0, 0), (0, 1), None, false)
        };
        assert_eq!(resolve(&i, &gone), None);
        assert_eq!(resolve(&i, &drop((0, 0), (7, 1), None, false)), None);
    }
}
