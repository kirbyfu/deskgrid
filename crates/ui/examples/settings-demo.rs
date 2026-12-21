//! The settings window without the app. Prints what it would tell the app.
//!
//! `settings-demo [config.toml]` opens it. `settings-demo --stay` opens it for two seconds and then
//! keeps running with the window hidden, to see what that costs. `settings-demo --png <folder>` draws every page into
//! PNG files instead, without opening anything.

use std::{
    cell::Cell,
    path::Path,
    rc::Rc,
    time::{Duration, Instant},
};

use deskgrid_core::{
    Grid, Rect,
    config::Config,
    hotkey::Slot,
    minimap::Taskbars,
    wallpaper::{Fit, Monitor, Picture as Wallpaper, Spot},
};
use deskgrid_ui::{
    Event, Settings, Status,
    generated::{Hotkeys, Palette, WallpaperPage},
};
use slint::{
    ComponentHandle, LogicalPosition, PhysicalSize,
    language::ColorScheme,
    platform::{
        Platform, PlatformError, PointerEventButton, WindowAdapter, WindowEvent,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    },
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match &args[..] {
        [flag, folder] if flag == "--png" => draw(Path::new(folder)),
        [flag] if flag == "--stay" => stay(),
        [] => open(Config::default()),
        [file] => open(Config::from_toml(&std::fs::read_to_string(file)?)?),
        _ => Err("usage: settings-demo [config.toml] | --stay | --png <folder>".into()),
    }
}

fn minimap_off() -> Status {
    Status {
        id: "minimap-off",
        text: "The minimap is switched off because it crashed several times.".into(),
        action: Some("Turn back on".into()),
    }
}

fn open(config: Config) -> Result<(), Box<dyn std::error::Error>> {
    deskgrid_ui::init()?;
    let settings = Settings::new(&config, |event| match event {
        Event::Config(config) => println!("config:\n{}", config.to_toml()),
        event => println!("{event:?}"),
    })?;
    settings.set_status(&[minimap_off()]);
    settings.set_monitors(monitors());
    settings.show();
    // Unlike the app, end when the window is closed.
    slint::run_event_loop()?;
    Ok(())
}

fn stay() -> Result<(), Box<dyn std::error::Error>> {
    let start = Instant::now();
    deskgrid_ui::init()?;
    let settings = Rc::new(Settings::new(&Config::default(), |_| {})?);
    println!("created after {:?}", start.elapsed());
    for (at, open) in [(1, true), (3, false)] {
        let settings = settings.clone();
        slint::Timer::single_shot(Duration::from_secs(at), move || {
            let start = Instant::now();
            if open {
                settings.show();
            } else {
                settings.hide();
            }
            println!("open: {open}, took {:?}", start.elapsed());
        });
    }
    deskgrid_ui::run()?;
    Ok(())
}

/// Windows that only exist in memory.
struct Offscreen {
    window: Rc<MinimalSoftwareWindow>,
    time: Rc<Cell<Duration>>,
}

impl Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.window.clone())
    }

    fn duration_since_start(&self) -> Duration {
        self.time.get()
    }
}

/// A picture: file name, page, window height, how far to scroll down, and what to do before.
type Picture = (&'static str, i32, f32, f32, fn(&Settings));

const PICTURES: &[Picture] = &[
    ("grid", 0, 640., 0., |_| {}),
    ("grid-4x8", 0, 640., 0., |s| {
        let mut config = Config::default();
        config.grid.size = Grid::new(4, 8).unwrap();
        config.grid.wrap = false;
        s.set_config(&config);
    }),
    ("hotkeys", 1, 640., 0., |_| {}),
    ("hotkeys-all", 1, 2400., 0., |s| {
        let mut config = Config::default();
        for (slot, keys) in [
            (Slot::SendTo(2), "Ctrl+Alt+2"),
            (Slot::SendTo(4), ""),
            (Slot::Pin, "Win+Shift+PageDown"),
        ] {
            config.hotkeys.set(slot, keys.parse().ok());
        }
        s.set_config(&config);
    }),
    ("hotkeys-recording", 1, 640., 300., |s| {
        s.window().global::<Hotkeys>().invoke_record(2, 1);
        s.key_event(0xa2, true);
        s.key_event(0xa4, true);
    }),
    ("hotkeys-rejected", 1, 640., 300., |s| {
        s.window().global::<Hotkeys>().invoke_record(2, 1);
        s.key_event(0x41, true);
    }),
    ("minimap", 2, 640., 0., |s| {
        let mut config = Config::default();
        config.minimap.taskbars = Taskbars::All;
        s.set_config(&config);
    }),
    ("minimap-list", 2, 640., 0., |s| click(s, 700., 100.)),
    ("wallpapers", 3, 900., 0., |s| wallpapers(s, true)),
    ("wallpapers-empty", 3, 640., 0., |s| {
        s.set_monitors(monitors());
    }),
    ("wallpapers-loading", 3, 640., 0., |s| wallpapers(s, false)),
    ("general", 4, 640., 0., |s| s.set_status(&[minimap_off()])),
    ("small", 4, 400., 0., |s| s.set_status(&[minimap_off()])),
];

fn monitors() -> Vec<Monitor> {
    let monitor = |id: &str, name: &str, rect| Monitor {
        id: id.into(),
        name: name.into(),
        rect,
    };
    vec![
        monitor("a", "DELL U2720Q", Rect::new(0, 0, 2560, 1440)),
        monitor("b", "LG 24MK600", Rect::new(2560, 300, 4480, 1380)),
    ]
}

/// A made-up picture: a sky over hills, in these colours.
fn landscape(width: u32, height: u32, sky: [u8; 3], land: [u8; 3]) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let (fx, fy) = (x as f32 / width as f32, y as f32 / height as f32);
            let hill = 0.6 + 0.12 * (fx * 7.0).sin() + 0.05 * (fx * 17.0).cos();
            let [r, g, b] = if fy > hill {
                land.map(|c| (c as f32 * (1.2 - fy * 0.5)) as u8)
            } else {
                sky.map(|c| (c as f32 * (0.6 + fy * 0.6)).min(255.0) as u8)
            };
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    rgba
}

/// Some pictures; with `thumbnails` false, they haven't been decoded yet.
fn wallpapers(settings: &Settings, thumbnails: bool) {
    let mut config = Config::default();
    let w = &mut config.wallpaper;
    w.enabled = true;
    let picture = |path: &str, fit| {
        Some(Wallpaper {
            path: path.into(),
            fit,
        })
    };
    w.set(
        Spot::new(None, Some("b")),
        picture(r"C:\Pictures\Forest.jpg", Fit::Fill),
    );
    w.set(
        Spot::new(Some(0), Some("a")),
        picture(r"C:\Pictures\Lake.jpg", Fit::Fill),
    );
    w.set(
        Spot::new(Some(1), None),
        picture(r"C:\Pictures\Dunes.jpg", Fit::Span),
    );
    w.set(
        Spot::new(Some(3), Some("a")),
        picture(r"C:\Pictures\Tower.jpg", Fit::Fit),
    );
    w.set(
        Spot::new(Some(4), Some("a")),
        picture(r"D:\Photos\Night sky.png", Fit::Fill),
    );
    settings.set_config(&config);
    settings.set_monitors(monitors());
    if thumbnails {
        for (path, (width, height), sky, land) in [
            (
                r"C:\Pictures\Forest.jpg",
                (256, 160),
                [90, 150, 210],
                [40, 110, 50],
            ),
            (
                r"C:\Pictures\Lake.jpg",
                (256, 144),
                [120, 170, 230],
                [30, 70, 140],
            ),
            (
                r"C:\Pictures\Dunes.jpg",
                (256, 100),
                [240, 190, 120],
                [200, 120, 50],
            ),
            (
                r"C:\Pictures\Tower.jpg",
                (107, 160),
                [160, 140, 200],
                [70, 60, 90],
            ),
        ] {
            let rgba = landscape(width, height, sky, land);
            settings.set_thumbnail(path, width, height, &rgba, (width * 15, height * 15));
        }
    }
    settings
        .window()
        .global::<WallpaperPage>()
        .invoke_select(1, 0);
}

fn click(settings: &Settings, x: f32, y: f32) {
    let window = settings.window().window();
    let (position, button) = (LogicalPosition::new(x, y), PointerEventButton::Left);
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
}

fn draw(folder: &Path) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(folder)?;
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let time = Rc::new(Cell::new(Duration::ZERO));
    slint::platform::set_platform(Box::new(Offscreen {
        window: window.clone(),
        time: time.clone(),
    }))?;
    for scale in [1.0, 1.5, 2.0] {
        for (scheme, theme) in [(ColorScheme::Light, "light"), (ColorScheme::Dark, "dark")] {
            for (name, page, height, scroll, prepare) in PICTURES {
                let settings = Settings::new(&Config::default(), |_| {})?;
                let width = if *name == "small" { 600. } else { 820. };
                settings
                    .window()
                    .global::<Palette>()
                    .set_color_scheme(scheme);
                window.dispatch_event(WindowEvent::ScaleFactorChanged {
                    scale_factor: scale,
                });
                window.set_size(PhysicalSize::new(
                    (width * scale) as u32,
                    (height * scale) as u32,
                ));
                settings.window().set_page(*page);
                settings.window().show()?;
                let settle = || {
                    for _ in 0..5 {
                        time.set(time.get() + Duration::from_millis(200));
                        slint::platform::update_timers_and_animations();
                        let _ = window.take_snapshot();
                    }
                };
                settle();
                if *scroll > 0. {
                    window.dispatch_event(WindowEvent::PointerScrolled {
                        position: LogicalPosition::new(400., 300.),
                        delta_x: 0.,
                        delta_y: -scroll,
                    });
                    settle();
                }
                prepare(&settings);
                settle();
                let pixels = window.take_snapshot()?;
                let file = folder.join(format!("{name}-{theme}-{}.png", (scale * 100.) as u32));
                let mut encoder = png::Encoder::new(
                    std::io::BufWriter::new(std::fs::File::create(&file)?),
                    pixels.width(),
                    pixels.height(),
                );
                encoder.set_color(png::ColorType::Rgba);
                encoder
                    .write_header()?
                    .write_image_data(pixels.as_bytes())?;
                println!("{}", file.display());
            }
        }
    }
    Ok(())
}
