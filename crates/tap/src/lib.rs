//! The minimap in the taskbar, loaded into Explorer through XAML diagnostics. See
//! `docs/spikes/taskbar.md` (in the git history) for why it's done this way and what to watch out for.
//!
//! XAML loads the DLL, creates [`Site`] through `DllGetClassObject` and hands it the diagnostics
//! object. From there a thread of our own talks to the app and unloads the DLL at the end:
//! [`session`]. On the taskbar's UI thread, [`watcher`] finds the trays, [`tray`] puts a minimap
//! into them, and [`minimap`] paints it and takes the mouse input.
//!
//! **A panic must never reach Explorer.** Everything called from outside goes through [`guard`].

mod diag;
mod guard;
mod link;
mod look;
mod minimap;
mod session;
mod test;
mod tray;
mod watcher;
#[allow(warnings, clippy::all, clippy::pedantic)]
mod xaml {
    include!(concat!(env!("OUT_DIR"), "/xaml.rs"));
}

use std::{cell::RefCell, ffi::c_void, sync::Once};

use windows::{
    Win32::{
        Foundation::{
            CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_POINTER, S_FALSE, S_OK,
        },
        System::{
            Com::{IClassFactory, IClassFactory_Impl},
            Ole::{IObjectWithSite, IObjectWithSite_Impl},
        },
    },
    core::{BOOL, Error, GUID, HRESULT, IUnknown, Interface, Ref, Result, implement},
};

use guard::{Alive, guard};

/// Also in the loader, `crates/app/src/taskbar/attach.rs`.
const CLSID_SITE: GUID = GUID::from_u128(0x5c1d4a52_7a0e_4c1b_9d0b_3f6a2be1d7c4);

#[implement(IClassFactory)]
struct Factory(Alive);

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        iid: *const GUID,
        object: *mut *mut c_void,
    ) -> Result<()> {
        guard("CreateInstance", || {
            if !outer.is_null() {
                return Err(CLASS_E_NOAGGREGATION.into());
            }
            let site: IUnknown = Site(RefCell::new(None), Alive::new()).into();
            unsafe { site.query(iid, object).ok() }
        })
        .ok_or_else(|| Error::from(E_FAIL))
    }

    fn LockServer(&self, _: BOOL) -> Result<()> {
        Ok(())
    }
}

#[implement(IObjectWithSite)]
struct Site(RefCell<Option<IUnknown>>, Alive);

impl IObjectWithSite_Impl for Site_Impl {
    fn SetSite(&self, site: Ref<IUnknown>) -> Result<()> {
        guard("SetSite", || {
            let site = site.cloned();
            if let Some(site) = &site {
                session::start(site.cast()?);
            }
            self.0.replace(site);
            Ok(())
        });
        Ok(())
    }

    fn GetSite(&self, iid: *const GUID, out: *mut *mut c_void) -> Result<()> {
        match &*self.0.borrow() {
            Some(site) => unsafe { site.query(iid, out).ok() },
            None => Err(E_FAIL.into()),
        }
    }
}

/// # Safety
/// Called by COM, which passes valid pointers.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(
    clsid: *const GUID,
    iid: *const GUID,
    object: *mut *mut c_void,
) -> HRESULT {
    if clsid.is_null() || iid.is_null() || object.is_null() {
        return E_POINTER;
    }
    unsafe { *object = std::ptr::null_mut() };
    if unsafe { *clsid } != CLSID_SITE {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    set_panic_hook();
    guard("DllGetClassObject", || {
        let factory: IUnknown = Factory(Alive::new()).into();
        unsafe { factory.query(iid, object).ok() }
    })
    .map_or(E_FAIL, |()| S_OK)
}

/// We decide ourselves when to go, see [`session`].
#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

/// Only for panics in this DLL: it has its own copy of the standard library.
fn set_panic_hook() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        std::panic::set_hook(Box::new(|info| {
            guard::note_panic(info.to_string());
        }));
    });
}
