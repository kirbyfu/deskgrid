//! Development aid: shows how long each switch took from key press to screen.
//!
//! The end is taken from `DwmFlush`, called as soon as the switch returns: it waits until DWM has
//! presented its next frame, which is the first that can show the new desktop. That's a proxy, not
//! a measurement: it's too early if DWM was already composing that frame without the new windows,
//! and includes the few dozen microseconds until this thread runs again. Nothing of this exists
//! unless `debug.latency_overlay` is on.

use std::{collections::VecDeque, thread, time::Instant};

use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
        Graphics::{
            Dwm::DwmFlush,
            Gdi::{
                AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY, BLENDFUNCTION, CLIP_DEFAULT_PRECIS,
                CreateCompatibleDC, CreateFontW, DEFAULT_CHARSET, DT_CENTER, DT_SINGLELINE,
                DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, GdiFlush, OUT_DEFAULT_PRECIS,
                SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
            },
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::GetDpiForSystem,
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, SPI_GETWORKAREA,
                SW_SHOWNOACTIVATE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, ShowWindow,
                SystemParametersInfoW, ULW_ALPHA, UpdateLayeredWindow, WNDCLASSW, WS_EX_LAYERED,
                WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
            },
        },
    },
    core::{Result, w},
};

use crate::{
    mailbox::{Event, Receiver, Sender, mailbox},
    system::Bitmap,
};

struct Sample {
    pressed: Instant,
    returned: Instant,
}

/// Goes away when dropped.
pub struct Overlay(Sender<Sample>);

impl Overlay {
    pub fn start() -> Result<Self> {
        let (tx, inbox) = mailbox()?;
        thread::Builder::new()
            .name("overlay".into())
            .spawn(move || {
                if let Err(e) = run(inbox) {
                    log::error!("latency overlay: {e}");
                }
            })
            .expect("can't start a thread");
        Ok(Self(tx))
    }

    /// A switch for a key `pressed` then has just `returned`.
    pub fn switched(&self, pressed: Instant, returned: Instant) {
        self.0.send(Sample { pressed, returned });
    }
}

const KEEP: usize = 100;

fn run(mut inbox: Receiver<Sample>) -> Result<()> {
    let window = create_window()?;
    let mut last = VecDeque::new();
    show(window, "press a switch hotkey")?;
    loop {
        match inbox.next(None) {
            Event::Message(sample) => {
                let drawn = match unsafe { DwmFlush() } {
                    Ok(()) => Instant::now(),
                    Err(e) => {
                        log::warn!("DwmFlush: {e}");
                        continue;
                    }
                };
                let ms = |to: Instant| (to - sample.pressed).as_secs_f64() * 1e3;
                let (returned, drawn) = (ms(sample.returned), ms(drawn));
                log::debug!("latency: returned after {returned:.1} ms, drawn after {drawn:.1} ms");
                if last.len() == KEEP {
                    last.pop_front();
                }
                last.push_back(drawn);
                let mut sorted: Vec<f64> = last.iter().copied().collect();
                sorted.sort_by(f64::total_cmp);
                let at = |p: f64| sorted[((sorted.len() - 1) as f64 * p).round() as usize];
                let (median, p95) = (at(0.5), at(0.95));
                show(
                    window,
                    &format!("{drawn:.0} ms    median {median:.0}    p95 {p95:.0}"),
                )?;
            }
            Event::Closed => break,
            Event::Dispatched | Event::Deadline => {}
        }
    }
    unsafe { DestroyWindow(window) }
}

/// Clicks go through it, it never gets the focus, and as a tool window it's on every desktop.
fn create_window() -> Result<HWND> {
    extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }
    unsafe {
        let instance = GetModuleHandleW(None)?.into();
        let name = w!("deskgrid-overlay");
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: name,
            ..Default::default()
        };
        RegisterClassW(&class);
        let ex_style =
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let hwnd = CreateWindowExW(
            ex_style,
            name,
            name,
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )?;
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        Ok(hwnd)
    }
}

fn show(window: HWND, text: &str) -> Result<()> {
    unsafe {
        let scale = |n: i32| n * GetDpiForSystem() as i32 / 96;
        let (width, height) = (scale(260), scale(28));
        let mut bitmap = Bitmap::new(width, height)?;
        let dc = CreateCompatibleDC(None);
        let old_bitmap = SelectObject(dc, bitmap.handle().into());
        let font = CreateFontW(
            -scale(14),
            0,
            0,
            0,
            600,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            0,
            w!("Segoe UI"),
        );
        let old_font = SelectObject(dc, font.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, COLORREF(0xFFFFFF));
        let mut text: Vec<u16> = text.encode_utf16().collect();
        let mut area = RECT {
            right: width,
            bottom: height,
            ..Default::default()
        };
        DrawTextW(
            dc,
            &mut text,
            &mut area,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        let _ = GdiFlush();
        // White on black so far, and GDI leaves the alpha at 0.
        for pixel in bitmap.pixels() {
            *pixel |= 0xFF00_0000;
        }
        let mut work = RECT::default();
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&raw mut work).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let at = POINT {
            x: work.left,
            y: work.top,
        };
        let size = SIZE {
            cx: width,
            cy: height,
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: 200,
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        let result = UpdateLayeredWindow(
            window,
            None,
            Some(&at),
            Some(&size),
            Some(dc),
            Some(&POINT::default()),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
        SelectObject(dc, old_font);
        SelectObject(dc, old_bitmap);
        let _ = DeleteObject(font.into());
        let _ = DeleteDC(dc);
        result
    }
}
