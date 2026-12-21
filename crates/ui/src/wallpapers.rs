//! The Wallpapers page: every desktop drawn with the real monitor layout, each monitor with the
//! part of its picture that it shows.

use std::collections::HashMap;

use deskgrid_core::{
    Rect,
    config::Config,
    wallpaper::{self, Fit, Monitor, Picture, Spot},
};
use slint::{Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};

use crate::generated::{WallpaperDesktop, WallpaperMonitor, WallpaperPage, WallpaperTile};

pub struct Thumbnail {
    image: slint::Image,
    size: (u32, u32),
    /// Of the picture itself, which matters for `Center`.
    original: (u32, u32),
}

impl Thumbnail {
    /// `None` if `rgba` doesn't match the size.
    pub fn new(width: u32, height: u32, rgba: &[u8], original: (u32, u32)) -> Option<Self> {
        if width == 0 || height == 0 || rgba.len() != width as usize * height as usize * 4 {
            return None;
        }
        let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(rgba, width, height);
        Some(Self {
            image: slint::Image::from_rgba8(buffer),
            size: (width, height),
            original: (original.0.max(1), original.1.max(1)),
        })
    }
}

/// What the page shows besides the config.
#[derive(Default)]
pub struct View {
    pub monitors: Vec<Monitor>,
    pub thumbnails: HashMap<String, Thumbnail>,
    /// The desktop and monitor that the card is about.
    pub desktop: u32,
    pub monitor: usize,
}

/// The file's name, for people. Windows paths also on other systems, for the tests.
fn name(path: &str) -> String {
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
    if name.is_empty() { path } else { name }.to_owned()
}

fn origin(spot: &Spot, fit: Fit) -> &'static str {
    match (spot.desktop, &spot.monitor) {
        (Some(_), Some(_)) => "Chosen for this monitor of this desktop",
        (Some(_), None) if fit == Fit::Span => "Spans all monitors of this desktop",
        (Some(_), None) => "Chosen for every monitor of this desktop",
        (None, Some(_)) => "Chosen for this monitor on every desktop",
        (None, None) => "Chosen for every desktop and monitor",
    }
}

impl View {
    /// The selected desktop and monitor, if there are monitors.
    pub fn selected(&self) -> Option<(u32, &Monitor)> {
        Some((self.desktop, self.monitors.get(self.monitor)?))
    }

    pub fn show(&mut self, page: &WallpaperPage, config: &Config) {
        let desktops = config.grid.size.desktops();
        self.desktop = self.desktop.min(desktops.saturating_sub(1));
        self.monitor = self.monitor.min(self.monitors.len().saturating_sub(1));
        let wallpapers = &config.wallpaper;
        page.set_enabled(wallpapers.enabled);
        page.set_columns(config.grid.size.cols() as i32);

        let area = self
            .monitors
            .iter()
            .map(|m| m.rect)
            .reduce(|a, b| a.union(&b))
            .unwrap_or(Rect::new(0, 0, 16, 9));
        let (aw, ah) = (area.width().max(1) as f32, area.height().max(1) as f32);
        page.set_aspect(aw / ah);
        let monitors: Vec<WallpaperMonitor> = self
            .monitors
            .iter()
            .map(|m| WallpaperMonitor {
                x: (m.rect.left - area.left) as f32 / aw,
                y: (m.rect.top - area.top) as f32 / ah,
                w: m.rect.width() as f32 / aw,
                h: m.rect.height() as f32 / ah,
                name: m.name.as_str().into(),
            })
            .collect();
        set_model(&page.get_monitors(), monitors, |m| page.set_monitors(m));

        let plan = wallpaper::plan(wallpapers, &self.monitors, desktops);
        let rows: Vec<WallpaperDesktop> = plan
            .shown
            .iter()
            .map(|row| {
                let tiles: Vec<WallpaperTile> = row
                    .iter()
                    .map(|piece| match piece {
                        Some(i) => self.tile(&plan.pieces[*i]),
                        None => WallpaperTile::default(),
                    })
                    .collect();
                WallpaperDesktop {
                    tiles: ModelRc::new(VecModel::from(tiles)),
                }
            })
            .collect();
        page.set_desktops(ModelRc::new(VecModel::from(rows)));

        let bytes = plan.bytes();
        page.set_memory(if bytes == 0 {
            "Click a monitor of a desktop to choose its picture".into()
        } else {
            let when = if wallpapers.enabled { "" } else { " when on" };
            format!(
                "The pictures take {} of video memory{when}",
                wallpaper::describe_bytes(bytes)
            )
            .into()
        });

        let fits: Vec<slint::SharedString> = Fit::ALL.iter().map(|f| f.label().into()).collect();
        set_model(&page.get_fits(), fits, |m| page.set_fits(m));
        page.set_desktop(self.desktop as i32);
        page.set_monitor(self.monitor as i32);
        let Some((desktop, monitor)) = self.selected() else {
            return;
        };
        page.set_title(format!("Desktop {}, {}", desktop + 1, monitor.name).into());
        match wallpapers.resolve(desktop, &monitor.id) {
            Some((spot, picture)) => {
                page.set_has_picture(true);
                page.set_picture(name(&picture.path).into());
                page.set_origin(origin(spot, picture.fit).into());
                let fit = Fit::ALL.iter().position(|f| *f == picture.fit);
                page.set_fit(fit.unwrap_or(0) as i32);
            }
            None => {
                page.set_has_picture(false);
                page.set_picture("No picture".into());
                page.set_origin("Windows' wallpaper shows here".into());
                page.set_fit(0);
            }
        }
    }

    fn tile(&self, piece: &wallpaper::Piece) -> WallpaperTile {
        let mut tile = WallpaperTile {
            has_picture: true,
            name: name(&piece.path).into(),
            ..Default::default()
        };
        let Some(thumbnail) = self.thumbnails.get(&piece.path) else {
            return tile;
        };
        tile.has_image = true;
        tile.image = thumbnail.image.clone();
        // The same as the real thing, from the thumbnail.
        let Some(draw) = wallpaper::draw(piece, thumbnail.original) else {
            return tile;
        };
        let (tw, th) = (thumbnail.size.0 as f32, thumbnail.size.1 as f32);
        let (sx, sy) = (tw / draw.scaled.0 as f32, th / draw.scaled.1 as f32);
        tile.clip_x = (draw.from.left as f32 * sx) as i32;
        tile.clip_y = (draw.from.top as f32 * sy) as i32;
        tile.clip_w = ((draw.from.width() as f32 * sx).round() as i32).max(1);
        tile.clip_h = ((draw.from.height() as f32 * sy).round() as i32).max(1);
        let (w, h) = (piece.size().0 as f32, piece.size().1 as f32);
        tile.to_x = draw.to.left as f32 / w;
        tile.to_y = draw.to.top as f32 / h;
        tile.to_w = draw.to.width() as f32 / w;
        tile.to_h = draw.to.height() as f32 / h;
        tile
    }
}

/// Replaces a model only if it changed, so that open lists stay as they are.
fn set_model<T: Clone + PartialEq + 'static>(
    now: &ModelRc<T>,
    wanted: Vec<T>,
    set: impl FnOnce(ModelRc<T>),
) {
    if now.iter().ne(wanted.iter().cloned()) {
        set(ModelRc::new(VecModel::from(wanted)));
    }
}

/// The user chose `path` for a monitor of a desktop.
pub fn choose(config: &mut Config, desktop: u32, monitor: &str, path: String) {
    let wallpapers = &mut config.wallpaper;
    match wallpapers.resolve(desktop, monitor) {
        // A spanning picture is replaced on all its monitors.
        Some((spot, picture)) if picture.fit == Fit::Span && spot.desktop.is_some() => {
            let spot = spot.clone();
            wallpapers.set(
                spot,
                Some(Picture {
                    path,
                    fit: Fit::Span,
                }),
            );
        }
        resolved => {
            let fit = resolved.map_or(Fit::default(), |(_, p)| p.fit);
            let spot = Spot::new(Some(desktop), Some(monitor));
            wallpapers.set(spot, Some(Picture { path, fit }));
        }
    }
}

/// Removes what shows on this monitor of this desktop, wherever it was chosen.
pub fn clear(config: &mut Config, desktop: u32, monitor: &str) {
    if let Some((spot, _)) = config.wallpaper.resolve(desktop, monitor) {
        let spot = spot.clone();
        config.wallpaper.set(spot, None);
    }
}

pub fn every_desktop(config: &mut Config, desktop: u32, monitor: &str) {
    if let Some((_, picture)) = config.wallpaper.resolve(desktop, monitor) {
        let mut picture = picture.clone();
        // Spanning only means something within one desktop.
        if picture.fit == Fit::Span {
            picture.fit = Fit::Fill;
        }
        config.wallpaper.set_every_desktop(monitor, picture);
    }
}

pub fn every_monitor(config: &mut Config, desktop: u32, monitor: &str) {
    if let Some((_, picture)) = config.wallpaper.resolve(desktop, monitor) {
        let picture = picture.clone();
        config.wallpaper.set_every_monitor(desktop, picture);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config::default()
    }

    #[test]
    fn names() {
        assert_eq!(name(r"C:\Pictures\Lake.jpg"), "Lake.jpg");
        assert_eq!(name("/home/me/a.png"), "a.png");
        assert_eq!(name(r"C:\"), r"C:\");
    }

    #[test]
    fn choosing_keeps_the_fit_and_replaces_a_span() {
        let mut c = config();
        choose(&mut c, 1, "a", "C:\\one.jpg".into());
        assert_eq!(
            c.wallpaper.get(&Spot::new(Some(1), Some("a"))).unwrap().fit,
            Fit::Fill
        );
        c.wallpaper.set_fit(1, "a", Fit::Span);
        choose(&mut c, 1, "b", "C:\\two.jpg".into());
        let span = c.wallpaper.get(&Spot::new(Some(1), None)).unwrap();
        assert_eq!((span.path.as_str(), span.fit), ("C:\\two.jpg", Fit::Span));
        assert_eq!(c.wallpaper.pictures().count(), 1);
    }

    #[test]
    fn every_desktop_and_clear() {
        let mut c = config();
        choose(&mut c, 0, "a", "C:\\one.jpg".into());
        choose(&mut c, 2, "a", "C:\\two.jpg".into());
        every_desktop(&mut c, 2, "a");
        assert_eq!(c.wallpaper.pictures().count(), 1);
        assert_eq!(c.wallpaper.resolve(5, "a").unwrap().1.path, "C:\\two.jpg");
        clear(&mut c, 5, "a");
        assert!(c.wallpaper.resolve(5, "a").is_none());
    }
}
