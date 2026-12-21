//! The cells' backgrounds: each desktop's wallpaper on each monitor, scaled down.
//!
//! Where deskgrid's own wallpapers are on and have a picture, that one, the way the wallpaper
//! thread prepares it. Otherwise Windows' own wallpaper for that desktop: Windows 11 keeps one per
//! desktop in the registry, and the one set for all of them otherwise, with the system's fit. Or
//! its plain colour, if there's no picture. Pictures are decoded on a thread of their own
//! ([`decode`]), once per file however many cells show it, and arrive while the overview is open.

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use deskgrid_core::{
    Rect,
    colour::Rgb,
    config::Config,
    wallpaper::{self as plan, Fit, Piece},
};
use windows::{
    Win32::{
        System::Registry::{
            HKEY_CURRENT_USER, REG_ROUTINE_FLAGS, RRF_RT_REG_BINARY, RRF_RT_REG_EXPAND_SZ,
            RRF_RT_REG_SZ, RegGetValueW,
        },
        UI::WindowsAndMessaging::{
            SPI_GETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
        },
    },
    core::{GUID, HSTRING},
};

use crate::wallpaper::{
    decode::{self, Done, Job, Preview},
    monitors,
};

const DESKTOPS: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\VirtualDesktops";

#[derive(Clone)]
pub enum Background {
    Colour(Rgb),
    /// Premultiplied BGRA, top row first.
    Picture {
        size: (u32, u32),
        pixels: Arc<[u8]>,
    },
}

pub fn picture(size: (u32, u32), pixels: Vec<u8>) -> Background {
    Background::Picture {
        size,
        pixels: pixels.into(),
    }
}

/// A cell to find the background of.
pub struct Cell {
    pub monitor: usize,
    pub desktop: u32,
    pub rect: Rect,
    /// Its monitor's.
    pub bounds: Rect,
}

/// Stops decoding when dropped.
pub struct Backgrounds {
    /// What each preview's id stands for: all `(monitor, desktop)` cells sharing it.
    cells: Vec<Vec<(usize, u32)>>,
    /// Which cells asked for each wallpaper path, for fallback when decoding fails.
    paths: HashMap<String, Vec<(usize, u32)>>,
    /// Windows' desktop background colour, used when a wallpaper fails to load.
    fallback_colour: Rgb,
    cancel: Arc<AtomicBool>,
}

impl Default for Backgrounds {
    fn default() -> Self {
        Self {
            cells: Vec::new(),
            paths: HashMap::new(),
            fallback_colour: Rgb(0, 0, 0),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl Backgrounds {
    /// Returns the plain colours at once; pictures come to `done` from another thread, as
    /// [`Done::Preview`] or [`Done::Failed`].
    pub fn start(
        cells: &[Cell],
        config: &Config,
        done: impl Fn(Done) + Send + 'static,
    ) -> (Self, Vec<(usize, u32, Background)>) {
        let mut colours = Vec::new();
        let mut jobs: Vec<Job> = Vec::new();
        let mut by_key: HashMap<_, usize> = HashMap::new();
        let mut grouped: Vec<Vec<(usize, u32)>> = Vec::new();
        let mut paths: HashMap<String, Vec<(usize, u32)>> = HashMap::new();
        let ours = Ours::new(cells, config);
        let theirs = Theirs::new();
        let fallback_colour = theirs.colour;
        let everywhere = cells
            .iter()
            .map(|c| c.bounds)
            .reduce(|a, b| a.union(&b))
            .unwrap_or_default();
        for cell in cells {
            let chosen = ours.piece(cell).map(|piece| (piece, None)).or_else(|| {
                theirs
                    .piece(cell, &everywhere)
                    .map(|piece| (piece, Some(theirs.colour)))
            });
            let Some((piece, fill)) = chosen else {
                colours.push((cell.monitor, cell.desktop, Background::Colour(theirs.colour)));
                continue;
            };
            let size = (
                cell.rect.width().max(1) as u32,
                cell.rect.height().max(1) as u32,
            );
            let slot = (cell.monitor, cell.desktop);
            paths.entry(piece.path.clone()).or_default().push(slot);
            let key = (
                piece.clone(),
                size,
                fill.map(|Rgb(r, g, b)| (r, g, b)),
            );
            if let Some(&id) = by_key.get(&key) {
                grouped[id].push(slot);
            } else {
                let id = grouped.len();
                by_key.insert(key, id);
                grouped.push(vec![slot]);
                let preview = Preview {
                    id,
                    piece,
                    size,
                    fill,
                };
                match jobs.iter_mut().find(|j| j.path == preview.piece.path) {
                    Some(job) => job.previews.push(preview),
                    None => jobs.push(Job {
                        path: preview.piece.path.clone(),
                        pieces: Vec::new(),
                        thumbnail: false,
                        previews: vec![preview],
                    }),
                }
            }
        }
        let cancel = Arc::new(AtomicBool::new(false));
        if !jobs.is_empty() {
            decode::start(jobs, cancel.clone(), done);
        }
        (
            Self {
                cells: grouped,
                paths,
                fallback_colour,
                cancel,
            },
            colours,
        )
    }

    /// The `(monitor, desktop)` cells sharing a preview.
    pub fn cells(&self, id: usize) -> &[(usize, u32)] {
        self.cells.get(id).map_or(&[], Vec::as_slice)
    }

    /// The `(monitor, desktop)` cells that asked for `path`.
    pub fn cells_for_path(&self, path: &str) -> &[(usize, u32)] {
        self.paths.get(path).map_or(&[], Vec::as_slice)
    }

    pub fn fallback_colour(&self) -> Rgb {
        self.fallback_colour
    }
}

impl Drop for Backgrounds {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// deskgrid's own wallpapers, if they're on.
struct Ours {
    plan: Option<plan::Plan>,
    /// The index in the plan's monitors of each of the overview's, found by place.
    monitors: Vec<Option<usize>>,
}

impl Ours {
    fn new(cells: &[Cell], config: &Config) -> Self {
        let off = Self {
            plan: None,
            monitors: Vec::new(),
        };
        if !config.wallpaper.enabled {
            return off;
        }
        let listed = monitors::list();
        let count = cells.iter().map(|c| c.monitor + 1).max().unwrap_or(0);
        let mut by_index = vec![None; count];
        for cell in cells {
            by_index[cell.monitor] = listed.iter().position(|m| m.rect == cell.bounds);
        }
        let desktops = cells.iter().map(|c| c.desktop + 1).max().unwrap_or(0);
        Self {
            plan: Some(plan::plan(&config.wallpaper, &listed, desktops)),
            monitors: by_index,
        }
    }

    fn piece(&self, cell: &Cell) -> Option<Piece> {
        let plan = self.plan.as_ref()?;
        let monitor = (*self.monitors.get(cell.monitor)?)?;
        let row = plan.shown.get(cell.desktop as usize)?;
        let piece = (*row.get(monitor)?)?;
        plan.pieces.get(piece).cloned()
    }
}

/// Windows' own wallpapers.
struct Theirs {
    /// By desktop.
    desktops: Vec<Option<String>>,
    /// For desktops without one of their own.
    all: Option<String>,
    fit: Fit,
    /// Where there's no picture, or it doesn't cover the screen.
    colour: Rgb,
}

impl Theirs {
    fn new() -> Self {
        let desktops = desktop_ids()
            .into_iter()
            .map(|id| {
                let key = format!(r"{DESKTOPS}\Desktops\{}", braced(&id));
                text(&key, "Wallpaper").filter(|p| !p.is_empty())
            })
            .collect();
        Self {
            desktops,
            all: system_wallpaper(),
            fit: system_fit(),
            colour: system_colour(),
        }
    }

    /// `everywhere` is all the monitors, for spanning.
    fn piece(&self, cell: &Cell, everywhere: &Rect) -> Option<Piece> {
        let own = self.desktops.get(cell.desktop as usize).cloned().flatten();
        let path = own.or_else(|| self.all.clone())?;
        let m = cell.bounds;
        let size = (m.width().max(1) as u32, m.height().max(1) as u32);
        let (canvas, view) = match self.fit {
            Fit::Span => (
                (
                    everywhere.width().max(1) as u32,
                    everywhere.height().max(1) as u32,
                ),
                (m.left - everywhere.left, m.top - everywhere.top),
            ),
            _ => (size, (0, 0)),
        };
        Some(Piece {
            path,
            fit: self.fit,
            canvas,
            view: (view.0, view.1, size.0, size.1),
        })
    }
}

/// A value from `HKEY_CURRENT_USER`, as bytes.
fn value(key: &str, name: &str, kinds: REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let mut len = 0u32;
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, &key, &name, kinds, None, None, Some(&mut len))
            .ok()
            .ok()?;
        let mut data = vec![0u8; len as usize];
        RegGetValueW(
            HKEY_CURRENT_USER,
            &key,
            &name,
            kinds,
            None,
            Some(data.as_mut_ptr().cast()),
            Some(&mut len),
        )
        .ok()
        .ok()?;
        data.truncate(len as usize);
        Some(data)
    }
}

fn text(key: &str, name: &str) -> Option<String> {
    let data = value(key, name, RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ)?;
    let words: Vec<u16> = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .take_while(|c| *c != 0)
        .collect();
    Some(String::from_utf16_lossy(&words))
}

/// In Windows' order, which is ours.
fn desktop_ids() -> Vec<GUID> {
    let data = value(DESKTOPS, "VirtualDesktopIDs", RRF_RT_REG_BINARY).unwrap_or_default();
    data.as_chunks::<16>()
        .0
        .iter()
        .map(|b| GUID::from_u128(u128::from_be_bytes(guid_bytes(b))))
        .collect()
}

/// A GUID in memory has its first three parts little-endian.
fn guid_bytes(b: &[u8; 16]) -> [u8; 16] {
    let mut out = *b;
    out[0..4].reverse();
    out[4..6].reverse();
    out[6..8].reverse();
    out
}

fn braced(id: &GUID) -> String {
    format!("{{{id:?}}}")
}

fn system_wallpaper() -> Option<String> {
    let mut path = [0u16; 1024];
    unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            path.len() as u32,
            Some(path.as_mut_ptr().cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .ok()?;
    }
    let len = path.iter().position(|c| *c == 0).unwrap_or(path.len());
    let path = String::from_utf16_lossy(&path[..len]);
    (!path.is_empty()).then_some(path)
}

fn system_fit() -> Fit {
    let desktop = r"Control Panel\Desktop";
    let style = text(desktop, "WallpaperStyle").unwrap_or_default();
    match style.trim() {
        "2" => Fit::Stretch,
        "6" => Fit::Fit,
        "22" => Fit::Span,
        // Tiled shows like centred, as far as a cell can tell.
        "0" => Fit::Center,
        _ => Fit::Fill,
    }
}

fn system_colour() -> Rgb {
    let colour = text(r"Control Panel\Colors", "Background").unwrap_or_default();
    let parts: Vec<u8> = colour
        .split_whitespace()
        .filter_map(|p| p.parse().ok())
        .collect();
    match parts[..] {
        [r, g, b] => Rgb(r, g, b),
        _ => Rgb(0, 0, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_ids_from_the_registry() {
        // {01234567-89AB-CDEF-0123-456789ABCDEF} as Windows stores it.
        let stored = [
            0x67, 0x45, 0x23, 0x01, 0xab, 0x89, 0xef, 0xcd, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab,
            0xcd, 0xef,
        ];
        let id = GUID::from_u128(u128::from_be_bytes(guid_bytes(&stored)));
        assert_eq!(braced(&id), "{01234567-89AB-CDEF-0123-456789ABCDEF}");
    }
}
