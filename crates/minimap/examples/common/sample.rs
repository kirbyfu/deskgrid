//! A made-up desktop state like the one in the mockup, with its icons.

use deskgrid_core::{DesktopSet, Presence, Rect, WindowId};
use deskgrid_ipc::{Icon, IconId, State, ToTap, Window};

const MOCKUP: &str = include_str!("mockup.html");
const ICONS: [&str; 9] = [
    "chrome", "cmd", "code", "discord", "explorer", "firefox", "mpv", "notepad", "steam",
];

/// Desktop, monitor, place on that monitor in percent (left, top, width, height), icon. Bottom
/// first.
const WINDOWS: [(u32, usize, [i32; 4], &str); 9] = [
    (0, 0, [0, 0, 45, 100], "explorer"),
    (0, 0, [30, 8, 65, 84], "steam"),
    (0, 1, [0, 0, 100, 93], "chrome"),
    (1, 0, [0, 0, 100, 100], "code"),
    (1, 1, [5, 10, 55, 70], "cmd"),
    (2, 0, [10, 10, 75, 80], "discord"),
    (4, 1, [15, 5, 50, 90], "firefox"),
    (4, 1, [55, 20, 40, 60], "notepad"),
    (5, 1, [10, 10, 80, 80], "mpv"),
];

/// Put everything on the first monitor if there's only one.
pub fn state(monitors: &[Rect]) -> State {
    let windows = WINDOWS.iter().enumerate().map(|(i, window)| {
        let (desktop, monitor, [x, y, w, h], icon) = *window;
        let m = monitors.get(monitor).unwrap_or(&monitors[0]);
        let part = |start: i32, size: i64, percent: i32| start + size as i32 * percent / 100;
        Window {
            id: WindowId(0x1000 + i as u64),
            rect: Rect::new(
                part(m.left, m.width(), x),
                part(m.top, m.height(), y),
                part(m.left, m.width(), x + w),
                part(m.top, m.height(), y + h),
            ),
            presence: Presence::On(DesktopSet::one(desktop)),
            minimized: false,
            icon: ICONS
                .iter()
                .position(|n| *n == icon)
                .map(|i| IconId(i as u32)),
            title: format!("Window of {icon}"),
        }
    });
    State {
        current_desktop: 0,
        desktop_count: 6,
        monitors: monitors.to_vec(),
        foreground: Some(WindowId(0x1002)),
        windows: windows.rev().collect(),
        ..State::default()
    }
}

pub fn icons() -> Vec<ToTap> {
    let icon = |name: &str| {
        let start = format!("\"{name}\": \"data:image/png;base64,");
        let data = MOCKUP.split_once(&start)?.1.split_once('"')?.0;
        Some(decode(&base64(data)))
    };
    let message = |(i, name): (usize, &&str)| Some(ToTap::Icon(IconId(i as u32), icon(name)?));
    ICONS.iter().enumerate().filter_map(message).collect()
}

fn base64(text: &str) -> Vec<u8> {
    const DIGITS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (mut bits, mut count) = (0u32, 0);
    let mut out = Vec::new();
    for digit in text
        .bytes()
        .filter_map(|c| DIGITS.iter().position(|d| *d == c))
    {
        bits = bits << 6 | digit as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    out
}

fn decode(data: &[u8]) -> Icon {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(data));
    decoder.set_transformations(
        png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
    );
    let mut reader = decoder.read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    assert_eq!(info.color_type, png::ColorType::Rgba);
    Icon::new(info.width as u16, info.height as u16, pixels).unwrap()
}
