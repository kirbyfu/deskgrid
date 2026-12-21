//! The overview's windows: one pair on each monitor, and the one for the window being dragged.
//!
//! Each monitor's main window covers it, takes the input and holds the DWM thumbnails; it paints
//! the cells' wallpapers itself. Above it, owned by it, is a layered window that clicks go
//! through: captions, labels and outlines ([`paint`](super::paint)).
//!
//! Window procedures only queue what the user did ([`take_input`]); the overview's loop takes it
//! from there after dispatching, with everything at hand. Windows calls window procedures from
//! inside many calls that the loop makes, and so they must not need its state.

use std::cell::RefCell;

use deskgrid_core::{Point, Rect, colour::Rgb};
use deskgrid_ipc::Icon;
use deskgrid_overview::{Drag, Key, Monitor};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{
            Dwm::{
                DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION,
                DWM_TNP_VISIBLE, DwmRegisterThumbnail, DwmUnregisterThumbnail,
                DwmUpdateThumbnailProperties,
            },
            Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CreateCompatibleDC,
                CreateSolidBrush, DIB_RGB_COLORS, DeleteDC, DeleteObject, EndPaint,
                ExcludeClipRect, FillRect, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST,
                MONITORINFO, MonitorFromPoint, PAINTSTRUCT, SRCCOPY, SelectObject,
                SetDIBitsToDevice, StretchDIBits, EnumDisplayMonitors, GetMonitorInfoW,
                InvalidateRect,
            },
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_SHIFT},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, HTTRANSPARENT,
                HWND_TOPMOST, IDC_ARROW, LoadCursorW, MA_ACTIVATE, RegisterClassW, SW_SHOWNA,
                SWP_NOACTIVATE, SWP_NOSIZE, SetWindowPos, ShowWindow, WINDOW_EX_STYLE,
                WM_ACTIVATEAPP, WM_CAPTURECHANGED, WM_CLOSE, WM_DPICHANGED, WM_ERASEBKGND,
                WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE,
                WM_MOUSEMOVE, WM_NCHITTEST, WM_PAINT, WM_RBUTTONUP, WM_SYSKEYDOWN, WNDCLASSW,
                WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
                WS_EX_TRANSPARENT, WS_POPUP,
            },
        },
    },
    core::{BOOL, HSTRING, PCWSTR, Result},
};

use super::{
    CLASS,
    backgrounds::Background,
    paint::{self, Canvas, Drawn},
};
use crate::window;

/// Around and between the cells.
pub const BACKDROP: Rgb = Rgb(0x1a, 0x1a, 0x1a);
/// A cell whose wallpaper isn't there (yet).
const NO_WALLPAPER: Rgb = Rgb(0x2b, 0x2b, 0x2b);

/// What the user did, in virtual-screen coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserInput {
    Press(Point),
    /// With the left button held, and whether Shift is.
    Move(Point, bool),
    Release(Point, bool),
    /// Shift went down or up.
    Shift(bool),
    RightClick,
    Key(Key),
    /// The pointer is gone elsewhere.
    Cancel,
    /// Another program got the focus.
    LostFocus,
    /// Alt+F4.
    Close,
}

/// A monitor as the overview needs it.
#[derive(Debug, Clone, Copy)]
pub struct Found {
    pub monitor: Monitor,
    pub bounds: Rect,
}

/// Flags of mouse messages.
const MK_LBUTTON: usize = 0x1;
const MK_SHIFT: usize = 0x4;
/// `MONITORINFO::dwFlags`
const MONITORINFOF_PRIMARY: u32 = 1;

/// What a main window paints.
struct Scene {
    window: HWND,
    /// Cell rects in the window, by desktop.
    cells: Vec<Rect>,
    backgrounds: Vec<Option<Background>>,
}

thread_local! {
    static INPUT: RefCell<Vec<UserInput>> = const { RefCell::new(Vec::new()) };
    static SCENES: RefCell<Vec<Scene>> = const { RefCell::new(Vec::new()) };
    /// What the dragged window shows.
    static DRAGGED: RefCell<Option<Canvas>> = const { RefCell::new(None) };
}

/// What the user did since the last time.
pub fn take_input() -> Vec<UserInput> {
    INPUT.take()
}

fn push(input: UserInput) {
    INPUT.with_borrow_mut(|all| all.push(input));
}

pub fn cursor() -> Point {
    let mut p = POINT::default();
    let _ = unsafe { GetCursorPos(&mut p) };
    Point { x: p.x, y: p.y }
}

pub fn release_capture() {
    let _ = unsafe { ReleaseCapture() };
}

/// Left to right, then top to bottom.
pub fn monitors() -> Vec<Found> {
    extern "system" fn collect(m: HMONITOR, _: HDC, _: *mut RECT, all: LPARAM) -> BOOL {
        unsafe { (*(all.0 as *mut Vec<HMONITOR>)).push(m) };
        true.into()
    }
    let mut handles: Vec<HMONITOR> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(collect), LPARAM(&raw mut handles as isize));
    }
    let rect = |r: RECT| Rect::new(r.left, r.top, r.right, r.bottom);
    let mut found: Vec<(bool, Found)> = handles
        .into_iter()
        .filter_map(|h| {
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            unsafe { GetMonitorInfoW(h, &mut info) }.ok().ok()?;
            let (mut x, mut y) = (96, 96);
            let _ = unsafe { GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut x, &mut y) };
            let bounds = rect(info.rcMonitor);
            let monitor = Monitor {
                bounds,
                work: rect(info.rcWork),
                scale: x as f32 / 96.0,
            };
            let primary = info.dwFlags & MONITORINFOF_PRIMARY != 0;
            Some((primary, Found { monitor, bounds }))
        })
        .collect();
    if found.is_empty() {
        // Should never happen; better something than nothing.
        let h = unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTONEAREST) };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = unsafe { GetMonitorInfoW(h, &mut info) };
        let bounds = rect(info.rcMonitor);
        let monitor = Monitor {
            bounds,
            work: rect(info.rcWork),
            scale: 1.0,
        };
        found.push((true, Found { monitor, bounds }));
    }
    found.sort_by_key(|(_, f)| (f.bounds.left, f.bounds.top));
    found.into_iter().map(|(_, f)| f).collect()
}

fn class(suffix: &str) -> HSTRING {
    HSTRING::from(format!("{CLASS}{suffix}"))
}

/// Once per process; a second time just fails.
fn register(name: &HSTRING, proc: extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT) {
    unsafe {
        let Ok(instance) = GetModuleHandleW(None) else {
            return;
        };
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(name.as_ptr()),
            ..Default::default()
        });
    }
}

fn create(
    class: &HSTRING,
    ex_style: WINDOW_EX_STYLE,
    r: Rect,
    owner: Option<HWND>,
) -> Result<HWND> {
    unsafe {
        let instance = GetModuleHandleW(None)?;
        CreateWindowExW(
            ex_style,
            class,
            class,
            WS_POPUP,
            r.left,
            r.top,
            r.width() as i32,
            r.height() as i32,
            owner,
            None,
            Some(instance.into()),
            None,
        )
    }
}

/// One monitor's windows. Destroys them when dropped.
pub struct Screen {
    pub monitor: Found,
    main: HWND,
    layer: HWND,
    canvas: Option<Canvas>,
}

impl Screen {
    /// Hidden at first.
    pub fn new(index: usize, monitor: Found) -> Result<Self> {
        let (main_class, layer_class) = (class(""), class("-layer"));
        register(&main_class, main_proc);
        register(&layer_class, layer_proc);
        // Tool windows: on every desktop, and not in the taskbar, Alt+Tab or the minimap.
        let style = WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
        let main = create(&main_class, style, monitor.bounds, None)?;
        let layer_style = style | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE;
        let layer = match create(&layer_class, layer_style, monitor.bounds, Some(main)) {
            Ok(layer) => layer,
            Err(e) => {
                let _ = unsafe { DestroyWindow(main) };
                return Err(e);
            }
        };
        let canvas = Canvas::new(monitor.bounds, f64::from(monitor.monitor.scale))
            .inspect_err(|e| log::error!("overview: no captions on monitor {index}: {e}"))
            .ok();
        SCENES.with_borrow_mut(|scenes| {
            scenes.push(Scene {
                window: main,
                cells: Vec::new(),
                backgrounds: Vec::new(),
            });
        });
        Ok(Self {
            monitor,
            main,
            layer,
            canvas,
        })
    }

    pub fn window(&self) -> HWND {
        self.main
    }

    pub fn origin(&self) -> Point {
        Point {
            x: self.monitor.bounds.left,
            y: self.monitor.bounds.top,
        }
    }

    pub fn show(&self) {
        unsafe {
            let _ = ShowWindow(self.main, SW_SHOWNA);
            let _ = ShowWindow(self.layer, SW_SHOWNA);
        }
    }

    pub fn focus(&self) {
        window::focus(self.main);
    }

    /// The cells' wallpaper.
    pub fn set_background(&self, desktop: u32, background: Background) {
        self.with_scene(|scene| {
            let slot = desktop as usize;
            if scene.backgrounds.len() <= slot {
                scene.backgrounds.resize_with(slot + 1, || None);
            }
            scene.backgrounds[slot] = Some(background);
        });
        let _ = unsafe { InvalidateRect(Some(self.main), None, false) };
    }

    fn with_scene(&self, f: impl FnOnce(&mut Scene)) {
        SCENES.with_borrow_mut(|scenes| {
            if let Some(scene) = scenes.iter_mut().find(|s| s.window == self.main) {
                f(scene);
            }
        });
    }

    pub fn draw(&mut self, drawn: &Drawn) {
        let origin = self.origin();
        let cells: Vec<Rect> = drawn
            .layout
            .cells
            .iter()
            .map(|c| local(&c.rect, origin))
            .collect();
        let mut moved = false;
        self.with_scene(|scene| {
            moved = scene.cells != cells;
            scene.cells = cells;
        });
        if moved {
            let _ = unsafe { InvalidateRect(Some(self.main), None, false) };
        }
        if let Some(canvas) = &mut self.canvas {
            paint::layer(canvas, drawn);
            if let Err(e) = canvas.show(self.layer) {
                log::warn!("overview: captions: {e}");
            }
        }
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        SCENES.with_borrow_mut(|scenes| scenes.retain(|s| s.window != self.main));
        unsafe {
            let _ = DestroyWindow(self.layer);
            let _ = DestroyWindow(self.main);
        }
    }
}

fn local(r: &Rect, origin: Point) -> Rect {
    Rect::new(
        r.left - origin.x,
        r.top - origin.y,
        r.right - origin.x,
        r.bottom - origin.y,
    )
}

fn win32(r: &Rect) -> RECT {
    RECT {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

/// From a mouse message, in virtual-screen coordinates.
fn point(hwnd: HWND, lp: LPARAM) -> Point {
    let (x, y) = (lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32);
    let r = window::rect(hwnd).unwrap_or_default();
    Point {
        x: r.left + x,
        y: r.top + y,
    }
}

extern "system" fn main_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let shift = wp.0 & MK_SHIFT != 0;
    match msg {
        WM_LBUTTONDOWN => {
            push(UserInput::Press(point(hwnd, lp)));
            unsafe { SetCapture(hwnd) };
        }
        WM_MOUSEMOVE if wp.0 & MK_LBUTTON != 0 => {
            push(UserInput::Move(point(hwnd, lp), shift));
        }
        WM_LBUTTONUP => {
            push(UserInput::Release(point(hwnd, lp), shift));
            let _ = unsafe { ReleaseCapture() };
        }
        WM_CAPTURECHANGED => push(UserInput::Cancel),
        WM_RBUTTONUP => push(UserInput::RightClick),
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP => {
            let vk = wp.0 as u16;
            if vk == VK_SHIFT.0 {
                push(UserInput::Shift(msg != WM_KEYUP));
            } else if msg != WM_KEYUP
                && let Some(key) = super::key(vk)
            {
                push(UserInput::Key(key));
            } else {
                return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            }
        }
        WM_ACTIVATEAPP if wp.0 == 0 => push(UserInput::LostFocus),
        WM_CLOSE => push(UserInput::Close),
        WM_MOUSEACTIVATE => return LRESULT(MA_ACTIVATE as isize),
        // Sized for its monitor, which never changes.
        WM_DPICHANGED => {}
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => paint_main(hwnd),
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}

extern "system" fn layer_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_DPICHANGED => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// The backdrop and the cells' wallpapers.
fn paint_main(hwnd: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        SCENES.with_borrow(|scenes| {
            let Some(scene) = scenes.iter().find(|s| s.window == hwnd) else {
                return;
            };
            for (desktop, cell) in scene.cells.iter().enumerate() {
                let background = scene.backgrounds.get(desktop).and_then(Option::as_ref);
                match background {
                    Some(Background::Picture { size, pixels }) => {
                        picture(dc, cell, *size, pixels);
                    }
                    Some(Background::Colour(c)) => fill(dc, cell, *c),
                    None => fill(dc, cell, NO_WALLPAPER),
                }
                let _ = ExcludeClipRect(dc, cell.left, cell.top, cell.right, cell.bottom);
            }
            fill(dc, &Rect::new(0, 0, 1 << 15, 1 << 15), BACKDROP);
        });
        let _ = EndPaint(hwnd, &ps);
    }
}

fn fill(dc: HDC, r: &Rect, c: Rgb) {
    unsafe {
        let brush = CreateSolidBrush(paint::colorref(c));
        FillRect(dc, &win32(r), brush);
        let _ = DeleteObject(brush.into());
    }
}

/// Premultiplied BGRA, top row first.
fn picture(dc: HDC, cell: &Rect, (w, h): (u32, u32), pixels: &[u8]) {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let (cw, ch) = (cell.width() as i32, cell.height() as i32);
    unsafe {
        if (cw, ch) == (w as i32, h as i32) {
            SetDIBitsToDevice(
                dc,
                cell.left,
                cell.top,
                w,
                h,
                0,
                0,
                0,
                h,
                pixels.as_ptr().cast(),
                &info,
                DIB_RGB_COLORS,
            );
        } else {
            StretchDIBits(
                dc,
                cell.left,
                cell.top,
                cw,
                ch,
                0,
                0,
                w as i32,
                h as i32,
                Some(pixels.as_ptr().cast()),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
        }
    }
}

/// The window being dragged: its caption, and its thumbnail below. Above everything, and never
/// in the way of the pointer, which the main window it was picked up on keeps.
pub struct DragWindow {
    window: HWND,
    thumbnail: Option<isize>,
    /// From the caption's top-left corner to the window's.
    offset: (i32, i32),
}

impl DragWindow {
    pub fn new(
        drag: &Drag,
        card: bool,
        scale: f64,
        title: &str,
        icon: Option<&Icon>,
    ) -> Result<Self> {
        let name = class("-drag");
        register(&name, drag_proc);
        let all = drag.caption.union(&drag.thumbnail);
        let style = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT;
        let window = create(&name, style, all, None)?;
        let origin = Point {
            x: all.left,
            y: all.top,
        };
        let mut canvas = match Canvas::new(all, scale) {
            Ok(canvas) => canvas,
            Err(e) => {
                let _ = unsafe { DestroyWindow(window) };
                return Err(e);
            }
        };
        let thumbnail = (!card)
            .then(|| unsafe { DwmRegisterThumbnail(window, window::hwnd(drag.window)) }.ok())
            .flatten();
        paint::dragged(&mut canvas, drag, card || thumbnail.is_none(), title, icon);
        DRAGGED.set(Some(canvas));
        if let Some(thumbnail) = thumbnail {
            let properties = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY,
                rcDestination: win32(&local(&drag.thumbnail, origin)),
                opacity: 255,
                fVisible: true.into(),
                ..Default::default()
            };
            let _ = unsafe { DwmUpdateThumbnailProperties(thumbnail, &properties) };
        }
        unsafe {
            let _ = ShowWindow(window, SW_SHOWNA);
        }
        Ok(Self {
            window,
            thumbnail,
            offset: (all.left - drag.caption.left, all.top - drag.caption.top),
        })
    }

    pub fn move_to(&self, drag: &Drag) {
        let (x, y) = (
            drag.caption.left + self.offset.0,
            drag.caption.top + self.offset.1,
        );
        let flags = SWP_NOSIZE | SWP_NOACTIVATE;
        let _ = unsafe { SetWindowPos(self.window, Some(HWND_TOPMOST), x, y, 0, 0, flags) };
    }
}

impl Drop for DragWindow {
    fn drop(&mut self) {
        unsafe {
            if let Some(thumbnail) = self.thumbnail {
                let _ = DwmUnregisterThumbnail(thumbnail);
            }
            let _ = DestroyWindow(self.window);
        }
        DRAGGED.set(None);
    }
}

extern "system" fn drag_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            unsafe {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                DRAGGED.with_borrow(|canvas| {
                    if let Some(canvas) = canvas {
                        let memory = CreateCompatibleDC(Some(dc));
                        let old = SelectObject(memory, canvas.bitmap().into());
                        let (w, h) = canvas.size();
                        let _ = BitBlt(dc, 0, 0, w, h, Some(memory), 0, 0, SRCCOPY);
                        SelectObject(memory, old);
                        let _ = DeleteDC(memory);
                    }
                });
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_DPICHANGED => LRESULT(0),
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(3), // MA_NOACTIVATE
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}
