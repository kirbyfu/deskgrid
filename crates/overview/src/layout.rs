//! Where everything goes: the cells on each monitor, and the windows' tiles in them.
//!
//! Each monitor gets the whole grid, centred, with cells in the monitor's own proportions. A cell's
//! background is that desktop's wallpaper on that monitor, drawn over the whole cell.

use deskgrid_core::{Grid, Point, Rect, WindowId};

use crate::{Input, Mode, Window, spread::spread};

/// Between cells, and around the grid, at 100%.
const GAP: f64 = 16.0;
/// Between a cell's edge and what's in it.
const PAD: f64 = 8.0;
const CAPTION: f64 = 24.0;
/// Between spread tiles.
const SPACING: f64 = 12.0;
/// Height of the desktop number's box.
const LABEL: f64 = 24.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tile {
    pub window: WindowId,
    /// The strip with the app's icon and the title. Right above the thumbnail and as wide, except
    /// in [`Mode::Real`] for a window at the top of the screen: then it covers the thumbnail's top,
    /// so draw it after the thumbnail.
    pub caption: Rect,
    /// In the window's proportions. In [`Mode::Real`] it can stick out of the cell, where the
    /// window sticks out of its monitor: draw it clipped to the cell.
    pub thumbnail: Rect,
    pub minimized: bool,
    /// The window that had the focus, on the current desktop.
    pub focused: bool,
    /// Highlighted with the arrow keys.
    pub selected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellLayout {
    pub desktop: u32,
    pub rect: Rect,
    pub current: bool,
    /// Where the desktop's number goes: the bottom-left corner, where the taskbar usually is.
    pub label: Rect,
    /// Highlighted with the arrow keys, which only happens to a cell without windows.
    pub selected: bool,
    /// In painting order: bottom first.
    pub tiles: Vec<Tile>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorLayout {
    pub bounds: Rect,
    /// One per desktop of the grid, in order.
    pub cells: Vec<CellLayout>,
}

/// Something on the overview: a window's tile, or a cell where there's none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Tile {
        monitor: usize,
        desktop: u32,
        window: WindowId,
    },
    Cell {
        monitor: usize,
        desktop: u32,
    },
}

impl Hit {
    /// The monitor and the desktop.
    pub fn cell(&self) -> (usize, u32) {
        match *self {
            Self::Tile {
                monitor, desktop, ..
            }
            | Self::Cell { monitor, desktop } => (monitor, desktop),
        }
    }

    pub fn window(&self) -> Option<WindowId> {
        match *self {
            Self::Tile { window, .. } => Some(window),
            Self::Cell { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub mode: Mode,
    /// In the order of [`Input::monitors`].
    pub monitors: Vec<MonitorLayout>,
}

impl Layout {
    pub fn new(input: &Input, mode: Mode) -> Self {
        let shown_on: Vec<Option<usize>> =
            input.windows.iter().map(|w| input.monitor_of(w)).collect();
        let monitors = input
            .monitors
            .iter()
            .enumerate()
            .map(|(m, monitor)| {
                let scale = monitor.factor();
                let cells = cell_rects(&monitor.bounds, input.grid, scale)
                    .into_iter()
                    .enumerate()
                    .map(|(desktop, rect)| {
                        let desktop = desktop as u32;
                        // Bottom first, the minimized ones below all others.
                        let mut windows: Vec<&Window> = input
                            .windows
                            .iter()
                            .zip(&shown_on)
                            .rev()
                            .filter(|(w, on)| **on == Some(m) && w.presence.includes(desktop))
                            .map(|(w, _)| w)
                            .collect();
                        windows.sort_by_key(|w| !w.minimized);
                        let cell = Cell {
                            desktop,
                            rect,
                            bounds: monitor.bounds,
                            work: monitor.work,
                            scale,
                        };
                        cell.lay_out(&windows, input, mode)
                    })
                    .collect();
                MonitorLayout {
                    bounds: monitor.bounds,
                    cells,
                }
            })
            .collect();
        Self { mode, monitors }
    }

    pub fn cell(&self, monitor: usize, desktop: u32) -> Option<&CellLayout> {
        self.monitors.get(monitor)?.cells.get(desktop as usize)
    }

    /// The tile under `p`, topmost first, or else the cell. `None` between cells.
    pub fn hit(&self, p: Point) -> Option<Hit> {
        let (monitor, cell) = self.monitors.iter().enumerate().find_map(|(monitor, m)| {
            let cell = m.cells.iter().find(|c| c.rect.contains(p))?;
            Some((monitor, cell))
        })?;
        let desktop = cell.desktop;
        let tile = cell
            .tiles
            .iter()
            .rev()
            .find(|t| t.caption.contains(p) || t.thumbnail.contains(p));
        Some(match tile {
            Some(t) => Hit::Tile {
                monitor,
                desktop,
                window: t.window,
            },
            None => Hit::Cell { monitor, desktop },
        })
    }

    /// The cell a window dropped at `p` lands in: the nearest one on the monitor under `p`, so
    /// that the gaps around cells don't swallow drops.
    pub fn drop_target(&self, p: Point) -> Option<(usize, u32)> {
        let monitor = self.monitors.iter().position(|m| m.bounds.contains(p))?;
        let distance = |r: &Rect| {
            let off = |v: i32, lo: i32, hi: i32| {
                (i64::from(lo) - i64::from(v))
                    .max(i64::from(v) - i64::from(hi) + 1)
                    .max(0)
            };
            off(p.x, r.left, r.right) + off(p.y, r.top, r.bottom)
        };
        let cells = &self.monitors[monitor].cells;
        let cell = cells.iter().min_by_key(|c| distance(&c.rect))?;
        Some((monitor, cell.desktop))
    }

    /// The point on the real screen that `p` stands for in a cell, as in [`Mode::Real`]. Points
    /// outside the cell count as the nearest one inside.
    pub fn to_screen(&self, monitor: usize, desktop: u32, p: Point) -> Option<Point> {
        let m = self.monitors.get(monitor)?;
        let cell = m.cells.get(desktop as usize)?;
        Some(Projection::new(m.bounds, cell.rect).back(p))
    }

    /// Every tile and cell where it is, to look things up by.
    pub(crate) fn items(&self) -> impl Iterator<Item = (Hit, &CellLayout, Option<&Tile>)> {
        self.monitors.iter().enumerate().flat_map(|(monitor, m)| {
            m.cells.iter().flat_map(move |cell| {
                let desktop = cell.desktop;
                let tiles = cell.tiles.iter().map(move |t| {
                    let hit = Hit::Tile {
                        monitor,
                        desktop,
                        window: t.window,
                    };
                    (hit, cell, Some(t))
                });
                std::iter::once((Hit::Cell { monitor, desktop }, cell, None)).chain(tiles)
            })
        })
    }

    pub(crate) fn tile(&self, hit: Hit) -> Option<&Tile> {
        let window = hit.window()?;
        let (monitor, desktop) = hit.cell();
        let cell = self.cell(monitor, desktop)?;
        cell.tiles.iter().find(|t| t.window == window)
    }

    /// Whether `hit` is still there: a tile, or a cell without tiles.
    pub(crate) fn has(&self, hit: Hit) -> bool {
        match hit {
            Hit::Tile { .. } => self.tile(hit).is_some(),
            Hit::Cell { monitor, desktop } => self
                .cell(monitor, desktop)
                .is_some_and(|c| c.tiles.is_empty()),
        }
    }

    pub(crate) fn select(&mut self, selected: Option<Hit>) {
        for m in &mut self.monitors {
            for cell in &mut m.cells {
                cell.selected = false;
                for tile in &mut cell.tiles {
                    tile.selected = false;
                }
            }
        }
        let Some(hit) = selected else {
            return;
        };
        let (monitor, desktop) = hit.cell();
        let Some(cell) = self
            .monitors
            .get_mut(monitor)
            .and_then(|m| m.cells.get_mut(desktop as usize))
        else {
            return;
        };
        match hit.window() {
            Some(window) => cell
                .tiles
                .iter_mut()
                .filter(|t| t.window == window)
                .for_each(|t| t.selected = true),
            None => cell.selected = true,
        }
    }
}

/// The cells of the grid on a monitor, in order: as large as fits with the gaps, in the monitor's
/// proportions, and centred.
fn cell_rects(bounds: &Rect, grid: Grid, scale: f64) -> Vec<Rect> {
    let gap = (GAP * scale).round();
    let (w, h) = (bounds.width().max(1) as f64, bounds.height().max(1) as f64);
    let (rows, cols) = (f64::from(grid.rows()), f64::from(grid.cols()));
    let room_w = (w - gap * (cols + 1.0)).max(cols);
    let room_h = (h - gap * (rows + 1.0)).max(rows);
    let cell_w = (room_w / cols).min(room_h / rows * w / h);
    let cell_h = cell_w * h / w;
    let left = f64::from(bounds.left) + (w - cell_w * cols - gap * (cols - 1.0)) / 2.0;
    let top = f64::from(bounds.top) + (h - cell_h * rows - gap * (rows - 1.0)) / 2.0;
    (0..grid.desktops())
        .map(|i| {
            let (row, col) = (f64::from(i / grid.cols()), f64::from(i % grid.cols()));
            let x = left + col * (cell_w + gap);
            let y = top + row * (cell_h + gap);
            let round = |v: f64| v.round() as i32;
            Rect::new(round(x), round(y), round(x + cell_w), round(y + cell_h))
        })
        .collect()
}

/// How a cell shows its monitor: scaled, not cropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Projection {
    from: Rect,
    to: Rect,
}

impl Projection {
    pub(crate) fn new(from: Rect, to: Rect) -> Self {
        Self { from, to }
    }

    fn factors(&self) -> (f64, f64) {
        let ratio = |to: i64, from: i64| to.max(1) as f64 / from.max(1) as f64;
        (
            ratio(self.to.width(), self.from.width()),
            ratio(self.to.height(), self.from.height()),
        )
    }

    /// The smaller of the two, should they differ by rounding.
    pub(crate) fn scale(&self) -> f64 {
        let (x, y) = self.factors();
        x.min(y)
    }

    pub(crate) fn point(&self, x: f64, y: f64) -> (f64, f64) {
        let (sx, sy) = self.factors();
        (
            f64::from(self.to.left) + (x - f64::from(self.from.left)) * sx,
            f64::from(self.to.top) + (y - f64::from(self.from.top)) * sy,
        )
    }

    /// Rounding each edge, rather than place and size, keeps adjacent windows adjacent.
    pub(crate) fn rect(&self, r: &Rect) -> Rect {
        let (left, top) = self.point(f64::from(r.left), f64::from(r.top));
        let (right, bottom) = self.point(f64::from(r.right), f64::from(r.bottom));
        let round = |v: f64| v.round() as i32;
        Rect::new(round(left), round(top), round(right), round(bottom))
    }

    /// The other way, from the middle of the pixel at `p`, which counts as the nearest one in the
    /// cell.
    pub(crate) fn back(&self, p: Point) -> Point {
        let (sx, sy) = self.factors();
        let axis = |v: i32, lo: i32, hi: i32, from: i32, s: f64| {
            let v = f64::from(v.clamp(lo, (hi - 1).max(lo))) + 0.5;
            (f64::from(from) + (v - f64::from(lo)) / s).floor() as i32
        };
        Point {
            x: axis(p.x, self.to.left, self.to.right, self.from.left, sx),
            y: axis(p.y, self.to.top, self.to.bottom, self.from.top, sy),
        }
    }
}

/// One desktop on one monitor, before its windows are in it.
struct Cell {
    desktop: u32,
    rect: Rect,
    bounds: Rect,
    work: Rect,
    scale: f64,
}

impl Cell {
    /// `windows` bottom first.
    fn lay_out(&self, windows: &[&Window], input: &Input, mode: Mode) -> CellLayout {
        let px = |v: f64| (v * self.scale).round() as i32;
        let rect = self.rect;
        let (pad, size) = (px(PAD), px(LABEL));
        let wide = if self.desktop + 1 >= 10 {
            size * 3 / 2
        } else {
            size
        };
        let label = Rect::new(
            rect.left + pad,
            rect.bottom - pad - size,
            rect.left + pad + wide,
            rect.bottom - pad,
        );
        let real = Projection::new(self.bounds, rect);
        let caption = (CAPTION * self.scale).min(rect.height() as f64 / 6.0);
        let current = self.desktop == input.current_desktop;

        let places: Vec<(Rect, Rect)> = match mode {
            Mode::Real => windows
                .iter()
                .map(|w| {
                    let thumbnail = real.rect(&w.rect);
                    let strip = caption.round() as i32;
                    let top = thumbnail.top.saturating_sub(strip).max(rect.top);
                    let caption = Rect {
                        top,
                        bottom: top.saturating_add(strip),
                        ..thumbnail
                    };
                    (caption, thumbnail)
                })
                .collect(),
            Mode::Spread => {
                // Above the label, and off the taskbar if it's somewhere else.
                let inside = Rect::new(
                    rect.left + pad,
                    rect.top + pad,
                    rect.right - pad,
                    label.top - pad,
                );
                let area = real.rect(&self.work).intersect(&inside).unwrap_or(inside);
                let ids: Vec<(WindowId, Rect)> = windows.iter().map(|w| (w.id, w.rect)).collect();
                spread(&ids, &real, &area, caption, SPACING * self.scale)
            }
        };
        let tiles = windows
            .iter()
            .zip(places)
            .map(|(w, (caption, thumbnail))| Tile {
                window: w.id,
                caption,
                thumbnail,
                minimized: w.minimized,
                focused: current && input.focused == Some(w.id),
                selected: false,
            })
            .collect();
        CellLayout {
            desktop: self.desktop,
            rect,
            current,
            label,
            selected: false,
            tiles,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::Monitor;
    use deskgrid_core::{DesktopSet, Presence};

    pub(crate) const LEFT: Rect = Rect::new(0, 0, 1920, 1080);
    /// Portrait, to the right, at 150%.
    pub(crate) const RIGHT: Rect = Rect::new(1920, 0, 3000, 1920);

    pub(crate) fn monitor(bounds: Rect, scale: f32) -> Monitor {
        Monitor {
            bounds,
            work: Rect {
                bottom: bounds.bottom - (48.0 * scale) as i32,
                ..bounds
            },
            scale,
        }
    }

    pub(crate) fn on(desktops: &[u32]) -> Presence {
        Presence::On(desktops.iter().copied().collect::<DesktopSet>())
    }

    pub(crate) fn window(id: u64, rect: Rect, presence: Presence) -> Window {
        Window {
            id: WindowId(id),
            rect,
            presence,
            maximized: false,
            minimized: false,
        }
    }

    /// Two monitors. On desktop 0: A over B on the left, C on the right. D is pinned, on the
    /// left; E is on desktops 1 and 3, on the right, and minimized.
    pub(crate) fn input() -> Input {
        let mut e = window(5, Rect::new(2000, 100, 2900, 900), on(&[1, 3]));
        e.minimized = true;
        Input {
            monitors: vec![monitor(LEFT, 1.0), monitor(RIGHT, 1.5)],
            grid: Grid::default(),
            current_desktop: 0,
            windows: vec![
                window(1, Rect::new(100, 100, 900, 700), on(&[0])),
                window(2, Rect::new(500, 300, 1400, 900), on(&[0])),
                window(3, Rect::new(2000, 200, 2800, 1000), on(&[0])),
                window(4, Rect::new(1500, 600, 1800, 900), Presence::Pinned),
                e,
            ],
            focused: Some(WindowId(2)),
        }
    }

    pub(crate) fn ids(cell: &CellLayout) -> Vec<u64> {
        cell.tiles.iter().map(|t| t.window.0).collect()
    }

    pub(crate) fn centre(r: &Rect) -> Point {
        Point {
            x: (r.left + r.right) / 2,
            y: (r.top + r.bottom) / 2,
        }
    }

    #[test]
    fn cells_fill_the_monitor_in_its_shape() {
        let l = Layout::new(&input(), Mode::Spread);
        let [left, right] = &l.monitors[..] else {
            panic!()
        };
        assert_eq!(left.cells.len(), 6);
        // Three across set the width: 16 px gaps around and between.
        assert_eq!(left.cells[0].rect.left, 16);
        assert_eq!(left.cells[2].rect.right, 1920 - 16);
        assert_eq!(left.cells[1].rect.left - left.cells[0].rect.right, 16);
        assert_eq!(left.cells[3].rect.top - left.cells[0].rect.bottom, 16);
        for (m, monitor) in [(left, LEFT), (right, RIGHT)] {
            let shape = monitor.width() as f64 / monitor.height() as f64;
            for c in &m.cells {
                let r = c.rect;
                assert!((r.width() as f64 / r.height() as f64 - shape).abs() < 0.01);
                assert_eq!(r.intersect(&monitor), Some(r));
            }
        }
        let r = right.cells[0].rect;
        assert!(r.height() > r.width(), "portrait");
        assert_eq!(right.cells[0].rect.left, 1920 + 24, "gaps at 150%");
        let flags: Vec<bool> = left.cells.iter().map(|c| c.current).collect();
        assert_eq!(flags, [true, false, false, false, false, false]);
        let bottom = left.cells[0].rect.bottom;
        assert_eq!(
            left.cells[0].label,
            Rect::new(24, bottom - 32, 48, bottom - 8)
        );
    }

    #[test]
    fn each_monitor_shows_its_own_windows() {
        let l = Layout::new(&input(), Mode::Real);
        let cells = |m: usize| -> Vec<Vec<u64>> { l.monitors[m].cells.iter().map(ids).collect() };
        assert_eq!(
            cells(0),
            [vec![4, 2, 1], vec![4], vec![4], vec![4], vec![4], vec![4]]
        );
        assert_eq!(
            cells(1),
            [vec![3], vec![5], vec![], vec![5], vec![], vec![]]
        );
        let spread = Layout::new(&input(), Mode::Spread);
        assert_eq!(spread.monitors[0].cells[0].tiles.len(), 3);
    }

    #[test]
    fn real_mode_shows_the_screen_scaled() {
        let l = Layout::new(&input(), Mode::Real);
        let cell = &l.monitors[0].cells[0];
        let real = Projection::new(LEFT, cell.rect);
        let a = &cell.tiles[2];
        assert_eq!(a.thumbnail, real.rect(&Rect::new(100, 100, 900, 700)));
        assert_eq!(a.caption.bottom, a.thumbnail.top);
        assert_eq!(a.caption.height(), 24);
        // Minimized, at the bottom of the pile.
        let mut i = input();
        i.windows[0].minimized = true;
        let l = Layout::new(&i, Mode::Real);
        assert_eq!(ids(&l.monitors[0].cells[0]), [1, 4, 2]);
        assert!(l.monitors[0].cells[0].tiles[0].minimized);
    }

    #[test]
    fn captions_stay_in_the_cell() {
        let mut i = input();
        i.windows[0].rect = Rect::new(0, 0, 1920, 1032);
        let l = Layout::new(&i, Mode::Real);
        let cell = &l.monitors[0].cells[0];
        let t = cell.tiles.iter().find(|t| t.window == WindowId(1)).unwrap();
        assert_eq!(t.caption.top, cell.rect.top);
        assert_eq!(t.thumbnail.top, cell.rect.top, "covers it");
    }

    #[test]
    fn spread_tiles_stay_in_their_cells() {
        let l = Layout::new(&input(), Mode::Spread);
        for m in &l.monitors {
            for c in &m.cells {
                for t in &c.tiles {
                    let r = t.caption.union(&t.thumbnail);
                    assert_eq!(r.intersect(&c.rect), Some(r));
                    assert!(t.caption.bottom <= c.label.top, "above the label");
                }
            }
        }
    }

    #[test]
    fn only_the_current_copy_of_the_focused_window_is_marked() {
        let mut i = input();
        i.focused = Some(WindowId(4));
        let l = Layout::new(&i, Mode::Spread);
        let focused: Vec<u32> = l.monitors[0]
            .cells
            .iter()
            .filter(|c| c.tiles.iter().any(|t| t.focused))
            .map(|c| c.desktop)
            .collect();
        assert_eq!(focused, [0]);
    }

    #[test]
    fn hits() {
        let l = Layout::new(&input(), Mode::Real);
        let cell = &l.monitors[0].cells[0];
        let at = |r: &Rect| centre(r);
        let a = cell.tiles[2].thumbnail;
        let b = cell.tiles[1].thumbnail;
        let tile = |id| Hit::Tile {
            monitor: 0,
            desktop: 0,
            window: WindowId(id),
        };
        assert_eq!(
            l.hit(Point {
                x: a.left + 2,
                y: a.top + 2
            }),
            Some(tile(1))
        );
        assert_eq!(
            l.hit(Point {
                x: b.right - 2,
                y: b.bottom - 2
            }),
            Some(tile(2))
        );
        assert_eq!(
            l.hit(Point {
                x: a.left + 2,
                y: a.top - 3
            }),
            Some(tile(1)),
            "caption"
        );
        // Where they overlap, the one on top.
        assert_eq!(
            l.hit(Point {
                x: b.left + 2,
                y: b.top + 2
            }),
            Some(tile(1))
        );
        let empty = &l.monitors[1].cells[2];
        assert_eq!(
            l.hit(at(&empty.rect)),
            Some(Hit::Cell {
                monitor: 1,
                desktop: 2
            })
        );
        assert_eq!(l.hit(Point { x: 2, y: 2 }), None, "between cells");
        assert_eq!(
            l.drop_target(Point { x: 2, y: 2 }),
            Some((0, 0)),
            "but drops count"
        );
        assert_eq!(l.drop_target(Point { x: 1919, y: 1079 }), Some((0, 5)));
        assert_eq!(l.drop_target(Point { x: -5, y: 5 }), None);
    }

    #[test]
    fn to_the_screen_and_back() {
        let l = Layout::new(&input(), Mode::Real);
        let cell = l.monitors[0].cells[4].rect;
        let real = Projection::new(LEFT, cell);
        let p = l.to_screen(0, 4, centre(&cell)).unwrap();
        assert!((p.x - 960).abs() <= 3 && (p.y - 540).abs() <= 3, "{p:?}");
        let (x, y) = real.point(f64::from(p.x), f64::from(p.y));
        assert!(
            (x - f64::from(centre(&cell).x)).abs() <= 1.0
                && (y - f64::from(centre(&cell).y)).abs() <= 1.0
        );
        let corner = l.to_screen(0, 4, Point { x: -100, y: -100 }).unwrap();
        assert_eq!(
            corner,
            Point { x: 1, y: 1 },
            "the nearest pixel in the cell"
        );
        assert_eq!(l.to_screen(2, 0, corner), None);
    }

    #[test]
    fn any_grid_and_odd_monitors() {
        for (rows, cols) in [(1, 1), (1, 4), (3, 3), (4, 8)] {
            let mut i = input();
            i.grid = Grid::new(rows, cols).unwrap();
            i.monitors.push(Monitor {
                bounds: Rect::default(),
                work: Rect::new(5, 5, 0, 0),
                scale: f32::NAN,
            });
            for mode in [Mode::Spread, Mode::Real] {
                let l = Layout::new(&i, mode);
                assert_eq!(l.monitors[0].cells.len() as u32, rows * cols);
                l.hit(Point { x: 0, y: 0 });
            }
        }
    }
}
