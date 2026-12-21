//! Keeps our failures out of Explorer.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
};

use deskgrid_ipc::{Status, ToApp};
use windows::core::Result;

use crate::link;

/// After this many panics in a session every callback turns into a no-op and the session ends.
const MAX_PANICS: usize = 3;

static PANICS: AtomicUsize = AtomicUsize::new(0);
static LAST_PANIC: Mutex<String> = Mutex::new(String::new());

/// Objects that Explorer can still call into us through. The DLL may only go once there are none.
static ALIVE: AtomicUsize = AtomicUsize::new(0);

/// Runs code called by Explorer: errors are reported, panics never get out.
pub fn guard<T>(what: &str, f: impl FnOnce() -> Result<T>) -> Option<T> {
    if PANICS.load(SeqCst) >= MAX_PANICS {
        return None;
    }
    cleanup(what, f)
}

/// Like [`guard`], but still runs after too many panics.
pub fn cleanup<T>(what: &str, f: impl FnOnce() -> Result<T>) -> Option<T> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(value)) => Some(value),
        Ok(Err(e)) => {
            link::error(format!("{what}: {e}"));
            None
        }
        Err(payload) => {
            // Dropping a payload can panic as well.
            std::mem::forget(payload);
            let n = PANICS.fetch_add(1, SeqCst) + 1;
            let details = LAST_PANIC.lock().unwrap_or_else(PoisonError::into_inner);
            link::send(ToApp::Status(Status::Crashed {
                count: n as u32,
                disabled: n >= MAX_PANICS,
                details: format!("{what}: {details}"),
            }));
            if n >= MAX_PANICS {
                link::hang_up();
            }
            None
        }
    }
}

/// From the panic hook.
pub fn note_panic(details: String) {
    link::log(&details);
    *LAST_PANIC.lock().unwrap_or_else(PoisonError::into_inner) = details;
}

pub fn panics() -> usize {
    PANICS.load(SeqCst)
}

/// For a new session.
pub fn reset() {
    PANICS.store(0, SeqCst);
}

pub fn alive() -> usize {
    ALIVE.load(SeqCst)
}

/// Goes into every COM object and event handler that we hand out.
pub struct Alive(());

impl Alive {
    pub fn new() -> Self {
        ALIVE.fetch_add(1, SeqCst);
        Self(())
    }
}

impl Drop for Alive {
    fn drop(&mut self) {
        ALIVE.fetch_sub(1, SeqCst);
    }
}

/// Asserts that a value is only used where that is fine: a XAML object on its own UI thread, or
/// a free-threaded object anywhere.
pub struct Pinned<T>(pub T);

unsafe impl<T> Send for Pinned<T> {}
unsafe impl<T> Sync for Pinned<T> {}
