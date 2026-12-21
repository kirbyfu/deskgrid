//! Paints the sample state as PNG files: `just pictures [FOLDER]`. Each shows a piece of taskbar at
//! its real size, and enlarged four times below.

#[path = "common/sample.rs"]
mod sample;

use std::{fs, path::Path};

use deskgrid_core::{
    Grid, Point, Rect,
    colour::{DARK, LIGHT, Rgb},
    minimap::{Layout, Size, Tint},
};
use deskgrid_ipc::{Mirror, ToTap};
use deskgrid_minimap::{
    paint::{Look, Painter, Picture},
    pointer::Pointer,
};

const ZOOM: usize = 4;

struct Options {
    height: i32,
    scale: f32,
    monitors: usize,
    light: bool,
    neutral: bool,
    grid: (u32, u32),
    size: u16,
    desktops: u32,
    /// From the middle of one cell to that of another, plus some pixels.
    drag: Option<(usize, usize, i32)>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            height: 48,
            scale: 1.0,
            monitors: 2,
            light: false,
            neutral: false,
            grid: (2, 3),
            size: 100,
            desktops: 6,
            drag: None,
        }
    }
}

fn main() {
    let folder = std::env::args().nth(1).unwrap_or("target/pictures".into());
    fs::create_dir_all(&folder).unwrap();
    let default = Options::default;
    let mut all: Vec<(String, Options)> = Vec::new();
    for height in [34, 48] {
        for monitors in [1, 2] {
            let (dark, light) = (
                Options {
                    height,
                    monitors,
                    ..default()
                },
                Options {
                    height,
                    monitors,
                    light: true,
                    ..default()
                },
            );
            all.push((format!("{height}px-{monitors}mon-dark"), dark));
            all.push((format!("{height}px-{monitors}mon-light"), light));
        }
        for percent in [125, 150, 200] {
            let scale = percent as f32 / 100.0;
            let options = Options {
                height: (height as f32 * scale).round() as i32,
                scale,
                ..default()
            };
            all.push((format!("{height}px-at-{percent}"), options));
        }
        all.extend([
            (
                format!("{height}px-neutral"),
                Options {
                    height,
                    neutral: true,
                    ..default()
                },
            ),
            (
                format!("{height}px-extra"),
                Options {
                    height,
                    desktops: 8,
                    ..default()
                },
            ),
            (
                format!("{height}px-wide"),
                Options {
                    height,
                    size: 150,
                    monitors: 1,
                    ..default()
                },
            ),
            (
                format!("{height}px-drag-to-3"),
                Options {
                    height,
                    drag: Some((1, 2, 4)),
                    ..default()
                },
            ),
            (
                format!("{height}px-drag-within"),
                Options {
                    height,
                    drag: Some((2, 2, 24)),
                    ..default()
                },
            ),
            (
                format!("{height}px-3x3"),
                Options {
                    height,
                    grid: (3, 3),
                    ..default()
                },
            ),
            (
                format!("{height}px-1x4"),
                Options {
                    height,
                    grid: (1, 4),
                    ..default()
                },
            ),
        ]);
    }
    for (name, options) in all {
        let path = Path::new(&folder).join(format!("{name}.png"));
        write(&path, &on_taskbar(&paint(&options), &options));
        println!("{}", path.canonicalize().unwrap().display());
    }
}

fn paint(o: &Options) -> Picture {
    let monitors = [Rect::new(0, 0, 1920, 1080), Rect::new(1920, 0, 3840, 1080)];
    let mut state = sample::state(&monitors[..o.monitors]);
    state.settings.grid = Grid::new(o.grid.0, o.grid.1).unwrap();
    state.settings.minimap.size = Size::new(o.size).unwrap();
    if o.neutral {
        state.settings.minimap.tint = Tint::Neutral;
    }
    state.desktop_count = o.desktops;
    let mut mirror = Mirror::default();
    for icon in sample::icons() {
        mirror.apply(&icon);
    }
    mirror.apply(&ToTap::Snapshot(state));

    let mut layout = mirror.layout(o.height, o.scale, None);
    let mut dragged = None;
    if let Some((from, to, by)) = o.drag {
        let mut pointer = Pointer::default();
        pointer.press(&layout, middle(&layout, from, 0));
        pointer.moved(&mirror, &layout, middle(&layout, to, by), o.scale);
        let moved = pointer
            .preview()
            .expect("a window in the middle of the cell");
        layout = mirror.layout(o.height, o.scale, Some(&moved));
        dragged = Some(moved.window);
    }
    let look = if o.light {
        Look {
            palette: LIGHT,
            accent: Rgb(0, 0x5f, 0xb8),
            dragged,
        }
    } else {
        Look {
            palette: DARK,
            accent: Rgb(0x4c, 0xc2, 0xff),
            dragged,
        }
    };
    Painter::default().paint(&mirror, &layout, &look)
}

/// A quarter in from the left, where the sample has its windows.
fn middle(layout: &Layout, cell: usize, by: i32) -> Point {
    let r = layout.cells[cell].rect;
    Point {
        x: r.left + (r.right - r.left) / 4 + by,
        y: (r.top + r.bottom) / 2,
    }
}

/// RGB with its width.
type Image = (usize, Vec<[u8; 3]>);

fn on_taskbar(picture: &Picture, o: &Options) -> Image {
    let background: [u8; 3] = if o.light { [0xee; 3] } else { [32; 3] };
    let around = 8;
    let width = (picture.width + 2 * around) * ZOOM;
    let mut out = Vec::new();
    for zoom in [1, ZOOM] {
        for y in 0..picture.height * zoom {
            for x in 0..width {
                let pixel = (x / zoom)
                    .checked_sub(around)
                    .filter(|x| *x < picture.width);
                out.push(pixel.map_or(background, |x| {
                    let at = (y / zoom * picture.width + x) * 4;
                    let p = &picture.pixels[at..at + 4];
                    [2, 1, 0].map(|c| {
                        p[c] + (u32::from(background[c]) * (255 - u32::from(p[3])) / 255) as u8
                    })
                }));
            }
        }
        out.extend(vec![[0x50; 3]; width * 8]);
    }
    (width, out)
}

fn write(path: &Path, (width, pixels): &Image) {
    let file = fs::File::create(path).unwrap();
    let mut encoder = png::Encoder::new(file, *width as u32, (pixels.len() / width) as u32);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(pixels.as_flattened()).unwrap();
}
