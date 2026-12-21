//! Windows' virtual desktops, by their position in its list (from 0).
//!
//! [`Vd`] is a connection to the running Explorer. When Explorer restarts, every call fails for
//! good with an error for which [`is_disconnected`] is true, and a new [`Vd`] has to be made.

mod events;
mod raw;

use std::fmt;

use windows::{
    Win32::{
        Foundation::{
            CO_E_OBJNOTCONNECTED, E_INVALIDARG, E_NOINTERFACE, HWND, RPC_E_DISCONNECTED,
            RPC_E_SERVER_DIED, RPC_E_SERVER_DIED_DNE, TYPE_E_ELEMENTNOTFOUND,
        },
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx},
    },
    core::{Error, GUID, HRESULT, IUnknown, Result},
};

pub use events::Sink;

/// The first build with the interfaces we know (24H2, with the update of December 2024).
const MIN_BUILD: u32 = 26100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Desktops were created, closed or reordered: call [`Vd::refresh`].
    ListChanged,
    /// A desktop is about to be closed: its windows go elsewhere, then comes `ListChanged`.
    Closing,
    /// Another desktop is now current.
    CurrentChanged(GUID),
    /// A window went to another desktop or was (un)pinned. The `HWND`.
    WindowChanged(usize),
}

/// Where a window is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    On(u32),
    /// On all desktops.
    Pinned,
    /// On all desktops because its app is.
    AppPinned,
}

const PINNED_WINDOWS: GUID = GUID::from_u128(0xC2DDEA68_66F2_4CF9_8264_1BFD00FBBBAC);
const PINNED_APPS: GUID = GUID::from_u128(0xBB64D5B7_4DE3_4AB2_A87C_DB7601AEA7DC);

#[derive(Debug)]
pub enum ConnectError {
    /// This Windows isn't supported, so there is no point in trying again.
    Unsupported(String),
    /// Either Explorer is just starting, or its interfaces have changed.
    Unexpected(String),
    /// Explorer isn't running or not ready yet, or its interfaces have changed.
    Failed(Error),
}

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(why) | Self::Unexpected(why) => f.write_str(why),
            Self::Failed(e) if e.code() == E_NOINTERFACE => {
                write!(f, "Windows' desktop interfaces have changed ({e})")
            }
            Self::Failed(e) => e.fmt(f),
        }
    }
}

impl From<Error> for ConnectError {
    fn from(e: Error) -> Self {
        Self::Failed(e)
    }
}

struct Entry {
    id: GUID,
    desktop: raw::Desktop,
}

pub struct Vd {
    shell: raw::Shell,
    desktops: Vec<Entry>,
    /// Kept alive for as long as Explorer may call it.
    _listener: IUnknown,
    cookie: u32,
}

/// Sets up COM for a thread that uses [`Vd`]. Multithreaded, so that no window messages are
/// dispatched in the middle of a call, and notifications arrive on other threads.
pub fn init_thread() -> Result<()> {
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok() }
}

/// Whether an error means that Explorer is gone.
pub fn is_disconnected(e: &Error) -> bool {
    /// `RPC_S_SERVER_UNAVAILABLE`, `RPC_S_CALL_FAILED` and `RPC_S_CALL_FAILED_DNE`.
    const RPC_FAILED: [HRESULT; 3] = [
        HRESULT(0x8007_06BA_u32 as _),
        HRESULT(0x8007_06BE_u32 as _),
        HRESULT(0x8007_06BF_u32 as _),
    ];
    [
        RPC_E_DISCONNECTED,
        RPC_E_SERVER_DIED,
        RPC_E_SERVER_DIED_DNE,
        CO_E_OBJNOTCONNECTED,
    ]
    .iter()
    .chain(&RPC_FAILED)
    .any(|code| *code == e.code())
}

impl Vd {
    /// `sink` gets the events, on COM's threads, and must return quickly.
    pub fn connect(build: u32, sink: Sink) -> std::result::Result<Self, ConnectError> {
        if build < MIN_BUILD {
            return Err(ConnectError::Unsupported(format!(
                "Windows 11 24H2 (build {MIN_BUILD}) or later is needed, this is build {build}"
            )));
        }
        let shell = raw::Shell::connect()?;
        // Register first, so that no change is missed.
        let listener = events::listener(sink);
        let cookie = shell.register(&listener)?;
        let mut vd = Self {
            shell,
            desktops: Vec::new(),
            _listener: listener,
            cookie,
        };
        vd.refresh()?;
        vd.verify()?;
        Ok(vd)
    }

    /// Read-only calls whose results have to agree, in case an interface changed without a new id.
    fn verify(&self) -> std::result::Result<(), ConnectError> {
        let (count, listed) = (self.shell.count()?, self.count());
        let ids_ok = self.desktops.iter().all(|d| d.id != GUID::zeroed());
        self.current()?;
        // A desktop may have been created or closed between the calls.
        if listed == 0 || count.abs_diff(listed) > 1 || !ids_ok {
            return Err(ConnectError::Unexpected(format!(
                "Windows' desktop interfaces don't behave as expected ({count} desktops, {listed} listed)"
            )));
        }
        Ok(())
    }

    /// Reads the list of desktops again.
    pub fn refresh(&mut self) -> Result<()> {
        self.desktops = self
            .shell
            .desktops()?
            .into_iter()
            .map(|desktop| {
                Ok(Entry {
                    id: desktop.id()?,
                    desktop,
                })
            })
            .collect::<Result<_>>()?;
        Ok(())
    }

    /// Desktops as of the last [`refresh`](Self::refresh).
    pub fn count(&self) -> u32 {
        self.desktops.len() as u32
    }

    pub fn ids(&self) -> Vec<GUID> {
        self.desktops.iter().map(|d| d.id).collect()
    }

    pub fn index_of(&self, id: GUID) -> Option<u32> {
        self.desktops
            .iter()
            .position(|d| d.id == id)
            .map(|i| i as u32)
    }

    fn desktop(&self, index: u32) -> Result<&raw::Desktop> {
        self.desktops
            .get(index as usize)
            .map(|d| &d.desktop)
            .ok_or_else(|| Error::new(E_INVALIDARG, format!("there is no desktop {}", index + 1)))
    }

    pub fn current(&self) -> Result<u32> {
        let id = self.shell.current()?.id()?;
        self.index_of(id)
            .ok_or_else(|| Error::new(E_INVALIDARG, "the current desktop isn't in the list"))
    }

    /// Without animation.
    pub fn switch(&self, to: u32) -> Result<()> {
        self.shell.switch(self.desktop(to)?)
    }

    /// Adds a desktop at the end. Takes effect here after a [`refresh`](Self::refresh).
    pub fn create(&self) -> Result<()> {
        self.shell.create()
    }

    /// `fallback` takes in its windows.
    pub fn remove(&self, desktop: u32, fallback: u32) -> Result<()> {
        self.shell
            .remove(self.desktop(desktop)?, self.desktop(fallback)?)
    }

    /// `None` for windows that don't take part in virtual desktops, and for those on a desktop
    /// that isn't listed yet.
    pub fn place(&self, hwnd: HWND) -> Result<Option<Place>> {
        let Some(view) = self.view(hwnd)? else {
            return Ok(None);
        };
        Ok(match view.desktop()? {
            PINNED_WINDOWS => Some(Place::Pinned),
            PINNED_APPS => Some(Place::AppPinned),
            id => self.index_of(id).map(Place::On),
        })
    }

    /// Fails for a window that isn't managed by the shell.
    pub fn move_window(&self, hwnd: HWND, to: u32) -> Result<()> {
        self.shell
            .move_view(&self.shell.view(hwnd)?, self.desktop(to)?)
    }

    /// Has the shell activate a window. It may do so when nobody else can, as after Quick Settings
    /// was open. For windows on the current desktop: otherwise it switches.
    pub fn activate(&self, hwnd: HWND) -> Result<()> {
        self.shell.view(hwnd)?.switch_to()
    }

    /// Unpinning leaves the window on the desktop that is current at that time.
    pub fn set_pinned(&self, hwnd: HWND, on: bool) -> Result<()> {
        self.shell.set_pinned(&self.shell.view(hwnd)?, on)
    }

    pub fn unpin_app_of(&self, hwnd: HWND) -> Result<()> {
        self.shell.unpin_app_of(&self.shell.view(hwnd)?)
    }

    fn view(&self, hwnd: HWND) -> Result<Option<raw::View>> {
        match self.shell.view(hwnd) {
            Ok(view) => Ok(Some(view)),
            Err(e) if e.code() == TYPE_E_ELEMENTNOTFOUND => Ok(None),
            Err(e) => Err(e),
        }
    }
}

impl Drop for Vd {
    fn drop(&mut self) {
        // Fails if Explorer is gone, and then there is nothing to undo.
        let _ = self.shell.unregister(self.cookie);
    }
}

/// Gives desktops their own Windows wallpaper again, by desktop id, through a connection of its
/// own (COM has to be set up on this thread). Returns the ids of the desktops that exist and got
/// theirs.
pub fn set_windows_wallpapers(entries: &[(GUID, String)]) -> Result<Vec<GUID>> {
    let shell = raw::Shell::connect()?;
    let mut done = Vec::new();
    for desktop in shell.desktops()? {
        let id = desktop.id()?;
        if let Some((_, path)) = entries.iter().find(|(i, _)| *i == id) {
            shell.set_wallpaper(&desktop, path)?;
            done.push(id);
        }
    }
    Ok(done)
}
