//! Paints a [`Layout`] into a pixel buffer.

use std::collections::HashMap;

use deskgrid_core::{
    Rect, WindowId,
    colour::{Paint, Palette, Rgb},
    minimap::{IconPlate, Layout, Tint, WindowLayout},
};
use deskgrid_ipc::{Icon, IconId, Mirror};

/// For the soft tint of windows whose icon isn't known.
const NO_ICON: Rgb = Rgb(0x80, 0x80, 0x80);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Look {
    pub palette: Palette,
    /// Outlines the current desktop and a window being dragged.
    pub accent: Rgb,
    pub dragged: Option<WindowId>,
}

/// BGRA with premultiplied alpha, rows from the top, as `WriteableBitmap` wants it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

/// Keeps the icons in the size last painted.
#[derive(Default)]
pub struct Painter {
    icons: HashMap<IconId, Scaled>,
}

struct Scaled {
    source: Icon,
    size: usize,
    /// Premultiplied BGRA, `size` x `size`.
    pixels: Vec<[u8; 4]>,
}

impl Painter {
    /// `layout` must come from `mirror`. The "+N" marker stays transparent: its text is up to the
    /// caller.
    pub fn paint(&mut self, mirror: &Mirror, layout: &Layout, look: &Look) -> Picture {
        self.icons.retain(|id, _| mirror.icon(*id).is_some());

        let (width, height) = (layout.width.max(0) as usize, layout.height.max(0) as usize);
        let mut picture = Picture {
            width,
            height,
            pixels: vec![0; width * height * 4],
        };
        let Palette {
            gap, cell, divider, ..
        } = look.palette;
        let right = layout.extra.map_or(layout.width, |e| e.rect.left);
        let gap = over(TRANSPARENT, gap);
        picture.set(&Rect::new(0, 0, right, layout.height), gap);
        let cell = over(gap, cell);
        let state = mirror.state();
        for desktop in &layout.cells {
            for monitor in &desktop.monitors {
                picture.set(monitor, cell);
            }
            for window in &desktop.windows {
                self.window(&mut picture, mirror, window, layout.line, look, cell);
            }
            for d in &desktop.dividers {
                picture.blend(d, divider);
            }
            if desktop.desktop == state.current_desktop {
                picture.frame(&desktop.rect, layout.line, Paint::solid(look.accent));
            }
        }
        picture
    }

    /// Windows cover what's below them, even where the cells let the taskbar show through.
    fn window(
        &mut self,
        picture: &mut Picture,
        mirror: &Mirror,
        layout: &WindowLayout,
        line: i32,
        look: &Look,
        cell: [u8; 4],
    ) {
        let palette = &look.palette;
        let icon = mirror.window(layout.id).and_then(|w| w.icon);
        let foreground = mirror.state().foreground == Some(layout.id);
        let edge = if look.dragged == Some(layout.id) {
            Paint::solid(look.accent)
        } else if foreground {
            palette.foreground_edge
        } else {
            palette.edge
        };
        let fill = match mirror.state().settings.minimap.tint {
            Tint::Neutral if foreground => over(cell, palette.neutral_foreground),
            Tint::Neutral => over(cell, palette.neutral),
            Tint::Soft => {
                let main = icon.and_then(|id| mirror.icon_colour(id));
                let tint = Paint::new(main.unwrap_or(NO_ICON), palette.tint);
                over(over(cell, palette.window), tint)
            }
        };
        picture.set(&layout.rect, fill);
        picture.frame(&layout.rect, line, edge);

        if let Some(plate) = &layout.icon
            && let Some(id) = icon
            && let Some(icon) = mirror.icon(id)
        {
            let IconPlate {
                edge,
                plate,
                icon: at,
            } = plate;
            // The plate can stick out of a small window. Icons below would show through it.
            picture.set(edge, fill);
            picture.blend(plate, palette.plate);
            picture.frame(edge, line, palette.plate_edge);
            let size = at.width().clamp(0, 512) as usize;
            picture.draw(at, self.icon(id, icon, size), size);
        }
    }

    fn icon(&mut self, id: IconId, icon: &Icon, size: usize) -> &[[u8; 4]] {
        let fresh = |s: &Scaled| s.size == size && s.source.is_same(icon);
        if !self.icons.get(&id).is_some_and(fresh) {
            let scaled = Scaled {
                source: icon.clone(),
                size,
                pixels: scale(icon, size),
            };
            self.icons.insert(id, scaled);
        }
        self.icons.get(&id).map_or(&[], |s| &s.pixels)
    }
}

impl Picture {
    /// The pixels of `rect` that exist, one slice for each row.
    fn rows(&mut self, rect: &Rect) -> impl Iterator<Item = &mut [[u8; 4]]> {
        let clamp = |v: i32, max: usize| (v.max(0) as usize).min(max);
        let (left, right) = (clamp(rect.left, self.width), clamp(rect.right, self.width));
        let (top, bottom) = (
            clamp(rect.top, self.height),
            clamp(rect.bottom, self.height),
        );
        let (pixels, _) = self.pixels.as_chunks_mut::<4>();
        pixels
            .chunks_mut(self.width.max(1))
            .take(bottom)
            .skip(top)
            .filter_map(move |row| row.get_mut(left..right))
    }

    /// Replaces what's there.
    fn set(&mut self, rect: &Rect, pixel: [u8; 4]) {
        for row in self.rows(rect) {
            row.fill(pixel);
        }
    }

    fn blend(&mut self, rect: &Rect, paint: Paint) {
        let over = premultiplied(paint);
        for pixel in self.rows(rect).flatten() {
            blend(pixel, over);
        }
    }

    /// The outline of `rect`, inside it.
    fn frame(&mut self, rect: &Rect, line: i32, paint: Paint) {
        let Rect {
            left,
            top,
            right,
            bottom,
        } = *rect;
        let middle = (top + line, (bottom - line).max(top + line));
        for side in [
            Rect::new(left, top, right, middle.0),
            Rect::new(left, middle.1, right, bottom),
            Rect::new(left, middle.0, left + line, middle.1),
            Rect::new(right - line, middle.0, right, middle.1),
        ] {
            self.blend(&side, paint);
        }
    }

    /// `rect` never sticks out on the left or at the top: [`Layout`] keeps icons in their cell.
    fn draw(&mut self, rect: &Rect, image: &[[u8; 4]], size: usize) {
        for (to, from) in self.rows(rect).zip(image.chunks(size.max(1))) {
            for (to, from) in to.iter_mut().zip(from) {
                blend(to, *from);
            }
        }
    }
}

const TRANSPARENT: [u8; 4] = [0; 4];

fn premultiplied(Paint { colour, alpha }: Paint) -> [u8; 4] {
    let Rgb(r, g, b) = colour;
    let m = |c: u8| div255(u32::from(c) * u32::from(alpha));
    [m(b), m(g), m(r), alpha]
}

/// `paint` over a premultiplied pixel.
fn over(mut under: [u8; 4], paint: Paint) -> [u8; 4] {
    blend(&mut under, premultiplied(paint));
    under
}

fn blend(to: &mut [u8; 4], over: [u8; 4]) {
    let rest = 255 - u32::from(over[3]);
    for (to, over) in to.iter_mut().zip(over) {
        *to = over.saturating_add(div255(u32::from(*to) * rest));
    }
}

fn div255(v: u32) -> u8 {
    ((v + 127) / 255).min(255) as u8
}

/// Fits the icon into a square, keeping its proportions.
fn scale(icon: &Icon, size: usize) -> Vec<[u8; 4]> {
    let (w, h) = (usize::from(icon.width()), usize::from(icon.height()));
    let side = w.max(h);
    // Where each output pixel gets its colour from, for an icon centred in a square.
    let weights = weights(side, size);
    let (left, top) = ((side - w) / 2, (side - h) / 2);

    let (source, _) = icon.rgba().as_chunks::<4>();
    let mut columns = vec![[0f32; 4]; size * h];
    for (y, row) in source.chunks(w).take(h).enumerate() {
        for (x, weights) in weights.iter().enumerate() {
            let mut sum = [0f32; 4];
            for &(from, weight) in weights {
                let Some(pixel) = from.checked_sub(left).and_then(|x| row.get(x)) else {
                    continue;
                };
                let [r, g, b, a] = pixel.map(f32::from);
                // BGRA, weighted by alpha so that transparent pixels don't bleed their colour.
                for (s, c) in sum
                    .iter_mut()
                    .zip([b * a / 255.0, g * a / 255.0, r * a / 255.0, a])
                {
                    *s += c * weight;
                }
            }
            columns[y * size + x] = sum;
        }
    }

    let mut out = Vec::with_capacity(size * size);
    for weights in &weights {
        for x in 0..size {
            let mut sum = [0f32; 4];
            for &(from, weight) in weights {
                let row = from.checked_sub(top).filter(|y| *y < h);
                let Some(pixel) = row.and_then(|y| columns.get(y * size + x)) else {
                    continue;
                };
                for (s, c) in sum.iter_mut().zip(pixel) {
                    *s += c * weight;
                }
            }
            out.push(sum.map(|c| c.round().clamp(0.0, 255.0) as u8));
        }
    }
    out
}

/// For each of `to` pixels, the pixels out of `from` that make it up. Averages what it covers when
/// shrinking, which stays sharper than a smoother filter; interpolates when enlarging.
fn weights(from: usize, to: usize) -> Vec<Vec<(usize, f32)>> {
    let ratio = from as f32 / to as f32;
    (0..to)
        .map(|i| {
            if ratio >= 1.0 {
                let (start, end) = (i as f32 * ratio, (i + 1) as f32 * ratio);
                (start as usize..(end.ceil() as usize).min(from))
                    .map(|p| {
                        let covered = end.min(p as f32 + 1.0) - start.max(p as f32);
                        (p, covered.max(0.0) / ratio)
                    })
                    .collect()
            } else {
                let centre = ((i as f32 + 0.5) * ratio - 0.5).clamp(0.0, from as f32 - 1.0);
                let (first, part) = (centre as usize, centre.fract());
                vec![(first, 1.0 - part), ((first + 1).min(from - 1), part)]
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskgrid_core::{
        DesktopSet, Presence,
        colour::{BLEND_DARK, DARK},
    };
    use deskgrid_ipc::{State, ToTap, Window};

    const LOOK: Look = Look {
        palette: DARK,
        accent: Rgb(0x4c, 0xc2, 0xff),
        dragged: None,
    };

    fn at(p: &Picture, x: i32, y: i32) -> Rgb {
        let i = (y as usize * p.width + x as usize) * 4;
        assert_eq!(p.pixels[i + 3], 255, "opaque");
        Rgb(p.pixels[i + 2], p.pixels[i + 1], p.pixels[i])
    }

    /// The soft tint of a window with an icon of this colour, on a solid palette.
    fn soft(main: Rgb, palette: &Palette) -> Rgb {
        let cell = over(over(TRANSPARENT, palette.gap), palette.cell);
        let [b, g, r, _] = over(over(cell, palette.window), Paint::new(main, palette.tint));
        Rgb(r, g, b)
    }

    fn pixel(p: &Picture, x: i32, y: i32) -> [u8; 4] {
        let i = (y as usize * p.width + x as usize) * 4;
        p.pixels[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn the_taskbar_shows_through() {
        let whole = Rect::new(0, 0, 3840, 1080);
        let m = mirror(vec![window(1, whole), window(2, whole)]);
        let layout = m.layout(34, 1.0, None);
        let look = Look {
            palette: BLEND_DARK,
            ..LOOK
        };
        let p = Painter::default().paint(&m, &layout, &look);
        assert_eq!(pixel(&p, 0, 0), [0; 4], "the gaps are the taskbar");
        let cell = layout.cells[2].rect;
        let empty = pixel(&p, cell.left + 2, cell.top + 2);
        assert_eq!(empty[3], BLEND_DARK.cell.alpha);
        let divider = layout.cells[2].dividers[0];
        let line = pixel(&p, divider.left, divider.top);
        assert!(
            line[3] > empty[3] && line[0] > empty[0],
            "lighter, unlike a gap"
        );
        assert_eq!(pixel(&p, divider.left, cell.top), empty, "short of the gap");

        let w = layout.cells[0].windows[1].rect;
        let fill = pixel(&p, w.left + 2, w.bottom - 2);
        assert!(fill[3] > empty[3] && fill[3] < 255, "{fill:?}");
        let lower = layout.cells[0].windows[0].rect;
        assert_eq!(lower, w);
        // Painted over the lower window rather than blended with it.
        let alone = Painter::default().paint(&mirror(vec![window(1, whole)]), &layout, &look);
        assert_eq!(pixel(&alone, w.left + 2, w.bottom - 2), fill);
    }

    fn mirror(windows: Vec<Window>) -> Mirror {
        let mut m = Mirror::default();
        let icon = Icon::new(2, 2, [255, 0, 0, 255].repeat(4)).unwrap();
        m.apply(&ToTap::Icon(IconId(1), icon));
        m.apply(&ToTap::Snapshot(State {
            current_desktop: 1,
            desktop_count: 8,
            monitors: vec![Rect::new(0, 0, 1920, 1080), Rect::new(1920, 0, 3840, 1080)],
            windows,
            ..State::default()
        }));
        m
    }

    fn window(id: u64, rect: Rect) -> Window {
        Window {
            id: WindowId(id),
            rect,
            presence: Presence::On(DesktopSet::one(0)),
            minimized: false,
            icon: Some(IconId(1)),
            title: String::new(),
        }
    }

    #[test]
    fn colours_are_where_they_belong() {
        let mut m = mirror(vec![window(1, Rect::new(0, 0, 1920, 1080))]);
        m.apply(&ToTap::Foreground(Some(WindowId(1))));
        let layout = m.layout(48, 1.0, None);
        let p = Painter::default().paint(&m, &layout, &LOOK);
        assert_eq!((p.width, p.height), (layout.width as usize, 48));

        let cell = layout.cells[0].rect;
        let w = layout.cells[0].windows[0].rect;
        assert_eq!(at(&p, 0, 0), DARK.gap.colour);
        assert_eq!(at(&p, w.left, w.top), DARK.foreground_edge.colour);
        let tint = soft(Rgb(255, 0, 0), &DARK);
        assert_eq!(at(&p, w.left + 2, w.top + 2), tint);
        let icon = layout.cells[0].windows[0].icon.unwrap().icon;
        assert_eq!(at(&p, icon.left, icon.top), Rgb(255, 0, 0));
        assert_eq!(at(&p, cell.right - 1, cell.top), DARK.cell.colour);
        assert_eq!(
            at(&p, layout.cells[0].dividers[0].left, cell.top + 3),
            DARK.divider.colour
        );

        let current = layout.cells[1].rect;
        assert_eq!(at(&p, current.left, current.top), LOOK.accent);
        assert_eq!(at(&p, current.right - 1, current.bottom - 1), LOOK.accent);
        assert_eq!(at(&p, current.left + 1, current.top + 1), DARK.cell.colour);

        let extra = layout.extra.unwrap().rect;
        let i = (10 * p.width + extra.left as usize) * 4;
        assert_eq!(p.pixels[i..i + 4], [0; 4], "transparent");
    }

    #[test]
    fn upper_windows_cover_lower_ones() {
        let whole = Rect::new(0, 0, 3840, 1080);
        let mut top = window(1, whole);
        top.icon = None;
        let m = mirror(vec![top, window(2, whole)]);
        let layout = m.layout(48, 1.0, None);
        let p = Painter::default().paint(&m, &layout, &LOOK);
        let below = layout.cells[0].windows[0].icon.unwrap().icon;
        let tint = soft(NO_ICON, &DARK);
        assert_eq!(at(&p, below.left, below.top), tint, "its icon is hidden");
    }

    #[test]
    fn icon_cache_notices_changes() {
        let mut m = mirror(vec![window(1, Rect::new(0, 0, 1920, 1080))]);
        let mut painter = Painter::default();
        let colour = |m: &Mirror, painter: &mut Painter, height| {
            let layout = m.layout(height, 1.0, None);
            let icon = layout.cells[0].windows[0].icon.unwrap().icon;
            at(&painter.paint(m, &layout, &LOOK), icon.left, icon.top)
        };
        assert_eq!(colour(&m, &mut painter, 48), Rgb(255, 0, 0));
        let green = Icon::new(1, 1, vec![0, 255, 0, 255]).unwrap();
        m.apply(&ToTap::Icon(IconId(1), green));
        assert_eq!(colour(&m, &mut painter, 48), Rgb(0, 255, 0));
        assert_eq!(colour(&m, &mut painter, 34), Rgb(0, 255, 0));
        m.apply(&ToTap::IconRemove(IconId(1)));
        painter.paint(&m, &m.layout(48, 1.0, None), &LOOK);
        assert!(painter.icons.is_empty());
    }

    #[test]
    fn scaling() {
        // Opaque white left, transparent black right.
        let icon = Icon::new(2, 1, vec![255, 255, 255, 255, 0, 0, 0, 0]).unwrap();
        let side = scale(&icon, 4);
        assert_eq!(side.len(), 16);
        assert_eq!(scale(&icon, 1)[0][3], 64, "half of half the square");
        for size in [1, 3, 12, 24, 100] {
            let grey = Icon::new(32, 32, [90, 90, 90, 255].repeat(32 * 32)).unwrap();
            for pixel in scale(&grey, size) {
                assert_eq!(pixel, [90, 90, 90, 255], "{size}: weights add up to 1");
            }
        }
    }

    #[test]
    fn odd_input_does_not_panic() {
        let huge = Rect::new(i32::MIN, i32::MIN, i32::MAX, i32::MAX);
        for rect in [huge, Rect::default(), Rect::new(5, 5, -5, -5)] {
            let mut m = mirror(vec![window(1, rect), window(1, huge)]);
            for monitors in [vec![], vec![rect], vec![huge, rect]] {
                m.apply(&ToTap::Monitors(monitors));
                for (height, scale) in [(0, 1.0), (-5, 0.0), (1, 2.0), (34, f32::NAN), (200, 3.0)] {
                    let layout = m.layout(height, scale, None);
                    Painter::default().paint(&m, &layout, &LOOK);
                }
            }
        }
    }
}
