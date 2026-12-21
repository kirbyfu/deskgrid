//! One attachment to Explorer, from `SetSite` until the app quits or sends us away. Runs on a
//! thread of its own, and unloads the DLL at the end: the next version has another file name.

use std::{
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};

use deskgrid_ipc::{Decoder, Mirror, PROTOCOL_VERSION, ToApp, ToTap, pipe::Pipe};
use windows::{
    Win32::{
        Foundation::{E_FAIL, FreeLibrary, HMODULE},
        System::{
            LibraryLoader::{
                FreeLibraryAndExitThread, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleHandleExW,
            },
            Threading::GetCurrentProcessId,
        },
    },
    core::{Error, Interface, PCWSTR, Result},
};

use crate::{
    diag::{IVisualTreeService, IVisualTreeServiceCallback2, IXamlDiagnostics},
    guard::{self, Pinned, cleanup},
    link,
    look::AccentWatch,
    test, tray,
    watcher::{self, Watcher},
};

/// Changes closer together than this are painted as one.
const PAINT_INTERVAL: Duration = Duration::from_millis(10);

/// What to show. `None` between sessions.
static MIRROR: Mutex<Option<Mirror>> = Mutex::new(None);

/// One at a time.
static RUNNING: Mutex<()> = Mutex::new(());

/// References to the DLL that XAML took: one for each attach, never given back.
static LOADS: AtomicUsize = AtomicUsize::new(0);

/// Sessions running or waiting for their turn.
static SESSIONS: AtomicUsize = AtomicUsize::new(0);

pub fn start(diagnostics: IXamlDiagnostics) {
    LOADS.fetch_add(1, SeqCst);
    SESSIONS.fetch_add(1, SeqCst);
    let diagnostics = Pinned(diagnostics);
    // Also because `AdviseVisualTreeChange` can hang on a UI thread.
    std::thread::spawn(move || {
        let diagnostics = diagnostics;
        let running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
        guard::reset();
        cleanup("session", || run(diagnostics.0));
        link::disconnect();
        SESSIONS.fetch_sub(1, SeqCst);
        go();
        drop(running);
    });
}

pub fn with_mirror<T>(f: impl FnOnce(&Mirror) -> T) -> Option<T> {
    let mirror = MIRROR.lock().unwrap_or_else(PoisonError::into_inner);
    mirror.as_ref().map(f)
}

fn run(diagnostics: IXamlDiagnostics) -> Result<()> {
    let pipe = link::connect()?;
    link::send(ToApp::Hello {
        version: PROTOCOL_VERSION,
        pid: unsafe { GetCurrentProcessId() },
    });
    *MIRROR.lock().unwrap_or_else(PoisonError::into_inner) = Some(Mirror::default());
    let accent = cleanup("accent colour", AccentWatch::start);

    cleanup("watching", || watch(diagnostics, &pipe));
    drop(accent);
    *MIRROR.lock().unwrap_or_else(PoisonError::into_inner) = None;
    Ok(())
}

/// From looking for trays until no minimap is left.
fn watch(diagnostics: IXamlDiagnostics, pipe: &Pipe) -> Result<()> {
    let service: IVisualTreeService = diagnostics.cast()?;
    let hooks = watcher::hooks(&diagnostics)
        .map_err(|e| Error::new(e.code(), "this Windows can't let go of elements again"))?;
    let watcher: IVisualTreeServiceCallback2 = Watcher::new(diagnostics, hooks.clone()).into();
    // Fails if another program, such as TranslucentTB, is already watching.
    let advised = unsafe { service.AdviseVisualTreeChange(watcher.as_raw()) };
    if advised.is_ok() {
        cleanup("messages", || follow(pipe));
    } else {
        link::error(format!("can't watch the taskbar's elements: {advised:?}"));
    }
    // First, so that no new tray gets in behind our back.
    let _ = unsafe { service.UnadviseVisualTreeChange(watcher.as_raw()) };
    let hooks = std::sync::Arc::new(Pinned(hooks));
    watcher::on_ui_threads("removing", move || {
        cleanup("removing the minimap", tray::remove_all);
        watcher::release_now(&hooks.0);
        watcher::reset_thread()
    });
    watcher::forget_threads();
    Ok(())
}

/// Takes what the app says until it quits or sends us away.
fn follow(pipe: &Pipe) -> Result<()> {
    let mut decoder = Decoder::<ToTap>::new();
    let mut buffer = vec![0; 64 * 1024];
    let mut greeted = false;
    loop {
        // Also ends when we hang up ourselves, after too many panics.
        let read = pipe.read(&mut buffer).unwrap_or(0);
        if read == 0 {
            return Ok(());
        }
        decoder.push(&buffer[..read]);
        let mut changed = false;
        while let Some(message) = decoder.next() {
            let message = message.map_err(|e| Error::new(E_FAIL, e.to_string()))?;
            match message {
                ToTap::Hello { version } if version == PROTOCOL_VERSION => greeted = true,
                ToTap::Hello { version } => {
                    link::error(format!("the app speaks version {version}"));
                    return Ok(());
                }
                _ if !greeted => return Err(Error::new(E_FAIL, "no hello from the app")),
                ToTap::Shutdown => return Ok(()),
                ToTap::Test(command) => test::run(command),
                message => {
                    let mut mirror = MIRROR.lock().unwrap_or_else(PoisonError::into_inner);
                    changed |= mirror.as_mut().is_some_and(|m| m.apply(&message));
                }
            }
        }
        if changed {
            watcher::refresh_trays();
            // What comes in meanwhile waits in the pipe.
            std::thread::sleep(PAINT_INTERVAL);
        }
    }
}

/// Unloads the DLL unless something can still call into it. Runs under the `RUNNING` lock.
fn go() {
    let deadline = Instant::now() + Duration::from_secs(5);
    while guard::alive() > 0 {
        if Instant::now() > deadline {
            link::log(&format!("staying loaded, {} alive", guard::alive()));
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // The last of them may still be on its way out of our code.
    std::thread::sleep(Duration::from_millis(500));
    let Ok(module) = module() else { return };
    let loads = LOADS.swap(0, SeqCst);
    if SESSIONS.load(SeqCst) > 0 {
        // Attached again in the meantime.
        LOADS.fetch_add(loads, SeqCst);
        return;
    }
    // An attach from here on has a reference of its own that isn't in `loads`.
    let _ = std::panic::take_hook();
    unsafe {
        for _ in 1..loads {
            let _ = FreeLibrary(module);
        }
        FreeLibraryAndExitThread(module, 0);
    }
}

fn module() -> Result<HMODULE> {
    let mut module = HMODULE::default();
    let flags =
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    let address = PCWSTR(crate::DllCanUnloadNow as *const u16);
    unsafe { GetModuleHandleExW(flags, address, &mut module)? };
    Ok(module)
}
