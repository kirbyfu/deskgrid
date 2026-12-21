//! Looking at windows. Only asks the system, never the program a window belongs to, so nothing here
//! waits for a program that hangs.

use std::ffi::c_void;

use deskgrid_core::{Rect, WindowId};
use deskgrid_tracker::{
    filter::{Cloak, Facts, is_shell},
    model::{Foreground, Look},
    place::Monitor,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, RECT},
        Graphics::{
            Dwm::{
                DWM_CLOAKED_APP, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DWMWINDOWATTRIBUTE,
                DwmGetWindowAttribute,
            },
            Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO},
        },
        UI::WindowsAndMessaging::{
            EnumWindows, GA_ROOT, GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GetAncestor, GetWindow,
            GetWindowLongW, InternalGetWindowText, WINDOW_EX_STYLE, WINDOW_STYLE, WS_CAPTION,
            WS_CHILD, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_MINIMIZE, WS_VISIBLE,
        },
    },
    core::BOOL,
};

use crate::window::{self, hwnd, id};

pub struct Desktop;

impl Look for Desktop {
    fn facts(&self, window: WindowId) -> Option<Facts> {
        let window = hwnd(window);
        if !window::exists(window) {
            return None;
        }
        let (style, ex_style) = styles(window);
        let has = |s| style.contains(s);
        let mut facts = Facts {
            visible: has(WS_VISIBLE) && !has(WS_CHILD),
            ..Facts::default()
        };
        if !facts.visible {
            return Some(facts); // The rest doesn't matter.
        }
        facts.class = window::class(window);
        facts.title = title(window);
        facts.rect = frame(window).unwrap_or_default();
        facts.minimized = has(WS_MINIMIZE);
        facts.cloak = match attribute::<u32>(window, DWMWA_CLOAKED) {
            None | Some(0) => Cloak::No,
            Some(why) if why & DWM_CLOAKED_APP != 0 => Cloak::App,
            Some(_) => Cloak::Shell,
        };
        facts.owned = visible_owner(window).is_some();
        // Two bits, one of which alone is just a border.
        facts.caption = style & WS_CAPTION == WS_CAPTION;
        facts.tool = ex_style.contains(WS_EX_TOOLWINDOW);
        facts.no_activate = ex_style.contains(WS_EX_NOACTIVATE);
        facts.app = ex_style.contains(WS_EX_APPWINDOW);
        Some(facts)
    }

    fn order(&self) -> Vec<WindowId> {
        extern "system" fn collect(hwnd: HWND, all: LPARAM) -> BOOL {
            unsafe { (*(all.0 as *mut Vec<WindowId>)).push(id(hwnd)) };
            true.into()
        }
        let mut all: Vec<WindowId> = Vec::with_capacity(512);
        if let Err(e) = unsafe { EnumWindows(Some(collect), LPARAM(&raw mut all as isize)) } {
            log::warn!("listing windows: {e}");
        }
        all
    }

    fn foreground(&self) -> Foreground {
        let Some(foreground) = window::foreground() else {
            return Foreground::Nothing;
        };
        // Dialogs count as the window they belong to, which is the one the minimap shows.
        let mut window = unsafe { GetAncestor(foreground, GA_ROOT) };
        while !styles(window).1.contains(WS_EX_APPWINDOW)
            && let Some(owner) = visible_owner(window)
        {
            window = owner;
        }
        match window::class(window).as_str() {
            "Progman" | "WorkerW" => Foreground::Nothing,
            class if is_shell(class) => Foreground::Shell,
            _ => Foreground::Window(id(window)),
        }
    }
}

fn styles(window: HWND) -> (WINDOW_STYLE, WINDOW_EX_STYLE) {
    unsafe {
        (
            WINDOW_STYLE(GetWindowLongW(window, GWL_STYLE) as u32),
            WINDOW_EX_STYLE(GetWindowLongW(window, GWL_EXSTYLE) as u32),
        )
    }
}

pub fn is_child(window: HWND) -> bool {
    styles(window).0.contains(WS_CHILD)
}

fn visible_owner(window: HWND) -> Option<HWND> {
    let owner = unsafe { GetWindow(window, GW_OWNER) }.ok()?;
    (!owner.is_invalid() && window::is_visible(owner)).then_some(owner)
}

/// From the system's copy: `GetWindowText` would ask the program if it's our own.
fn title(window: HWND) -> String {
    let mut text = [0; 512];
    let len = unsafe { InternalGetWindowText(window, &mut text) }.max(0) as usize;
    String::from_utf16_lossy(text.get(..len).unwrap_or_default())
}

fn attribute<T: Default>(window: HWND, which: DWMWINDOWATTRIBUTE) -> Option<T> {
    let mut value = T::default();
    let (to, size) = ((&raw mut value).cast::<c_void>(), size_of::<T>() as u32);
    unsafe { DwmGetWindowAttribute(window, which, to, size) }.ok()?;
    Some(value)
}

/// Without the invisible borders that Windows adds for resizing.
pub fn frame(window: HWND) -> Option<Rect> {
    match attribute::<RECT>(window, DWMWA_EXTENDED_FRAME_BOUNDS) {
        Some(r) if r.right > r.left && r.bottom > r.top => Some(rect(r)),
        _ => window::rect(window),
    }
}

fn rect(r: RECT) -> Rect {
    Rect::new(r.left, r.top, r.right, r.bottom)
}

/// From left to right.
pub fn monitors() -> Vec<Monitor> {
    extern "system" fn collect(monitor: HMONITOR, _: HDC, _: *mut RECT, all: LPARAM) -> BOOL {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            let monitor = Monitor {
                bounds: rect(info.rcMonitor),
                work: rect(info.rcWork),
            };
            unsafe { (*(all.0 as *mut Vec<Monitor>)).push(monitor) };
        }
        true.into()
    }
    let mut all: Vec<Monitor> = Vec::new();
    let to = LPARAM(&raw mut all as isize);
    if !unsafe { EnumDisplayMonitors(None, None, Some(collect), to) }.as_bool() {
        log::warn!("listing the monitors failed");
    }
    all.sort_by_key(|m| (m.bounds.left, m.bounds.top));
    all
}
