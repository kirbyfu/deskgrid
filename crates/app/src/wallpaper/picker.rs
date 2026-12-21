//! Choosing a picture with Windows' file dialog.
//!
//! deskgrid runs elevated, and a file dialog in an elevated process can do anything with the
//! files it shows: rename, delete, open with any program. So the dialog runs in a copy of
//! deskgrid with the rights that the user has without elevation (`--pick-picture`), which writes
//! the path to a pipe. Only if that copy can't be started does the dialog open in this process.

use std::{
    ffi::OsString,
    io::{self, Write},
    os::windows::ffi::OsStrExt,
    process::ExitCode,
};

use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HANDLE_FLAG_INHERIT, HWND, SetHandleInformation},
        Security::SECURITY_ATTRIBUTES,
        Storage::FileSystem::ReadFile,
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
                CoCreateInstance, CoInitializeEx, CoTaskMemFree,
            },
            Pipes::CreatePipe,
            Threading::{
                CREATE_NO_WINDOW, CreateProcessAsUserW, INFINITE, PROCESS_INFORMATION,
                STARTF_USESTDHANDLES, STARTUPINFOW, WaitForSingleObject,
            },
        },
        UI::{
            Shell::{
                Common::COMDLG_FILTERSPEC, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FileOpenDialog,
                IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
            },
            WindowsAndMessaging::AllowSetForegroundWindow,
        },
    },
    core::{HSTRING, PWSTR, Result, w},
};

use crate::user_files;

const ARGUMENT: &str = "--pick-picture";

/// What the user chose.
pub struct Picked {
    /// `None` if they cancelled.
    pub path: Option<String>,
    /// The dialog ran with administrator rights.
    pub elevated: bool,
}

/// Shows the dialog and waits for it; not on a thread that has to answer messages. `current` is
/// the picture there is, to start in its folder.
pub fn pick(owner: Option<HWND>, current: Option<&str>) -> Result<Picked> {
    match as_user(current) {
        Ok(path) => Ok(Picked {
            path,
            elevated: false,
        }),
        Err(e) => {
            log::warn!("no file dialog without administrator rights ({e}), opening it here");
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            }
            Ok(Picked {
                path: dialog(owner, current)?,
                elevated: true,
            })
        }
    }
}

/// For `main`: shows the dialog if that's what this process was started for.
pub fn child() -> Option<ExitCode> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some(ARGUMENT) {
        return None;
    }
    let current = args.next();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    }
    Some(match dialog(None, current.as_deref()) {
        Ok(Some(path)) => {
            let mut out = io::stdout();
            let _ = out.write_all(path.as_bytes()).and_then(|()| out.flush());
            ExitCode::SUCCESS
        }
        Ok(None) => ExitCode::from(1),
        Err(_) => ExitCode::from(2),
    })
}

struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

fn quote(arg: &str) -> String {
    // Paths can't contain quotes, so there's nothing to escape but a trailing backslash.
    let trailing = arg.len() - arg.trim_end_matches('\\').len();
    format!("\"{arg}{}\"", "\\".repeat(trailing))
}

/// Starts the copy of deskgrid without administrator rights and reads its answer.
fn as_user(current: Option<&str>) -> Result<Option<String>> {
    unsafe {
        let token = Owned(user_files::primary_user_token()?);
        let inherit = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            bInheritHandle: true.into(),
            ..Default::default()
        };
        let (mut read, mut write) = (HANDLE::default(), HANDLE::default());
        CreatePipe(&mut read, &mut write, Some(&inherit), 0)?;
        let (read, write) = (Owned(read), Owned(write));
        // Only the writing end goes to the child.
        SetHandleInformation(read.0, HANDLE_FLAG_INHERIT.0, Default::default())?;

        let exe = std::env::current_exe().map_err(|e| {
            windows::core::Error::new(windows::Win32::Foundation::E_FAIL, e.to_string())
        })?;
        let mut line = format!("{} {ARGUMENT}", quote(&exe.to_string_lossy()));
        if let Some(current) = current {
            line += &format!(" {}", quote(current));
        }
        let mut line: Vec<u16> = OsString::from(line).encode_wide().chain([0]).collect();
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            dwFlags: STARTF_USESTDHANDLES,
            hStdOutput: write.0,
            ..Default::default()
        };
        let mut process = PROCESS_INFORMATION::default();
        CreateProcessAsUserW(
            Some(token.0),
            &HSTRING::from(exe.as_os_str()),
            Some(PWSTR(line.as_mut_ptr())),
            None,
            None,
            true,
            CREATE_NO_WINDOW,
            None,
            None,
            &startup,
            &mut process,
        )?;
        let (child, _thread) = (Owned(process.hProcess), Owned(process.hThread));
        drop(write);
        // We had the click, so we may hand on the right to come to the front.
        let _ = AllowSetForegroundWindow(process.dwProcessId);
        let mut out = Vec::new();
        let mut buffer = [0u8; 4096];
        loop {
            let mut got = 0;
            if ReadFile(read.0, Some(&mut buffer), Some(&mut got), None).is_err() || got == 0 {
                break; // The child is done.
            }
            out.extend_from_slice(&buffer[..got as usize]);
        }
        WaitForSingleObject(child.0, INFINITE);
        let path = String::from_utf8_lossy(&out).trim().to_owned();
        Ok((!path.is_empty()).then_some(path))
    }
}

/// Windows' file dialog for pictures. COM must be set up for a single-threaded apartment.
fn dialog(owner: Option<HWND>, current: Option<&str>) -> Result<Option<String>> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetTitle(w!("Choose a wallpaper"))?;
        dialog.SetOptions(dialog.GetOptions()? | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM)?;
        dialog.SetFileTypes(&[
            COMDLG_FILTERSPEC {
                pszName: w!("Pictures"),
                pszSpec: w!(
                    "*.jpg;*.jpeg;*.jfif;*.png;*.bmp;*.dib;*.gif;*.tif;*.tiff;*.jxr;*.wdp;*.heic;*.heif;*.webp;*.avif;*.ico"
                ),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("All files"),
                pszSpec: w!("*.*"),
            },
        ])?;
        if let Some(folder) = current.and_then(|c| std::path::Path::new(c).parent())
            && let Ok(item) =
                SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(folder), None)
        {
            let _ = dialog.SetFolder(&item);
        }
        if dialog.Show(owner).is_err() {
            return Ok(None); // Cancelled, mostly.
        }
        let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = name.to_string();
        CoTaskMemFree(Some(name.0 as _));
        Ok(path.ok())
    }
}
