//! Minimap colours. The classic ones are from the mockup in `crates/minimap/examples/common/mockup.html`.

use crate::minimap::Background;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

/// A colour and how much of it covers what's below: 0 not at all, 255 completely.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Paint {
    pub colour: Rgb,
    pub alpha: u8,
}

impl Paint {
    pub const NONE: Self = Self::new(Rgb(0, 0, 0), 0);

    pub const fn new(colour: Rgb, alpha: u8) -> Self {
        Self { colour, alpha }
    }

    pub const fn solid(colour: Rgb) -> Self {
        Self::new(colour, 255)
    }
}

/// What a minimap is painted with, apart from icons and the accent colour. Whatever isn't solid
/// lets the taskbar show through, its acrylic, Mica or transparency included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    /// Behind the cells: the gaps between desktops.
    pub gap: Paint,
    pub cell: Paint,
    /// Between the monitors within a cell. It must not look like a gap, or each monitor reads as a
    /// desktop of its own.
    pub divider: Paint,
    /// Window borders.
    pub edge: Paint,
    /// Border of the foreground window.
    pub foreground_edge: Paint,
    /// Window fill, over the cell, and under the soft tint.
    pub window: Paint,
    /// How much of the icon's colour the soft tint puts over [`Palette::window`].
    pub tint: u8,
    /// Window fill with the neutral tint, normal and foreground.
    pub neutral: Paint,
    pub neutral_foreground: Paint,
    /// Behind an icon, and the thin line around that. Both let what's below show through.
    pub plate: Paint,
    pub plate_edge: Paint,
}

const WHITE: Rgb = Rgb(255, 255, 255);
const BLACK: Rgb = Rgb(0, 0, 0);

/// The look before 0.2, as in the mockup: solid grey on any taskbar.
pub const DARK: Palette = Palette {
    gap: Paint::solid(Rgb(0x11, 0x11, 0x11)),
    cell: Paint::solid(Rgb(0x3a, 0x3a, 0x3a)),
    divider: Paint::solid(Rgb(0x1a, 0x1a, 0x1a)),
    edge: Paint::solid(Rgb(0x1a, 0x1a, 0x1a)),
    foreground_edge: Paint::solid(Rgb(0xdd, 0xdd, 0xdd)),
    window: Paint::solid(Rgb(0x3a, 0x3a, 0x3a)),
    tint: TINT,
    neutral: Paint::solid(Rgb(0xe6, 0xe6, 0xe6)),
    neutral_foreground: Paint::solid(WHITE),
    plate: Paint::new(Rgb(20, 20, 20), 140),
    plate_edge: Paint::new(WHITE, 89),
};

/// [`DARK`] for a light taskbar.
pub const LIGHT: Palette = Palette {
    gap: Paint::solid(Rgb(0xa8, 0xa8, 0xa8)),
    cell: Paint::solid(Rgb(0xdc, 0xdc, 0xdc)),
    divider: Paint::solid(Rgb(0x8c, 0x8c, 0x8c)),
    edge: Paint::solid(Rgb(0x8c, 0x8c, 0x8c)),
    foreground_edge: Paint::solid(Rgb(0x20, 0x20, 0x20)),
    window: Paint::solid(Rgb(0xdc, 0xdc, 0xdc)),
    tint: TINT,
    neutral: Paint::solid(Rgb(0xf6, 0xf6, 0xf6)),
    neutral_foreground: Paint::solid(WHITE),
    plate: Paint::new(WHITE, 150),
    plate_edge: Paint::new(BLACK, 89),
};

/// Made of the taskbar itself, as its own buttons are: the gaps are the taskbar, the cells a
/// slightly lighter shade of it, the monitor dividers lighter still, so that they never look like a
/// gap.
pub const BLEND_DARK: Palette = Palette {
    gap: Paint::NONE,
    cell: Paint::new(WHITE, 26),
    divider: Paint::new(WHITE, 46),
    edge: Paint::new(BLACK, 110),
    foreground_edge: Paint::new(WHITE, 215),
    window: Paint::new(WHITE, 20),
    tint: 140,
    neutral: Paint::new(WHITE, 200),
    neutral_foreground: Paint::new(WHITE, 240),
    plate: Paint::new(Rgb(20, 20, 20), 140),
    plate_edge: Paint::new(WHITE, 89),
};

/// [`BLEND_DARK`] for a light taskbar: the cells a little darker, the dividers darker still.
pub const BLEND_LIGHT: Palette = Palette {
    gap: Paint::NONE,
    cell: Paint::new(BLACK, 20),
    divider: Paint::new(BLACK, 64),
    edge: Paint::new(BLACK, 80),
    foreground_edge: Paint::new(BLACK, 200),
    window: Paint::new(WHITE, 110),
    tint: TINT,
    neutral: Paint::new(WHITE, 210),
    neutral_foreground: Paint::solid(WHITE),
    plate: Paint::new(WHITE, 150),
    plate_edge: Paint::new(BLACK, 89),
};

/// 45%.
const TINT: u8 = 115;

/// On a see-through taskbar the wallpaper is what's behind the minimap, and a faint shade of it
/// can vanish in a busy one. The cells get a frosted backing in the theme's colour instead, which
/// still lets the wallpaper's colours through.
const FROSTED_DARK: Paint = Paint::new(Rgb(0x20, 0x20, 0x20), 150);
const FROSTED_LIGHT: Paint = Paint::new(Rgb(0xf3, 0xf3, 0xf3), 170);

/// The palette for a background setting, on a light or dark taskbar, which may be see-through.
/// `opacity` in percent is for a colour of the user's.
pub fn palette(background: Background, opacity: u8, light: bool, see_through: bool) -> Palette {
    match background {
        Background::Taskbar if see_through && light => Palette {
            cell: FROSTED_LIGHT,
            ..BLEND_LIGHT
        },
        Background::Taskbar if see_through => Palette {
            cell: FROSTED_DARK,
            ..BLEND_DARK
        },
        Background::Taskbar if light => BLEND_LIGHT,
        Background::Taskbar => BLEND_DARK,
        Background::Classic if light => LIGHT,
        Background::Classic => DARK,
        Background::Colour(colour) => {
            // What's drawn on it has to stand out from the colour, whatever the taskbar's.
            let base = if is_light(colour) {
                BLEND_LIGHT
            } else {
                BLEND_DARK
            };
            let alpha = (u32::from(opacity.min(100)) * 255 / 100) as u8;
            Palette {
                cell: Paint::new(colour, alpha),
                ..base
            }
        }
    }
}

/// Perceived brightness, roughly as Windows decides between light and dark text.
pub fn is_light(Rgb(r, g, b): Rgb) -> bool {
    u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114 > 128 * 1000
}

/// `#rrggbb`.
pub fn parse_hex(text: &str) -> Option<Rgb> {
    let hex = text.trim().strip_prefix('#')?;
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some(Rgb(byte(0)?, byte(2)?, byte(4)?))
}

pub fn hex(Rgb(r, g, b): Rgb) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// The main colour of an icon: an average that favours saturated pixels, so a small coloured logo
/// isn't drowned by grey. Takes RGBA bytes with straight (not premultiplied) alpha. `None` if the
/// icon is fully transparent.
pub fn main_colour(rgba: &[u8]) -> Option<Rgb> {
    // Mostly transparent pixels are antialiasing and shadow. Use them only if there's nothing else.
    average(rgba, 200).or_else(|| average(rgba, 1))
}

fn average(rgba: &[u8], min_alpha: u8) -> Option<Rgb> {
    let mut sum = [0u64; 3];
    let mut total = 0u64;
    for px in rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[3] >= min_alpha)
    {
        let rgb = [px[0], px[1], px[2]];
        let saturation = rgb.iter().max().unwrap() - rgb.iter().min().unwrap();
        let weight = 16 + u64::from(saturation);
        for (s, c) in sum.iter_mut().zip(rgb) {
            *s += u64::from(c) * weight;
        }
        total += weight;
    }
    let mean = |s: u64| s.checked_div(total).map(|v| v as u8);
    Some(Rgb(mean(sum[0])?, mean(sum[1])?, mean(sum[2])?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saturated_pixels_dominate() {
        let mut icon = [128, 128, 128, 255].repeat(30);
        icon.extend([255, 0, 0, 255].repeat(10));
        let Rgb(r, g, _) = main_colour(&icon).unwrap();
        assert!(r > 200 && g < 60, "{r} {g}");
    }

    #[test]
    fn transparency() {
        assert_eq!(
            main_colour(&[10, 20, 30, 255, 250, 250, 250, 60]),
            Some(Rgb(10, 20, 30))
        );
        assert_eq!(main_colour(&[10, 20, 30, 90]), Some(Rgb(10, 20, 30)));
        assert_eq!(main_colour(&[255, 255, 255, 0]), None);
        assert_eq!(main_colour(&[]), None);
    }

    #[test]
    fn hex_colours() {
        assert_eq!(parse_hex("#1e2A3f"), Some(Rgb(0x1e, 0x2a, 0x3f)));
        assert_eq!(parse_hex(" #ffffff "), Some(Rgb(255, 255, 255)));
        for bad in ["", "#", "1e2a3f", "#1e2a3", "#1e2a3f0", "#gg0000", "#ééé"] {
            assert_eq!(parse_hex(bad), None, "{bad}");
        }
        assert_eq!(hex(Rgb(0x1e, 0x2a, 0x3f)), "#1e2a3f");
    }

    #[test]
    fn palettes() {
        assert_eq!(palette(Background::Classic, 50, false, true), DARK);
        assert_eq!(palette(Background::Taskbar, 50, true, false), BLEND_LIGHT);
        let frosted = palette(Background::Taskbar, 50, false, true);
        assert!(
            frosted.cell.alpha > 127 && frosted.gap.alpha == 0,
            "{frosted:?}"
        );
        let navy = palette(Background::Colour(Rgb(0x10, 0x20, 0x40)), 50, true, true);
        assert_eq!(navy.cell, Paint::new(Rgb(0x10, 0x20, 0x40), 127));
        assert_eq!(
            navy.edge, BLEND_DARK.edge,
            "goes by the colour, not the taskbar"
        );
        assert_eq!(
            palette(Background::Colour(WHITE), 250, false, false)
                .cell
                .alpha,
            255
        );
        assert!(is_light(Rgb(0xee, 0xee, 0xee)) && !is_light(Rgb(0x18, 0x27, 0x3b)));
    }

    #[test]
    fn dividers_are_not_gaps() {
        for p in [BLEND_DARK, BLEND_LIGHT] {
            assert_eq!(p.gap.alpha, 0, "the taskbar's own colour");
            assert!(p.divider.alpha > p.cell.alpha);
            assert_eq!(p.divider.colour, p.cell.colour, "away from the gap");
        }
    }
}
