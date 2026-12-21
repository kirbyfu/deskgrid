//! Recognising the "Desktop N" label that Windows shows above the taskbar after each switch.

use crate::Rect;

/// Whether a window of the label's class looks like the label. Windows uses that class for other
/// things (Task View, Alt+Tab, snap layouts), so this goes by everything known about it: 169x61 at
/// 100% scaling, horizontally centred, in the lowest part of the monitor. The width depends on the
/// desktop's name, which the user can change.
pub fn is_desktop_label(window: Rect, monitor: Rect, dpi: u32) -> bool {
    let scaled = |n: i64| n * i64::from(dpi) / 96;
    let (w, h) = (window.width(), window.height());
    let centre = |r: &Rect| (i64::from(r.left) + i64::from(r.right)) / 2;
    (h - scaled(61)).abs() <= scaled(4)
        && (scaled(90)..=scaled(500)).contains(&w)
        && (centre(&window) - centre(&monitor)).abs() <= scaled(4)
        && window.bottom <= monitor.bottom
        && i64::from(monitor.bottom) - i64::from(window.bottom) <= scaled(140)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONITOR: Rect = Rect::new(0, 0, 1280, 800);

    fn at(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect::new(x, y, x + w, y + h)
    }

    #[test]
    fn accepts_only_the_label() {
        let label = at(555, 685, 169, 61);
        assert!(is_desktop_label(label, MONITOR, 96));
        assert!(!is_desktop_label(label, MONITOR, 144), "too small for 150%");
        let big = Rect::new(0, 0, 2560, 1440);
        assert!(is_desktop_label(at(1153, 1250, 254, 92), big, 144));
        for other in [
            at(0, 0, 1280, 800),    // Task View
            at(340, 200, 600, 300), // Alt+Tab
            at(555, 100, 169, 61),  // snap bar at the top
            at(900, 685, 169, 61),  // off centre
            at(0, 0, 0, 0),
        ] {
            assert!(!is_desktop_label(other, MONITOR, 96), "{other:?}");
        }
    }
}
