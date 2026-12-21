//! Minimap geometry, following the mockup in `crates/minimap/examples/common/mockup.html`.
//!
//! Everything is in device pixels relative to the minimap's top-left corner. This code runs inside
//! Explorer on data that came over a pipe, so it must cope with any input without panicking.

use crate::{
    Grid, Point, Presence, Rect, WindowId,
    colour::{self, Rgb},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(
    feature = "config",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "lowercase")
)]
pub enum Taskbars {
    #[default]
    Primary,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(
    feature = "config",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "lowercase")
)]
pub enum Tint {
    #[default]
    Soft,
    Neutral,
}

/// What the cells are made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(
    feature = "config",
    derive(serde::Serialize, serde::Deserialize),
    serde(try_from = "String", into = "String")
)]
pub enum Background {
    /// Shades of the taskbar, whatever it looks like.
    #[default]
    Taskbar,
    /// Solid greys, as before 0.2.
    Classic,
    /// The user's colour, with [`MinimapSettings::opacity`].
    Colour(Rgb),
}

impl TryFrom<String> for Background {
    type Error = String;
    fn try_from(text: String) -> Result<Self, String> {
        match text.trim() {
            "taskbar" => Ok(Self::Taskbar),
            "classic" => Ok(Self::Classic),
            other => colour::parse_hex(other).map(Self::Colour).ok_or_else(|| {
                format!(
                    "a minimap background of \"{text}\" isn't supported: use \"taskbar\", \
                     \"classic\" or a colour like \"#202020\""
                )
            }),
        }
    }
}

impl From<Background> for String {
    fn from(b: Background) -> String {
        match b {
            Background::Taskbar => "taskbar".into(),
            Background::Classic => "classic".into(),
            Background::Colour(c) => colour::hex(c),
        }
    }
}

/// In percent: how much of the background colour covers the taskbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    feature = "config",
    derive(serde::Serialize, serde::Deserialize),
    serde(try_from = "u8", into = "u8")
)]
pub struct Opacity(u8);

impl Opacity {
    pub fn new(percent: u8) -> Option<Self> {
        (percent <= 100).then_some(Self(percent))
    }

    pub fn percent(self) -> u8 {
        self.0
    }
}

impl Default for Opacity {
    fn default() -> Self {
        Self(100)
    }
}

impl TryFrom<u8> for Opacity {
    type Error = String;
    fn try_from(percent: u8) -> Result<Self, String> {
        Self::new(percent).ok_or_else(|| {
            format!("an opacity of {percent} isn't supported: use 0 to 100 (percent)")
        })
    }
}

impl From<Opacity> for u8 {
    fn from(o: Opacity) -> u8 {
        o.0
    }
}

/// Cell width in percent. At 100 a cell has the proportions of the real screens. The height is
/// always that of the taskbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    feature = "config",
    derive(serde::Serialize, serde::Deserialize),
    serde(try_from = "u16", into = "u16")
)]
pub struct Size(u16);

impl Size {
    pub const MIN: u16 = 50;
    pub const MAX: u16 = 300;

    pub fn new(percent: u16) -> Option<Self> {
        (Self::MIN..=Self::MAX)
            .contains(&percent)
            .then_some(Self(percent))
    }

    pub fn percent(self) -> u16 {
        self.0
    }
}

impl Default for Size {
    fn default() -> Self {
        Self(100)
    }
}

impl TryFrom<u16> for Size {
    type Error = String;
    fn try_from(percent: u16) -> Result<Self, String> {
        Self::new(percent).ok_or_else(|| {
            format!(
                "a minimap size of {percent} isn't supported: use {} to {} (percent)",
                Self::MIN,
                Self::MAX
            )
        })
    }
}

impl From<Size> for u16 {
    fn from(s: Size) -> u16 {
        s.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(
    feature = "config",
    derive(serde::Serialize, serde::Deserialize),
    serde(default)
)]
pub struct MinimapSettings {
    pub taskbars: Taskbars,
    pub tint: Tint,
    pub size: Size,
    pub background: Background,
    pub opacity: Opacity,
}

#[derive(Debug, Clone, Copy)]
pub struct WindowInput<'a> {
    pub id: WindowId,
    /// In virtual-screen coordinates.
    pub rect: Rect,
    pub presence: &'a Presence,
}

#[derive(Debug, Clone, Copy)]
pub struct LayoutInput<'a> {
    /// In device pixels.
    pub taskbar_height: i32,
    /// 1.0 at 96 DPI.
    pub scale: f32,
    pub grid: Grid,
    pub size: Size,
    pub desktop_count: u32,
    /// In virtual-screen coordinates.
    pub monitors: &'a [Rect],
    /// Topmost first, without minimized windows.
    pub windows: &'a [WindowInput<'a>],
}

/// The dark plate behind an icon: a thin edge, around the plate, around the icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IconPlate {
    pub edge: Rect,
    pub plate: Rect,
    pub icon: Rect,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowLayout {
    pub id: WindowId,
    /// The visible part, including its border of one [`Layout::line`].
    pub rect: Rect,
    /// `None` if the cells are too small for icons. May stick out of a small window, but never out
    /// of the cell.
    pub icon: Option<IconPlate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellLayout {
    pub desktop: u32,
    pub rect: Rect,
    /// The parts of the cell covered by a monitor. The rest is space no monitor shows.
    pub monitors: Vec<Rect>,
    /// Lines between adjacent monitors, drawn over the windows.
    pub dividers: Vec<Rect>,
    /// In painting order: bottom first.
    pub windows: Vec<WindowLayout>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtraMarker {
    pub rect: Rect,
    /// The N in "+N".
    pub count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Cell {
        desktop: u32,
        window: Option<WindowId>,
    },
    /// The "+N" marker.
    Extra,
}

#[derive(Debug, Clone)]
pub struct Layout {
    pub width: i32,
    pub height: i32,
    /// Thickness of gaps, borders, dividers and the outline of the current desktop.
    pub line: i32,
    /// One per desktop in the grid, in order.
    pub cells: Vec<CellLayout>,
    /// To the right of the cells, if there are desktops outside the grid.
    pub extra: Option<ExtraMarker>,
    screen: Rect,
}

impl Layout {
    pub fn new(input: &LayoutInput) -> Self {
        let scale = match input.scale {
            s if s.is_finite() => s.clamp(0.5, 8.0),
            _ => 1.0,
        };
        // Rounded down so that the map stays dense at 150%.
        let line = (scale as i32).max(1);
        let rows = input.grid.rows() as i32;
        let cols = input.grid.cols() as i32;
        let screen = input
            .monitors
            .iter()
            .filter(|m| !m.is_empty())
            .copied()
            .reduce(|a, b| a.union(&b))
            .unwrap_or(Rect::new(0, 0, 1920, 1080));

        // The cells always fill the taskbar, so some rows may be a pixel taller than others.
        let content_height = (input.taskbar_height.clamp(0, 4096) - line * (rows + 1)).max(rows);
        let height = content_height + line * (rows + 1);
        let aspect = (screen.width() as f64 / screen.height() as f64).clamp(0.25, 12.0);
        let percent = f64::from(input.size.percent());
        let cell_width =
            ((f64::from(content_height / rows) * aspect * percent / 100.0).round() as i32).max(4);

        let cells = (0..rows * cols)
            .map(|i| {
                let (row, col) = (i / cols, i % cols);
                let left = line + col * (cell_width + line);
                let y = |r: i32| line * (row + 1) + content_height * r / rows;
                let rect = Rect::new(left, y(row), left + cell_width, y(row + 1));
                lay_out_cell(i as u32, rect, &screen, input, scale, line)
            })
            .collect();

        let mut width = line + cols * (cell_width + line);
        let count = input.grid.extra(input.desktop_count);
        let extra = (count > 0).then(|| {
            let chars = 2 + count.ilog10() as i32;
            let w = ((6 + 6 * chars) as f32 * scale).round() as i32;
            let rect = Rect::new(width, 0, width + w, height);
            width += w;
            ExtraMarker { rect, count }
        });

        Self {
            width,
            height,
            line,
            cells,
            extra,
            screen,
        }
    }

    /// What's at `p`. The gaps belong to a neighbouring cell, so that there are no dead spots, in
    /// particular not along the edge of the screen. `None` only outside the minimap.
    pub fn hit(&self, p: Point) -> Option<Hit> {
        if !Rect::new(0, 0, self.width, self.height).contains(p) {
            return None;
        }
        if self.extra.is_some_and(|e| e.rect.contains(p)) {
            return Some(Hit::Extra);
        }
        // Cells are in order, so the first one reaching past `p` is it.
        let cell = self
            .cells
            .iter()
            .find(|c| p.x < c.rect.right + self.line && p.y < c.rect.bottom + self.line)?;
        let window = cell
            .windows
            .iter()
            .rev()
            .find(|w| w.rect.contains(p) || w.icon.is_some_and(|i| i.edge.contains(p)));
        Some(Hit::Cell {
            desktop: cell.desktop,
            window: window.map(|w| w.id),
        })
    }

    /// The virtual-screen position shown at `p` in the cell of `desktop`. Points outside the cell
    /// count as the nearest one inside.
    pub fn to_screen(&self, desktop: u32, p: Point) -> Option<Point> {
        let cell = self.cells.get(desktop as usize)?.rect;
        let map = |v: i32, lo: i32, hi: i32, screen_lo: i32, screen_len: i64| {
            // The centre of the pixel, hence the halves.
            let offset = 2 * i64::from(v.clamp(lo, hi - 1) - lo) + 1;
            let len = 2 * i64::from(hi - lo);
            (i64::from(screen_lo) + offset * screen_len / len) as i32
        };
        Some(Point {
            x: map(
                p.x,
                cell.left,
                cell.right,
                self.screen.left,
                self.screen.width(),
            ),
            y: map(
                p.y,
                cell.top,
                cell.bottom,
                self.screen.top,
                self.screen.height(),
            ),
        })
    }

    /// The new top-left corner of a window at `window` (virtual-screen coordinates) dragged from a
    /// point in one desktop's cell to a point in another's, or the same. It moves as the point does
    /// on the screen, but no further than to an edge of the screen as a whole, so that it can't get
    /// lost.
    pub fn drag(&self, from: (u32, Point), to: (u32, Point), window: Rect) -> Option<Point> {
        let (a, b) = (self.to_screen(from.0, from.1)?, self.to_screen(to.0, to.1)?);
        let x = window.left.saturating_add(b.x.saturating_sub(a.x));
        let y = window.top.saturating_add(b.y.saturating_sub(a.y));
        let s = &self.screen;
        Some(Point {
            x: keep_on(x, window.left, window.width(), s.left, s.right),
            y: keep_on(y, window.top, window.height(), s.top, s.bottom),
        })
    }
}

/// `to`, or closer to `from`, so that a span of `len` starting there stays within `lo..hi` if it
/// fits. A window that was partly outside before may stay as far out, but go no further.
fn keep_on(to: i32, from: i32, len: i64, lo: i32, hi: i32) -> i32 {
    let (to, from, lo, hi) = (i64::from(to), i64::from(from), i64::from(lo), i64::from(hi));
    let max = (hi - len).max(lo).max(from.min(hi));
    let min = lo.min(from).min(max);
    to.clamp(min, max) as i32
}

fn lay_out_cell(
    desktop: u32,
    cell: Rect,
    screen: &Rect,
    input: &LayoutInput,
    scale: f32,
    line: i32,
) -> CellLayout {
    let project = |r: &Rect| project(r, screen, &cell);
    // Dividers stop short of the cell's edges, so that they don't join the gaps around it: the
    // monitors of a desktop mustn't look like desktops of their own.
    let short = |len: i64| (2 * line).min((len / 4) as i32);
    let along_x = Rect {
        top: cell.top + short(cell.height()),
        bottom: cell.bottom - short(cell.height()),
        ..cell
    };
    let along_y = Rect {
        left: cell.left + short(cell.width()),
        right: cell.right - short(cell.width()),
        ..cell
    };
    let mut dividers = Vec::new();
    for a in input.monitors {
        for b in input.monitors {
            if a.right == b.left
                && let Some((top, bottom)) = overlap((a.top, a.bottom), (b.top, b.bottom))
                && let Some(r) = project(&Rect { top, bottom, ..*b })
            {
                let right = r.left + line;
                dividers.extend(Rect { right, ..r }.intersect(&along_x));
            }
            if a.bottom == b.top
                && let Some((left, right)) = overlap((a.left, a.right), (b.left, b.right))
                && let Some(r) = project(&Rect { left, right, ..*b })
            {
                let bottom = r.top + line;
                dividers.extend(Rect { bottom, ..r }.intersect(&along_y));
            }
        }
    }
    let windows = input
        .windows
        .iter()
        .rev()
        .filter(|w| w.presence.includes(desktop))
        .filter_map(|w| {
            let r = project(&w.rect)?;
            // Keep tiny windows visible: a border with something in it.
            let (left, right) = widen((r.left, r.right), 3 * line, (cell.left, cell.right));
            let (top, bottom) = widen((r.top, r.bottom), 3 * line, (cell.top, cell.bottom));
            let rect = Rect::new(left, top, right, bottom);
            Some(WindowLayout {
                id: w.id,
                rect,
                icon: icon_plate(&rect, &cell, scale, line),
            })
        })
        .collect();
    CellLayout {
        desktop,
        rect: cell,
        monitors: input.monitors.iter().filter_map(project).collect(),
        dividers,
        windows,
    }
}

/// Scales the part of `r` that is on `screen` into `cell`.
fn project(r: &Rect, screen: &Rect, cell: &Rect) -> Option<Rect> {
    let r = r.intersect(screen)?;
    // Rounding each edge, rather than position and size, keeps adjacent windows adjacent.
    let map = |v: i32, lo: i32, len: i64, cell_lo: i32, cell_len: i64| {
        let offset = i64::from(v) - i64::from(lo);
        cell_lo + ((2 * offset * cell_len + len) / (2 * len)) as i32
    };
    let x = |v| map(v, screen.left, screen.width(), cell.left, cell.width());
    let y = |v| map(v, screen.top, screen.height(), cell.top, cell.height());
    Some(Rect::new(x(r.left), y(r.top), x(r.right), y(r.bottom)))
}

fn overlap(a: (i32, i32), b: (i32, i32)) -> Option<(i32, i32)> {
    let r = (a.0.max(b.0), a.1.min(b.1));
    (r.0 < r.1).then_some(r)
}

/// Widens a span to at least `min` around its centre, without leaving `bounds`.
fn widen(span: (i32, i32), min: i32, bounds: (i32, i32)) -> (i32, i32) {
    let min = min.min(bounds.1 - bounds.0);
    if span.1 - span.0 >= min {
        return span;
    }
    let lo = ((span.0 + span.1 - min) / 2).clamp(bounds.0, bounds.1 - min);
    (lo, lo + min)
}

/// Centres the icon on the window, then pushes it into the cell if needed.
fn icon_plate(window: &Rect, cell: &Rect, scale: f32, line: i32) -> Option<IconPlate> {
    let room = cell.width().min(cell.height()) as i32;
    // In low cells (a 34 px taskbar) the plate has to be tight to leave some window around it.
    let padding = match (scale.round() as i32).max(1) {
        padding if room as f32 >= 20.0 * scale => padding,
        _ => 0,
    };
    let icon = ((12.0 * scale).round() as i32).min(room - 2 * (padding + line));
    if icon < 6 {
        return None;
    }
    let size = icon + 2 * (padding + line);
    let left = ((window.left + window.right - size) / 2).clamp(cell.left, cell.right - size);
    let top = ((window.top + window.bottom - size) / 2).clamp(cell.top, cell.bottom - size);
    let inset = |by: i32| Rect::new(left + by, top + by, left + size - by, top + size - by);
    Some(IconPlate {
        edge: inset(0),
        plate: inset(line),
        icon: inset(line + padding),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DesktopSet;

    const LEFT: Rect = Rect::new(-1920, 0, 0, 1080);
    const RIGHT: Rect = Rect::new(0, 0, 1920, 1080);

    fn input<'a>(monitors: &'a [Rect], windows: &'a [WindowInput<'a>]) -> LayoutInput<'a> {
        LayoutInput {
            taskbar_height: 48,
            scale: 1.0,
            grid: Grid::default(),
            size: Size::default(),
            desktop_count: 6,
            monitors,
            windows,
        }
    }

    fn on(desktops: &[u32]) -> Presence {
        Presence::On(desktops.iter().copied().collect::<DesktopSet>())
    }

    fn win(id: u64, rect: Rect, presence: &Presence) -> WindowInput<'_> {
        WindowInput {
            id: WindowId(id),
            rect,
            presence,
        }
    }

    #[test]
    fn matches_the_mockup() {
        let l = Layout::new(&input(&[LEFT, RIGHT], &[]));
        assert_eq!((l.height, l.line), (48, 1));
        // 78 wide at the true aspect ratio; the mockup's hand-picked size is 76x22.
        assert_eq!(l.cells[0].rect, Rect::new(1, 1, 79, 23));
        assert_eq!(l.cells[1].rect, Rect::new(80, 1, 158, 23));
        assert_eq!(l.cells[5].rect, Rect::new(159, 24, 237, 47));
        assert_eq!(l.width, 238);
        assert_eq!(
            l.cells[0].dividers,
            [Rect::new(40, 3, 41, 21)],
            "short of the gaps"
        );
        assert_eq!(l.extra, None);
    }

    #[test]
    fn windows_at_negative_coordinates() {
        let p = on(&[0]);
        let (maximized, half) = (Rect::new(-1928, -8, 8, 1048), Rect::new(0, 0, 960, 1080));
        let windows = [win(2, half, &p), win(1, maximized, &p)];
        let l = Layout::new(&input(&[RIGHT, LEFT], &windows));
        let w = &l.cells[0].windows;
        assert_eq!(w.iter().map(|w| w.id.0).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(
            w[0].rect,
            Rect::new(1, 1, 40, 22),
            "invisible borders clipped"
        );
        assert_eq!(w[1].rect, Rect::new(40, 1, 60, 23));
        let icon = w[0].icon.unwrap();
        assert_eq!(
            (icon.edge.width(), icon.plate.width(), icon.icon.width()),
            (16, 14, 12)
        );
        assert!(l.cells[1].windows.is_empty());
    }

    #[test]
    fn copies_and_pins_show_in_every_cell_they_belong_to() {
        let (copied, pinned) = (on(&[1, 4]), Presence::Pinned);
        let windows = [win(1, RIGHT, &copied), win(2, RIGHT, &pinned)];
        let l = Layout::new(&input(&[RIGHT], &windows));
        let counts: Vec<_> = l.cells.iter().map(|c| c.windows.len()).collect();
        assert_eq!(counts, [1, 2, 1, 1, 2, 1]);
    }

    #[test]
    fn uneven_monitors() {
        // A tall one in the middle of a landscape one and one above the right edge.
        let monitors = [
            Rect::new(0, 0, 1080, 1920),
            Rect::new(1080, 400, 3000, 1480),
            Rect::new(1080, -680, 3000, 400),
        ];
        let l = Layout::new(&input(&monitors, &[]));
        let c = &l.cells[0];
        assert_eq!(c.monitors.len(), 3);
        assert_eq!(c.dividers.len(), 3);
        for d in &c.dividers {
            assert!(d.width() == 1 || d.height() == 1);
            assert_eq!(d.intersect(&c.rect), Some(*d));
        }
    }

    #[test]
    fn tiny_and_off_screen_windows() {
        let p = on(&[0]);
        let windows = [
            win(1, Rect::new(1919, 1079, 1920, 1080), &p),
            win(2, Rect::new(-32000, -32000, -31800, -31900), &p),
            win(3, Rect::new(100, 100, 100, 100), &p),
        ];
        let l = Layout::new(&input(&[RIGHT], &windows));
        let c = &l.cells[0];
        assert_eq!(c.windows.len(), 1);
        let w = &c.windows[0];
        assert_eq!((w.rect.width(), w.rect.height()), (3, 3));
        assert_eq!((w.rect.right, w.rect.bottom), (c.rect.right, c.rect.bottom));
        let edge = w.icon.unwrap().edge;
        assert_eq!(edge.intersect(&c.rect), Some(edge));
    }

    #[test]
    fn scaling_and_size() {
        let l = Layout::new(&LayoutInput {
            taskbar_height: 96,
            scale: 2.0,
            ..input(&[LEFT, RIGHT], &[])
        });
        assert_eq!((l.height, l.line), (96, 2));
        assert_eq!(l.cells[0].rect, Rect::new(2, 2, 162, 47));
        let wide = Layout::new(&LayoutInput {
            size: Size::new(200).unwrap(),
            ..input(&[RIGHT], &[])
        });
        assert_eq!(wide.cells[0].rect.width(), 78);
        assert_eq!(wide.height, 48);
    }

    #[test]
    fn every_pixel_hits_something() {
        let l = Layout::new(&LayoutInput {
            grid: Grid::new(3, 2).unwrap(),
            desktop_count: 18,
            ..input(&[RIGHT], &[])
        });
        assert_eq!(l.extra.unwrap().count, 12);
        for y in 0..l.height {
            for x in 0..l.width {
                let p = Point { x, y };
                let hit = l.hit(p).unwrap_or_else(|| panic!("nothing at {p:?}"));
                if let Some(c) = l.cells.iter().find(|c| c.rect.contains(p)) {
                    let (desktop, window) = (c.desktop, None);
                    assert_eq!(hit, Hit::Cell { desktop, window });
                }
            }
        }
        assert_eq!(l.hit(Point { x: 0, y: l.height }), None);
        assert_eq!(l.hit(Point { x: -1, y: 0 }), None);
        assert_eq!(
            l.hit(Point {
                x: l.width - 1,
                y: 5
            }),
            Some(Hit::Extra)
        );
    }

    #[test]
    fn topmost_window_is_hit() {
        let p = on(&[0]);
        let windows = [
            win(1, Rect::new(0, 0, 960, 1080), &p),
            win(2, Rect::new(0, 0, 1920, 1080), &p),
        ];
        let l = Layout::new(&input(&[LEFT, RIGHT], &windows));
        let at = |x| match l.hit(Point { x, y: 3 }) {
            Some(Hit::Cell { window, .. }) => window.map(|w| w.0),
            _ => None,
        };
        assert_eq!((at(45), at(75), at(10)), (Some(1), Some(2), None));
    }

    #[test]
    fn dragging_maps_back_to_the_screen() {
        let l = Layout::new(&input(&[LEFT, RIGHT], &[]));
        // Any point of any cell lands back on its own pixel.
        for c in &l.cells {
            for x in c.rect.left..c.rect.right {
                let p = Point {
                    x,
                    y: c.rect.top + 7,
                };
                let s = l.to_screen(c.desktop, p).unwrap();
                let there = Rect::new(s.x, s.y, s.x + 1, s.y + 1);
                let back = project(&there, &l.screen, &c.rect).unwrap();
                assert!((back.left - p.x).abs() <= 1 && (back.top - p.y).abs() <= 1);
            }
        }
        let far = Point { x: -500, y: 900 };
        let s = l.to_screen(0, far).unwrap();
        assert!(s.x < -1880 && s.y > 1040 && LEFT.contains(s));

        let w = Rect::new(-1500, 200, -700, 800);
        let from = Point { x: 10, y: 10 };
        assert_eq!(
            l.drag((0, from), (0, from), w),
            Some(Point { x: -1500, y: 200 })
        );
        // Half a cell to the right is one monitor to the right.
        let to = Point { x: 49, y: 10 };
        assert_eq!(
            l.drag((0, from), (0, to), w),
            Some(Point { x: 420, y: 200 })
        );
        assert_eq!(l.to_screen(6, from), None);
        assert_eq!(l.drag((0, from), (6, to), w), None);

        // The same place in another cell is the same place on the screen.
        let next = |c: usize| Point {
            x: from.x + l.cells[c].rect.left - l.cells[0].rect.left,
            y: from.y + l.cells[c].rect.top - l.cells[0].rect.top,
        };
        assert_eq!(
            l.drag((0, from), (1, next(1)), w),
            Some(Point { x: -1500, y: 200 })
        );
        // Rows can differ by a pixel in height.
        let below = l.drag((0, from), (4, next(4)), w).unwrap();
        assert!(
            below.x == -1500 && (below.y - 200).abs() <= 1080 / 22,
            "{below:?}"
        );
    }

    #[test]
    fn dragged_windows_stay_on_the_screen() {
        let l = Layout::new(&input(&[LEFT, RIGHT], &[]));
        let corner = |c: &CellLayout| Point {
            x: c.rect.left,
            y: c.rect.top,
        };
        let far = |c: &CellLayout| Point {
            x: c.rect.right - 1,
            y: c.rect.bottom - 1,
        };
        let w = Rect::new(-1500, 200, -700, 800);
        let (a, b) = (&l.cells[0], &l.cells[1]);
        assert_eq!(
            l.drag((0, corner(a)), (1, far(b)), w),
            Some(Point {
                x: 1920 - 800,
                y: 1080 - 600
            })
        );
        assert_eq!(
            l.drag((0, far(a)), (0, corner(a)), w),
            Some(Point { x: -1920, y: 0 })
        );
        // Maximized: a little outside already, and may stay so.
        let max = Rect::new(-8, -8, 1928, 1048);
        assert_eq!(
            l.drag((0, corner(a)), (0, corner(a)), max),
            Some(Point { x: -8, y: -8 })
        );
        let to = l.drag((0, far(a)), (0, corner(a)), max).unwrap();
        assert_eq!(to, Point { x: -1920, y: -8 }, "no further out than before");
        let to = l.drag((0, corner(a)), (0, far(a)), max).unwrap();
        assert_eq!(
            to,
            Point {
                x: -8,
                y: 1080 - 1056
            },
            "it fits upright"
        );
        // Larger than the screen.
        let huge = Rect::new(-3000, 0, 3000, 900);
        assert_eq!(l.drag((0, far(a)), (0, corner(a)), huge).unwrap().x, -3000);
    }

    #[test]
    fn extreme_input_does_not_panic() {
        let all = Rect::new(i32::MIN, i32::MIN, i32::MAX, i32::MAX);
        let thin = Rect::new(i32::MIN, 0, i32::MAX, 1);
        let inverted = Rect::new(5, 5, -5, -5);
        let dot = Rect::new(7, 7, 8, 8);
        let p = Presence::Pinned;
        let rects = [all, thin, inverted, dot];
        let windows = rects.map(|r| win(1, r, &p));
        for monitors in [&rects[..], &rects[1..2], &rects[3..], &rects[2..3], &[]] {
            for taskbar_height in [i32::MIN, 0, 1, 48, i32::MAX] {
                for scale in [f32::NAN, f32::INFINITY, -1.0, 0.0, 1.25, 1e30] {
                    for (rows, cols) in [(1, 1), (10, 3), (3, 10)] {
                        let l = Layout::new(&LayoutInput {
                            taskbar_height,
                            scale,
                            grid: Grid::new(rows, cols).unwrap(),
                            size: Size::new(300).unwrap(),
                            desktop_count: u32::MAX,
                            monitors,
                            windows: &windows,
                        });
                        let (from, to) = (
                            Point {
                                x: i32::MIN,
                                y: i32::MIN,
                            },
                            Point {
                                x: i32::MAX,
                                y: i32::MAX,
                            },
                        );
                        l.hit(from);
                        l.hit(Point { x: 1, y: 1 });
                        l.drag((0, from), (0, to), all);
                        l.drag((0, to), (1, from), all);
                    }
                }
            }
        }
    }
}
