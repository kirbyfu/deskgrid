//! What the overview draws above the thumbnails: each window's caption (icon and title), a card for
//! windows that have no thumbnail, the desktops' numbers and the outlines.
//!
//! It's a layered window with a picture of its own, see-through except where something is drawn.
//! Within a cell the windows are drawn bottom first, and each clears its thumbnail's area: so a
//! window in front hides the captions of those behind it, as DWM draws the thumbnails in that
//! order too. Text is GDI's ClearType on an opaque background, which is made see-through
//! afterwards.

use std::collections::HashSet;

use deskgrid_core::{Rect, WindowId, colour::Rgb};
use deskgrid_ipc::Icon;
use deskgrid_overview::{Drag, MonitorLayout};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, POINT, RECT, SIZE},
        Graphics::Gdi::{
            AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
            CreateCompatibleDC, CreateFontW, DEFAULT_CHARSET, DT_CENTER, DT_END_ELLIPSIS,
            DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW,
            FW_NORMAL, FW_SEMIBOLD, GdiFlush, HBITMAP, HDC, HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS,
            SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
        },
        System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RegGetValueW},
        UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow},
    },
    core::{Result, w},
};

use crate::system::Bitmap;

const CAPTION: Rgb = Rgb(0x20, 0x20, 0x20);
const CAPTION_ALPHA: u8 = 0xe8;
const SELECTED_CAPTION: Rgb = Rgb(0x4a, 0x4a, 0x4a);
const CARD: Rgb = Rgb(0x2c, 0x2c, 0x2c);
const LABEL_ALPHA: u8 = 0xd0;
const TEXT: Rgb = Rgb(0xff, 0xff, 0xff);
const SELECTION: Rgb = Rgb(0xff, 0xff, 0xff);
/// Windows' own blue, as it shows on a dark background, should the user's accent be unknown.
const BLUE: Rgb = Rgb(0x4c, 0xc2, 0xff);
/// The caption of the window being dragged stays behind, faint.
const DRAGGED_ALPHA: u8 = 0x60;

/// The user's accent colour, in the shade Windows uses on dark backgrounds.
pub fn accent() -> Rgb {
    let mut palette = [0u8; 32];
    let mut len = palette.len() as u32;
    let e = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent"),
            w!("AccentPalette"),
            RRF_RT_REG_BINARY,
            None,
            Some(palette.as_mut_ptr().cast()),
            Some(&mut len),
        )
    };
    // Eight colours, lightest first; the second is "AccentLight2".
    if e.is_ok() && len >= 8 {
        Rgb(palette[4], palette[5], palette[6])
    } else {
        BLUE
    }
}

pub fn colorref(c: Rgb) -> COLORREF {
    COLORREF(u32::from(c.0) | u32::from(c.1) << 8 | u32::from(c.2) << 16)
}

/// One monitor's part of the picture.
pub struct Drawn<'a> {
    pub layout: &'a MonitorLayout,
    /// The windows (desktop, window) shown as a card, without a thumbnail.
    pub cards: &'a HashSet<(u32, WindowId)>,
    pub info: &'a dyn Fn(WindowId) -> (&'a str, Option<&'a Icon>),
    /// The window being dragged, if it was on this monitor: desktop and window.
    pub dragged: Option<(u32, WindowId)>,
    /// The cell it would be dropped on, if that's on this monitor, and whether it's copied there.
    pub target: Option<(u32, bool)>,
    pub accent: Rgb,
}

/// A picture with per-pixel alpha, premultiplied, in virtual-screen coordinates.
pub struct Canvas {
    bitmap: Bitmap,
    dc: HDC,
    old: HGDIOBJ,
    bounds: Rect,
    scale: f64,
    caption_font: HFONT,
    label_font: HFONT,
}

impl Canvas {
    pub fn new(bounds: Rect, scale: f64) -> Result<Self> {
        let (w, h) = (bounds.width().max(1) as i32, bounds.height().max(1) as i32);
        let bitmap = Bitmap::new(w, h)?;
        let font = |px: f64, weight: u32| unsafe {
            CreateFontW(
                -(px * scale).round() as i32,
                0,
                0,
                0,
                weight as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                w!("Segoe UI"),
            )
        };
        unsafe {
            let dc = CreateCompatibleDC(None);
            let old = SelectObject(dc, bitmap.handle().into());
            SetBkMode(dc, TRANSPARENT);
            Ok(Self {
                bitmap,
                dc,
                old,
                bounds,
                scale,
                caption_font: font(12.0, FW_NORMAL.0),
                label_font: font(14.0, FW_SEMIBOLD.0),
            })
        }
    }

    pub fn bitmap(&self) -> HBITMAP {
        self.bitmap.handle()
    }

    pub fn size(&self) -> (i32, i32) {
        (
            self.bounds.width().max(1) as i32,
            self.bounds.height().max(1) as i32,
        )
    }

    fn px(&self, v: f64) -> i32 {
        ((v * self.scale).round() as i32).max(1)
    }

    /// In the picture, within it. `None` if nothing of it is.
    fn local(&self, r: &Rect) -> Option<Rect> {
        let (w, h) = self.size();
        let b = self.bounds;
        Rect::new(r.left - b.left, r.top - b.top, r.right - b.left, r.bottom - b.top)
            .intersect(&Rect::new(0, 0, w, h))
    }

    fn each(&mut self, r: &Rect, f: impl Fn(&mut u32)) {
        let Some(r) = self.local(r) else {
            return;
        };
        let width = self.size().0 as usize;
        let pixels = self.bitmap.pixels();
        for y in r.top..r.bottom {
            let row = y as usize * width;
            for p in &mut pixels[row + r.left as usize..row + r.right as usize] {
                f(p);
            }
        }
    }

    pub fn clear_all(&mut self) {
        self.bitmap.pixels().fill(0);
    }

    pub fn clear(&mut self, r: &Rect) {
        self.each(r, |p| *p = 0);
    }

    /// Replaces what's there.
    fn fill(&mut self, r: &Rect, c: Rgb, alpha: u8) {
        let pixel = premultiplied(c, alpha);
        self.each(r, |p| *p = pixel);
    }

    /// Makes what's there, which is opaque, see-through.
    fn fade(&mut self, r: &Rect, alpha: u8) {
        let a = u32::from(alpha);
        let scale = |v: u32| v * a / 255;
        self.each(r, |p| {
            let (r, g, b) = ((*p >> 16) & 0xff, (*p >> 8) & 0xff, *p & 0xff);
            *p = a << 24 | scale(r) << 16 | scale(g) << 8 | scale(b);
        });
    }

    /// An outline of `width` along the inside of `r`.
    fn frame(&mut self, r: &Rect, width: i32, c: Rgb) {
        let w = width.min(r.width() as i32 / 2).min(r.height() as i32 / 2);
        for edge in [
            Rect::new(r.left, r.top, r.right, r.top + w),
            Rect::new(r.left, r.bottom - w, r.right, r.bottom),
            Rect::new(r.left, r.top + w, r.left + w, r.bottom - w),
            Rect::new(r.right - w, r.top + w, r.right, r.bottom - w),
        ] {
            self.fill(&edge, c, 0xff);
        }
    }

    /// Scaled to `r`, clipped to `clip`, and drawn over what's there, which is opaque.
    fn icon(&mut self, r: &Rect, clip: &Rect, icon: &Icon) {
        let Some(local) = self
            .local(r)
            .and_then(|a| a.intersect(&self.local(clip)?))
        else {
            return;
        };
        let (iw, ih) = (usize::from(icon.width()), usize::from(icon.height()));
        let (w, h) = (r.width().max(1) as usize, r.height().max(1) as usize);
        let rgba = icon.rgba();
        let width = self.size().0 as usize;
        let (dx, dy) = (
            (local.left - (r.left - self.bounds.left)) as usize,
            (local.top - (r.top - self.bounds.top)) as usize,
        );
        let pixels = self.bitmap.pixels();
        for y in 0..local.height() as usize {
            let (ty, row) = (y + dy, (local.top as usize + y) * width);
            let (y0, y1) = (ty * ih / h, ((ty + 1) * ih).div_ceil(h).max(ty * ih / h + 1));
            for x in 0..local.width() as usize {
                let tx = x + dx;
                let (x0, x1) = (tx * iw / w, ((tx + 1) * iw).div_ceil(w).max(tx * iw / w + 1));
                // The average of the icon's pixels under this one, premultiplied.
                let mut sum = [0u32; 4];
                let mut n = 0;
                for sy in y0..y1.min(ih) {
                    for sx in x0..x1.min(iw) {
                        let i = (sy * iw + sx) * 4;
                        let a = u32::from(rgba[i + 3]);
                        for (s, v) in sum.iter_mut().zip(&rgba[i..i + 3]) {
                            *s += u32::from(*v) * a / 255;
                        }
                        sum[3] += a;
                        n += 1;
                    }
                }
                if n == 0 {
                    continue;
                }
                let [r, g, b, a] = sum.map(|v| v / n);
                let p = &mut pixels[row + local.left as usize + x];
                let under = |shift: u32| (*p >> shift) & 0xff;
                let over = |v: u32, shift: u32| v + under(shift) * (255 - a) / 255;
                *p = 0xff00_0000 | over(r, 16) << 16 | over(g, 8) << 8 | over(b, 0);
            }
        }
    }

    /// On one line, cut off with "…" if it's too long.
    fn text(&mut self, r: &Rect, text: &str, font: HFONT, colour: Rgb, centre: bool) {
        let Some(local) = self.local(r) else {
            return;
        };
        let mut words: Vec<u16> = text.encode_utf16().collect();
        if words.is_empty() {
            return;
        }
        let mut area = RECT {
            left: local.left,
            top: local.top,
            right: local.right,
            bottom: local.bottom,
        };
        let mut format = DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX;
        if centre {
            format |= DT_CENTER;
        }
        unsafe {
            let old = SelectObject(self.dc, font.into());
            SetTextColor(self.dc, colorref(colour));
            DrawTextW(self.dc, &mut words, &mut area, format);
            SelectObject(self.dc, old);
            let _ = GdiFlush();
        }
    }

    /// Puts the picture on the layered window.
    pub fn show(&mut self, layer: HWND) -> Result<()> {
        let (w, h) = self.size();
        let at = POINT {
            x: self.bounds.left,
            y: self.bounds.top,
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        unsafe {
            UpdateLayeredWindow(
                layer,
                None,
                Some(&at),
                Some(&SIZE { cx: w, cy: h }),
                Some(self.dc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.caption_font.into());
            let _ = DeleteObject(self.label_font.into());
        }
    }
}

fn premultiplied(c: Rgb, alpha: u8) -> u32 {
    let a = u32::from(alpha);
    let m = |v: u8| u32::from(v) * a / 255;
    a << 24 | m(c.0) << 16 | m(c.1) << 8 | m(c.2)
}

fn inflate(r: &Rect, by: i32) -> Rect {
    Rect::new(r.left - by, r.top - by, r.right + by, r.bottom + by)
}

/// The strip above a window: its icon, then its title.
fn caption(c: &mut Canvas, strip: &Rect, clip: &Rect, title: &str, icon: Option<&Icon>, bg: Rgb) {
    let Some(visible) = strip.intersect(clip) else {
        return;
    };
    c.fill(&visible, bg, 0xff);
    let height = strip.height() as i32;
    let pad = c.px(6.0).min(height / 4);
    let side = c.px(16.0).min(height - 2 * c.px(2.0)).max(1);
    let mut left = strip.left + pad;
    if let Some(icon) = icon {
        let top = strip.top + (height - side) / 2;
        let at = Rect::new(left, top, left + side, top + side);
        c.icon(&at, &visible, icon);
        left += side + pad;
    }
    let text = Rect::new(left, strip.top, strip.right - pad, strip.bottom);
    if let Some(text) = text.intersect(&visible) {
        let font = c.caption_font;
        c.text(&text, title, font, TEXT, false);
    }
}

/// For a window that has no thumbnail: its icon, large, on a plain background.
fn card(c: &mut Canvas, r: &Rect, icon: Option<&Icon>) {
    c.fill(r, CARD, 0xff);
    if let Some(icon) = icon {
        let side = (c.px(48.0) as i64).min(r.width() / 2).min(r.height() / 2) as i32;
        if side > 0 {
            let (x, y) = (
                r.left + (r.width() as i32 - side) / 2,
                r.top + (r.height() as i32 - side) / 2,
            );
            c.icon(&Rect::new(x, y, x + side, y + side), r, icon);
        }
    }
}

/// Everything above one monitor's thumbnails.
pub fn layer(c: &mut Canvas, d: &Drawn) {
    c.clear_all();
    let line = c.px(2.0);
    for cell in &d.layout.cells {
        for tile in &cell.tiles {
            let key = (cell.desktop, tile.window);
            let (title, icon) = (d.info)(tile.window);
            if let Some(thumbnail) = tile.thumbnail.intersect(&cell.rect) {
                if d.cards.contains(&key) {
                    card(c, &thumbnail, icon);
                } else {
                    c.clear(&thumbnail);
                }
            }
            let bg = if tile.selected {
                SELECTED_CAPTION
            } else {
                CAPTION
            };
            caption(c, &tile.caption, &cell.rect, title, icon, bg);
            let faint = d.dragged == Some(key);
            if faint
                && d.cards.contains(&key)
                && let Some(thumbnail) = tile.thumbnail.intersect(&cell.rect)
            {
                c.fade(&thumbnail, DRAGGED_ALPHA);
            }
            if let Some(strip) = tile.caption.intersect(&cell.rect) {
                c.fade(&strip, if faint { DRAGGED_ALPHA } else { CAPTION_ALPHA });
            }
            if (tile.selected || tile.focused) && !faint {
                let colour = if tile.selected { SELECTION } else { d.accent };
                let around = inflate(&tile.caption.union(&tile.thumbnail), line);
                let around = around.intersect(&inflate(&cell.rect, line)).unwrap_or(around);
                c.frame(&around, line, colour);
            }
        }
        // The desktop's number.
        let label = cell.label;
        let (bg, fg, alpha) = if cell.current {
            (d.accent, Rgb(0, 0, 0), 0xff)
        } else {
            (CAPTION, TEXT, LABEL_ALPHA)
        };
        c.fill(&label, bg, 0xff);
        let font = c.label_font;
        c.text(&label, &(cell.desktop + 1).to_string(), font, fg, true);
        c.fade(&label, alpha);
        if cell.current {
            c.frame(&inflate(&cell.rect, line), line, d.accent);
        }
        if cell.selected {
            c.frame(&inflate(&cell.rect, line), line, SELECTION);
        }
        if let Some((desktop, copy)) = d.target
            && desktop == cell.desktop
        {
            // In the accent colour while Shift copies.
            let wide = c.px(3.0);
            let colour = if copy { d.accent } else { SELECTION };
            c.frame(&inflate(&cell.rect, line + c.px(2.0) + wide), wide, colour);
        }
    }
}

/// The window being dragged: caption, and the card if it has no thumbnail. The thumbnail goes
/// below the caption.
pub fn dragged(c: &mut Canvas, drag: &Drag, card_only: bool, title: &str, icon: Option<&Icon>) {
    c.clear_all();
    let all = drag.caption.union(&drag.thumbnail);
    caption(c, &drag.caption, &all, title, icon, CAPTION);
    if card_only && let Some(r) = drag.thumbnail.intersect(&all) {
        card(c, &r, icon);
    }
}
