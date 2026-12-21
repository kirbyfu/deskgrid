//! The process that has the taskbar, and getting the DLL into it.

use std::{
    ffi::c_void,
    os::windows::ffi::OsStrExt,
    path::Path,
    sync::atomic::{AtomicBool, Ordering::SeqCst},
    thread,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{CloseHandle, E_ABORT, E_FAIL, ERROR_NOT_FOUND, ERROR_RESTART_APPLICATION, HANDLE},
        System::{
            LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
            SystemInformation::GetWindowsDirectoryW,
            Threading::{
                GetExitCodeProcess, INFINITE, OpenProcess, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW,
                WaitForSingleObject,
            },
        },
        UI::WindowsAndMessaging::FindWindowW,
    },
    core::{Error, GUID, HRESULT, HSTRING, PCWSTR, PWSTR, Result, s, w},
};

use crate::window;

/// Also in `crates/tap/src/lib.rs`.
const CLSID_SITE: GUID = GUID::from_u128(0x5c1d4a52_7a0e_4c1b_9d0b_3f6a2be1d7c4);
/// After a restart Explorer has a taskbar window before it has XAML.
const PATIENCE: Duration = Duration::from_secs(30);

pub struct Explorer {
    pub pid: u32,
    process: HANDLE,
}

// Kernel handles can be used from any thread.
unsafe impl Send for Explorer {}

impl Drop for Explorer {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.process) };
    }
}

/// `None` if there's no taskbar, or one that isn't Explorer's.
pub fn pid() -> Option<u32> {
    let taskbar = unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }.ok()?;
    Some(window::process(taskbar)).filter(|pid| *pid != 0)
}

impl Explorer {
    pub fn open(pid: u32) -> Result<Self> {
        let rights = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
        let process = unsafe { OpenProcess(rights, false, pid)? };
        let explorer = Self { pid, process };
        let path = explorer.path()?;
        // Any program can make a window with the taskbar's class.
        if path.eq_ignore_ascii_case(&expected_path()) {
            Ok(explorer)
        } else {
            Err(Error::new(
                E_ABORT,
                format!("the taskbar belongs to {path}"),
            ))
        }
    }

    fn path(&self) -> Result<String> {
        let mut path = [0; 1024];
        let mut len = path.len() as u32;
        let text = PWSTR(path.as_mut_ptr());
        unsafe { QueryFullProcessImageNameW(self.process, PROCESS_NAME_WIN32, text, &mut len)? };
        Ok(String::from_utf16_lossy(&path[..len as usize]))
    }

    /// Waits for the process to end, for as long as it takes. Returns its exit code.
    pub fn wait(&self) -> u32 {
        let mut code = 0;
        unsafe {
            WaitForSingleObject(self.process, INFINITE);
            let _ = GetExitCodeProcess(self.process, &mut code);
        }
        code
    }
}

fn expected_path() -> String {
    let mut folder = [0; 260];
    let len = unsafe { GetWindowsDirectoryW(Some(&mut folder)) } as usize;
    let folder = String::from_utf16_lossy(folder.get(..len).unwrap_or_default());
    format!(r"{folder}\explorer.exe")
}

/// An exit code that stands for an unhandled exception or a fail-fast. Task Manager and the like
/// end processes with small numbers, PowerShell and other .NET programs with -1. Explorer asks to
/// be restarted after a crash, and then Windows Error Reporting ends it with
/// `ERROR_RESTART_APPLICATION` instead of the exception's code.
pub fn is_crash(exit_code: u32) -> bool {
    (0x8000_0000..u32::MAX).contains(&exit_code) || exit_code == ERROR_RESTART_APPLICATION.0
}

type InitializeXamlDiagnosticsEx = unsafe extern "system" fn(
    endpoint: PCWSTR,
    pid: u32,
    diagnostics_dll: PCWSTR,
    tap_dll: PCWSTR,
    clsid: GUID,
    data: *const c_void,
) -> HRESULT;

/// Has XAML load the DLL. Waits until there is XAML, or until `stop` is set.
pub fn load_dll(pid: u32, dll: &Path, stop: &AtomicBool) -> Result<()> {
    let initialize: InitializeXamlDiagnosticsEx = unsafe {
        let xaml = LoadLibraryExW(
            w!("Windows.UI.Xaml.dll"),
            None,
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        )?;
        let f = GetProcAddress(xaml, s!("InitializeXamlDiagnosticsEx"))
            .ok_or_else(Error::from_thread)?;
        std::mem::transmute(f)
    };
    let not_found = ERROR_NOT_FOUND.to_hresult();
    let deadline = Instant::now() + PATIENCE;
    while !stop.load(SeqCst) && self::pid() == Some(pid) {
        // Every UI thread with XAML listens on an endpoint of its own, numbered from 1 for each
        // process. Any of them will do: the diagnostics cover the whole process.
        for n in 1..=20 {
            let path: Vec<u16> = dll.as_os_str().encode_wide().chain([0]).collect();
            // On a fresh thread: TranslucentTB found that it only works once for each.
            let attempt = thread::spawn(move || unsafe {
                let endpoint = HSTRING::from(format!("VisualDiagConnection{n}"));
                initialize(
                    PCWSTR(endpoint.as_ptr()),
                    pid,
                    PCWSTR::null(),
                    PCWSTR(path.as_ptr()),
                    CLSID_SITE,
                    std::ptr::null(),
                )
            });
            let result = attempt.join().unwrap_or(E_FAIL);
            if result != not_found {
                return result.ok();
            }
        }
        if Instant::now() > deadline {
            return Err(not_found.into());
        }
        thread::sleep(Duration::from_millis(250));
    }
    Err(E_ABORT.into())
}
