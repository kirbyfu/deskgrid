//! Windows that are on several desktops, but not on all.
//!
//! Windows doesn't know such a thing, so they're made to be wherever the user looks. Between two of
//! its desktops a window is pinned for the moment of the switch, so that it never disappears. If
//! it isn't on the desktop being left, it's moved to the new one beforehand, unseen.

use std::ffi::c_void;

use deskgrid_core::{DesktopMap, Presence, WindowId, membership::Membership};
use windows::{
    Win32::{
        Foundation::{HANDLE, HWND},
        UI::WindowsAndMessaging::{GetPropW, RemovePropW, SetPropW},
    },
    core::{PCWSTR, Result, w},
};

use crate::{
    vd::{self, Place, Vd},
    window,
};

/// Marks windows that are pinned only for a switch, in case deskgrid gets killed before it's over.
/// Holds the number, from 1, of the desktop to leave the window on.
const PINNED_FOR_SWITCH: PCWSTR = w!("deskgrid.PinnedForSwitch");

pub fn pin_for_switch(vd: &Vd, window: HWND, to: u32) -> Result<()> {
    let desktop = HANDLE((to as usize + 1) as *mut c_void);
    if let Err(e) = unsafe { SetPropW(window, PINNED_FOR_SWITCH, Some(desktop)) } {
        log::debug!("marking a window: {e}");
    }
    vd.set_pinned(window, true)
}

/// Leaves it on the current desktop.
pub fn unpin_after_switch(vd: &Vd, window: HWND) -> Result<()> {
    vd.set_pinned(window, false)?;
    let _ = unsafe { RemovePropW(window, PINNED_FOR_SWITCH) };
    Ok(())
}

/// Puts windows back that an earlier deskgrid had pinned for a switch when it was killed.
pub fn unpin_leftovers(vd: &Vd) -> Result<()> {
    for window in window::all() {
        let desktop = unsafe { GetPropW(window, PINNED_FOR_SWITCH) }.0 as u32;
        if desktop == 0 {
            continue;
        }
        log::info!("{} was still pinned for a switch", window::class(window));
        go_on(unpin_after_switch(vd, window))?;
        if desktop <= vd.count() {
            go_on(vd.move_window(window, desktop - 1))?;
        }
    }
    Ok(())
}

/// Trouble with one window, which may just have closed, mustn't keep the others from their place.
/// Only a lost connection is passed on.
fn go_on<T>(result: Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if vd::is_disconnected(&e) => Err(e),
        Err(e) => {
            log::warn!("copied window: {e}");
            Ok(None)
        }
    }
}

#[derive(Default)]
pub struct Copies {
    /// Only the copied windows. The others are just where Windows says.
    members: Membership,
    /// Those pinned for the switch that is under way.
    pinned: Vec<HWND>,
}

impl Copies {
    /// Returns false if the window is pinned or already on `desktop`.
    pub fn add(&mut self, vd: &Vd, window: HWND, desktop: u32) -> Result<bool> {
        let Some(Place::On(at)) = vd.place(window)? else {
            return Ok(false);
        };
        let id = window::id(window);
        self.members.observe(id, at);
        let added = self.members.copy(id, desktop);
        self.tidy();
        Ok(added)
    }

    /// From now on the window is only where Windows says.
    pub fn end(&mut self, window: HWND) {
        self.members.closed(window::id(window));
    }

    /// Forgets closed windows and those that are back to one desktop.
    fn tidy(&mut self) {
        self.pinned.retain(|w| window::exists(*w));
        let copied = self.members.copied();
        for id in self.members.windows() {
            if !copied.contains(&id) || !window::exists(window::hwnd(id)) {
                self.members.closed(id);
            }
        }
    }

    /// `None` if it isn't copied.
    pub fn presence(&self, id: WindowId) -> Option<Presence> {
        self.members.presence(id)
    }

    fn belongs(&self, window: HWND, desktop: u32) -> bool {
        self.members
            .presence(window::id(window))
            .is_some_and(|p| p.includes(desktop))
    }

    /// `carried` is being taken along, which takes care of it.
    pub fn before_switch(&mut self, vd: &Vd, to: u32, carried: Option<HWND>) -> Result<()> {
        self.tidy();
        // The last switch may not be over yet.
        for window in self.pinned.clone() {
            if !self.belongs(window, to) {
                self.release(vd, window)?;
            }
        }
        let needed = self.needed_on(to, carried);
        if needed.is_empty() {
            return Ok(());
        }
        let current = vd.current()?;
        for id in needed {
            let window = window::hwnd(id);
            if self.members.actual(id) == Some(current) {
                self.pinned.push(window);
                go_on(pin_for_switch(vd, window, to))?;
            } else {
                self.move_to(vd, id, to)?;
            }
        }
        Ok(())
    }

    fn needed_on(&self, desktop: u32, carried: Option<HWND>) -> Vec<WindowId> {
        let mut needed = self.members.needed_on(desktop);
        needed.retain(|id| {
            let window = window::hwnd(*id);
            carried != Some(window) && !self.pinned.contains(&window)
        });
        needed
    }

    fn move_to(&mut self, vd: &Vd, id: WindowId, to: u32) -> Result<()> {
        match go_on(vd.move_window(window::hwnd(id), to))? {
            Some(()) => self.members.moved(id, to),
            None => self.members.move_failed(id),
        }
        Ok(())
    }

    /// Unpins the windows that were pinned for a switch.
    pub fn release_all(&mut self, vd: &Vd) -> Result<()> {
        for window in self.pinned.clone() {
            self.release(vd, window)?;
        }
        Ok(())
    }

    /// Unpins the window if it was pinned for a switch.
    pub fn release(&mut self, vd: &Vd, window: HWND) -> Result<()> {
        if self.pinned.contains(&window) {
            go_on(unpin_after_switch(vd, window))?;
            self.pinned.retain(|w| *w != window);
            self.locate(vd, window::id(window))?;
        }
        Ok(())
    }

    /// Sees where the window is, and puts it on one of its desktops if it's on none.
    fn locate(&mut self, vd: &Vd, id: WindowId) -> Result<()> {
        let window = window::hwnd(id);
        let Some(Presence::On(desktops)) = self.members.presence(id) else {
            return Ok(());
        };
        match go_on(vd.place(window))?.flatten() {
            Some(Place::On(at)) if desktops.contains(at) => self.members.moved(id, at),
            Some(Place::On(_)) => self.move_to(vd, id, desktops.as_slice()[0])?,
            Some(Place::Pinned | Place::AppPinned) => self.members.closed(id),
            None => {}
        }
        Ok(())
    }

    /// Sees where all of them are.
    pub fn relocate(&mut self, vd: &Vd) -> Result<()> {
        for id in self.members.windows() {
            self.locate(vd, id)?;
        }
        Ok(())
    }

    /// Windows is on this desktop: brings what belongs there. Returns whether that was anything.
    pub fn follow(&mut self, vd: &Vd, current: u32, carried: Option<HWND>) -> Result<bool> {
        self.tidy();
        let needed = self.needed_on(current, carried);
        for id in &needed {
            self.move_to(vd, *id, current)?;
        }
        Ok(!needed.is_empty())
    }

    /// Windows says that this window went elsewhere or was (un)pinned.
    pub fn changed(&mut self, vd: &Vd, window: HWND) -> Result<()> {
        let id = window::id(window);
        if self.members.presence(id).is_none() || self.pinned.contains(&window) {
            return Ok(());
        }
        match go_on(vd.place(window))?.flatten() {
            Some(Place::On(at)) => self.members.observe(id, at),
            Some(Place::Pinned | Place::AppPinned) => self.members.closed(id),
            None => {}
        }
        Ok(())
    }

    pub fn taken_along(&mut self, window: HWND, to: u32) {
        let id = window::id(window);
        if self.members.presence(id).is_some() {
            self.members.take_along(id, to);
            self.members.moved(id, to);
        }
    }

    /// The desktops changed.
    pub fn remap(&mut self, vd: &Vd, map: &DesktopMap) -> Result<()> {
        self.tidy();
        // Where Windows put windows from a closed desktop is looked up instead of assumed.
        self.members.remap(map, 0);
        self.relocate(vd)
    }
}
