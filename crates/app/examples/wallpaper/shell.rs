//! The parts of Windows' private desktop interfaces this spike needs, including the per-desktop
//! wallpaper (slots as in `src/vd/raw.rs`, checked against the same build).

use std::ffi::c_void;

use windows::{
    Win32::{
        Foundation::HWND,
        System::Com::{CLSCTX_LOCAL_SERVER, CoCreateInstance, IServiceProvider},
    },
    core::{GUID, HSTRING, IUnknown, Interface, Result},
};

type Raw = *mut c_void;

const CLSID_SHELL: GUID = GUID::from_u128(0xC2F03A33_21F5_47FA_B4BB_156362A2F239);
const SID_MANAGER: GUID = GUID::from_u128(0xC5E0CDCA_7B6E_41B2_9FC4_D93975CC467B);
const IID_MANAGER: GUID = GUID::from_u128(0x53F5CA0B_158F_4124_900C_057158060B27);
const IID_DESKTOP: GUID = GUID::from_u128(0x3F07F4BE_B107_441A_AF0F_39D82529072C);
const IID_VIEWS: GUID = GUID::from_u128(0x1841C6D7_4F9D_42C0_AF41_8747538F10E5);

macro_rules! call {
    ($object:expr, $slot:expr $(, $arg:expr => $ty:ty)*) => {{
        let this = $object.as_raw();
        let method: unsafe extern "system" fn(*mut c_void $(, $ty)*) -> windows::core::HRESULT =
            std::mem::transmute(*(*(this as *const *const usize)).add($slot));
        method(this $(, $arg)*)
    }};
}

pub struct Shell {
    manager: IUnknown,
    views: IUnknown,
}

impl Shell {
    pub fn connect() -> Result<Self> {
        let provider: IServiceProvider =
            unsafe { CoCreateInstance(&CLSID_SHELL, None, CLSCTX_LOCAL_SERVER)? };
        let query = |service: GUID, interface: GUID| unsafe {
            let mut out: Raw = std::ptr::null_mut();
            call!(&provider, 3, &service => *const GUID, &interface => *const GUID, &mut out => *mut Raw)
                .ok()?;
            Ok::<_, windows::core::Error>(IUnknown::from_raw(out))
        };
        Ok(Self {
            manager: query(SID_MANAGER, IID_MANAGER)?,
            views: query(IID_VIEWS, IID_VIEWS)?,
        })
    }

    pub fn desktops(&self) -> Result<Vec<IUnknown>> {
        unsafe {
            let mut out: Raw = std::ptr::null_mut();
            call!(&self.manager, 7, &mut out => *mut Raw).ok()?;
            let array = IUnknown::from_raw(out);
            let mut n = 0u32;
            call!(&array, 3, &mut n => *mut u32).ok()?;
            (0..n)
                .map(|i| {
                    let mut out: Raw = std::ptr::null_mut();
                    call!(&array, 4, i => u32, &IID_DESKTOP => *const GUID, &mut out => *mut Raw)
                        .ok()?;
                    Ok(IUnknown::from_raw(out))
                })
                .collect()
        }
    }

    /// Without animation.
    pub fn switch(&self, to: &IUnknown) -> Result<()> {
        unsafe { call!(&self.manager, 9, to.as_raw() => Raw).ok() }
    }

    /// `IVirtualDesktopManagerInternal::SetDesktopWallpaper`.
    pub fn set_wallpaper(&self, desktop: &IUnknown, path: &str) -> Result<()> {
        let path = HSTRING::from(path);
        unsafe {
            let raw: Raw = std::mem::transmute_copy(&path);
            call!(&self.manager, 17, desktop.as_raw() => Raw, raw => Raw).ok()
        }
    }

    /// `UpdateWallpaperPathForAllDesktops`.
    pub fn set_wallpaper_all(&self, path: &str) -> Result<()> {
        let path = HSTRING::from(path);
        unsafe {
            let raw: Raw = std::mem::transmute_copy(&path);
            call!(&self.manager, 18, raw => Raw).ok()
        }
    }

    pub fn move_window(&self, hwnd: HWND, to: &IUnknown) -> Result<()> {
        unsafe {
            let mut out: Raw = std::ptr::null_mut();
            call!(&self.views, 6, hwnd => HWND, &mut out => *mut Raw).ok()?;
            let view = IUnknown::from_raw(out);
            call!(&self.manager, 4, view.as_raw() => Raw, to.as_raw() => Raw).ok()
        }
    }
}

/// `IVirtualDesktop::GetWallpaperPath`.
pub fn wallpaper(desktop: &IUnknown) -> Result<String> {
    unsafe {
        let mut out: Raw = std::ptr::null_mut();
        call!(desktop, 6, &mut out => *mut Raw).ok()?;
        let path: HSTRING = std::mem::transmute(out);
        Ok(path.to_string())
    }
}
