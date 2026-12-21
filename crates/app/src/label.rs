//! Hides the "Desktop N" label that Windows shows above the taskbar for 2 s after every switch.
//! There is no setting for it. Explorer creates its window on the first switch and then reuses it,
//! so it is made fully transparent once, as soon as it shows up after one of our switches.

use std::time::{Duration, Instant};

use deskgrid_core::{Rect, label::is_desktop_label};
use windows::Win32::{
    Foundation::{COLORREF, HWND},
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow},
    UI::{
        HiDpi::GetDpiForWindow,
        WindowsAndMessaging::{
            GWL_EXSTYLE, GetShellWindow, GetWindowLongW, LWA_ALPHA, SetLayeredWindowAttributes,
            SetWindowLongW, WS_EX_LAYERED,
        },
    },
};

use crate::{listener::Listener, window};

const CLASS: &str = "XamlExplorerHostIslandWindow";
/// How long after a switch a window can be the label.
const WATCH: Duration = Duration::from_secs(3);

enum State {
    Unknown,
    /// Explorer's windows are only followed for a moment after a switch.
    Watching {
        until: Instant,
    },
    Hidden {
        window: HWND,
        /// Extended style before we changed it.
        style: i32,
    },
}

pub struct LabelHider(State);

impl Default for LabelHider {
    fn default() -> Self {
        Self(State::Unknown)
    }
}

impl LabelHider {
    /// We are about to switch desktops.
    pub fn before_switch(&mut self, now: Instant, listener: &Listener) {
        match &mut self.0 {
            State::Watching { until } => *until = now + WATCH,
            State::Hidden { window, .. } if window::exists(*window) => {
                // Should Explorer use the window for something else one day, give it back.
                if window::is_visible(*window) && !is_label(*window) {
                    log::warn!("the desktop label's window has changed, showing it again");
                    self.restore();
                }
            }
            State::Hidden { .. } | State::Unknown => {
                let explorer = window::process(unsafe { GetShellWindow() });
                self.0 = State::Unknown;
                if explorer != 0 {
                    listener.watch(Some(explorer));
                    self.0 = State::Watching { until: now + WATCH };
                }
            }
        }
    }

    /// When to call [`expired`](Self::expired).
    pub fn deadline(&self) -> Option<Instant> {
        match self.0 {
            State::Watching { until, .. } => Some(until),
            _ => None,
        }
    }

    /// No label appeared.
    pub fn expired(&mut self, listener: &Listener) {
        listener.watch(None);
        self.0 = State::Unknown;
    }

    /// One of the windows watched has changed.
    pub fn changed(&mut self, window: HWND, listener: &Listener) {
        if matches!(self.0, State::Watching { .. }) && is_label(window) {
            listener.watch(None);
            self.0 = hide(window);
        }
    }

    /// Undoes everything.
    pub fn restore(&mut self) {
        match std::mem::replace(&mut self.0, State::Unknown) {
            State::Unknown | State::Watching { .. } => {}
            State::Hidden { window, style } => unsafe {
                if window::exists(window) {
                    let _ = SetLayeredWindowAttributes(window, COLORREF(0), 255, LWA_ALPHA);
                    SetWindowLongW(window, GWL_EXSTYLE, style);
                }
            },
        }
    }
}

fn is_label(hwnd: HWND) -> bool {
    if window::class(hwnd) != CLASS
        || window::process(hwnd) != window::process(unsafe { GetShellWindow() })
    {
        return false;
    }
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let (known, dpi) = unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        (GetMonitorInfoW(monitor, &mut info), GetDpiForWindow(hwnd))
    };
    let m = info.rcMonitor;
    known.as_bool()
        && window::rect(hwnd)
            .is_some_and(|r| is_desktop_label(r, Rect::new(m.left, m.top, m.right, m.bottom), dpi))
}

fn hide(window: HWND) -> State {
    unsafe {
        let style = GetWindowLongW(window, GWL_EXSTYLE);
        SetWindowLongW(window, GWL_EXSTYLE, style | WS_EX_LAYERED.0 as i32);
        match SetLayeredWindowAttributes(window, COLORREF(0), 0, LWA_ALPHA) {
            Ok(()) => {
                log::info!("hid Windows' desktop label, window {:?}", window.0);
                State::Hidden { window, style }
            }
            Err(e) => {
                log::warn!("can't hide Windows' desktop label: {e}");
                SetWindowLongW(window, GWL_EXSTYLE, style);
                State::Unknown
            }
        }
    }
}
