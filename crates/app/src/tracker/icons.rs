//! Fetches windows' icons, on a thread of its own because some have to be asked for and the shell
//! takes its time, too.

use std::{
    ffi::c_void,
    sync::mpsc::{self, Sender},
};

use deskgrid_core::WindowId;
use deskgrid_ipc::Icon;
use deskgrid_tracker::filter::STORE_APP;
use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM, PROPERTYKEY, SIZE, WPARAM},
        Graphics::Gdi::{
            BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BLACK_BRUSH, CreateCompatibleDC,
            DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDIBits, GetObjectW,
            GetStockObject, HBITMAP, HBRUSH, SelectObject, WHITE_BRUSH,
        },
        Storage::Packaging::Appx::GetApplicationUserModelId,
        System::{
            Com::{
                COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree,
                StructuredStorage::PropVariantToStringAlloc,
            },
            Threading::{
                OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                QueryFullProcessImageNameW,
            },
        },
        UI::{
            Shell::{
                ExtractIconExW, FOLDERID_AppsFolder, IShellItemImageFactory, KF_FLAG_DONT_VERIFY,
                PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow},
                SHCreateItemInKnownFolder, SIIGBF_ICONONLY,
            },
            WindowsAndMessaging::{
                DI_NORMAL, DestroyIcon, DrawIconEx, GCLP_HICON, GCLP_HICONSM, GetClassLongPtrW,
                GetIconInfo, HICON, ICON_BIG, ICON_SMALL, ICON_SMALL2, ICONINFO, SMTO_ABORTIFHUNG,
                SMTO_BLOCK, SendMessageTimeoutW, WM_GETICON,
            },
        },
    },
    core::{GUID, HSTRING, PWSTR, Result},
};

use crate::{
    system::Bitmap,
    window::{class, hwnd, process},
};

/// Larger ones are drawn at this size: the minimap needs 12 pixels at 100%.
const MAX_SIZE: i32 = 64;
const PACKAGE_LOGO: i32 = 32;
/// For a program to answer. Only the first time: afterwards it isn't asked the other questions.
const TIMEOUT_MS: u32 = 200;

const APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
    pid: 5,
};

/// Ends with the sender. `done` is called on the thread.
pub fn start(
    done: impl Fn(WindowId, Option<Icon>) + Send + 'static,
) -> std::io::Result<Sender<WindowId>> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("window icons".into())
        .spawn(move || {
            if let Err(e) = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok() } {
                log::error!("icons: COM: {e}");
            }
            for window in rx {
                let icon = fetch(hwnd(window));
                if icon.is_none() {
                    log::debug!("no icon for {}", class(hwnd(window)));
                }
                done(window, icon);
            }
        })?;
    Ok(tx)
}

fn fetch(window: HWND) -> Option<Icon> {
    if class(window) == STORE_APP {
        // Its process is the same for all Store apps.
        return package_logo(&window_app_id(window)?);
    }
    own_icon(window)
        .and_then(convert)
        .or_else(|| package_logo(&process_app_id(process(window))?))
        .or_else(|| exe_icon(process(window)))
}

/// What the window says its icon is.
fn own_icon(window: HWND) -> Option<HICON> {
    // `None` if it doesn't answer.
    let ask = |kind: u32| {
        let mut icon = 0;
        let answered = unsafe {
            SendMessageTimeoutW(
                window,
                WM_GETICON,
                WPARAM(kind as usize),
                LPARAM(0),
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                TIMEOUT_MS,
                Some(&mut icon),
            )
        };
        (answered.0 != 0).then_some(icon)
    };
    let of_class = |which| unsafe { GetClassLongPtrW(window, which) };
    let mut icon = ask(ICON_BIG);
    let answers = icon.is_some();
    if matches!(icon, None | Some(0)) {
        icon = Some(of_class(GCLP_HICON));
    }
    for kind in [ICON_SMALL2, ICON_SMALL] {
        if answers && icon == Some(0) {
            icon = ask(kind);
        }
    }
    if matches!(icon, None | Some(0)) {
        icon = Some(of_class(GCLP_HICONSM));
    }
    icon.filter(|i| *i != 0).map(|i| HICON(i as *mut c_void))
}

/// The app's entry in the Start menu, for Store apps.
fn package_logo(app_id: &HSTRING) -> Option<Icon> {
    let image = || -> Result<HBITMAP> {
        unsafe {
            let item: IShellItemImageFactory =
                SHCreateItemInKnownFolder(&FOLDERID_AppsFolder, KF_FLAG_DONT_VERIFY, app_id)?;
            let size = SIZE {
                cx: PACKAGE_LOGO,
                cy: PACKAGE_LOGO,
            };
            item.GetImage(size, SIIGBF_ICONONLY)
        }
    };
    let bitmap = image()
        .inspect_err(|e| log::debug!("logo of {app_id}: {e}"))
        .ok()?;
    let icon = read(bitmap);
    let _ = unsafe { DeleteObject(bitmap.into()) };
    icon
}

fn window_app_id(window: HWND) -> Option<HSTRING> {
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(window).ok()?;
        let value = store.GetValue(&APP_USER_MODEL_ID).ok()?;
        let text = PropVariantToStringAlloc(&value).ok()?;
        let id = HSTRING::from_wide(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        (!id.is_empty()).then_some(id)
    }
}

fn with_process<T>(pid: u32, f: impl FnOnce(windows::Win32::Foundation::HANDLE) -> T) -> Option<T> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let result = f(process);
    let _ = unsafe { CloseHandle(process) };
    Some(result)
}

/// Only programs that come as a package have one.
fn process_app_id(pid: u32) -> Option<HSTRING> {
    with_process(pid, |process| {
        let mut id = [0; 256];
        let mut len = id.len() as u32;
        let text = PWSTR(id.as_mut_ptr());
        unsafe { GetApplicationUserModelId(process, &mut len, Some(text)) }
            .ok()
            .ok()?;
        // Counts the zero at the end.
        Some(HSTRING::from_wide(
            id.get(..(len as usize).checked_sub(1)?)?,
        ))
    })?
}

fn exe_icon(pid: u32) -> Option<Icon> {
    let path = with_process(pid, |process| {
        let mut path = [0; 1024];
        let mut len = path.len() as u32;
        let text = PWSTR(path.as_mut_ptr());
        unsafe { QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, text, &mut len) }.ok()?;
        Some(HSTRING::from_wide(path.get(..len as usize)?))
    })??;
    let mut icon = HICON::default();
    unsafe { ExtractIconExW(&path, 0, Some(&mut icon), None, 1) };
    if icon.is_invalid() {
        return None;
    }
    let converted = convert(icon);
    let _ = unsafe { DestroyIcon(icon) };
    converted
}

/// Draws it on black and on white: the difference is the transparency, whatever kind of icon it is.
fn convert(icon: HICON) -> Option<Icon> {
    let size = size(icon)?;
    let draw = |brush| -> Result<Vec<u32>> {
        let mut bitmap = Bitmap::new(size, size)?;
        unsafe {
            let dc = CreateCompatibleDC(None);
            let old = SelectObject(dc, bitmap.handle().into());
            let brush = HBRUSH(GetStockObject(brush).0);
            // The brush is used as a background to avoid flicker, which is just what's needed.
            let drawn = DrawIconEx(dc, 0, 0, icon, size, size, 0, Some(brush), DI_NORMAL);
            let _ = GdiFlush();
            SelectObject(dc, old);
            let _ = DeleteDC(dc);
            drawn?;
        }
        Ok(bitmap.pixels().to_vec())
    };
    let (black, white) = (draw(BLACK_BRUSH).ok()?, draw(WHITE_BRUSH).ok()?);
    let pixels = black.iter().zip(&white).flat_map(|(black, white)| {
        let [_, r, g, b] = black.to_be_bytes();
        let [_, _, on_white, _] = white.to_be_bytes();
        straight([r, g, b], 255 - on_white.saturating_sub(g))
    });
    Icon::new(size as u16, size as u16, pixels.collect())
}

fn size(icon: HICON) -> Option<i32> {
    let mut info = ICONINFO::default();
    unsafe { GetIconInfo(icon, &mut info) }.ok()?;
    // The mask always exists. Its height is double if there's no colour.
    let size = describe(info.hbmMask).map(|b| b.bmWidth);
    for bitmap in [info.hbmMask, info.hbmColor] {
        let _ = unsafe { DeleteObject(bitmap.into()) };
    }
    size.filter(|s| *s > 0).map(|s| s.min(MAX_SIZE))
}

fn describe(bitmap: HBITMAP) -> Option<BITMAP> {
    let mut info = BITMAP::default();
    let to = (&raw mut info).cast();
    let written = unsafe { GetObjectW(bitmap.into(), size_of::<BITMAP>() as i32, Some(to)) };
    (written != 0).then_some(info)
}

/// The shell's pictures have premultiplied alpha.
fn read(bitmap: HBITMAP) -> Option<Icon> {
    let BITMAP {
        bmWidth: width,
        bmHeight: height,
        ..
    } = describe(bitmap)?;
    let len = usize::try_from(width).ok()? * usize::try_from(height).ok()?;
    if len > 256 * 256 {
        return None;
    }
    let mut pixels = vec![0u32; len];
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height, // negative: top row first
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let rows = unsafe {
        let dc = CreateCompatibleDC(None);
        let to = Some(pixels.as_mut_ptr().cast());
        let rows = GetDIBits(dc, bitmap, 0, height as u32, to, &mut info, DIB_RGB_COLORS);
        let _ = DeleteDC(dc);
        rows
    };
    if rows != height {
        return None;
    }
    let rgba = pixels.iter().flat_map(|pixel| {
        let [a, r, g, b] = pixel.to_be_bytes();
        straight([r, g, b], a)
    });
    Icon::new(width as u16, height as u16, rgba.collect())
}

/// From premultiplied alpha to RGBA with straight alpha.
fn straight(rgb: [u8; 3], alpha: u8) -> [u8; 4] {
    let a = u32::from(alpha);
    let [r, g, b] = rgb.map(|c| {
        (u32::from(c) * 255 + a / 2)
            .checked_div(a)
            .unwrap_or(0)
            .min(255)
    });
    [r as u8, g as u8, b as u8, alpha]
}
