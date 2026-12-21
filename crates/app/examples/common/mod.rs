//! Shared by the diagnostics: test windows, key presses, timing.
#![allow(dead_code)]

pub mod watch;

use std::time::{Duration, Instant};

use deskgrid_core::hotkey::{Hotkey, Mods};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, PAINTSTRUCT,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Input::KeyboardAndMouse::{
                INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
                KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_CONTROL,
                VK_LWIN, VK_MENU, VK_SHIFT,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{HSTRING, Result, w},
};

pub fn title(hwnd: HWND) -> String {
    let mut buf = [0; 200];
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..len])
}

pub fn set_title(hwnd: HWND, title: &str) {
    let _ = unsafe { SetWindowTextW(hwnd, &HSTRING::from(title)) };
}

/// Runs this thread's message loop for a while.
pub fn pump(time: Duration) {
    let start = Instant::now();
    loop {
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe { DispatchMessageW(&msg) };
        }
        if start.elapsed() >= time {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Runs `f`, which creates windows, on a thread of its own that then keeps their message loop
/// going. Windows are passed back as plain numbers.
pub fn on_window_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
        pump(Duration::MAX);
    });
    rx.recv().unwrap()
}

/// A titled window filled with one colour (0xBBGGRR).
pub fn window(name: &str, colour: u32, at: (i32, i32), size: (i32, i32)) -> Result<HWND> {
    extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe {
            match msg {
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    let dc = BeginPaint(hwnd, &mut ps);
                    let mut r = RECT::default();
                    let _ = GetClientRect(hwnd, &mut r);
                    let colour = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as u32;
                    let brush = CreateSolidBrush(COLORREF(colour));
                    FillRect(dc, &r, brush);
                    let _ = DeleteObject(brush.into());
                    let _ = EndPaint(hwnd, &ps);
                    LRESULT(0)
                }
                WM_ERASEBKGND => LRESULT(1),
                _ => DefWindowProcW(hwnd, msg, wp, lp),
            }
        }
    }
    unsafe {
        let instance = GetModuleHandleW(None)?.into();
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: w!("deskgrid-test"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("deskgrid-test"),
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
        )?;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, colour as isize);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        Ok(hwnd)
    }
}

fn input(vk: u16, up: bool) -> INPUT {
    // Navigation keys; without the flag they'd be those of the numeric keypad.
    let extended = matches!(vk, 0x21..=0x28 | 0x2d | 0x2e | 0x5b | 0x5c);
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}

pub fn modifier_keys(hotkey: Hotkey) -> Vec<u16> {
    [
        (Mods::WIN, VK_LWIN),
        (Mods::CTRL, VK_CONTROL),
        (Mods::ALT, VK_MENU),
        (Mods::SHIFT, VK_SHIFT),
    ]
    .into_iter()
    .filter(|(m, _)| hotkey.mods().contains(*m))
    .map(|(_, vk)| vk.0)
    .collect()
}

pub fn send_keys(keys: &[(u16, bool)]) {
    let inputs: Vec<INPUT> = keys.iter().map(|&(vk, up)| input(vk, up)).collect();
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
}

/// Presses and releases a combination.
pub fn press(hotkey: Hotkey) {
    let mods = modifier_keys(hotkey);
    let mut keys: Vec<(u16, bool)> = mods.iter().map(|&m| (m, false)).collect();
    keys.extend([(hotkey.vk(), false), (hotkey.vk(), true)]);
    keys.extend(mods.iter().rev().map(|&m| (m, true)));
    send_keys(&keys);
}

pub struct Stats(pub Vec<f64>);

impl std::fmt::Display for Stats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut v = self.0.clone();
        if v.is_empty() {
            return write!(f, "no samples");
        }
        v.sort_by(f64::total_cmp);
        let at = |p: f64| v[((v.len() - 1) as f64 * p).round() as usize];
        write!(
            f,
            "n={} median {:.2} p95 {:.2} max {:.2}",
            v.len(),
            at(0.5),
            at(0.95),
            v[v.len() - 1]
        )
    }
}
