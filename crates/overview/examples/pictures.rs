//! Draws the overview of made-up desktops as PNG files: `just overview-pictures [FOLDER]`. Each
//! picture is the whole virtual screen at half size. Wallpapers are plain colours, thumbnails are
//! coloured boxes, and captions an icon and a grey bar for the title.

use std::{fs, path::Path};

use deskgrid_core::{DesktopSet, Grid, Point, Presence, Rect, WindowId};
use deskgrid_overview::{Input, Key, Layout, Mode, Monitor, Overview, Window};

const ZOOM: i32 = 2;

fn main() {
    let folder = std::env::args()
        .nth(1)
        .unwrap_or("target/overview-pictures".into());
    fs::create_dir_all(&folder).unwrap();
    let landscape = [monitor(Rect::new(0, 0, 1920, 1080), 1.0)];
    let two = [
        monitor(Rect::new(0, 0, 2560, 1440), 1.0),
        monitor(Rect::new(2560, -240, 3640, 1680), 1.5),
    ];
    let pictures: Vec<(&str, Input)> = vec![
        (
            "landscape",
            input(&landscape, Grid::default(), [1, 3, 8, 15, 0, 0]),
        ),
        ("maximized", maximized(&landscape)),
        (
            "two-monitors",
            input(&two, Grid::default(), [1, 3, 8, 15, 5, 2]),
        ),
        (
            "3x3",
            input(&landscape, Grid::new(3, 3).unwrap(), [2, 4, 6, 8, 10, 12]),
        ),
    ];
    for (name, input) in pictures {
        for mode in [Mode::Spread, Mode::Real] {
            let mut overview = Overview::new(input.clone());
            if mode == Mode::Real {
                overview.right_click();
            }
            overview.key(Key::Arrow(deskgrid_core::Direction::Right));
            let suffix = if mode == Mode::Real { "real" } else { "spread" };
            let path = Path::new(&folder).join(format!("{name}-{suffix}.png"));
            write(&path, &draw(&input, overview.layout()));
            println!("{}", path.canonicalize().unwrap().display());
        }
    }
    // While dragging a window to another desktop.
    let input = input(&two, Grid::default(), [1, 3, 8, 15, 5, 2]);
    let mut overview = Overview::new(input.clone());
    let cell = overview.layout().cell(0, 1).unwrap();
    let tile = cell.tiles.last().unwrap().thumbnail;
    overview.press(middle(&tile));
    let to = middle(&overview.layout().cell(1, 4).unwrap().rect);
    overview.moved(to, false);
    let mut image = draw(&input, overview.layout());
    if let Some(drag) = overview.drag() {
        let window = input.window(drag.window).unwrap();
        image.tile(
            &drag.caption,
            &drag.thumbnail,
            colour(window.id),
            true,
            None,
        );
    }
    let path = Path::new(&folder).join("dragging.png");
    write(&path, &image);
    println!("{}", path.canonicalize().unwrap().display());
}

fn monitor(bounds: Rect, scale: f32) -> Monitor {
    Monitor {
        bounds,
        work: Rect {
            bottom: bounds.bottom - (48.0 * scale) as i32,
            ..bounds
        },
        scale,
    }
}

fn middle(r: &Rect) -> Point {
    Point {
        x: (r.left + r.right) / 2,
        y: (r.top + r.bottom) / 2,
    }
}

/// The same made-up numbers every time.
struct Dice(u64);

impl Dice {
    fn below(&mut self, n: i32) -> i32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 33) % n.max(1) as u64) as i32
    }
}

/// `counts[d]` windows on desktop d, spread over the monitors; one in five is maximized. One
/// window is pinned and one is on two desktops.
fn input(monitors: &[Monitor], grid: Grid, counts: [usize; 6]) -> Input {
    let mut dice = Dice(7);
    let mut windows = Vec::new();
    for (desktop, count) in counts.into_iter().enumerate() {
        for _ in 0..count {
            let m = &monitors[dice.below(monitors.len() as i32) as usize];
            let id = WindowId(windows.len() as u64 + 1);
            let maximized = dice.below(5) == 0;
            let rect = if maximized {
                m.work
            } else {
                let (mw, mh) = (m.work.width() as i32, m.work.height() as i32);
                let (w, h) = (mw / 4 + dice.below(mw / 2), mh / 3 + dice.below(mh / 2));
                let x = m.work.left + dice.below(mw - w);
                let y = m.work.top + dice.below(mh - h);
                Rect::new(x, y, x + w, y + h)
            };
            windows.push(Window {
                id,
                rect,
                presence: Presence::On(DesktopSet::one(desktop as u32)),
                maximized,
                minimized: false,
            });
        }
    }
    let m = &monitors[0].work;
    windows.push(Window {
        id: WindowId(100),
        rect: Rect::new(m.right - 420, m.bottom - 300, m.right - 20, m.bottom - 20),
        presence: Presence::Pinned,
        maximized: false,
        minimized: false,
    });
    if let Some(w) = windows.get_mut(1) {
        w.presence = Presence::On([0, 1, 5].into_iter().collect());
    }
    windows.reverse();
    Input {
        monitors: monitors.to_vec(),
        grid,
        current_desktop: 1,
        focused: windows.get(3).map(|w| w.id),
        windows,
    }
}

/// Desktop d has d + 1 maximized windows, and a dialog on top of them on desktop 5.
fn maximized(monitors: &[Monitor]) -> Input {
    let work = monitors[0].work;
    let mut windows: Vec<Window> = (0..6u32)
        .flat_map(|d| (0..=d).map(move |i| (d, i)))
        .enumerate()
        .map(|(n, (d, _))| Window {
            id: WindowId(n as u64 + 1),
            rect: work,
            presence: Presence::On(DesktopSet::one(d)),
            maximized: true,
            minimized: false,
        })
        .collect();
    windows.push(Window {
        id: WindowId(99),
        rect: Rect::new(760, 340, 1160, 640),
        presence: Presence::On(DesktopSet::one(5)),
        maximized: false,
        minimized: false,
    });
    windows.reverse();
    Input {
        monitors: monitors.to_vec(),
        grid: Grid::default(),
        current_desktop: 0,
        focused: Some(WindowId(1)),
        windows,
    }
}

fn colour(id: WindowId) -> [u8; 3] {
    let h = id.0.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 40;
    let c = |shift: u64| 90 + ((h >> shift) & 0x7f) as u8;
    [c(0), c(8), c(16)]
}

struct Image {
    origin: Point,
    width: i32,
    height: i32,
    pixels: Vec<[u8; 3]>,
}

impl Image {
    fn new(screen: &Rect) -> Self {
        let (width, height) = (screen.width() as i32 / ZOOM, screen.height() as i32 / ZOOM);
        Self {
            origin: Point {
                x: screen.left,
                y: screen.top,
            },
            width,
            height,
            pixels: vec![[16, 16, 16]; (width * height) as usize],
        }
    }

    /// `r` in screen pixels, clipped to `clip`.
    fn fill(&mut self, r: &Rect, clip: Option<&Rect>, colour: [u8; 3], alpha: u8) {
        let Some(r) = clip.map_or(Some(*r), |c| r.intersect(c)) else {
            return;
        };
        let x = |v: i32| ((v - self.origin.x) / ZOOM).clamp(0, self.width);
        let y = |v: i32| ((v - self.origin.y) / ZOOM).clamp(0, self.height);
        for py in y(r.top)..y(r.bottom) {
            for px in x(r.left)..x(r.right) {
                let p = &mut self.pixels[(py * self.width + px) as usize];
                for c in 0..3 {
                    let (a, b) = (u32::from(p[c]), u32::from(colour[c]));
                    p[c] = ((a * (255 - u32::from(alpha)) + b * u32::from(alpha)) / 255) as u8;
                }
            }
        }
    }

    fn outline(&mut self, r: &Rect, width: i32, colour: [u8; 3]) {
        let Rect {
            left,
            top,
            right,
            bottom,
        } = *r;
        for edge in [
            Rect::new(left - width, top - width, right + width, top),
            Rect::new(left - width, bottom, right + width, bottom + width),
            Rect::new(left - width, top, left, bottom),
            Rect::new(right, top, right + width, bottom),
        ] {
            self.fill(&edge, None, colour, 255);
        }
    }

    fn tile(
        &mut self,
        caption: &Rect,
        thumbnail: &Rect,
        c: [u8; 3],
        dim: bool,
        clip: Option<&Rect>,
    ) {
        let alpha = if dim { 150 } else { 255 };
        self.fill(thumbnail, clip, c, alpha);
        let bar = Rect {
            bottom: thumbnail.top + (thumbnail.height() as i32 / 12).max(2),
            ..*thumbnail
        };
        self.fill(&bar, clip, c.map(|v| v / 2), alpha);
        // Over the thumbnail, which it may cover.
        self.fill(caption, clip, [40, 40, 44], 230);
        let h = caption.height() as i32;
        let icon = Rect::new(
            caption.left + 4,
            caption.top + 4,
            caption.left + h - 4,
            caption.bottom - 4,
        );
        self.fill(&icon, clip.or(Some(caption)), c, 255);
        let title = Rect::new(
            icon.right + 6,
            caption.top + h / 3,
            caption.right - 8,
            caption.bottom - h / 3,
        );
        let title = Rect {
            right: title.right.min(title.left + 160),
            ..title
        };
        self.fill(&title, clip.or(Some(caption)), [170, 170, 170], 255);
    }

    /// A digit in a 3x5 font, `size` screen pixels per dot.
    fn digits(&mut self, n: u32, at: Point, size: i32) {
        const FONT: [u16; 10] = [
            0o75557, 0o22222, 0o71747, 0o71717, 0o55711, 0o74717, 0o74757, 0o71111, 0o75757,
            0o75717,
        ];
        for (i, ch) in n.to_string().chars().enumerate() {
            let bits = FONT[ch.to_digit(10).unwrap() as usize];
            for row in 0..5 {
                for col in 0..3 {
                    if bits >> ((4 - row) * 3 + (2 - col)) & 1 == 1 {
                        let x = at.x + (i as i32 * 4 + col) * size;
                        let y = at.y + row * size;
                        self.fill(&Rect::new(x, y, x + size, y + size), None, [255; 3], 255);
                    }
                }
            }
        }
    }
}

fn draw(input: &Input, layout: &Layout) -> Image {
    let screen = input
        .monitors
        .iter()
        .map(|m| m.bounds)
        .reduce(|a, b| a.union(&b))
        .unwrap();
    let mut image = Image::new(&screen);
    let accent = [0x4c, 0xc2, 0xff];
    for m in &layout.monitors {
        image.fill(&m.bounds, None, [32, 32, 36], 255);
        for cell in &m.cells {
            let d = cell.desktop;
            let wallpaper = [
                40 + (d * 37 % 60) as u8,
                50 + (d * 23 % 50) as u8,
                70 + (d * 53 % 60) as u8,
            ];
            image.fill(&cell.rect, None, wallpaper, 255);
            if cell.current {
                image.outline(&cell.rect, 4, accent);
            }
            if cell.selected {
                image.outline(&cell.rect, 4, [255, 200, 0]);
            }
            for tile in &cell.tiles {
                let clip = Some(&cell.rect);
                image.tile(
                    &tile.caption,
                    &tile.thumbnail,
                    colour(tile.window),
                    tile.minimized,
                    clip,
                );
                let whole = tile.caption.union(&tile.thumbnail);
                if tile.focused {
                    image.outline(&whole, 4, accent);
                }
                if tile.selected {
                    image.outline(&whole, 4, [255, 200, 0]);
                }
            }
            image.fill(&cell.label, None, [0, 0, 0], 160);
            let size = (cell.label.height() as i32 / 8).max(2);
            let at = Point {
                x: cell.label.left + size * 2,
                y: cell.label.top + (cell.label.height() as i32 - 5 * size) / 2,
            };
            image.digits(d + 1, at, size);
        }
    }
    image
}

fn write(path: &Path, image: &Image) {
    let file = fs::File::create(path).unwrap();
    let mut encoder = png::Encoder::new(file, image.width as u32, image.height as u32);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_image_data(image.pixels.as_flattened())
        .unwrap();
}
