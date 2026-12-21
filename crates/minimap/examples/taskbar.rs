//! Paints the minimap onto a piece of taskbar, its top border included, as PNG files, one folder
//! for each background setting: `cargo run -p deskgrid-minimap --example taskbar -- FOLDER`. The
//! dark taskbar is the user's, sampled from their screenshot: transparent, so that their wallpaper's
//! navy shows through. Each picture is at its real size, and enlarged six times below.

#[path = "common/sample.rs"]
mod sample;

use std::{fs, path::Path};

use deskgrid_core::{
    Grid, Rect,
    colour::{Rgb, palette},
    minimap::{Background, Opacity},
};
use deskgrid_ipc::{Mirror, ToTap};
use deskgrid_minimap::paint::{Look, Painter, Picture};

const ZOOM: usize = 6;

#[derive(Clone, Copy)]
struct Taskbar {
    name: &'static str,
    light: bool,
    /// Left to right: the user's wallpaper shows through, so the colour varies a little.
    fill: [Rgb; 2],
    border: Rgb,
}

const USER_DARK: Taskbar = Taskbar {
    name: "user-dark",
    light: false,
    fill: [Rgb(0x18, 0x27, 0x3b), Rgb(0x18, 0x26, 0x43)],
    border: Rgb(0x3d, 0x46, 0x52),
};

const LIGHT_BAR: Taskbar = Taskbar {
    name: "light",
    light: true,
    fill: [Rgb(0xee, 0xee, 0xee); 2],
    border: Rgb(0xbe, 0xbe, 0xbe),
};

fn main() {
    let folder = std::env::args()
        .nth(1)
        .unwrap_or("target/pictures/taskbar".into());
    let backgrounds = [
        ("taskbar", Background::Taskbar, 100),
        ("classic", Background::Classic, 100),
        (
            "colour-202020-80",
            Background::Colour(Rgb(0x20, 0x20, 0x20)),
            80,
        ),
    ];
    for (setting, background, opacity) in backgrounds {
        let folder = Path::new(&folder).join(setting);
        fs::create_dir_all(&folder).unwrap();
        for taskbar in [USER_DARK, LIGHT_BAR] {
            for height in [34, 48] {
                for (percent, monitors) in [(100, 2), (100, 1), (125, 2), (150, 2), (200, 2)] {
                    let scale = percent as f32 / 100.0;
                    let at = match percent {
                        100 => String::new(),
                        p => format!("-at-{p}"),
                    };
                    let name = format!("{}-{height}px-{monitors}mon{at}.png", taskbar.name);
                    let path = folder.join(name);
                    let o = Opacity::new(opacity).unwrap();
                    let image = on_taskbar(&taskbar, height, scale, monitors, (background, o));
                    write(&path, &image);
                    println!("{}", path.canonicalize().unwrap().display());
                }
            }
        }
    }
}

fn mirror(monitors: usize, (background, opacity): (Background, Opacity)) -> Mirror {
    let screens = [Rect::new(0, 0, 1920, 1080), Rect::new(1920, 0, 3840, 1080)];
    let mut state = sample::state(&screens[..monitors]);
    state.settings.grid = Grid::new(2, 3).unwrap();
    state.settings.minimap.background = background;
    state.settings.minimap.opacity = opacity;
    let mut mirror = Mirror::default();
    for icon in sample::icons() {
        mirror.apply(&icon);
    }
    mirror.apply(&ToTap::Snapshot(state));
    mirror
}

/// The top rows of the taskbar the minimap leaves alone, in device pixels: what the DLL measures
/// for a border of one XAML pixel.
fn inset(scale: f32) -> i32 {
    scale.ceil() as i32
}

fn paint(taskbar: &Taskbar, mirror: &Mirror, height: i32, scale: f32) -> Picture {
    let layout = mirror.layout(height - inset(scale), scale, None);
    let look = Look {
        palette: {
            let s = &mirror.state().settings.minimap;
            palette(s.background, s.opacity.percent(), taskbar.light, false)
        },
        accent: if taskbar.light {
            Rgb(0x00, 0x5f, 0xb8)
        } else {
            Rgb(0x4c, 0xc2, 0xff)
        },
        dragged: None,
    };
    Painter::default().paint(mirror, &layout, &look)
}

/// RGB with its width.
type Image = (usize, Vec<[u8; 3]>);

fn on_taskbar(
    taskbar: &Taskbar,
    height: i32,
    scale: f32,
    monitors: usize,
    background: (Background, Opacity),
) -> Image {
    let device = (height as f32 * scale).round() as i32;
    let picture = paint(taskbar, &mirror(monitors, background), device, scale);
    // The border as Windows draws it: one XAML pixel, blended where it ends inside a device pixel.
    let border = scale;
    let around = 12;
    let width = picture.width + 2 * around;
    let top = inset(scale) as usize;
    let background = |x: usize, y: usize| {
        let [a, b] = taskbar.fill;
        let t = x as f32 / width as f32;
        let mix = |a: u8, b: u8| (f32::from(a) * (1.0 - t) + f32::from(b) * t).round() as u8;
        let fill = Rgb(mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2));
        let covered = (border - y as f32).clamp(0.0, 1.0);
        let over =
            |f: u8, b: u8| (f32::from(f) * (1.0 - covered) + f32::from(b) * covered).round() as u8;
        let c = Rgb(
            over(fill.0, taskbar.border.0),
            over(fill.1, taskbar.border.1),
            over(fill.2, taskbar.border.2),
        );
        [c.0, c.1, c.2]
    };
    let mut base = Vec::new();
    for y in 0..device as usize {
        for x in 0..width {
            let under = background(x, y);
            let p = x
                .checked_sub(around)
                .filter(|x| *x < picture.width)
                .and_then(|x| Some((x, y.checked_sub(top)?)))
                .filter(|(_, y)| *y < picture.height);
            base.push(p.map_or(under, |(x, y)| {
                let at = (y * picture.width + x) * 4;
                let p = &picture.pixels[at..at + 4];
                [2, 1, 0].map(|c| {
                    let u = [under[2], under[1], under[0]][c];
                    p[c] + (u32::from(u) * (255 - u32::from(p[3])) / 255) as u8
                })
            }));
        }
    }
    // Real size, a gap, then enlarged.
    let rows = device as usize;
    let mut out = Vec::new();
    let big = width * ZOOM;
    for y in 0..rows {
        let mut row: Vec<[u8; 3]> = base[y * width..(y + 1) * width].to_vec();
        row.resize(big, [0x50; 3]);
        out.extend(row);
    }
    out.extend(vec![[0x50; 3]; big * 8]);
    for y in 0..rows * ZOOM {
        for x in 0..big {
            out.push(base[(y / ZOOM) * width + x / ZOOM]);
        }
    }
    (big, out)
}

fn write(path: &Path, (width, pixels): &Image) {
    let file = fs::File::create(path).unwrap();
    let mut encoder = png::Encoder::new(file, *width as u32, (pixels.len() / width) as u32);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(pixels.as_flattened()).unwrap();
}
