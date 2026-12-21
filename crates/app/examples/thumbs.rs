//! Spike for the overview: do DWM thumbnails show windows that are on another desktop, minimized,
//! elevated or packaged, and do they stay live? Opens test windows (animated: a counter and a
//! changing colour), puts some on another desktop and minimizes some, starts Calculator, Settings
//! and an Explorer folder, then covers the screen with a topmost window holding a thumbnail of each
//! of them and of every other window in Alt+Tab. Each cell's label says what the window is and what
//! DWM reports for it. Take screenshots while it runs. Run it elevated, like deskgrid.
//!
//! Arguments:
//!   secs=N       how long to show the thumbnails (default 30)
//!   client       DWM_TNP_SOURCECLIENTAREAONLY for every thumbnail
//!   normalrect   for minimized windows, rcSource = the restored size (WINDOWPLACEMENT)
//!   noapps       don't start Calculator, Settings, Explorer
//!   extra=N      N more animated windows, alternately here and on the other desktop
//!   child        (internal) the separate elevated process with one animated window

mod common;

use std::{
    process::{Child, Command},
    sync::Mutex,
    time::{Duration, Instant},
};

use common::*;
use deskgrid_app::{
    system,
    vd::{self, Vd},
    window::{class, is_cloaked},
};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM},
        Graphics::{Dwm::*, Gdi::*},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::ShellExecuteW, WindowsAndMessaging::*},
    },
    core::{HSTRING, PCWSTR, w},
};

const LABEL: i32 = 46;
const GAP: i32 = 8;

/// What the overlay draws, besides the thumbnails.
struct Cell {
    rect: RECT,
    thumb: RECT,
    text: String,
}

static CELLS: Mutex<Vec<Cell>> = Mutex::new(Vec::new());

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "child") {
        child();
        return;
    }
    let has = |name: &str| args.iter().any(|a| a == name);
    let secs: u64 = args
        .iter()
        .find_map(|a| a.strip_prefix("secs="))
        .map_or(30, |s| s.parse().unwrap());
    println!(
        "Windows build {}, elevated: {}",
        system::windows_build(),
        system::is_elevated()
    );

    vd::init_thread().unwrap();
    let mut vd = Vd::connect(system::windows_build(), Box::new(|_| {})).unwrap();
    let home = vd.current().unwrap();
    let created = vd.count() < 2;
    if created {
        vd.create().unwrap();
        vd.refresh().unwrap();
    }
    let other = if home == 0 { 1 } else { 0 };
    println!(
        "{} desktops, on {}, other {}",
        vd.count(),
        home + 1,
        other + 1
    );

    let initial = alt_tab_windows();
    // Our own windows: (case, minimize, to the other desktop).
    let mut cases = vec![
        ("own, this desktop".to_string(), false, false),
        ("own, OTHER desktop".to_string(), false, true),
        ("own, minimized".to_string(), true, false),
        ("own, minimized, OTHER desktop".to_string(), true, true),
    ];
    let extra: usize = args
        .iter()
        .find_map(|a| a.strip_prefix("extra="))
        .map_or(0, |s| s.parse().unwrap());
    for i in 0..extra {
        let away = i % 2 == 1;
        cases.push((
            format!("extra {i}{}", if away { ", OTHER" } else { "" }),
            false,
            away,
        ));
    }
    let names: Vec<String> = cases.iter().map(|c| c.0.clone()).collect();
    let ours: Vec<usize> = on_window_thread(move || {
        let mut v: Vec<usize> = names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let i = i as i32 % 8;
                live_window(name, (60 + 80 * i, 60 + 40 * i), (640, 420), true).0 as usize
            })
            .collect();
        // Never shown: it starts minimized.
        v.push(live_window("own, started minimized", (300, 300), (640, 420), false).0 as usize);
        v
    });
    cases.push(("own, started minimized (never shown)".into(), false, false));
    let ours: Vec<HWND> = ours.into_iter().map(|h| HWND(h as _)).collect();
    pump(Duration::from_millis(300));
    for (hwnd, (_, minimize, away)) in ours.iter().zip(&cases) {
        if *away {
            vd.move_window(*hwnd, other).unwrap();
        }
        if *minimize {
            unsafe {
                let _ = ShowWindow(*hwnd, SW_MINIMIZE);
            }
        }
    }

    // A separate process, elevated like us, with a window on the other desktop.
    let mut child: Child = Command::new(std::env::current_exe().unwrap())
        .arg("child")
        .spawn()
        .unwrap();
    let child_window = wait_for(|h| title(h) == "child process, OTHER desktop");
    if let Some(h) = child_window {
        vd.move_window(h, other).unwrap();
    }

    // Packaged apps and a window of the non-elevated Explorer.
    let mut started: Vec<(&str, HWND)> = Vec::new();
    if !has("noapps") {
        for (what, file, params) in [
            ("Calculator", w!("calculator:"), PCWSTR::null()),
            ("Settings", w!("ms-settings:"), PCWSTR::null()),
            ("Explorer", w!("explorer.exe"), w!("C:\\Windows")),
        ] {
            unsafe {
                ShellExecuteW(
                    None,
                    w!("open"),
                    file,
                    params,
                    PCWSTR::null(),
                    SW_SHOWNOACTIVATE,
                )
            };
            let found = wait_for(|h| {
                !initial.contains(&h)
                    && !started.iter().any(|(_, s)| *s == h)
                    && is_alt_tab(h)
                    && match what {
                        "Explorer" => class(h) == "CabinetWClass",
                        _ => class(h) == "ApplicationFrameWindow" && title(h).contains(what),
                    }
            });
            match found {
                Some(h) => started.push((what, h)),
                None => println!("{what}: no window"),
            }
        }
        // Calculator goes to the other desktop and gets minimized there; Settings stays here.
        pump(Duration::from_secs(2));
        if let Some((_, calc)) = started.iter().find(|(w, _)| *w == "Calculator") {
            if let Err(e) = vd.move_window(*calc, other) {
                println!("moving Calculator: {e}");
            }
            unsafe {
                let _ = ShowWindow(*calc, SW_MINIMIZE);
            }
        }
    }
    pump(Duration::from_millis(500));

    // Everything to show: ours first, then the rest of Alt+Tab.
    let mut shown: Vec<(String, HWND)> = cases
        .iter()
        .zip(&ours)
        .map(|((n, ..), h)| (n.clone(), *h))
        .collect();
    if let Some(h) = child_window {
        shown.push(("child process, OTHER desktop".into(), h));
    }
    for (what, h) in &started {
        let note = if *what == "Calculator" {
            ", minimized, OTHER desktop"
        } else {
            ""
        };
        shown.push((format!("{what}{note}"), *h));
    }
    for h in alt_tab_windows() {
        if !shown.iter().any(|(_, s)| *s == h) && title(h) != "thumbs overview" {
            shown.push((format!("existing: {}", title(h)), h));
        }
    }

    for (name, h) in &shown {
        println!("{name}\n    {}", describe(*h, &vd));
    }

    // The overlay, and the thumbnails.
    let screen = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let overlay = overlay(screen);
    let (cols, rows) = grid(shown.len(), screen);
    let (cw, ch) = (screen.0 / cols, screen.1 / rows);
    let mut thumbs = Vec::new();
    let mut register_us = Vec::new();
    let mut update_us = Vec::new();
    let all = Instant::now();
    for (i, (name, h)) in shown.iter().enumerate() {
        let (c, r) = (i as i32 % cols, i as i32 / cols);
        let rect = RECT {
            left: c * cw + GAP,
            top: r * ch + GAP,
            right: (c + 1) * cw - GAP,
            bottom: (r + 1) * ch - GAP,
        };
        let t = Instant::now();
        let thumb = match unsafe { DwmRegisterThumbnail(overlay, *h) } {
            Ok(t) => t,
            Err(e) => {
                println!("{name}: DwmRegisterThumbnail failed: {e}");
                continue;
            }
        };
        register_us.push(t.elapsed().as_secs_f64() * 1e6);
        let size = unsafe { DwmQueryThumbnailSourceSize(thumb) }.unwrap_or_default();
        let mut props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY,
            opacity: 255,
            fVisible: true.into(),
            ..Default::default()
        };
        let mut source = size;
        if has("client") {
            props.dwFlags |= DWM_TNP_SOURCECLIENTAREAONLY;
            props.fSourceClientAreaOnly = true.into();
        }
        if has("normalrect") && unsafe { IsIconic(*h) }.as_bool() {
            let n = normal_rect(*h);
            props.dwFlags |= DWM_TNP_RECTSOURCE;
            props.rcSource = RECT {
                left: 0,
                top: 0,
                right: n.right - n.left,
                bottom: n.bottom - n.top,
            };
            source = SIZE {
                cx: n.right - n.left,
                cy: n.bottom - n.top,
            };
        }
        let area = RECT {
            top: rect.top + LABEL,
            ..rect
        };
        props.rcDestination = fit(area, source);
        let t = Instant::now();
        unsafe { DwmUpdateThumbnailProperties(thumb, &props) }.unwrap();
        update_us.push(t.elapsed().as_secs_f64() * 1e6);
        thumbs.push((thumb, *h, i));
        CELLS.lock().unwrap().push(Cell {
            rect,
            thumb: props.rcDestination,
            text: format!("{name}\n{}", short(*h, size)),
        });
    }
    println!(
        "{} thumbnails in {:.2} ms; DwmRegisterThumbnail, us: {}; DwmUpdateThumbnailProperties, us: {}",
        thumbs.len(),
        all.elapsed().as_secs_f64() * 1e3,
        Stats(register_us),
        Stats(update_us)
    );
    unsafe {
        let _ = InvalidateRect(Some(overlay), None, true);
    }

    // Keep the labels current, and say when a source size changes.
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(secs) {
        pump(Duration::from_secs(1));
        let mut cells = CELLS.lock().unwrap();
        for (thumb, h, i) in &thumbs {
            let size = unsafe { DwmQueryThumbnailSourceSize(*thumb) }.unwrap_or_default();
            let text = format!("{}\n{}", shown[*i].0, short(*h, size));
            if cells[*i].text != text {
                println!(
                    "{:>5.1}s  {}",
                    start.elapsed().as_secs_f64(),
                    text.replace('\n', " | ")
                );
                cells[*i].text = text;
            }
        }
        drop(cells);
        unsafe {
            let _ = InvalidateRect(Some(overlay), None, false);
        }
    }

    // Clean up.
    for (thumb, ..) in thumbs {
        let _ = unsafe { DwmUnregisterThumbnail(thumb) };
    }
    unsafe {
        let _ = DestroyWindow(overlay);
    }
    // What we started, also what came up too late to be found.
    for h in alt_tab_windows() {
        if !initial.contains(&h)
            && matches!(
                class(h).as_str(),
                "ApplicationFrameWindow" | "CabinetWClass"
            )
        {
            unsafe {
                let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    for h in &ours {
        unsafe {
            let _ = PostMessageW(Some(*h), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
    pump(Duration::from_millis(500));
    if created {
        vd.refresh().unwrap();
        vd.remove(vd.count() - 1, home).unwrap();
    }
    println!("done");
}

fn child() {
    let _h = live_window("child process, OTHER desktop", (500, 300), (560, 380), true);
    pump(Duration::from_secs(600));
}

fn grid(n: usize, screen: (i32, i32)) -> (i32, i32) {
    let n = n.max(1) as i32;
    (1..=n)
        .map(|cols| (cols, (n + cols - 1) / cols))
        .max_by_key(|&(cols, rows)| {
            // The bigger cell, for 16:10 windows.
            let (w, h) = (screen.0 / cols, screen.1 / rows - LABEL);
            (w).min(h * 16 / 10)
        })
        .unwrap()
}

/// `source` scaled into `area`, centred.
fn fit(area: RECT, source: SIZE) -> RECT {
    let (aw, ah) = (area.right - area.left, area.bottom - area.top);
    if source.cx <= 0 || source.cy <= 0 {
        return area;
    }
    let scale = (aw as f64 / source.cx as f64).min(ah as f64 / source.cy as f64);
    let (w, h) = (
        (source.cx as f64 * scale) as i32,
        (source.cy as f64 * scale) as i32,
    );
    let (x, y) = (area.left + (aw - w) / 2, area.top);
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

fn normal_rect(h: HWND) -> RECT {
    let mut p = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    unsafe { GetWindowPlacement(h, &mut p) }.unwrap();
    p.rcNormalPosition
}

fn frame_bounds(h: HWND) -> RECT {
    let mut r = RECT::default();
    let _ = unsafe {
        DwmGetWindowAttribute(
            h,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut r).cast(),
            size_of::<RECT>() as u32,
        )
    };
    r
}

fn cloak(h: HWND) -> u32 {
    let mut c = 0u32;
    let _ = unsafe { DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&raw mut c).cast(), 4) };
    c
}

fn r(r: RECT) -> String {
    format!(
        "{},{} {}x{}",
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top
    )
}

fn describe(h: HWND, vd: &Vd) -> String {
    let mut wr = RECT::default();
    unsafe {
        let _ = GetWindowRect(h, &mut wr);
    }
    format!(
        "{:?} class {} desktop {:?} iconic {} cloaked {} window {} frame {} normal {}",
        h.0,
        class(h),
        vd.place(h),
        unsafe { IsIconic(h) }.as_bool(),
        cloak(h),
        r(wr),
        r(frame_bounds(h)),
        r(normal_rect(h))
    )
}

fn short(h: HWND, size: SIZE) -> String {
    format!(
        "{}{}src {}x{} frame {}",
        if unsafe { IsIconic(h) }.as_bool() {
            "MIN "
        } else {
            ""
        },
        if is_cloaked(h) {
            format!("cloak={} ", cloak(h))
        } else {
            String::new()
        },
        size.cx,
        size.cy,
        r(frame_bounds(h))
    )
}

fn wait_for(f: impl Fn(HWND) -> bool) -> Option<HWND> {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) {
        if let Some(h) = deskgrid_app::window::all().into_iter().find(|h| f(*h)) {
            return Some(h);
        }
        pump(Duration::from_millis(100));
    }
    None
}

fn is_alt_tab(h: HWND) -> bool {
    unsafe {
        let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        IsWindowVisible(h).as_bool()
            && GetWindow(h, GW_OWNER).is_err()
            && ex & WS_EX_TOOLWINDOW.0 == 0
            && !title(h).is_empty()
            // A UWP app's CoreWindow is a top-level window while it's on another desktop.
            && !matches!(
                class(h).as_str(),
                "Progman" | "Shell_TrayWnd" | "WorkerW" | "Windows.UI.Core.CoreWindow"
            )
    }
}

fn alt_tab_windows() -> Vec<HWND> {
    deskgrid_app::window::all()
        .into_iter()
        .filter(|h| is_alt_tab(*h))
        .collect()
}

/// Repaints ten times a second with a counter and a colour that cycles, so a frozen thumbnail shows.
fn live_window(name: &str, at: (i32, i32), size: (i32, i32), show: bool) -> HWND {
    extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe {
            match msg {
                WM_CREATE => {
                    SetTimer(Some(hwnd), 1, 100, None);
                    LRESULT(0)
                }
                WM_TIMER => {
                    let n = GetWindowLongPtrW(hwnd, GWLP_USERDATA) + 1;
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, n);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    LRESULT(0)
                }
                WM_PAINT => {
                    let n = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
                    let mut ps = PAINTSTRUCT::default();
                    let dc = BeginPaint(hwnd, &mut ps);
                    let mut rc = RECT::default();
                    let _ = GetClientRect(hwnd, &mut rc);
                    // Red to green to blue over 6 s.
                    let phase = (n % 60) as f64 / 60.0 * 3.0;
                    let ramp = |x: f64| {
                        ((1.0 - (phase - x).abs().min(3.0 - (phase - x).abs())) * 255.0).max(0.0)
                            as u32
                    };
                    let colour = ramp(0.0) | (ramp(1.0) << 8) | (ramp(2.0) << 16);
                    let brush = CreateSolidBrush(COLORREF(colour));
                    FillRect(dc, &rc, brush);
                    let _ = DeleteObject(brush.into());
                    let font = CreateFontW(
                        120,
                        0,
                        0,
                        0,
                        700,
                        0,
                        0,
                        0,
                        Default::default(),
                        Default::default(),
                        Default::default(),
                        Default::default(),
                        0,
                        w!("Segoe UI"),
                    );
                    let old = SelectObject(dc, font.into());
                    SetBkMode(dc, TRANSPARENT);
                    SetTextColor(dc, COLORREF(0xFFFFFF));
                    let mut text: Vec<u16> =
                        format!("{:.1}", n as f64 / 10.0).encode_utf16().collect();
                    DrawTextW(
                        dc,
                        &mut text,
                        &mut rc,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    );
                    SelectObject(dc, old);
                    let _ = DeleteObject(font.into());
                    let _ = EndPaint(hwnd, &ps);
                    LRESULT(0)
                }
                WM_ERASEBKGND => LRESULT(1),
                WM_CLOSE => {
                    let _ = DestroyWindow(hwnd);
                    LRESULT(0)
                }
                _ => DefWindowProcW(hwnd, msg, wp, lp),
            }
        }
    }
    unsafe {
        let instance = GetModuleHandleW(None).unwrap().into();
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: w!("thumbs-live"),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap(),
            ..Default::default()
        };
        RegisterClassW(&class);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("thumbs-live"),
            &HSTRING::from(name),
            WS_OVERLAPPEDWINDOW,
            at.0,
            at.1,
            size.0,
            size.1,
            None,
            None,
            Some(instance),
            None,
        )
        .unwrap();
        let _ = ShowWindow(
            hwnd,
            if show {
                SW_SHOWNOACTIVATE
            } else {
                SW_SHOWMINNOACTIVE
            },
        );
        hwnd
    }
}

/// Full screen, topmost, dark; draws the labels and the outline of each thumbnail's place.
fn overlay(screen: (i32, i32)) -> HWND {
    extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe {
            match msg {
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    let dc = BeginPaint(hwnd, &mut ps);
                    let mut rc = RECT::default();
                    let _ = GetClientRect(hwnd, &mut rc);
                    let bg = CreateSolidBrush(COLORREF(0x202020));
                    FillRect(dc, &rc, bg);
                    let _ = DeleteObject(bg.into());
                    let slot = CreateSolidBrush(COLORREF(0x804000));
                    let edge = CreateSolidBrush(COLORREF(0x00C0FF));
                    let font = CreateFontW(
                        15,
                        0,
                        0,
                        0,
                        400,
                        0,
                        0,
                        0,
                        Default::default(),
                        Default::default(),
                        Default::default(),
                        Default::default(),
                        0,
                        w!("Segoe UI"),
                    );
                    let old = SelectObject(dc, font.into());
                    SetBkMode(dc, TRANSPARENT);
                    SetTextColor(dc, COLORREF(0xF0F0F0));
                    for cell in CELLS.lock().unwrap().iter() {
                        // Dark blue where the thumbnail goes: blank thumbnails show as that.
                        FillRect(dc, &cell.thumb, slot);
                        FrameRect(dc, &cell.rect, edge);
                        let mut t = RECT {
                            left: cell.rect.left + 4,
                            top: cell.rect.top + 2,
                            right: cell.rect.right - 4,
                            bottom: cell.rect.top + LABEL,
                        };
                        let mut text: Vec<u16> = cell.text.encode_utf16().collect();
                        DrawTextW(
                            dc,
                            &mut text,
                            &mut t,
                            DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS,
                        );
                    }
                    SelectObject(dc, old);
                    let _ = DeleteObject(font.into());
                    let _ = DeleteObject(slot.into());
                    let _ = DeleteObject(edge.into());
                    let _ = EndPaint(hwnd, &ps);
                    LRESULT(0)
                }
                WM_ERASEBKGND => LRESULT(1),
                _ => DefWindowProcW(hwnd, msg, wp, lp),
            }
        }
    }
    unsafe {
        let instance = GetModuleHandleW(None).unwrap().into();
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: w!("thumbs-overview"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("thumbs-overview"),
            w!("thumbs overview"),
            WS_POPUP,
            0,
            0,
            screen.0,
            screen.1,
            None,
            None,
            Some(instance),
            None,
        )
        .unwrap();
        let _ = ShowWindow(hwnd, SW_SHOW);
        hwnd
    }
}
