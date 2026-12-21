//! The monitors, with ids that stay the same for the same monitor on the same port.

use deskgrid_core::{Rect, wallpaper::Monitor};
use windows::{
    Win32::{
        Devices::Display::{
            DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
            DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE, DISPLAYCONFIG_PATH_INFO,
            DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo,
            GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
        },
        Foundation::{ERROR_INSUFFICIENT_BUFFER, LPARAM, RECT},
        Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW},
    },
    core::BOOL,
};

fn text(words: &[u16]) -> String {
    let end = words.iter().position(|c| *c == 0).unwrap_or(words.len());
    String::from_utf16_lossy(&words[..end])
}

/// Physical pixels, as this process is aware of each monitor's scaling.
pub fn list() -> Vec<Monitor> {
    match from_display_config() {
        Some(monitors) if !monitors.is_empty() => monitors,
        _ => from_gdi(),
    }
}

fn from_display_config() -> Option<Vec<Monitor>> {
    let (mut paths, mut modes) = (Vec::new(), Vec::new());
    for _ in 0..3 {
        let (mut np, mut nm) = (0, 0);
        unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) }
            .ok()
            .ok()?;
        paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        let e = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut np,
                paths.as_mut_ptr(),
                &mut nm,
                modes.as_mut_ptr(),
                None,
            )
        };
        // The layout can change between the two calls.
        if e == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        e.ok().ok()?;
        paths.truncate(np as usize);
        modes.truncate(nm as usize);
        break;
    }
    let mut monitors: Vec<Monitor> = Vec::new();
    for (n, path) in paths.iter().enumerate() {
        let index = unsafe { path.sourceInfo.Anonymous.modeInfoIdx } as usize;
        let Some(mode) = modes.get(index) else {
            continue;
        };
        if mode.infoType != DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
            continue;
        }
        let source = unsafe { mode.Anonymous.sourceMode };
        let (x, y) = (source.position.x, source.position.y);
        let rect = Rect::new(x, y, x + source.width as i32, y + source.height as i32);
        // Duplicated screens share one picture.
        if monitors.iter().any(|m| m.rect == rect) {
            continue;
        }
        let mut name = DISPLAYCONFIG_TARGET_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                adapterId: path.targetInfo.adapterId,
                id: path.targetInfo.id,
            },
            ..Default::default()
        };
        let named = unsafe { DisplayConfigGetDeviceInfo(&mut name.header) } == 0;
        let id = if named {
            text(&name.monitorDevicePath)
        } else {
            String::new()
        };
        let friendly = if named {
            text(&name.monitorFriendlyDeviceName)
        } else {
            String::new()
        };
        let label = if friendly.is_empty() {
            format!("Display {}", n + 1)
        } else {
            friendly
        };
        monitors.push(Monitor {
            // Without a device path (some remote sessions), the place has to do.
            id: if id.is_empty() {
                format!("display at {x},{y}")
            } else {
                id
            },
            name: label,
            rect,
        });
    }
    Some(monitors)
}

fn from_gdi() -> Vec<Monitor> {
    extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        let out = unsafe { &mut *(data.0 as *mut Vec<Monitor>) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(m, &mut info.monitorInfo) }.as_bool() {
            let r = info.monitorInfo.rcMonitor;
            let device = text(&info.szDevice);
            out.push(Monitor {
                id: format!("gdi:{device}"),
                name: device.trim_start_matches(r"\\.\").to_owned(),
                rect: Rect::new(r.left, r.top, r.right, r.bottom),
            });
        }
        true.into()
    }
    let mut out: Vec<Monitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut out as *mut _ as isize));
    }
    out
}
