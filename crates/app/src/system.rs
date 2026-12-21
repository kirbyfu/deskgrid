//! Facts about this process and the Windows it runs on, and small helpers.

use std::path::PathBuf;

use deskgrid_core::hotkey::UNASSIGNED_KEY;
use windows::{
    Wdk::System::SystemServices::RtlGetVersion,
    Win32::{
        Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree},
        Graphics::Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
            HBITMAP,
        },
        Security::{
            Authorization::ConvertSidToStringSidW, GetSidSubAuthority, GetSidSubAuthorityCount,
            GetTokenInformation, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER,
            TokenIntegrityLevel, TokenUser,
        },
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree},
            LibraryLoader::{GetModuleHandleW, GetProcAddress},
            Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW},
            RemoteDesktop::ProcessIdToSessionId,
            SystemInformation::{GetSystemWindowsDirectoryW, OSVERSIONINFOW},
            SystemServices::{SECURITY_MANDATORY_HIGH_RID, SECURITY_MANDATORY_MEDIUM_RID},
            Threading::{GetCurrentProcess, GetCurrentProcessId, OpenProcessToken},
        },
        UI::{
            Input::KeyboardAndMouse::{
                INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP,
                SendInput, VIRTUAL_KEY,
            },
            Shell::{AppVisibility, IAppVisibility, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
        },
    },
    core::{GUID, PCSTR, PWSTR, Result, w},
};

/// Build number from the kernel, unaffected by manifest compatibility shims.
pub fn windows_build() -> u32 {
    let mut info = OSVERSIONINFOW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    let _ = unsafe { RtlGetVersion(&mut info) };
    info.dwBuildNumber
}

/// With the number that the monthly updates raise, like `26100.4061`.
pub fn windows_version() -> String {
    let mut revision = 0u32;
    let mut size = size_of_val(&revision) as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"),
            w!("UBR"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut revision).cast()),
            Some(&mut size),
        )
    };
    if let Err(e) = result.ok() {
        log::warn!("Windows' revision: {e}");
    }
    format!("{}.{revision}", windows_build())
}

pub fn session_id() -> Result<u32> {
    let mut id = 0;
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut id)? };
    Ok(id)
}

pub fn integrity_level() -> Result<&'static str> {
    let rid = unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        // u64s so the buffer is aligned for the struct; the SID follows it.
        let mut buf = [0u64; 16];
        let mut len = 0;
        let res = GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buf.as_mut_ptr().cast()),
            size_of_val(&buf) as u32,
            &mut len,
        );
        let _ = CloseHandle(token);
        res?;
        let sid = (*buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        *GetSidSubAuthority(sid, u32::from(*GetSidSubAuthorityCount(sid)) - 1) as i32
    };
    Ok(match rid {
        r if r >= SECURITY_MANDATORY_HIGH_RID => "high",
        r if r >= SECURITY_MANDATORY_MEDIUM_RID => "medium",
        _ => "low",
    })
}

pub fn is_elevated() -> bool {
    integrity_level() == Ok("high")
}

/// Asked of Windows, as users can change their environment variables.
pub fn known_folder(id: &GUID) -> Result<PathBuf> {
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None)?;
        let folder = PathBuf::from(path.to_string()?);
        CoTaskMemFree(Some(path.0.cast()));
        Ok(folder)
    }
}

/// Usually `C:\Windows`.
pub fn windows_folder() -> PathBuf {
    let mut folder = [0; 260];
    let len = unsafe { GetSystemWindowsDirectoryW(Some(&mut folder)) } as usize;
    String::from_utf16_lossy(folder.get(..len).unwrap_or_default()).into()
}

/// The SID of the user this process runs as, like `S-1-5-21-…`.
pub fn user_sid() -> Result<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let mut buf = [0u64; 32];
        let mut len = 0;
        let res = GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            size_of_val(&buf) as u32,
            &mut len,
        );
        let _ = CloseHandle(token);
        res?;
        let sid = (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(sid, &mut text)?;
        let sid = text.to_string()?;
        LocalFree(Some(HLOCAL(text.0.cast())));
        Ok(sid)
    }
}

/// Presses and releases a key that nothing uses. Windows then regards a held Alt or Win as part of
/// a combination, and lets us set the foreground window, as we provided the latest input.
pub fn press_unassigned_key() {
    tap_key(UNASSIGNED_KEY);
}

/// Whether the Start menu is open. Needs COM.
pub fn is_start_open() -> bool {
    let open = || unsafe {
        let shell: IAppVisibility = CoCreateInstance(&AppVisibility, None, CLSCTX_INPROC_SERVER)?;
        shell.IsLauncherVisible()
    };
    open().is_ok_and(|open| open.as_bool())
}

pub fn tap_key(key: u16) {
    let input = |flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(key),
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    let press = [input(KEYBD_EVENT_FLAGS(0)), input(KEYEVENTF_KEYUP)];
    unsafe { SendInput(&press, size_of::<INPUT>() as i32) };
}

/// A string for a fixed-size, zero-terminated field, cut off if it's too long.
pub fn copy_text(to: &mut [u16], text: &str) {
    let Some(last) = to.len().checked_sub(1) else {
        return;
    };
    to.fill(0);
    for (to, c) in to[..last].iter_mut().zip(text.encode_utf16()) {
        *to = c;
    }
}

/// A 32-bit picture whose pixels can be written directly, top row first, as 0xAARRGGBB.
pub struct Bitmap {
    handle: HBITMAP,
    pixels: *mut u32,
    len: usize,
}

impl Bitmap {
    pub fn new(width: i32, height: i32) -> Result<Self> {
        let info = BITMAPINFO {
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
        let mut pixels = std::ptr::null_mut();
        let handle =
            unsafe { CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut pixels, None, 0)? };
        Ok(Self {
            handle,
            pixels: pixels.cast(),
            len: width as usize * height as usize,
        })
    }

    pub fn handle(&self) -> HBITMAP {
        self.handle
    }

    /// After drawing with GDI, call `GdiFlush` first.
    pub fn pixels(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.pixels, self.len) }
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        let _ = unsafe { DeleteObject(self.handle.into()) };
    }
}

/// Makes uxtheme read again whether apps should be dark, which winit asks it for. Windows doesn't
/// do so by itself when the theme changes, and has no documented way to.
pub fn refresh_theme() {
    const REFRESH_IMMERSIVE_COLOR_POLICY_STATE: PCSTR = PCSTR(104 as _);
    unsafe {
        let Ok(uxtheme) = GetModuleHandleW(w!("uxtheme.dll")) else {
            return;
        };
        if let Some(f) = GetProcAddress(uxtheme, REFRESH_IMMERSIVE_COLOR_POLICY_STATE) {
            let refresh: unsafe extern "system" fn() = std::mem::transmute(f);
            refresh();
        }
    }
}
