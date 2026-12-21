//! Receives the shell's desktop notifications. They arrive on COM's own threads, and Explorer
//! waits for each to return, so they are only passed on.

use std::ffi::c_void;

use windows::{
    Win32::Foundation::S_OK,
    core::{HRESULT, IUnknown, IUnknown_Vtbl, implement, interface},
};

use super::{Event, raw};

type Raw = *mut c_void;

#[interface("B9E5E94D-233E-49AB-AF5C-2B4541C3AADE")]
pub unsafe trait IVirtualDesktopNotification: IUnknown {
    unsafe fn created(&self, desktop: Raw) -> HRESULT;
    unsafe fn destroy_begin(&self, desktop: Raw, fallback: Raw) -> HRESULT;
    unsafe fn destroy_failed(&self, desktop: Raw, fallback: Raw) -> HRESULT;
    unsafe fn destroyed(&self, desktop: Raw, fallback: Raw) -> HRESULT;
    unsafe fn moved(&self, desktop: Raw, from: i64, to: i64) -> HRESULT;
    unsafe fn name_changed(&self, desktop: Raw, name: Raw) -> HRESULT;
    unsafe fn view_desktop_changed(&self, view: Raw) -> HRESULT;
    unsafe fn current_changed(&self, old: Raw, new: Raw) -> HRESULT;
    unsafe fn wallpaper_changed(&self, desktop: Raw, path: Raw) -> HRESULT;
    unsafe fn switched(&self, desktop: Raw) -> HRESULT;
    unsafe fn remote_connected(&self, desktop: Raw) -> HRESULT;
}

pub type Sink = Box<dyn Fn(Event) + Send + Sync>;

#[implement(IVirtualDesktopNotification)]
struct Listener {
    sink: Sink,
}

pub fn listener(sink: Sink) -> IUnknown {
    let listener: IVirtualDesktopNotification = Listener { sink }.into();
    listener.into()
}

impl IVirtualDesktopNotification_Impl for Listener_Impl {
    unsafe fn created(&self, _: Raw) -> HRESULT {
        (self.sink)(Event::ListChanged);
        S_OK
    }

    unsafe fn destroy_begin(&self, _: Raw, _: Raw) -> HRESULT {
        (self.sink)(Event::Closing);
        S_OK
    }

    unsafe fn destroy_failed(&self, _: Raw, _: Raw) -> HRESULT {
        (self.sink)(Event::ListChanged);
        S_OK
    }

    unsafe fn destroyed(&self, _: Raw, _: Raw) -> HRESULT {
        (self.sink)(Event::ListChanged);
        S_OK
    }

    unsafe fn moved(&self, _: Raw, _: i64, _: i64) -> HRESULT {
        (self.sink)(Event::ListChanged);
        S_OK
    }

    unsafe fn name_changed(&self, _: Raw, _: Raw) -> HRESULT {
        S_OK
    }

    unsafe fn view_desktop_changed(&self, view: Raw) -> HRESULT {
        if let Ok(hwnd) = unsafe { raw::borrowed_view_window(view) } {
            (self.sink)(Event::WindowChanged(hwnd.0 as usize));
        }
        S_OK
    }

    unsafe fn current_changed(&self, _: Raw, new: Raw) -> HRESULT {
        match unsafe { raw::borrowed_desktop_id(new) } {
            Ok(id) => (self.sink)(Event::CurrentChanged(id)),
            Err(e) => log::warn!("desktop changed, but to which one: {e}"),
        }
        S_OK
    }

    unsafe fn wallpaper_changed(&self, _: Raw, _: Raw) -> HRESULT {
        S_OK
    }

    unsafe fn switched(&self, _: Raw) -> HRESULT {
        S_OK
    }

    unsafe fn remote_connected(&self, _: Raw) -> HRESULT {
        S_OK
    }
}
