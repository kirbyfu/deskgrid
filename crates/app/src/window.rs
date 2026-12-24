//! Other programs' windows: which one the user means, which can take the focus.

use deskgrid_core::{Rect, WindowId, focus::Focused};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, RECT},
        Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
        UI::WindowsAndMessaging::{
            EnumWindows, GA_ROOT, GW_OWNER, GWL_EXSTYLE, GetAncestor, GetClassNameW,
            GetForegroundWindow, GetLastActivePopup, GetShellWindow, GetWindow, GetWindowLongW,
            GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible,
            SetForegroundWindow, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
            WS_EX_TOPMOST,
        },
    },
    core::BOOL,
};

use crate::system;

pub fn id(hwnd: HWND) -> WindowId {
    WindowId(hwnd.0 as usize as u64)
}

pub fn hwnd(id: WindowId) -> HWND {
    HWND(id.0 as usize as _)
}

pub fn class(hwnd: HWND) -> String {
    let mut buf = [0; 256];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..len])
}

pub fn rect(hwnd: HWND) -> Option<Rect> {
    let mut r = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut r) }.ok()?;
    Some(Rect::new(r.left, r.top, r.right, r.bottom))
}

pub fn process(hwnd: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

pub fn exists(hwnd: HWND) -> bool {
    unsafe { IsWindow(Some(hwnd)) }.as_bool()
}

pub fn is_visible(hwnd: HWND) -> bool {
    unsafe { IsWindowVisible(hwnd) }.as_bool()
}

fn ex_style(hwnd: HWND) -> u32 {
    unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 }
}

/// `WS_EX_TOOLWINDOW`
pub fn is_tool(hwnd: HWND) -> bool {
    ex_style(hwnd) & WS_EX_TOOLWINDOW.0 != 0
}

/// Hidden by the shell because it's on another desktop, or by its own app.
pub fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    let size = size_of_val(&cloaked) as u32;
    unsafe { DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), size) }.is_ok()
        && cloaked != 0
}

/// The wallpaper with the desktop icons.
fn is_wallpaper(hwnd: HWND, class: &str) -> bool {
    hwnd == unsafe { GetShellWindow() } || matches!(class, "Progman" | "WorkerW")
}

fn is_taskbar(class: &str) -> bool {
    matches!(class, "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
}

/// Start menu, search, notifications, Task View, the tray's overflow and the like. Our overview
/// counts as one: window hotkeys never act on it, and it keeps the focus while it's open.
fn is_shell_popup(class: &str) -> bool {
    class.starts_with(crate::overview::CLASS)
        || matches!(
        class,
        "Windows.UI.Core.CoreWindow"
            | "XamlExplorerHostIslandWindow"
            | "TopLevelWindowForOverflowXamlIsland"
            | "NotifyIconOverflowWindow"
            | "Shell_InputSwitchTopLevelWindow"
    )
}

pub fn foreground() -> Option<HWND> {
    let hwnd = unsafe { GetForegroundWindow() };
    (!hwnd.is_invalid()).then_some(hwnd)
}

/// For dialogs the window they belong to, as the shell moves owned windows along with their owner.
pub fn main(window: HWND) -> HWND {
    let mut window = unsafe { GetAncestor(window, GA_ROOT) };
    // Some programs (Delphi ones, for example) have a hidden window owning their main window.
    while let Some(owner) = owner(window)
        && is_visible(owner)
    {
        window = owner;
    }
    window
}

/// The window that window hotkeys act on if `foreground` has the focus: its [`main`] one. `None` if
/// that's part of the shell, or on another desktop and so not what the user is looking at.
pub fn to_act_on(foreground: HWND) -> Option<HWND> {
    let window = main(foreground);
    let class = class(window);
    let shell = is_wallpaper(window, &class) || is_taskbar(&class) || is_shell_popup(&class);
    (!window.is_invalid() && !shell && !is_cloaked(window)).then_some(window)
}

/// [`to_act_on`] for what has the focus now.
pub fn focused() -> Option<HWND> {
    to_act_on(foreground()?)
}

/// Input for the focus policy in [`deskgrid_core::focus`].
pub fn focus_state() -> Focused {
    let Some(window) = foreground() else {
        return Focused::Shell;
    };
    let class = class(window);
    if is_wallpaper(window, &class) || is_taskbar(&class) {
        Focused::Shell
    } else if is_cloaked(window) {
        Focused::Hidden
    } else if let Some(window) = focused() {
        Focused::Window(id(window))
    } else {
        Focused::Popup
    }
}

pub fn is_wallpaper_focused() -> bool {
    foreground().is_some_and(|w| is_wallpaper(w, &class(w)))
}

/// All top-level windows, also hidden ones, topmost first.
pub fn all() -> Vec<HWND> {
    extern "system" fn collect(hwnd: HWND, all: LPARAM) -> BOOL {
        unsafe { (*(all.0 as *mut Vec<HWND>)).push(hwnd) };
        true.into()
    }
    let mut all: Vec<HWND> = Vec::new();
    if let Err(e) = unsafe { EnumWindows(Some(collect), LPARAM(&raw mut all as isize)) } {
        log::warn!("listing windows: {e}");
    }
    all
}

/// Windows on the current desktop that can take the focus, topmost first. Those that are always on
/// top come last, as their place says nothing about when they were used.
pub fn focusable() -> Vec<WindowId> {
    let (normal, on_top): (Vec<HWND>, Vec<HWND>) = all()
        .into_iter()
        .filter(|w| can_focus(*w))
        .partition(|w| ex_style(*w) & WS_EX_TOPMOST.0 == 0);
    normal.into_iter().chain(on_top).map(id).collect()
}

/// Roughly what Alt+Tab lists, minus minimised windows.
fn can_focus(hwnd: HWND) -> bool {
    if !is_visible(hwnd) || unsafe { IsIconic(hwnd) }.as_bool() {
        return false;
    }
    let style = ex_style(hwnd);
    if style & WS_EX_NOACTIVATE.0 != 0
        || style & WS_EX_TOOLWINDOW.0 != 0 && style & WS_EX_APPWINDOW.0 == 0
    {
        return false;
    }
    if owner(hwnd).is_some_and(is_visible) || is_cloaked(hwnd) {
        return false;
    }
    let class = class(hwnd);
    !(is_wallpaper(hwnd, &class) || is_taskbar(&class) || is_shell_popup(&class))
}

fn owner(window: HWND) -> Option<HWND> {
    unsafe { GetWindow(window, GW_OWNER) }
        .ok()
        .filter(|owner| !owner.is_invalid())
}

/// Takes the focus away from all windows, like clicking the wallpaper.
pub fn focus_wallpaper() {
    focus(unsafe { GetShellWindow() });
}

/// Gives a window the focus, or the dialog it has open. False if Windows refuses.
pub fn focus(window: HWND) -> bool {
    // Windows only lets the process that got the last input do this.
    system::press_unassigned_key();
    let popup = unsafe { GetLastActivePopup(window) };
    // Windows also names one that doesn't belong to the window any more.
    let mut owners = std::iter::successors(Some(popup), |w| owner(*w));
    let target = if owners.any(|w| w == window) && is_visible(popup) {
        popup
    } else {
        window
    };
    let focused = unsafe { SetForegroundWindow(target) }.as_bool();
    if !focused {
        log::warn!("could not focus {:?} ({})", target.0, class(target));
    }
    focused
}
