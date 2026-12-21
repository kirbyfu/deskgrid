//! Our own wallpaper, drawn behind the desktop icons: a child window of Progman, below
//! SHELLDLL_DefView, showing one of several images decoded ahead of time.
//!
//! Progman is `WS_EX_NOREDIRECTIONBITMAP` on 24H2+, so a plain GDI child would have nothing to
//! draw into. Variants:
//! - `gdi`: a layered child, `UpdateLayeredWindow` from a DIB per desktop (system memory).
//! - `dcomp`: a `WS_EX_NOREDIRECTIONBITMAP` child with DirectComposition, one surface per desktop
//!   (video memory on a real GPU); a switch only changes the visual's content.

use std::sync::mpsc;

use windows::{
    Win32::{
        Foundation::{HMODULE, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::*,
            DirectComposition::*,
            Dxgi::{Common::*, IDXGIDevice},
            Gdi::*,
            Imaging::*,
        },
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            },
            LibraryLoader::GetModuleHandleW,
        },
        UI::WindowsAndMessaging::*,
    },
    core::{HSTRING, Interface, Result, w},
};

use crate::record::now;

const WM_SHOW: u32 = WM_APP + 1;

pub struct Own {
    hwnd: HWND,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Decodes `path` and scales it to fill `w` x `h` (cropping the middle), premultiplied BGRA.
pub fn decode(path: &str, w: u32, h: u32) -> Result<Vec<u8>> {
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let decoder = wic.CreateDecoderFromFilename(
            &HSTRING::from(path),
            None,
            windows::Win32::Foundation::GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )?;
        let frame = decoder.GetFrame(0)?;
        let (mut iw, mut ih) = (0, 0);
        frame.GetSize(&mut iw, &mut ih)?;
        let scale = (w as f64 / iw as f64).max(h as f64 / ih as f64);
        let (sw, sh) = (
            ((iw as f64 * scale).round() as u32).max(w),
            ((ih as f64 * scale).round() as u32).max(h),
        );
        let scaler = wic.CreateBitmapScaler()?;
        scaler.Initialize(&frame, sw, sh, WICBitmapInterpolationModeHighQualityCubic)?;
        let converter = wic.CreateFormatConverter()?;
        converter.Initialize(
            &scaler,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let rect = WICRect {
            X: ((sw - w) / 2) as i32,
            Y: ((sh - h) / 2) as i32,
            Width: w as i32,
            Height: h as i32,
        };
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        converter.CopyPixels(&rect, w * 4, &mut pixels)?;
        Ok(pixels)
    }
}

enum Drawer {
    Gdi {
        dcs: Vec<HDC>,
        size: SIZE,
    },
    Dcomp {
        device: IDCompositionDevice,
        _target: IDCompositionTarget,
        /// One per monitor.
        visuals: Vec<IDCompositionVisual>,
        /// [desktop][monitor]
        surfaces: Vec<Vec<IDCompositionSurface>>,
    },
}

impl Drawer {
    fn show(&self, hwnd: HWND, i: usize) {
        unsafe {
            match self {
                Drawer::Gdi { dcs, size } => {
                    let blend = BLENDFUNCTION {
                        BlendOp: AC_SRC_OVER as u8,
                        SourceConstantAlpha: 255,
                        AlphaFormat: AC_SRC_ALPHA as u8,
                        ..Default::default()
                    };
                    let origin = POINT::default();
                    UpdateLayeredWindow(
                        hwnd,
                        None,
                        None,
                        Some(size),
                        Some(dcs[i]),
                        Some(&origin),
                        Default::default(),
                        Some(&blend),
                        ULW_ALPHA,
                    )
                    .unwrap();
                }
                Drawer::Dcomp {
                    device,
                    visuals,
                    surfaces,
                    ..
                } => {
                    // All monitors change in one commit, so in the same frame.
                    for (v, s) in visuals.iter().zip(&surfaces[i]) {
                        v.SetContent(s).unwrap();
                    }
                    device.Commit().unwrap();
                }
            }
        }
    }
}

/// How long each swap took on the window's thread, µs.
pub static SHOW_US: std::sync::Mutex<Vec<f64>> = std::sync::Mutex::new(Vec::new());

thread_local! {
    static DRAWER: std::cell::RefCell<Option<Drawer>> = const { std::cell::RefCell::new(None) };
}

extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SHOW => {
            let t = now();
            DRAWER.with(|d| {
                if let Some(d) = &*d.borrow() {
                    d.show(hwnd, wp.0)
                }
            });
            SHOW_US.lock().unwrap().push((now() - t) * 1000.0);
            LRESULT(0)
        }
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

impl Own {
    pub fn new(images: &[&str], variant: &str) -> Result<Self> {
        let images: Vec<String> = images.iter().map(|s| s.to_string()).collect();
        let variant = variant.to_string();
        let (tx, rx) = mpsc::channel();
        // A thread of its own that does nothing but pump: Explorer sends messages to the window.
        let thread = std::thread::spawn(move || {
            let made = (|| unsafe {
                CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
                let progman = FindWindowW(w!("Progman"), None)?;
                if std::env::args().any(|a| a == "052c") {
                    // What wallpaper engines send: Explorer then draws its wallpaper in a WorkerW.
                    let mut r = 0;
                    SendMessageTimeoutW(
                        progman,
                        0x052C,
                        WPARAM(0xD),
                        LPARAM(1),
                        SMTO_NORMAL,
                        1000,
                        Some(&mut r),
                    );
                }
                let (w, h) = (
                    GetSystemMetrics(SM_CXVIRTUALSCREEN),
                    GetSystemMetrics(SM_CYVIRTUALSCREEN),
                );
                let monitors = monitors(w, h);
                let t = now();
                // pixels[desktop][monitor]; a desktop's entry is "image" or "image+image+...".
                let pixels: Vec<Vec<Vec<u8>>> = images
                    .iter()
                    .map(|spec| {
                        let parts: Vec<&str> = spec.split('+').collect();
                        monitors
                            .iter()
                            .enumerate()
                            .map(|(m, r)| decode(parts[m % parts.len()], r.2, r.3))
                            .collect::<Result<Vec<_>>>()
                    })
                    .collect::<Result<_>>()?;
                println!(
                    "decoded {} desktops x {} monitors {monitors:?} in {:.0} ms",
                    pixels.len(),
                    monitors.len(),
                    now() - t
                );
                let instance = GetModuleHandleW(None)?.into();
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(proc),
                    hInstance: instance,
                    lpszClassName: w!("deskgrid-wallpaper"),
                    ..Default::default()
                });
                let ex = if variant == "dcomp" {
                    WS_EX_NOREDIRECTIONBITMAP
                } else {
                    WS_EX_LAYERED
                };
                let hwnd = CreateWindowExW(
                    ex | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                    w!("deskgrid-wallpaper"),
                    w!(""),
                    WS_POPUP,
                    0,
                    0,
                    w,
                    h,
                    None,
                    None,
                    Some(instance),
                    None,
                )
                .inspect_err(|e| println!("CreateWindowExW: {e}"))?;
                // Creating it with Progman as the parent fails across processes; reparenting works.
                SetWindowLongW(hwnd, GWL_STYLE, (WS_CHILD | WS_CLIPSIBLINGS).0 as i32);
                SetParent(hwnd, Some(progman)).inspect_err(|e| println!("SetParent: {e}"))?;
                let _ = ShowWindow(hwnd, SW_SHOWNA);
                if let Ok(worker) = FindWindowExW(Some(progman), None, w!("WorkerW"), None) {
                    // Keep Explorer's wallpaper below ours.
                    let _ = SetWindowPos(
                        worker,
                        Some(HWND_BOTTOM),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
                println!(
                    "window {:?}, parent {:?}",
                    hwnd.0,
                    GetParent(hwnd).map(|p| p.0)
                );
                let defview = FindWindowExW(Some(progman), None, w!("SHELLDLL_DefView"), None)?;
                SetWindowPos(
                    hwnd,
                    Some(defview),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )
                .inspect_err(|e| println!("SetWindowPos: {e}"))?;
                let drawer = if variant == "dcomp" {
                    dcomp(hwnd, &monitors, &pixels)?
                } else {
                    let whole: Vec<Vec<u8>> = pixels
                        .iter()
                        .map(|d| compose(w as u32, h as u32, &monitors, d))
                        .collect();
                    gdi(w, h, &whole).inspect_err(|e| println!("gdi: {e}"))?
                };
                drawer.show(hwnd, 0);
                DRAWER.with(|d| *d.borrow_mut() = Some(drawer));
                Ok::<_, windows::core::Error>(hwnd)
            })();
            let ok = made.is_ok();
            let _ = tx.send(made.map(|h| h.0 as usize));
            if ok {
                let mut msg = MSG::default();
                while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
                    unsafe { DispatchMessageW(&msg) };
                }
            }
        });
        let hwnd = HWND(rx.recv().unwrap()? as _);
        Ok(Self {
            hwnd,
            thread: Some(thread),
        })
    }

    /// Shows desktop `i`'s picture. Returns at once; the window's thread draws it.
    pub fn show(&self, i: usize) {
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_SHOW, WPARAM(i), LPARAM(0));
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }
}

impl Drop for Own {
    fn drop(&mut self) {
        unsafe {
            // DestroyWindow has to come from the window's own thread.
            let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        let _ = self.thread.take();
    }
}

unsafe fn gdi(w: i32, h: i32, pixels: &[Vec<u8>]) -> Result<Drawer> {
    unsafe {
        let screen = GetDC(None);
        let mut dcs = Vec::new();
        for p in pixels {
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
            std::ptr::copy_nonoverlapping(p.as_ptr(), bits.cast::<u8>(), p.len());
            let dc = CreateCompatibleDC(Some(screen));
            SelectObject(dc, bitmap.into());
            dcs.push(dc);
        }
        ReleaseDC(None, screen);
        Ok(Drawer::Gdi {
            dcs,
            size: SIZE { cx: w, cy: h },
        })
    }
}

/// Monitor rects relative to the virtual screen: (x, y, w, h). With the argument `split`, the
/// screen is cut into two halves, standing in for two monitors.
fn monitors(w: i32, h: i32) -> Vec<(i32, i32, u32, u32)> {
    if std::env::args().any(|a| a == "split") {
        let half = w / 2;
        return vec![
            (0, 0, half as u32, h as u32),
            (half, 0, (w - half) as u32, h as u32),
        ];
    }
    let mut out: Vec<(i32, i32, u32, u32)> = Vec::new();
    extern "system" fn each(
        m: HMONITOR,
        _: HDC,
        _: *mut windows::Win32::Foundation::RECT,
        data: LPARAM,
    ) -> windows::core::BOOL {
        let out = unsafe { &mut *(data.0 as *mut Vec<(i32, i32, u32, u32)>) };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = unsafe { GetMonitorInfoW(m, &mut info) };
        let r = info.rcMonitor;
        out.push((
            r.left,
            r.top,
            (r.right - r.left) as u32,
            (r.bottom - r.top) as u32,
        ));
        true.into()
    }
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut out as *mut _ as isize));
        let (x0, y0) = (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
        );
        for m in &mut out {
            m.0 -= x0;
            m.1 -= y0;
        }
    }
    out
}

/// One picture of the whole virtual screen from per-monitor pictures (what Span mode would need).
fn compose(w: u32, h: u32, monitors: &[(i32, i32, u32, u32)], parts: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![0u8; (w * h * 4) as usize];
    for (m, p) in monitors.iter().zip(parts) {
        for row in 0..m.3 {
            let src = &p[(row * m.2 * 4) as usize..((row + 1) * m.2 * 4) as usize];
            let at = (((m.1 as u32 + row) * w + m.0 as u32) * 4) as usize;
            out[at..at + src.len()].copy_from_slice(src);
        }
    }
    out
}

unsafe fn dcomp(
    hwnd: HWND,
    monitors: &[(i32, i32, u32, u32)],
    pixels: &[Vec<Vec<u8>>],
) -> Result<Drawer> {
    unsafe {
        let mut d3d = None;
        let mut context = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut d3d),
            None,
            Some(&mut context),
        )?;
        let (d3d, context) = (d3d.unwrap(), context.unwrap());
        let dxgi: IDXGIDevice = d3d.cast()?;
        let device: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
        let target = device.CreateTargetForHwnd(hwnd, false)?;
        let root = device.CreateVisual()?;
        target.SetRoot(&root)?;
        let mut visuals = Vec::new();
        for m in monitors {
            let v = device.CreateVisual()?;
            v.SetOffsetX2(m.0 as f32)?;
            v.SetOffsetY2(m.1 as f32)?;
            root.AddVisual(&v, true, None)?;
            visuals.push(v);
        }
        let mut surfaces = Vec::new();
        for desktop in pixels {
            let mut row = Vec::new();
            for (m, p) in monitors.iter().zip(desktop) {
                let (w, h) = (m.2, m.3);
                let surface = device.CreateSurface(
                    w,
                    h,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_ALPHA_MODE_IGNORE,
                )?;
                let mut offset = POINT::default();
                let texture: ID3D11Texture2D = surface.BeginDraw(None, &mut offset)?;
                let rect = D3D11_BOX {
                    left: offset.x as u32,
                    top: offset.y as u32,
                    front: 0,
                    right: offset.x as u32 + w,
                    bottom: offset.y as u32 + h,
                    back: 1,
                };
                context.UpdateSubresource(&texture, 0, Some(&rect), p.as_ptr().cast(), w * 4, 0);
                surface.EndDraw()?;
                row.push(surface);
            }
            surfaces.push(row);
        }
        Ok(Drawer::Dcomp {
            device,
            _target: target,
            visuals,
            surfaces,
        })
    }
}
