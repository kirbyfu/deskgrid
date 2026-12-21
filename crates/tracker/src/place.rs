//! Where a window goes when it's dragged within a minimap cell.

use deskgrid_core::{Point, Rect};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Monitor {
    pub bounds: Rect,
    /// Without the taskbar.
    pub work: Rect,
}

/// This much of a window has to stay on screen, so that it can be grabbed.
const GRIP: i32 = 100;
const TITLE_BAR: i32 = 40;

/// The monitor that shows most of the window, or else the one nearest to it.
pub fn monitor_of(window: &Rect, monitors: &[Monitor]) -> Option<usize> {
    let shown = |m: &Monitor| {
        m.bounds
            .intersect(window)
            .map_or(0, |r| r.width() * r.height())
    };
    let centre = |r: &Rect| {
        (
            (i64::from(r.left) + i64::from(r.right)) / 2,
            (i64::from(r.top) + i64::from(r.bottom)) / 2,
        )
    };
    let distance = |m: &Monitor| {
        let ((x, y), (mx, my)) = (centre(window), centre(&m.bounds));
        (x - mx).abs() + (y - my).abs()
    };
    (0..monitors.len()).max_by_key(|&i| {
        let m = &monitors[i];
        (shown(m), std::cmp::Reverse(distance(m)))
    })
}

fn moved(window: &Rect, to: Point) -> Rect {
    let end = |start: i32, len: i64| {
        (i64::from(start) + len).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
    };
    Rect::new(
        to.x,
        to.y,
        end(to.x, window.width()),
        end(to.y, window.height()),
    )
}

/// The place closest to `to` where the user can still get at the window's title bar. One minimap
/// pixel is dozens on screen, so it's easily dropped too far.
pub fn reachable(window: &Rect, to: Point, monitors: &[Monitor]) -> Point {
    let wanted = moved(window, to);
    let Some(monitor) = monitor_of(&wanted, monitors).map(|i| monitors[i]) else {
        return to;
    };
    let work = monitor.work;
    let width = window.width().clamp(0, 100_000) as i32;
    let grip = GRIP.min(width);
    let clamp = |v: i32, lo: i32, hi: i32| v.clamp(lo, hi.max(lo));
    Point {
        x: clamp(
            to.x,
            work.left.saturating_sub(width - grip),
            work.right.saturating_sub(grip),
        ),
        y: clamp(to.y, work.top, work.bottom.saturating_sub(TITLE_BAR)),
    }
}

/// For a maximized window: the monitor to maximize it on, if that isn't the one it's on.
pub fn other_monitor(window: &Rect, to: Point, monitors: &[Monitor]) -> Option<Monitor> {
    let (from, to) = (
        monitor_of(window, monitors)?,
        monitor_of(&moved(window, to), monitors)?,
    );
    (from != to).then(|| monitors[to])
}

/// Where a maximized window goes on another monitor. Its borders stick out of the work area, by more
/// on a monitor with a larger scale: `scale` is the new one divided by the old one.
pub fn maximized_on(outer: &Rect, from: &Rect, to: &Rect, scale: f64) -> Rect {
    let edge = |outer: i32, from: i32, to: i32| {
        let border = (f64::from(outer) - f64::from(from)) * scale;
        (f64::from(to) + border).round() as i32
    };
    Rect::new(
        edge(outer.left, from.left, to.left),
        edge(outer.top, from.top, to.top),
        edge(outer.right, from.right, to.right),
        edge(outer.bottom, from.bottom, to.bottom),
    )
}

/// Where that window goes once it's restored: the same spot on the other monitor, made to fit.
pub fn restored_on(normal: &Rect, from: &Rect, to: &Rect) -> Rect {
    let axis = |start: i32, end: i32, from: i32, (lo, hi): (i32, i32)| {
        let (lo, hi) = (i64::from(lo), i64::from(hi));
        let len = (i64::from(end) - i64::from(start)).min(hi - lo).max(0);
        let start = i64::from(start) - i64::from(from) + lo;
        let start = start.min(hi - len).max(lo);
        (start as i32, (start + len) as i32)
    };
    let (left, right) = axis(normal.left, normal.right, from.left, (to.left, to.right));
    let (top, bottom) = axis(normal.top, normal.bottom, from.top, (to.top, to.bottom));
    Rect::new(left, top, right, bottom)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitors() -> [Monitor; 2] {
        [Rect::new(0, 0, 1920, 1080), Rect::new(1920, 0, 4480, 1440)].map(|bounds| Monitor {
            bounds,
            work: Rect {
                bottom: bounds.bottom - 48,
                ..bounds
            },
        })
    }

    fn at(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    #[test]
    fn stays_reachable() {
        let w = Rect::new(100, 100, 900, 700);
        let go = |x, y| reachable(&w, at(x, y), &monitors());
        assert_eq!(go(300, 200), at(300, 200));
        assert_eq!(go(1600, 200), at(1600, 200), "across both monitors");
        assert_eq!(go(300, -50), at(300, 0), "title bar on screen");
        assert_eq!(go(-780, 5000), at(-700, 1080 - 48 - 40));
        assert_eq!(go(9000, 0), at(4380, 0));
        assert_eq!(reachable(&w, at(5, 5), &[]), at(5, 5));
    }

    #[test]
    fn extremes_do_not_panic() {
        let huge = Rect::new(i32::MIN, i32::MIN, i32::MAX, i32::MAX);
        for w in [huge, Rect::default(), Rect::new(9, 9, 0, 0)] {
            for p in [at(i32::MIN, i32::MAX), at(i32::MAX, i32::MIN)] {
                reachable(&w, p, &monitors());
                other_monitor(&w, p, &monitors());
                maximized_on(&w, &huge, &monitors()[1].work, 1.5);
                restored_on(&w, &monitors()[0].work, &monitors()[1].work);
            }
        }
    }

    #[test]
    fn maximized_windows_change_monitor_or_stay() {
        let w = Rect::new(0, 0, 1920, 1032);
        assert_eq!(other_monitor(&w, at(500, 100), &monitors()), None);
        assert_eq!(
            other_monitor(&w, at(1500, 100), &monitors()),
            Some(monitors()[1])
        );
    }

    #[test]
    fn maximized_window_on_a_monitor_with_another_scale() {
        let [small, large] = monitors().map(|m| m.work);
        let outer = Rect::new(-8, -8, 1928, 1040);
        assert_eq!(
            maximized_on(&outer, &small, &large, 1.0),
            Rect::new(1912, -8, 4488, 1400)
        );
        assert_eq!(
            maximized_on(&outer, &small, &large, 1.5),
            Rect::new(1908, -12, 4492, 1404)
        );
    }

    #[test]
    fn restored_window_fits_the_other_monitor() {
        let [small, large] = monitors().map(|m| m.work);
        let w = Rect::new(100, 50, 900, 650);
        let there = Rect::new(2020, 50, 2820, 650);
        assert_eq!(restored_on(&w, &small, &large), there);
        assert_eq!(restored_on(&there, &large, &small), w);
        assert_eq!(
            restored_on(&Rect::new(2500, 900, 4400, 1300), &large, &small),
            Rect::new(20, 632, 1920, 1032),
            "moved in"
        );
        assert_eq!(restored_on(&large, &large, &small), small, "made smaller");
    }
}
