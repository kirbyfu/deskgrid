#![windows_subsystem = "windows"]

use std::{process::ExitCode, time::Duration};

use deskgrid_app::{app, install, logger, system, wallpaper};
use windows::{
    Win32::{
        Foundation::{E_ACCESSDENIED, ERROR_ALREADY_EXISTS, GetLastError},
        System::{
            LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories},
            Threading::CreateEventW,
        },
    },
    core::Result,
};

fn main() -> ExitCode {
    // Not from the exe's own folder, which may be full of downloads. `build.rs` does the same for
    // the DLLs that are loaded before this.
    let _ = unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
    // The file dialog, started by the running deskgrid without administrator rights.
    if let Some(code) = wallpaper::picker::child() {
        return code;
    }
    // Nowhere to report a failure here: run without a log rather than not at all.
    let _ = logger::init();
    // Later calls report a failure, if it matters.
    let _ = install::hold_exe();
    install::main(run)
}

fn run() -> Result<()> {
    log::info!(
        "deskgrid {} started: pid {}, session {}, integrity {}, Windows build {}",
        env!("CARGO_PKG_VERSION"),
        std::process::id(),
        system::session_id()?,
        system::integrity_level()?,
        system::windows_build(),
    );

    // Doubles as the single-instance check. Setting it asks the running instance to quit, which
    // also works from another session (`just stop` over SSH).
    let quit = match unsafe { CreateEventW(None, true, false, install::QUIT_EVENT) } {
        Ok(event) if unsafe { GetLastError() } != ERROR_ALREADY_EXISTS => event,
        // Denied: the running instance is elevated and this one isn't.
        Err(e) if e.code() != E_ACCESSDENIED => return Err(e),
        _ => {
            log::warn!("already running, exiting");
            install::open_settings_elsewhere(Duration::ZERO);
            return Ok(());
        }
    };
    app::run(quit)?;
    log::info!("stopped");
    Ok(())
}
