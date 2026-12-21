//! Windows' private virtual desktop interfaces, as of Windows 11 24H2 (26100.2605) up to at least
//! 26H2 (26300.10251). Checked against Microsoft's symbols, see `docs/spikes/switching.md` in the git history.
//!
//! Methods are called by their position in the vtable. When Microsoft changes an interface it gets
//! a new IID, so [`Shell::connect`] fails rather than calling something else.

use std::ffi::c_void;

use windows::{
    Win32::{
        Foundation::{E_POINTER, HWND},
        System::Com::{CLSCTX_LOCAL_SERVER, CoCreateInstance, CoTaskMemFree, IServiceProvider},
    },
    core::{GUID, IUnknown, Interface, PWSTR, Result},
};

type Raw = *mut c_void;

const CLSID_SHELL: GUID = GUID::from_u128(0xC2F03A33_21F5_47FA_B4BB_156362A2F239);
const SID_MANAGER: GUID = GUID::from_u128(0xC5E0CDCA_7B6E_41B2_9FC4_D93975CC467B);
const IID_MANAGER: GUID = GUID::from_u128(0x53F5CA0B_158F_4124_900C_057158060B27);
const IID_DESKTOP: GUID = GUID::from_u128(0x3F07F4BE_B107_441A_AF0F_39D82529072C);
const IID_VIEWS: GUID = GUID::from_u128(0x1841C6D7_4F9D_42C0_AF41_8747538F10E5);
const SID_PINNED: GUID = GUID::from_u128(0xB5A399E7_1C87_46B8_88E9_FC5747B171BD);
const IID_PINNED: GUID = GUID::from_u128(0x4CE81583_1E4C_4632_A621_07A53543148F);
const SID_NOTIFICATIONS: GUID = GUID::from_u128(0xA501FDEC_4A09_464C_AE4E_1B9C21B84918);
const IID_NOTIFICATIONS: GUID = GUID::from_u128(0x0CD45E71_D927_4F15_8B0A_8FEF525337BF);

/// Positions in the vtables. 0 to 2 are always `IUnknown`.
mod slot {
    // IVirtualDesktopManagerInternal
    pub const GET_COUNT: usize = 3;
    pub const MOVE_VIEW_TO_DESKTOP: usize = 4;
    pub const GET_CURRENT_DESKTOP: usize = 6;
    pub const GET_DESKTOPS: usize = 7;
    pub const SWITCH_DESKTOP: usize = 9;
    pub const CREATE_DESKTOP: usize = 11;
    pub const REMOVE_DESKTOP: usize = 13;
    pub const SET_DESKTOP_WALLPAPER: usize = 17;
    // IVirtualDesktop
    pub const DESKTOP_GET_ID: usize = 4;
    // IApplicationViewCollection
    pub const GET_VIEW_FOR_HWND: usize = 6;
    // IApplicationView
    pub const VIEW_SWITCH_TO: usize = 7;
    pub const VIEW_GET_WINDOW: usize = 9;
    pub const VIEW_GET_APP_ID: usize = 17;
    pub const VIEW_GET_DESKTOP_ID: usize = 25;
    // IVirtualDesktopPinnedApps
    pub const UNPIN_APP: usize = 5;
    pub const PIN_VIEW: usize = 7;
    pub const UNPIN_VIEW: usize = 8;
    // IVirtualDesktopNotificationService
    pub const REGISTER: usize = 3;
    pub const UNREGISTER: usize = 4;
    // IObjectArray
    pub const ARRAY_COUNT: usize = 3;
    pub const ARRAY_GET: usize = 4;
}

/// Calls a method by its position in the vtable.
macro_rules! call {
    ($object:expr, $slot:expr $(, $arg:expr => $ty:ty)*) => {{
        let this = windows::core::Interface::as_raw($object);
        let method: unsafe extern "system" fn(
            *mut std::ffi::c_void $(, $ty)*
        ) -> windows::core::HRESULT = std::mem::transmute(*(*(this as *const *const usize)).add($slot));
        method(this $(, $arg)*)
    }};
}

/// Takes over an object returned through an out parameter.
unsafe fn own(raw: Raw) -> Result<IUnknown> {
    if raw.is_null() {
        return Err(E_POINTER.into());
    }
    Ok(unsafe { IUnknown::from_raw(raw) })
}

/// An `IVirtualDesktop`.
pub struct Desktop(IUnknown);

impl Desktop {
    pub fn id(&self) -> Result<GUID> {
        unsafe { desktop_id(&self.0) }
    }
}

unsafe fn desktop_id(desktop: &IUnknown) -> Result<GUID> {
    let mut id = GUID::zeroed();
    unsafe { call!(desktop, slot::DESKTOP_GET_ID, &mut id => *mut GUID).ok()? };
    Ok(id)
}

/// The id of an `IVirtualDesktop` that Windows passed to a notification, which still owns it.
pub unsafe fn borrowed_desktop_id(raw: Raw) -> Result<GUID> {
    match unsafe { IUnknown::from_raw_borrowed(&raw) } {
        Some(desktop) => unsafe { desktop_id(desktop) },
        None => Err(E_POINTER.into()),
    }
}

/// The window of an `IApplicationView` that Windows passed to a notification, which still owns it.
pub unsafe fn borrowed_view_window(raw: Raw) -> Result<HWND> {
    let view = unsafe { IUnknown::from_raw_borrowed(&raw) }.ok_or(E_POINTER)?;
    let mut hwnd = HWND::default();
    unsafe { call!(view, slot::VIEW_GET_WINDOW, &mut hwnd => *mut HWND).ok()? };
    Ok(hwnd)
}

/// An `IApplicationView`: what the shell keeps for each window on the taskbar.
pub struct View(IUnknown);

impl View {
    /// The desktop it's on, or one of the pseudo desktops for pinned windows.
    pub fn desktop(&self) -> Result<GUID> {
        let mut id = GUID::zeroed();
        unsafe { call!(&self.0, slot::VIEW_GET_DESKTOP_ID, &mut id => *mut GUID).ok()? };
        Ok(id)
    }

    /// Activates it, with the shell's rights.
    pub fn switch_to(&self) -> Result<()> {
        unsafe { call!(&self.0, slot::VIEW_SWITCH_TO).ok() }
    }
}

/// The interfaces, held for as long as Explorer lives.
pub struct Shell {
    manager: IUnknown,
    views: IUnknown,
    pinned: IUnknown,
    notifications: IUnknown,
}

impl Shell {
    /// COM has to be initialised on this thread.
    pub fn connect() -> Result<Self> {
        let provider: IServiceProvider =
            unsafe { CoCreateInstance(&CLSID_SHELL, None, CLSCTX_LOCAL_SERVER)? };
        let query = |service: GUID, interface: GUID| unsafe {
            let mut out: Raw = std::ptr::null_mut();
            // IServiceProvider::QueryService
            call!(&provider, 3, &service => *const GUID, &interface => *const GUID, &mut out => *mut Raw)
                .ok()?;
            own(out)
        };
        Ok(Self {
            manager: query(SID_MANAGER, IID_MANAGER)?,
            views: query(IID_VIEWS, IID_VIEWS)?,
            pinned: query(SID_PINNED, IID_PINNED)?,
            notifications: query(SID_NOTIFICATIONS, IID_NOTIFICATIONS)?,
        })
    }

    pub fn count(&self) -> Result<u32> {
        let mut n = 0;
        unsafe { call!(&self.manager, slot::GET_COUNT, &mut n => *mut u32).ok()? };
        Ok(n)
    }

    pub fn desktops(&self) -> Result<Vec<Desktop>> {
        unsafe {
            let mut out: Raw = std::ptr::null_mut();
            call!(&self.manager, slot::GET_DESKTOPS, &mut out => *mut Raw).ok()?;
            let array = own(out)?;
            let mut n = 0;
            call!(&array, slot::ARRAY_COUNT, &mut n => *mut u32).ok()?;
            (0..n)
                .map(|i| {
                    let mut out: Raw = std::ptr::null_mut();
                    call!(&array, slot::ARRAY_GET, i => u32, &IID_DESKTOP => *const GUID, &mut out => *mut Raw)
                        .ok()?;
                    own(out).map(Desktop)
                })
                .collect()
        }
    }

    pub fn current(&self) -> Result<Desktop> {
        unsafe {
            let mut out: Raw = std::ptr::null_mut();
            call!(&self.manager, slot::GET_CURRENT_DESKTOP, &mut out => *mut Raw).ok()?;
            own(out).map(Desktop)
        }
    }

    /// Without animation.
    pub fn switch(&self, to: &Desktop) -> Result<()> {
        unsafe { call!(&self.manager, slot::SWITCH_DESKTOP, to.0.as_raw() => Raw).ok() }
    }

    pub fn create(&self) -> Result<()> {
        unsafe {
            let mut out: Raw = std::ptr::null_mut();
            call!(&self.manager, slot::CREATE_DESKTOP, &mut out => *mut Raw).ok()?;
            own(out).map(drop)
        }
    }

    pub fn remove(&self, desktop: &Desktop, fallback: &Desktop) -> Result<()> {
        let (desktop, fallback) = (desktop.0.as_raw(), fallback.0.as_raw());
        unsafe { call!(&self.manager, slot::REMOVE_DESKTOP, desktop => Raw, fallback => Raw).ok() }
    }

    /// Windows' own wallpaper for one desktop; on the current desktop it shows at once.
    pub fn set_wallpaper(&self, desktop: &Desktop, path: &str) -> Result<()> {
        let path = windows::core::HSTRING::from(path);
        unsafe {
            let raw: Raw = std::mem::transmute_copy(&path);
            call!(&self.manager, slot::SET_DESKTOP_WALLPAPER, desktop.0.as_raw() => Raw, raw => Raw)
                .ok()
        }
    }

    /// Fails with `TYPE_E_ELEMENTNOTFOUND` for windows the shell doesn't manage.
    pub fn view(&self, hwnd: HWND) -> Result<View> {
        unsafe {
            let mut out: Raw = std::ptr::null_mut();
            call!(&self.views, slot::GET_VIEW_FOR_HWND, hwnd => HWND, &mut out => *mut Raw).ok()?;
            own(out).map(View)
        }
    }

    pub fn move_view(&self, view: &View, to: &Desktop) -> Result<()> {
        let (view, to) = (view.0.as_raw(), to.0.as_raw());
        unsafe { call!(&self.manager, slot::MOVE_VIEW_TO_DESKTOP, view => Raw, to => Raw).ok() }
    }

    pub fn set_pinned(&self, view: &View, on: bool) -> Result<()> {
        let slot = if on { slot::PIN_VIEW } else { slot::UNPIN_VIEW };
        unsafe { call!(&self.pinned, slot, view.0.as_raw() => Raw).ok() }
    }

    /// Undoes "Show windows from this app on all desktops" for the app that `view` belongs to.
    pub fn unpin_app_of(&self, view: &View) -> Result<()> {
        unsafe {
            let mut id = PWSTR::null();
            call!(&view.0, slot::VIEW_GET_APP_ID, &mut id => *mut PWSTR).ok()?;
            let result = call!(&self.pinned, slot::UNPIN_APP, id => PWSTR).ok();
            CoTaskMemFree(Some(id.0.cast()));
            result
        }
    }

    /// `listener` is an `IVirtualDesktopNotification`. Returns the cookie for `unregister`.
    pub fn register(&self, listener: &IUnknown) -> Result<u32> {
        let mut cookie = 0;
        let listener = listener.as_raw();
        unsafe {
            call!(&self.notifications, slot::REGISTER, listener => Raw, &mut cookie => *mut u32)
                .ok()?;
        }
        Ok(cookie)
    }

    pub fn unregister(&self, cookie: u32) -> Result<()> {
        unsafe { call!(&self.notifications, slot::UNREGISTER, cookie => u32).ok() }
    }
}
