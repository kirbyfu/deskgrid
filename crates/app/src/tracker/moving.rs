//! Moves a real window to where it was dragged in the minimap.

use deskgrid_core::{Point, Rect, WindowId};
use deskgrid_tracker::place::{maximized_on, monitor_of, other_monitor, reachable, restored_on};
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
                SW_SHOWMINNOACTIVE, SW_SHOWNA, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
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
/// moves if that's on another monitor. For a minimized one, `to` is where the corner of
/// [`restored`] goes, and it stays minimized. Doesn't activate it or bring its desktop to the front.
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

/// Puts the window's visible frame at `rect` (or as near as keeps its title bar on screen),
/// resizing it too if `rect`'s dimensions differ from its current frame. A maximized window stays
/// maximized and moves to `target_work` if that's another monitor. A minimized window gets both its
/// new position and size in its restored placement, staying minimized.
///
/// Returns at once on a thread of its own, like [`move_window`].
pub fn place_window(window: WindowId, rect: Rect, target_work: Rect) {
    let started = std::thread::Builder::new()
        .name("window mover".into())
        .spawn(move || {
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
            let window = hwnd(window);
            if let Err(e) = place_now(window, rect, target_work) {
                log::warn!("placing a window ({}): {e}", class(window));
            }
        });
    if let Err(e) = started {
        log::error!("placing a window: {e}");
    }
}

fn place_now(window: HWND, rect: Rect, target_work: Rect) -> Result<()> {
    if unsafe { IsHungAppWindow(window) }.as_bool() {
        log::info!("not placing a window that hangs ({})", class(window));
        return Ok(());
    }
    if unsafe { IsIconic(window) }.as_bool() {
        return place_minimized(window, rect);
    }
    let before = frame(window).ok_or_else(Error::from_thread)?;
    let monitors = monitors();
    if unsafe { IsZoomed(window) }.as_bool() {
        let Some(from) = monitor_of(&before, &monitors).map(|i| monitors[i]) else {
            return Ok(());
        };
        if from.work == target_work {
            return Ok(());
        }
        return move_maximized(window, &from.work, &target_work);
    }
    let to = reachable(
        &rect,
        Point {
            x: rect.left,
            y: rect.top,
        },
        &monitors,
    );
    let size = (rect.width(), rect.height());
    if size != (before.width(), before.height()) {
        place_sized(window, &before, to, size)?;
        // On a monitor with another scale it may have changed its borders and its place or size.
        match frame(window) {
            Some(now)
                if (now.left, now.top, now.width(), now.height())
                    != (to.x, to.y, size.0, size.1) =>
            {
                place_sized(window, &now, to, size)
            }
            _ => Ok(()),
        }
    } else {
        place(window, &before, to)?;
        match frame(window) {
            Some(now) if (now.left, now.top) != (to.x, to.y) => place(window, &now, to),
            _ => Ok(()),
        }
    }
}

fn move_now(window: HWND, to: Point) -> Result<()> {
    if unsafe { IsHungAppWindow(window) }.as_bool() {
        log::info!("not moving a window that hangs ({})", class(window));
        return Ok(());
    }
    if unsafe { IsIconic(window) }.as_bool() {
        return move_minimized(window, to);
    }
    let before = frame(window).ok_or_else(Error::from_thread)?;
    let monitors = monitors();
    if unsafe { IsZoomed(window) }.as_bool() {
        let Some(monitor) = other_monitor(&before, to, &monitors) else {
            return Ok(());
        };
        let from = monitors[monitor_of(&before, &monitors).unwrap_or(0)];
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

/// `frame` is where the visible part is now. Moves and resizes it to `(w, h)` visible pixels.
fn place_sized(window: HWND, frame: &Rect, to: Point, (w, h): (i64, i64)) -> Result<()> {
    let outer = window::rect(window).ok_or_else(Error::from_thread)?;
    let left_border = frame.left - outer.left;
    let top_border = frame.top - outer.top;
    let right_border = outer.right - frame.right;
    let bottom_border = outer.bottom - frame.bottom;
    let x = to.x - left_border;
    let y = to.y - top_border;
    let width = w as i32 + left_border + right_border;
    let height = h as i32 + top_border + bottom_border;
    unsafe { SetWindowPos(window, None, x, y, width, height, QUIETLY) }
}

/// Where a minimized window's frame goes when it's restored, in screen coordinates, invisible
/// borders included: what it really is only the window could say. `None` if it isn't minimized.
pub fn restored(window: HWND) -> Option<Rect> {
    if !unsafe { IsIconic(window) }.as_bool() {
        return None;
    }
    let (r, offset) = normal_position(window).ok()?;
    Some(Rect::new(
        r.left + offset.x,
        r.top + offset.y,
        r.right + offset.x,
        r.bottom + offset.y,
    ))
}

/// The placement, and what to add to its workspace coordinates for screen coordinates.
fn normal_position(window: HWND) -> Result<(RECT, Point)> {
    let mut placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    unsafe { GetWindowPlacement(window, &mut placement)? };
    // Relative to the main monitor's work area, unless it's a tool window.
    let tool = window::is_tool(window);
    let offset = monitors()
        .iter()
        .find(|m| (m.bounds.left, m.bounds.top) == (0, 0))
        .filter(|_| !tool)
        .map_or(Point { x: 0, y: 0 }, |m| Point {
            x: m.work.left,
            y: m.work.top,
        });
    Ok((placement.rcNormalPosition, offset))
}

/// Where it goes and its size when restored, staying minimized.
fn place_minimized(window: HWND, rect: Rect) -> Result<()> {
    let (_, offset) = normal_position(window)?;
    let mut placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    unsafe {
        GetWindowPlacement(window, &mut placement)?;
        placement.rcNormalPosition = RECT {
            left: rect.left - offset.x,
            top: rect.top - offset.y,
            right: rect.right - offset.x,
            bottom: rect.bottom - offset.y,
        };
        placement.showCmd = SW_SHOWMINNOACTIVE.0 as u32;
        SetWindowPlacement(window, &placement)
    }
}

/// Where it goes when restored, staying minimized.
fn move_minimized(window: HWND, to: Point) -> Result<()> {
    let Some(before) = restored(window) else {
        return Ok(());
    };
    let (dx, dy) = (to.x - before.left, to.y - before.top);
    let mut placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    unsafe {
        GetWindowPlacement(window, &mut placement)?;
        let r = &mut placement.rcNormalPosition;
        (r.left, r.top, r.right, r.bottom) = (r.left + dx, r.top + dy, r.right + dx, r.bottom + dy);
        placement.showCmd = SW_SHOWMINNOACTIVE.0 as u32;
        SetWindowPlacement(window, &placement)
    }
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
