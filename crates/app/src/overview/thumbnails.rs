//! The windows' live pictures: a DWM thumbnail for each tile, on its monitor's main window.
//!
//! DWM draws them over the window's own content, each above those registered before it. So within
//! a cell they are registered bottom first, and again whenever that order would change; most
//! changes only move them. Where a window sticks out of its cell (as they really are), its
//! thumbnail shows only the part inside.
//!
//! A window that was never shown, minimized from the start, has only a small placeholder: it gets a
//! card with its icon instead ([`Thumbnails::is_card`]).

use std::collections::HashSet;

use deskgrid_core::{Point, Rect, WindowId};
use deskgrid_overview::{Input, MonitorLayout};
use windows::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Dwm::{
        DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_RECTSOURCE,
        DWM_TNP_VISIBLE, DwmQueryThumbnailSourceSize, DwmRegisterThumbnail,
        DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
    },
};

use crate::window;

/// The thumbnail of the window being dragged stays behind, faint.
const DRAGGED_OPACITY: u8 = 70;

struct Thumb {
    desktop: u32,
    window: WindowId,
    /// `None` if DWM wouldn't.
    handle: Option<isize>,
    card: bool,
}

impl Thumb {
    fn register(dest: HWND, desktop: u32, window: WindowId) -> Self {
        let handle = unsafe { DwmRegisterThumbnail(dest, window::hwnd(window)) }
            .inspect_err(|e| log::debug!("no thumbnail of {}: {e}", window::class(window::hwnd(window))))
            .ok();
        Self {
            desktop,
            window,
            handle,
            card: handle.is_none(),
        }
    }

    fn unregister(self) {
        if let Some(handle) = self.handle {
            let _ = unsafe { DwmUnregisterThumbnail(handle) };
        }
    }
}

/// Unregisters them all when dropped.
#[derive(Default)]
pub struct Thumbnails {
    /// For each monitor, in the order registered.
    screens: Vec<Vec<Thumb>>,
}

impl Thumbnails {
    pub fn new(screens: usize) -> Self {
        Self {
            screens: (0..screens).map(|_| Vec::new()).collect(),
        }
    }

    /// Whether the window shows as a card in that cell (monitor, desktop).
    pub fn is_card(&self, (monitor, desktop): (usize, u32), window: WindowId) -> bool {
        self.screens.get(monitor).is_some_and(|thumbs| {
            thumbs
                .iter()
                .any(|t| t.desktop == desktop && t.window == window && t.card)
        })
    }

    pub fn clear(&mut self) {
        for thumbs in &mut self.screens {
            for thumb in thumbs.drain(..) {
                thumb.unregister();
            }
        }
    }

    /// Brings one monitor's thumbnails in line with its layout. `dest` is its main window, whose
    /// top-left corner is at `origin`. `dim` is the window being dragged from a cell there
    /// (desktop, window). Returns the tiles (desktop, window) that show a card instead.
    pub fn update(
        &mut self,
        screen: usize,
        dest: HWND,
        origin: Point,
        layout: &MonitorLayout,
        input: &Input,
        dim: Option<(u32, WindowId)>,
    ) -> HashSet<(u32, WindowId)> {
        let Some(slot) = self.screens.get_mut(screen) else {
            return HashSet::new();
        };
        let mut old = std::mem::take(slot);
        let mut cards = HashSet::new();
        for cell in &layout.cells {
            let wanted: Vec<WindowId> = cell.tiles.iter().map(|t| t.window).collect();
            let mut mine: Vec<Thumb> = old.extract_if(.., |t| t.desktop == cell.desktop).collect();
            for gone in mine.extract_if(.., |t| !wanted.contains(&t.window)) {
                gone.unregister();
            }
            let place = |w: WindowId| wanted.iter().position(|x| *x == w).unwrap_or(usize::MAX);
            let kept: Vec<usize> = mine.iter().map(|t| place(t.window)).collect();
            let new: Vec<usize> = (0..wanted.len()).filter(|i| !kept.contains(i)).collect();
            // New ones can only go on top of those there already.
            let on_top = kept.is_sorted() && new.iter().all(|i| kept.last().is_none_or(|k| i > k));
            if !on_top {
                mine.drain(..).for_each(Thumb::unregister);
            }
            for (i, window) in wanted.iter().enumerate() {
                if !mine.iter().any(|t| t.window == *window) {
                    debug_assert!(!on_top || new.contains(&i));
                    mine.push(Thumb::register(dest, cell.desktop, *window));
                }
            }
            mine.sort_by_key(|t| place(t.window));
            for (thumb, tile) in mine.iter_mut().zip(&cell.tiles) {
                let faint = dim == Some((cell.desktop, tile.window));
                let rect = input.window(tile.window).map(|w| (w.rect, w.minimized));
                show(thumb, &tile.thumbnail, &cell.rect, origin, rect, faint);
                if thumb.card {
                    cards.insert((thumb.desktop, thumb.window));
                }
            }
            slot.extend(mine);
        }
        old.into_iter().for_each(Thumb::unregister);
        cards
    }
}

impl Drop for Thumbnails {
    fn drop(&mut self) {
        self.clear();
    }
}

/// Puts it at `at`, within `clip`. `window` is where the window is and whether it's minimized,
/// to tell a placeholder.
fn show(
    thumb: &mut Thumb,
    at: &Rect,
    clip: &Rect,
    origin: Point,
    window: Option<(Rect, bool)>,
    faint: bool,
) {
    let Some(handle) = thumb.handle else {
        return;
    };
    let size = unsafe { DwmQueryThumbnailSourceSize(handle) }.unwrap_or_default();
    let (sw, sh) = (i64::from(size.cx), i64::from(size.cy));
    thumb.card = match window {
        _ if sw <= 0 || sh <= 0 => true,
        // What DWM has for a window it never drew: about 200 by 118.
        Some((rect, true)) => {
            (sw <= 220 && sh <= 140 && (sw < rect.width() || sh < rect.height()))
                || sw * sh * 4 < rect.width() * rect.height()
        }
        _ => false,
    };
    let visible = at.intersect(clip).filter(|_| !thumb.card);
    let mut properties = DWM_THUMBNAIL_PROPERTIES {
        dwFlags: DWM_TNP_VISIBLE | DWM_TNP_OPACITY,
        fVisible: visible.is_some().into(),
        opacity: if faint { DRAGGED_OPACITY } else { 255 },
        ..Default::default()
    };
    if let Some(v) = visible {
        properties.dwFlags |= DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE;
        properties.rcDestination = RECT {
            left: v.left - origin.x,
            top: v.top - origin.y,
            right: v.right - origin.x,
            bottom: v.bottom - origin.y,
        };
        // The part of the window that's inside.
        let (w, h) = (at.width().max(1), at.height().max(1));
        let part = |v: i32, from: i32, len: i64, source: i64| {
            (i64::from(v - from) * source / len) as i32
        };
        properties.rcSource = RECT {
            left: part(v.left, at.left, w, sw),
            top: part(v.top, at.top, h, sh),
            right: part(v.right, at.left, w, sw),
            bottom: part(v.bottom, at.top, h, sh),
        };
    }
    if let Err(e) = unsafe { DwmUpdateThumbnailProperties(handle, &properties) } {
        log::debug!("thumbnail: {e}");
    }
}
