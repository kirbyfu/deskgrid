//! Wallpapers per desktop and per monitor, drawn by deskgrid behind the desktop icons.
//!
//! The config holds assignments: a picture for one desktop and one monitor, or for every desktop
//! or every monitor. The most specific one wins. [`plan`] turns that and the monitors present into
//! the pictures to prepare, each exactly the size of its monitor, and shared wherever identical.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::Rect;

/// How a picture fills its monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Fit {
    /// Covers the monitor, cutting off what sticks out.
    #[default]
    Fill,
    /// All of the picture, with bars where it doesn't cover the monitor.
    Fit,
    Stretch,
    /// At its own size, in the middle.
    Center,
    /// One picture across all the monitors that show it, covering them like `Fill`.
    Span,
}

impl Fit {
    pub const ALL: [Fit; 5] = [Fit::Fill, Fit::Fit, Fit::Stretch, Fit::Center, Fit::Span];

    pub fn label(self) -> &'static str {
        match self {
            Fit::Fill => "Fill",
            Fit::Fit => "Fit",
            Fit::Stretch => "Stretch",
            Fit::Center => "Center",
            Fit::Span => "Span across monitors",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Picture {
    pub path: String,
    pub fit: Fit,
}

/// Which desktop and monitor a picture is for. `None` means every one.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Spot {
    /// 0-based.
    pub desktop: Option<u32>,
    /// A [`Monitor::id`].
    pub monitor: Option<String>,
}

impl Spot {
    pub fn new(desktop: Option<u32>, monitor: Option<&str>) -> Self {
        Self {
            desktop,
            monitor: monitor.map(Into::into),
        }
    }

    /// Lower is more specific.
    fn rank(&self) -> u8 {
        match (&self.desktop, &self.monitor) {
            (Some(_), Some(_)) => 0,
            (Some(_), None) => 1,
            (None, Some(_)) => 2,
            (None, None) => 3,
        }
    }

    fn covers(&self, desktop: u32, monitor: &str) -> bool {
        self.desktop.is_none_or(|d| d == desktop)
            && self.monitor.as_deref().is_none_or(|m| m == monitor)
    }
}

/// The `[wallpaper]` part of the config.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(from = "RawWallpapers", into = "RawWallpapers")]
pub struct Wallpapers {
    pub enabled: bool,
    /// At most one per spot, in no particular order.
    pictures: Vec<(Spot, Picture)>,
}

impl Wallpapers {
    pub fn pictures(&self) -> impl Iterator<Item = (&Spot, &Picture)> {
        self.pictures.iter().map(|(s, p)| (s, p))
    }

    /// What was set for exactly this spot.
    pub fn get(&self, spot: &Spot) -> Option<&Picture> {
        self.pictures
            .iter()
            .find(|(s, _)| s == spot)
            .map(|(_, p)| p)
    }

    /// What shows on this desktop and monitor, and which spot it was set for.
    pub fn resolve(&self, desktop: u32, monitor: &str) -> Option<(&Spot, &Picture)> {
        self.pictures
            .iter()
            .filter(|(s, _)| s.covers(desktop, monitor))
            .min_by_key(|(s, _)| s.rank())
            .map(|(s, p)| (s, p))
    }

    /// `None` clears the spot, so that a less specific one shows there.
    pub fn set(&mut self, spot: Spot, picture: Option<Picture>) {
        self.pictures.retain(|(s, _)| *s != spot);
        if let Some(picture) = picture {
            self.pictures.push((spot, picture));
        }
        self.pictures.sort_by(|a, b| a.0.cmp(&b.0));
    }

    /// The picture for every desktop on `monitor`: replaces what single desktops had there.
    pub fn set_every_desktop(&mut self, monitor: &str, picture: Picture) {
        self.pictures
            .retain(|(s, _)| s.monitor.as_deref() != Some(monitor));
        self.set(Spot::new(None, Some(monitor)), Some(picture));
    }

    /// The picture for every monitor of `desktop`: replaces what single monitors had there.
    pub fn set_every_monitor(&mut self, desktop: u32, picture: Picture) {
        self.pictures.retain(|(s, _)| s.desktop != Some(desktop));
        self.set(Spot::new(Some(desktop), None), Some(picture));
    }

    /// Changes the fit wherever this spot's picture comes from.
    pub fn set_fit(&mut self, desktop: u32, monitor: &str, fit: Fit) {
        let Some((spot, picture)) = self.resolve(desktop, monitor) else {
            return;
        };
        let (mut spot, mut picture) = (spot.clone(), picture.clone());
        picture.fit = fit;
        // Spanning means one picture for the whole desktop.
        if fit == Fit::Span && spot.monitor.is_some() {
            let desktop = spot.desktop;
            self.pictures
                .retain(|(s, _)| s.desktop != desktop || s.monitor.is_none());
            spot.monitor = None;
        }
        self.set(spot, Some(picture));
    }

    /// Every file the config refers to, once each.
    pub fn paths(&self) -> Vec<&str> {
        let mut paths: Vec<&str> = self.pictures.iter().map(|(_, p)| p.path.as_str()).collect();
        paths.sort_unstable();
        paths.dedup();
        paths
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct RawWallpapers {
    enabled: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    picture: Vec<RawPicture>,
}

#[derive(Serialize, Deserialize)]
struct RawPicture {
    /// 1-based. Missing: every desktop.
    #[serde(skip_serializing_if = "Option::is_none")]
    desktop: Option<u32>,
    /// Missing: every monitor.
    #[serde(skip_serializing_if = "Option::is_none")]
    monitor: Option<String>,
    path: String,
    #[serde(default)]
    fit: Fit,
}

impl From<RawWallpapers> for Wallpapers {
    fn from(raw: RawWallpapers) -> Self {
        let mut w = Wallpapers {
            enabled: raw.enabled,
            pictures: Vec::new(),
        };
        for p in raw.picture {
            // Desktop 0 doesn't exist; it can only mean every desktop.
            let desktop = p.desktop.and_then(|d| d.checked_sub(1));
            let monitor = p.monitor.filter(|m| !m.is_empty());
            // A later line for the same spot wins, as it would when reading top to bottom.
            w.set(
                Spot { desktop, monitor },
                Some(Picture {
                    path: p.path,
                    fit: p.fit,
                }),
            );
        }
        w
    }
}

impl From<Wallpapers> for RawWallpapers {
    fn from(w: Wallpapers) -> Self {
        RawWallpapers {
            enabled: w.enabled,
            picture: w
                .pictures
                .into_iter()
                .map(|(s, p)| RawPicture {
                    desktop: s.desktop.map(|d| d + 1),
                    monitor: s.monitor,
                    path: p.path,
                    fit: p.fit,
                })
                .collect(),
        }
    }
}

/// A monitor as deskgrid knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Monitor {
    /// Stays the same for the same monitor on the same port, whatever the layout.
    pub id: String,
    /// For people.
    pub name: String,
    /// In physical pixels, in the coordinates of the virtual screen.
    pub rect: Rect,
}

/// One picture to prepare, exactly the size of the monitor that shows it. Equal pieces are the
/// same picture, prepared once.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Piece {
    pub path: String,
    pub fit: Fit,
    /// The area the picture is laid out in: the monitor, or all the monitors it spans.
    pub canvas: (u32, u32),
    /// The monitor's part of the canvas, (left, top, width, height).
    pub view: (i32, i32, u32, u32),
}

impl Piece {
    pub fn size(&self) -> (u32, u32) {
        (self.view.2, self.view.3)
    }

    /// Of the prepared picture, 4 bytes a pixel.
    pub fn bytes(&self) -> u64 {
        u64::from(self.view.2) * u64::from(self.view.3) * 4
    }
}

/// What to show where.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Plan {
    /// `[desktop][monitor]`: an index into `pieces`, or `None` where Windows' wallpaper shows.
    pub shown: Vec<Vec<Option<usize>>>,
    pub pieces: Vec<Piece>,
}

impl Plan {
    /// What all the prepared pictures take together.
    pub fn bytes(&self) -> u64 {
        self.pieces.iter().map(Piece::bytes).sum()
    }
}

fn size_of(r: &Rect) -> (u32, u32) {
    (
        r.width().clamp(0, u32::MAX as i64) as u32,
        r.height().clamp(0, u32::MAX as i64) as u32,
    )
}

/// The pictures for `desktops` desktops on these monitors.
pub fn plan(config: &Wallpapers, monitors: &[Monitor], desktops: u32) -> Plan {
    let mut plan = Plan::default();
    let mut index: HashMap<Piece, usize> = HashMap::new();
    for desktop in 0..desktops {
        let resolved: Vec<Option<(&Spot, &Picture)>> = monitors
            .iter()
            .map(|m| config.resolve(desktop, &m.id))
            .collect();
        let mut row = Vec::with_capacity(monitors.len());
        for (m, r) in monitors.iter().zip(&resolved) {
            let Some((spot, picture)) = r else {
                row.push(None);
                continue;
            };
            if m.rect.is_empty() {
                row.push(None);
                continue;
            }
            let canvas = if picture.fit == Fit::Span {
                // All the monitors of this desktop that show the same picture from the same spot.
                monitors
                    .iter()
                    .zip(&resolved)
                    .filter(|(_, other)| other.is_some_and(|(s, _)| s == *spot))
                    .map(|(m, _)| m.rect)
                    .reduce(|a, b| a.union(&b))
                    .unwrap_or(m.rect)
            } else {
                m.rect
            };
            let (w, h) = size_of(&m.rect);
            let piece = Piece {
                path: picture.path.clone(),
                fit: picture.fit,
                canvas: size_of(&canvas),
                view: (m.rect.left - canvas.left, m.rect.top - canvas.top, w, h),
            };
            let i = *index.entry(piece.clone()).or_insert_with(|| {
                plan.pieces.push(piece);
                plan.pieces.len() - 1
            });
            row.push(Some(i));
        }
        plan.shown.push(row);
    }
    plan
}

/// Where the whole picture, scaled, lies on the canvas. It may stick out.
pub fn place(fit: Fit, image: (u32, u32), canvas: (u32, u32)) -> Rect {
    let (iw, ih) = (f64::from(image.0.max(1)), f64::from(image.1.max(1)));
    let (cw, ch) = (f64::from(canvas.0), f64::from(canvas.1));
    let (w, h) = match fit {
        Fit::Stretch => (cw, ch),
        Fit::Center => (iw, ih),
        Fit::Fill | Fit::Span => {
            let s = (cw / iw).max(ch / ih);
            (iw * s, ih * s)
        }
        Fit::Fit => {
            let s = (cw / iw).min(ch / ih);
            (iw * s, ih * s)
        }
    };
    let (w, h) = (w.round().max(1.0), h.round().max(1.0));
    let left = ((cw - w) / 2.0).round() as i32;
    let top = ((ch - h) / 2.0).round() as i32;
    Rect::new(left, top, left + w as i32, top + h as i32)
}

/// How to draw a piece from its picture: the picture is scaled to `scaled` (width, height), and
/// its part `from` (in scaled pixels) goes to `to` in the piece. The rest of the piece is black.
/// `None` if the picture doesn't reach the monitor at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Draw {
    pub scaled: (u32, u32),
    pub from: Rect,
    pub to: Rect,
}

pub fn draw(piece: &Piece, image: (u32, u32)) -> Option<Draw> {
    draw_scaled(piece, image, piece.size())
}

/// [`draw`] for a smaller (or larger) copy of the piece, `size` (width, height) instead of
/// [`Piece::size`]: the same picture, scaled. For previews, such as the overview's cells.
pub fn draw_scaled(piece: &Piece, image: (u32, u32), size: (u32, u32)) -> Option<Draw> {
    let placed = place(piece.fit, image, piece.canvas);
    let (vl, vt, vw, vh) = piece.view;
    let sx = f64::from(size.0) / f64::from(vw.max(1));
    let sy = f64::from(size.1) / f64::from(vh.max(1));
    // Each edge rounded on its own, so that the copy has no gaps.
    let x = |v: i32| (f64::from(v - vl) * sx).round() as i32;
    let y = |v: i32| (f64::from(v - vt) * sy).round() as i32;
    let mut placed = Rect::new(x(placed.left), y(placed.top), x(placed.right), y(placed.bottom));
    placed.right = placed.right.max(placed.left + 1);
    placed.bottom = placed.bottom.max(placed.top + 1);
    let view = Rect::new(0, 0, size.0 as i32, size.1 as i32);
    let both = placed.intersect(&view)?;
    Some(Draw {
        scaled: size_of(&placed),
        from: Rect::new(
            both.left - placed.left,
            both.top - placed.top,
            both.right - placed.left,
            both.bottom - placed.top,
        ),
        to: both,
    })
}

/// "1.2 GB" and the like, for people.
pub fn describe_bytes(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    let mb = bytes as f64 / MB;
    if mb >= 1024.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else {
        format!("{} MB", mb.round() as u64)
    }
}

/// Windows' own per-desktop wallpapers, kept aside while deskgrid draws its own: one line per
/// desktop, its registry key name (`{GUID}`), a tab, and the picture's path.
pub mod saved {
    pub type Entries = Vec<(String, String)>;

    pub fn parse(text: &str) -> Entries {
        text.lines()
            .filter_map(|line| {
                let (desktop, path) = line.trim_end_matches('\r').split_once('\t')?;
                (!desktop.is_empty() && !path.is_empty()).then(|| (desktop.into(), path.into()))
            })
            .collect()
    }

    pub fn format(entries: &Entries) -> String {
        entries
            .iter()
            .map(|(d, p)| format!("{d}\t{p}\r\n"))
            .collect()
    }

    /// What was kept aside before, updated with what Windows has now: entries made since are the
    /// user's latest wish.
    pub fn merge(kept: Entries, now: &Entries) -> Entries {
        let mut all = kept;
        for (desktop, path) in now {
            match all
                .iter_mut()
                .find(|(d, _)| d.eq_ignore_ascii_case(desktop))
            {
                Some(entry) => entry.1 = path.clone(),
                None => all.push((desktop.clone(), path.clone())),
            }
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pic(path: &str, fit: Fit) -> Picture {
        Picture {
            path: path.into(),
            fit,
        }
    }

    fn monitors() -> Vec<Monitor> {
        vec![
            Monitor {
                id: "A".into(),
                name: "Left".into(),
                rect: Rect::new(-1920, 0, 0, 1080),
            },
            Monitor {
                id: "B".into(),
                name: "Main".into(),
                rect: Rect::new(0, 0, 2560, 1440),
            },
        ]
    }

    #[test]
    fn the_most_specific_spot_wins() {
        let mut w = Wallpapers::default();
        w.set(Spot::new(None, None), Some(pic("all", Fit::Fill)));
        w.set(Spot::new(None, Some("A")), Some(pic("a", Fit::Fill)));
        w.set(Spot::new(Some(1), None), Some(pic("d2", Fit::Fill)));
        w.set(Spot::new(Some(1), Some("B")), Some(pic("d2b", Fit::Fill)));
        fn shown<'a>(w: &'a Wallpapers, d: u32, m: &str) -> Option<&'a str> {
            w.resolve(d, m).map(|(_, p)| p.path.as_str())
        }
        assert_eq!(shown(&w, 0, "A"), Some("a"));
        assert_eq!(shown(&w, 0, "B"), Some("all"));
        assert_eq!(shown(&w, 1, "A"), Some("d2"));
        assert_eq!(shown(&w, 1, "B"), Some("d2b"));
        assert_eq!(shown(&w, 5, "C"), Some("all"));
        w.set(Spot::new(None, None), None);
        assert_eq!(shown(&w, 5, "C"), None, "Windows' wallpaper shows there");
    }

    #[test]
    fn every_desktop_and_every_monitor_replace_the_single_ones() {
        let mut w = Wallpapers::default();
        w.set(Spot::new(Some(0), Some("A")), Some(pic("x", Fit::Fill)));
        w.set(Spot::new(Some(1), Some("A")), Some(pic("y", Fit::Fill)));
        w.set(Spot::new(Some(1), Some("B")), Some(pic("z", Fit::Fill)));
        w.set_every_desktop("A", pic("a", Fit::Fit));
        assert_eq!(w.pictures().count(), 2);
        assert_eq!(w.resolve(1, "A").unwrap().1.path, "a");
        assert_eq!(w.resolve(1, "B").unwrap().1.path, "z");
        w.set_every_monitor(1, pic("d", Fit::Fill));
        assert_eq!(w.resolve(1, "A").unwrap().1.path, "d");
        assert_eq!(w.resolve(1, "B").unwrap().1.path, "d");
        assert_eq!(w.resolve(0, "A").unwrap().1.path, "a");
    }

    #[test]
    fn spanning_is_for_the_whole_desktop() {
        let mut w = Wallpapers::default();
        w.set(Spot::new(Some(0), Some("A")), Some(pic("x", Fit::Fill)));
        w.set(Spot::new(Some(0), Some("B")), Some(pic("y", Fit::Fill)));
        w.set(Spot::new(Some(1), Some("B")), Some(pic("keep", Fit::Fill)));
        w.set_fit(0, "B", Fit::Span);
        assert_eq!(w.get(&Spot::new(Some(0), None)), Some(&pic("y", Fit::Span)));
        assert_eq!(w.resolve(0, "A").unwrap().1, &pic("y", Fit::Span));
        assert_eq!(w.resolve(1, "B").unwrap().1.path, "keep");
        w.set_fit(1, "B", Fit::Center);
        assert_eq!(w.resolve(1, "B").unwrap().1.fit, Fit::Center);
    }

    #[test]
    fn plan_shares_identical_pictures() {
        let mut w = Wallpapers::default();
        w.set(Spot::new(None, Some("A")), Some(pic("a", Fit::Fill)));
        w.set(Spot::new(None, Some("B")), Some(pic("b", Fit::Fill)));
        w.set(Spot::new(Some(2), Some("B")), Some(pic("b3", Fit::Fill)));
        let p = plan(&w, &monitors(), 6);
        assert_eq!(p.pieces.len(), 3);
        assert_eq!(p.shown.len(), 6);
        assert_eq!(p.shown[0], p.shown[1]);
        assert_ne!(p.shown[2][1], p.shown[0][1]);
        assert_eq!(p.shown[2][0], p.shown[0][0]);
        assert_eq!(p.bytes(), (1920 * 1080 + 2 * 2560 * 1440) * 4);
        assert_eq!(p.pieces[0].size(), (1920, 1080));
    }

    #[test]
    fn plan_leaves_unset_spots_to_windows() {
        let mut w = Wallpapers::default();
        w.set(Spot::new(Some(0), Some("B")), Some(pic("b", Fit::Fill)));
        let p = plan(&w, &monitors(), 2);
        assert_eq!(p.shown, vec![vec![None, Some(0)], vec![None, None]]);
        assert_eq!(plan(&Wallpapers::default(), &monitors(), 3).bytes(), 0);
    }

    #[test]
    fn a_span_covers_the_monitors_that_show_it() {
        let mut w = Wallpapers::default();
        w.set(Spot::new(Some(0), None), Some(pic("wide", Fit::Span)));
        let p = plan(&w, &monitors(), 1);
        assert_eq!(p.pieces.len(), 2);
        let (left, main) = (&p.pieces[0], &p.pieces[1]);
        assert_eq!(left.canvas, (4480, 1440));
        assert_eq!(left.view, (0, 0, 1920, 1080));
        assert_eq!(main.view, (1920, 0, 2560, 1440));
        // A monitor with its own picture isn't part of the span.
        w.set(Spot::new(Some(0), Some("A")), Some(pic("own", Fit::Fill)));
        let p = plan(&w, &monitors(), 1);
        let span = &p.pieces[p.shown[0][1].unwrap()];
        assert_eq!((span.canvas, span.view), ((2560, 1440), (0, 0, 2560, 1440)));
    }

    #[test]
    fn placing() {
        // 4:3 on 16:9.
        assert_eq!(
            place(Fit::Fill, (800, 600), (1600, 900)),
            Rect::new(0, -150, 1600, 1050)
        );
        assert_eq!(
            place(Fit::Fit, (800, 600), (1600, 900)),
            Rect::new(200, 0, 1400, 900)
        );
        assert_eq!(
            place(Fit::Stretch, (800, 600), (1600, 900)),
            Rect::new(0, 0, 1600, 900)
        );
        assert_eq!(
            place(Fit::Center, (800, 600), (1600, 900)),
            Rect::new(400, 150, 1200, 750)
        );
        assert_eq!(
            place(Fit::Center, (4000, 3000), (1600, 900)),
            Rect::new(-1200, -1050, 2800, 1950)
        );
    }

    #[test]
    fn drawing_a_piece() {
        let piece = |fit, canvas, view| Piece {
            path: String::new(),
            fit,
            canvas,
            view,
        };
        let d = draw(
            &piece(Fit::Fill, (1600, 900), (0, 0, 1600, 900)),
            (800, 600),
        )
        .unwrap();
        assert_eq!(d.scaled, (1600, 1200));
        assert_eq!(d.from, Rect::new(0, 150, 1600, 1050));
        assert_eq!(d.to, Rect::new(0, 0, 1600, 900));

        let d = draw(&piece(Fit::Fit, (1600, 900), (0, 0, 1600, 900)), (800, 600)).unwrap();
        assert_eq!(
            (d.from, d.to),
            (Rect::new(0, 0, 1200, 900), Rect::new(200, 0, 1400, 900))
        );

        // The right-hand monitor of a span.
        let d = draw(
            &piece(Fit::Span, (3000, 1000), (1000, 0, 2000, 1000)),
            (3000, 1000),
        )
        .unwrap();
        assert_eq!(
            (d.from, d.to),
            (Rect::new(1000, 0, 3000, 1000), Rect::new(0, 0, 2000, 1000))
        );
    }

    #[test]
    fn drawing_a_smaller_copy() {
        let piece = |fit, canvas, view| Piece {
            path: String::new(),
            fit,
            canvas,
            view,
        };
        let fill = piece(Fit::Fill, (1600, 900), (0, 0, 1600, 900));
        assert_eq!(
            draw_scaled(&fill, (800, 600), (1600, 900)),
            draw(&fill, (800, 600)),
            "full size"
        );
        let d = draw_scaled(&fill, (800, 600), (400, 225)).unwrap();
        assert_eq!(d.scaled, (400, 301), "edges rounded on their own");
        assert_eq!(d.from, Rect::new(0, 38, 400, 263));
        assert_eq!(d.to, Rect::new(0, 0, 400, 225));
        // Centred at its own size: shrinks with the copy.
        let centre = piece(Fit::Center, (1600, 900), (0, 0, 1600, 900));
        let d = draw_scaled(&centre, (800, 600), (400, 225)).unwrap();
        assert_eq!(d.scaled, (200, 150));
        assert_eq!(d.to, Rect::new(100, 38, 300, 188));
        // The right-hand monitor of a span, at a quarter.
        let span = piece(Fit::Span, (3000, 1000), (1000, 0, 2000, 1000));
        let d = draw_scaled(&span, (3000, 1000), (500, 250)).unwrap();
        assert_eq!(d.scaled, (750, 250));
        assert_eq!(
            (d.from, d.to),
            (Rect::new(250, 0, 750, 250), Rect::new(0, 0, 500, 250))
        );
    }

    #[test]
    fn toml() {
        let text = r#"
enabled = true
[[picture]]
path = 'C:\all.jpg'
[[picture]]
desktop = 2
monitor = '\\?\DISPLAY#DEL41B8#1'
path = 'C:\two.png'
fit = "span"
[[picture]]
desktop = 0
path = 'C:\zero-means-all.jpg'
"#;
        let w: Wallpapers = toml::from_str(text).unwrap();
        assert!(w.enabled);
        assert_eq!(
            w.resolve(1, r"\\?\DISPLAY#DEL41B8#1").unwrap().1,
            &pic(r"C:\two.png", Fit::Span)
        );
        assert_eq!(
            w.resolve(0, "x").unwrap().1.path,
            r"C:\zero-means-all.jpg",
            "the later line wins"
        );
        let again: Wallpapers = toml::from_str(&toml::to_string(&w).unwrap()).unwrap();
        assert_eq!(again, w);
        assert_eq!(
            toml::to_string(&Wallpapers::default()).unwrap().trim(),
            "enabled = false"
        );
        assert!(toml::from_str::<Wallpapers>("[[picture]]\nfit = \"tile\"\npath = 'x'").is_err());
    }

    #[test]
    fn windows_entries_kept_aside() {
        let kept = saved::parse("{A}\tC:\\a.jpg\r\n{B}\tC:\\b.jpg\r\nbroken\n\t\n");
        assert_eq!(kept.len(), 2);
        assert_eq!(saved::parse(&saved::format(&kept)), kept);
        let merged = saved::merge(
            kept,
            &vec![("{b}".into(), "new".into()), ("{C}".into(), "c".into())],
        );
        assert_eq!(
            merged,
            vec![
                ("{A}".into(), "C:\\a.jpg".into()),
                ("{B}".into(), "new".into()),
                ("{C}".into(), "c".into())
            ]
        );
    }

    #[test]
    fn sizes_for_people() {
        assert_eq!(describe_bytes(177 * 1024 * 1024), "177 MB");
        assert_eq!(describe_bytes(1536 * 1024 * 1024), "1.5 GB");
    }
}
