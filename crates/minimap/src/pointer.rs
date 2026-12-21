//! Clicking and dragging.
//!
//! While a window is dragged only the minimap shows it moving: it follows the pointer, into other
//! cells too, and shows where it would end up. The real window is moved once, on release, to its
//! new desktop and place together. One minimap pixel is dozens of screen pixels, and the way to
//! another cell isn't meant as a move.
//!
//! A click acts on release as well: on a window it switches to that cell's desktop and focuses the
//! window, anywhere else in a cell it switches.

use deskgrid_core::{
    Point, Presence, Rect, WindowId,
    minimap::{Hit, Layout},
};
use deskgrid_ipc::{Mirror, Moved, ToApp};

/// How far a press may wander and still be a click, at 100%. Same as Windows' default.
const THRESHOLD: f32 = 4.0;
/// How far outside the cells a drop still counts as one on the nearest cell. The pointer easily
/// overshoots something as small as this.
const MARGIN: f32 = 16.0;

#[derive(Debug, Clone, PartialEq, Default)]
enum Phase {
    #[default]
    Idle,
    Pressed(Grab),
    Dragging {
        grab: Grab,
        target: Option<Moved>,
    },
    /// Until the app has moved the window, so that it doesn't jump back in between.
    Dropped {
        target: Moved,
        before: (Rect, Presence),
        /// Whether its place on the screen is to change, and not only its desktop.
        moves: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Grab {
    at: Point,
    desktop: u32,
    window: Option<WindowId>,
    /// Of the minimap, which can change at any time.
    size: (i32, i32),
}

#[derive(Debug, Default)]
pub struct Pointer {
    phase: Phase,
}

impl Pointer {
    pub fn press(&mut self, layout: &Layout, at: Point) {
        self.phase = match layout.hit(at) {
            Some(Hit::Cell { desktop, window }) => Phase::Pressed(Grab {
                at,
                desktop,
                window,
                size: (layout.width, layout.height),
            }),
            _ => Phase::Idle,
        };
    }

    /// To be called for moves with the button held. Returns whether the picture changes.
    pub fn moved(&mut self, mirror: &Mirror, layout: &Layout, at: Point, scale: f32) -> bool {
        let before = self.preview();
        let grab = match &self.phase {
            Phase::Pressed(grab) => {
                let far = |a: i32, b: i32| a.abs_diff(b) as f32 >= THRESHOLD * scale;
                if grab.window.is_none() || !(far(at.x, grab.at.x) || far(at.y, grab.at.y)) {
                    return false;
                }
                *grab
            }
            Phase::Dragging { grab, .. } => *grab,
            Phase::Idle | Phase::Dropped { .. } => return false,
        };
        self.phase = if grab.size == (layout.width, layout.height) {
            Phase::Dragging {
                grab,
                target: target(mirror, layout, &grab, at, scale),
            }
        } else {
            Phase::Idle
        };
        self.preview() != before
    }

    /// What the app should do, in this order. Usually one thing, or nothing.
    pub fn release(
        &mut self,
        mirror: &Mirror,
        layout: &Layout,
        at: Point,
        scale: f32,
    ) -> Vec<ToApp> {
        self.moved(mirror, layout, at, scale);
        match std::mem::take(&mut self.phase) {
            Phase::Pressed(grab) => {
                let same = matches!(
                    layout.hit(at),
                    Some(Hit::Cell { desktop, .. }) if desktop == grab.desktop
                );
                let message = match grab.window {
                    _ if !same => return vec![],
                    Some(window) => ToApp::Activate {
                        window,
                        desktop: grab.desktop,
                    },
                    None => ToApp::SwitchTo(grab.desktop),
                };
                vec![message]
            }
            Phase::Dragging {
                target: Some(target),
                ..
            } => {
                let Some(window) = mirror.window(target.window) else {
                    return vec![];
                };
                let moves = target.rect != window.rect;
                let mut messages = Vec::new();
                if let Some(desktop) = target.desktop {
                    messages.push(ToApp::MoveToDesktop {
                        window: target.window,
                        desktop,
                    });
                }
                if moves {
                    messages.push(ToApp::MoveOnScreen {
                        window: target.window,
                        x: target.rect.left,
                        y: target.rect.top,
                    });
                }
                if !messages.is_empty() {
                    self.phase = Phase::Dropped {
                        target,
                        before: (window.rect, window.presence.clone()),
                        moves,
                    };
                }
                messages
            }
            _ => vec![],
        }
    }

    /// Escape or a lost pointer. After a drop it means that the app didn't do as told.
    pub fn cancel(&mut self) {
        self.phase = Phase::Idle;
    }

    /// Drops what no longer fits the state. To be called before painting a new one.
    pub fn sync(&mut self, mirror: &Mirror) {
        let window = |id| mirror.window(id).filter(|w| !w.minimized);
        let over = match &self.phase {
            Phase::Idle => false,
            Phase::Pressed(grab) | Phase::Dragging { grab, .. } => {
                grab.window.is_some_and(|id| window(id).is_none())
            }
            // Over when everything asked for has happened. If the app does less, `cancel` ends it.
            Phase::Dropped {
                target,
                before,
                moves,
            } => window(target.window).is_none_or(|w| {
                let placed = !moves || w.rect != before.0;
                let sent = target.desktop.is_none() || w.presence != before.1;
                placed && sent
            }),
        };
        if over {
            self.phase = Phase::Idle;
        }
    }

    /// The dragged window's place, if it isn't its real one.
    pub fn preview(&self) -> Option<Moved> {
        match &self.phase {
            Phase::Dragging { target, .. } => *target,
            Phase::Dropped { target, .. } => Some(*target),
            _ => None,
        }
    }

    /// Between press and release.
    pub fn is_held(&self) -> bool {
        matches!(self.phase, Phase::Pressed(_) | Phase::Dragging { .. })
    }

    pub fn is_dragging(&self) -> bool {
        matches!(self.phase, Phase::Dragging { .. })
    }

    pub fn is_settling(&self) -> bool {
        matches!(self.phase, Phase::Dropped { .. })
    }
}

/// `None` if the pointer is too far away, which is where to drop a window that shouldn't move.
fn target(mirror: &Mirror, layout: &Layout, grab: &Grab, at: Point, scale: f32) -> Option<Moved> {
    let window = mirror.window(grab.window?)?;
    let right = layout.extra.map_or(layout.width, |e| e.rect.left);
    let near = |v: i32, end: i32| {
        let nearest = v.clamp(0, (end - 1).max(0));
        (v.abs_diff(nearest) as f32 <= MARGIN * scale).then_some(nearest)
    };
    let at = Point {
        x: near(at.x, right)?,
        y: near(at.y, layout.height)?,
    };
    let Hit::Cell { desktop, .. } = layout.hit(at)? else {
        return None;
    };
    let rect = window.rect;
    let to = layout.drag((grab.desktop, grab.at), (desktop, at), rect)?;
    let (dx, dy) = (
        to.x.saturating_sub(rect.left),
        to.y.saturating_sub(rect.top),
    );
    Some(Moved {
        window: window.id,
        rect: Rect::new(
            to.x,
            to.y,
            rect.right.saturating_add(dx),
            rect.bottom.saturating_add(dy),
        ),
        desktop: (desktop != grab.desktop).then_some(desktop),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskgrid_core::DesktopSet;
    use deskgrid_ipc::{State, ToTap, Window};

    const W: WindowId = WindowId(7);
    const RECT: Rect = Rect::new(480, 270, 1440, 810);

    fn setup() -> (Mirror, Layout) {
        let mut m = Mirror::default();
        m.apply(&ToTap::Snapshot(State {
            desktop_count: 7,
            monitors: vec![Rect::new(0, 0, 1920, 1080)],
            windows: vec![Window {
                id: W,
                rect: RECT,
                presence: Presence::On(DesktopSet::one(0)),
                minimized: false,
                icon: None,
                title: String::new(),
            }],
            ..State::default()
        }));
        let layout = m.layout(48, 1.0, None);
        (m, layout)
    }

    fn centre(layout: &Layout, desktop: usize) -> Point {
        let r = layout.cells[desktop].rect;
        Point {
            x: (r.left + r.right) / 2,
            y: (r.top + r.bottom) / 2,
        }
    }

    fn offset(p: Point, x: i32, y: i32) -> Point {
        Point {
            x: p.x + x,
            y: p.y + y,
        }
    }

    #[test]
    fn click_switches() {
        let (m, l) = setup();
        let mut p = Pointer::default();
        for desktop in [0, 4] {
            // A corner, away from the window.
            let r = l.cells[desktop].rect;
            let at = Point {
                x: r.left + 4,
                y: r.top + 2,
            };
            p.press(&l, at);
            assert!(p.is_held());
            assert!(!p.moved(&m, &l, offset(at, 3, 3), 1.0), "still a click");
            let done = p.release(&m, &l, offset(at, 3, 3), 1.0);
            assert_eq!(done, [ToApp::SwitchTo(desktop as u32)]);
            assert!(!p.is_held());
        }
        // Released elsewhere, the click is void.
        p.press(&l, centre(&l, 4));
        assert!(!p.moved(&m, &l, centre(&l, 5), 1.0));
        assert_eq!(p.release(&m, &l, centre(&l, 5), 1.0), []);
        // The "+1" marker.
        let extra = Point {
            x: l.width - 1,
            y: 5,
        };
        p.press(&l, extra);
        assert!(!p.is_held());
        assert_eq!(p.release(&m, &l, extra, 1.0), []);
    }

    #[test]
    fn click_on_a_window_focuses_it() {
        let (m, l) = setup();
        let mut p = Pointer::default();
        let at = centre(&l, 0);
        p.press(&l, at);
        assert!(!p.moved(&m, &l, offset(at, 2, 1), 1.0));
        let done = p.release(&m, &l, offset(at, 2, 1), 1.0);
        assert_eq!(
            done,
            [ToApp::Activate {
                window: W,
                desktop: 0
            }]
        );
        assert_eq!(p.preview(), None, "nothing moves");
    }

    #[test]
    fn drag_to_another_cell() {
        let (mut m, l) = setup();
        let mut p = Pointer::default();
        p.press(&l, centre(&l, 0));
        assert!(p.moved(&m, &l, centre(&l, 2), 1.0));
        let there = Moved {
            window: W,
            rect: RECT,
            desktop: Some(2),
        };
        assert_eq!(p.preview(), Some(there), "same place, other desktop");
        assert!(p.moved(&m, &l, offset(centre(&l, 2), 2, 0), 1.0), "follows");
        let moved = p.preview().unwrap();
        assert!(moved.rect.left > RECT.left && moved.rect.top == RECT.top);
        assert_eq!(moved.desktop, Some(2));

        // Nothing has been sent while dragging: all of it happens now.
        let done = p.release(&m, &l, centre(&l, 2), 1.0);
        let expected = ToApp::MoveToDesktop {
            window: W,
            desktop: 2,
        };
        assert_eq!(done, [expected]);

        // Stays there until the app has done it.
        m.apply(&ToTap::CurrentDesktop(1));
        p.sync(&m);
        assert!(p.is_settling());
        assert_eq!(p.preview(), Some(there));
        let mut window = m.window(W).unwrap().clone();
        window.presence = Presence::On(DesktopSet::one(2));
        m.apply(&ToTap::WindowUpsert(window));
        p.sync(&m);
        assert_eq!(p.preview(), None);
    }

    #[test]
    fn drop_elsewhere_in_another_cell() {
        let (mut m, l) = setup();
        let mut p = Pointer::default();
        p.press(&l, centre(&l, 0));
        let to = offset(centre(&l, 1), 6, 0);
        p.moved(&m, &l, to, 1.0);
        let target = p.preview().unwrap();
        let done = p.release(&m, &l, to, 1.0);
        assert_eq!(
            done,
            [
                ToApp::MoveToDesktop {
                    window: W,
                    desktop: 1
                },
                ToApp::MoveOnScreen {
                    window: W,
                    x: target.rect.left,
                    y: target.rect.top
                },
            ]
        );
        // Half done is not done.
        let mut window = m.window(W).unwrap().clone();
        window.presence = Presence::On(DesktopSet::one(1));
        m.apply(&ToTap::WindowUpsert(window.clone()));
        p.sync(&m);
        assert_eq!(p.preview(), Some(target));
        window.rect = target.rect;
        m.apply(&ToTap::WindowUpsert(window));
        p.sync(&m);
        assert!(!p.is_settling());
    }

    #[test]
    fn drag_within_the_cell() {
        let (m, l) = setup();
        let mut p = Pointer::default();
        let at = centre(&l, 0);
        p.press(&l, at);
        assert!(p.moved(&m, &l, offset(at, 5, 0), 1.0));
        let moved = p.preview().unwrap();
        assert_eq!(moved.desktop, None);
        assert_eq!(moved.rect.width(), RECT.width());
        assert!(moved.rect.left > RECT.left && moved.rect.top == RECT.top);
        assert_eq!(
            p.release(&m, &l, offset(at, 5, 0), 1.0),
            [ToApp::MoveOnScreen {
                window: W,
                x: moved.rect.left,
                y: RECT.top,
            }]
        );
        // And back to where it was.
        p.press(&l, at);
        p.moved(&m, &l, offset(at, 5, 0), 1.0);
        assert_eq!(p.release(&m, &l, at, 1.0), []);
        assert!(!p.is_settling());
    }

    #[test]
    fn outside() {
        let (m, l) = setup();
        let mut p = Pointer::default();
        p.press(&l, centre(&l, 0));
        assert!(p.moved(&m, &l, Point { x: 10, y: -10 }, 1.0));
        assert!(p.preview().is_some(), "a little too far is fine");
        assert!(p.moved(&m, &l, Point { x: 10, y: -100 }, 1.0));
        assert_eq!(p.preview(), None);
        assert_eq!(p.release(&m, &l, Point { x: 10, y: -100 }, 1.0), []);
    }

    #[test]
    fn drags_end_when_things_change() {
        let (mut m, l) = setup();
        let mut p = Pointer::default();
        let start = |p: &mut Pointer, m: &Mirror| {
            p.press(&l, centre(&l, 0));
            p.moved(m, &l, centre(&l, 1), 1.0);
            assert!(p.is_dragging());
        };
        start(&mut p, &m);
        p.cancel();
        assert_eq!(p.release(&m, &l, centre(&l, 1), 1.0), [], "cancelled");

        start(&mut p, &m);
        let smaller = m.layout(34, 1.0, None);
        assert!(p.moved(&m, &smaller, centre(&smaller, 1), 1.0));
        assert!(!p.is_held(), "the taskbar changed its height");

        start(&mut p, &m);
        m.apply(&ToTap::WindowRemove(W));
        p.sync(&m);
        assert!(!p.is_held(), "the window is gone");
    }
}
