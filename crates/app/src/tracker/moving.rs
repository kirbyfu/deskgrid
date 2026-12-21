//! Moves a real window to where it was dragged in the minimap.

use deskgrid_core::{Point, Rect, WindowId};
use deskgrid_tracker::place::{maximized_on, other_monitor, reachable, restored_on};
use windows::{
    Win32::{
        Foundation::{HWND, RECT},
        UI::{
            HiDpi::{
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow,
                SetThreadDpiAwarenessContext,
            },
            WindowsAndMessaging::{
                GetWindowPlacement, IsHungAppWindow, IsIconic, IsZoomed, SET_WINDOW_POS_FLAGS,
                SW_SHOWNA, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
                SetWindowPlacement, SetWindowPos, WINDOWPLACEMENT,
            },
        },
    },
    core::{Error, Result},
};

use super::look::{frame, monitors};
use crate::window::{self, class, hwnd};

const QUIETLY: SET_WINDOW_POS_FLAGS =
    SET_WINDOW_POS_FLAGS(SWP_NOACTIVATE.0 | SWP_NOZORDER.0 | SWP_NOOWNERZORDER.0);

/// Puts the top-left corner of the window's visible frame at `to`, or as near as keeps its title bar
/// on screen. It keeps its size, also if it's snapped; a maximized one stays maximized, and only
/// moves if that's on another monitor. Doesn't activate it or bring its desktop to the front.
///
/// Returns at once. The window has to take part in this and may hang, so each move gets a thread of
/// its own, which is all that gets stuck then.
pub fn move_window(window: WindowId, to: Point) {
    let started = std::thread::Builder::new()
        .name("window mover".into())
        .spawn(move || {
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
            let window = hwnd(window);
            if let Err(e) = move_now(window, to) {
                // For example, deskgrid isn't elevated but the window is.
                log::warn!("moving a window ({}): {e}", class(window));
            }
        });
    if let Err(e) = started {
        log::error!("moving a window: {e}");
    }
}

fn move_now(window: HWND, to: Point) -> Result<()> {
    if unsafe { IsHungAppWindow(window) }.as_bool() {
        log::info!("not moving a window that hangs ({})", class(window));
        return Ok(());
    }
    if unsafe { IsIconic(window) }.as_bool() {
        return Ok(());
    }
    let before = frame(window).ok_or_else(Error::from_thread)?;
    let monitors = monitors();
    if unsafe { IsZoomed(window) }.as_bool() {
        let Some(monitor) = other_monitor(&before, to, &monitors) else {
            return Ok(());
        };
        let from = monitors[deskgrid_tracker::place::monitor_of(&before, &monitors).unwrap_or(0)];
        return move_maximized(window, &from.work, &monitor.work);
    }
    let to = reachable(&before, to, &monitors);
    place(window, &before, to)?;
    // On a monitor with another scale it may have changed its size and its borders, and its place
    // with them.
    match frame(window) {
        Some(now) if (now.left, now.top) != (to.x, to.y) => place(window, &now, to),
        _ => Ok(()),
    }
}

/// `frame` is where the visible part is now.
fn place(window: HWND, frame: &Rect, to: Point) -> Result<()> {
    let outer = window::rect(window).ok_or_else(Error::from_thread)?;
    let x = to.x - (frame.left - outer.left);
    let y = to.y - (frame.top - outer.top);
    unsafe { SetWindowPos(window, None, x, y, 0, 0, QUIETLY | SWP_NOSIZE) }
}

/// Restoring and maximizing again would activate the window, and switch to its desktop.
fn move_maximized(window: HWND, from: &Rect, to: &Rect) -> Result<()> {
    let mut placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    let outer = window::rect(window).ok_or_else(Error::from_thread)?;
    let dpi = || f64::from(unsafe { GetDpiForWindow(window) }.max(1));
    let dpi_before = dpi();
    unsafe {
        GetWindowPlacement(window, &mut placement)?;
        let r = placement.rcNormalPosition;
        let restored = restored_on(&Rect::new(r.left, r.top, r.right, r.bottom), from, to);
        placement.rcNormalPosition = RECT {
            left: restored.left,
            top: restored.top,
            right: restored.right,
            bottom: restored.bottom,
        };
        placement.showCmd = SW_SHOWNA.0 as u32;
        SetWindowPlacement(window, &placement)?;
    }
    let put = |scale| {
        let r = maximized_on(&outer, from, to, scale);
        let (width, height) = (r.width() as i32, r.height() as i32);
        unsafe { SetWindowPos(window, None, r.left, r.top, width, height, QUIETLY) }
    };
    put(1.0)?;
    // It has got to know the other monitor's scale by now, and may have resized itself for it.
    let scale = dpi() / dpi_before;
    if scale == 1.0 { Ok(()) } else { put(scale) }
}
