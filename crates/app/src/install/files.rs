//! Putting the installed files in place and taking them away, and telling Windows about them.

use std::{
    env, fs,
    io::{self, Read, Seek, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process,
    sync::atomic::{AtomicU32, Ordering::Relaxed},
};

use windows::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND},
        Storage::FileSystem::{MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW},
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile},
            Registry::{
                HKEY_LOCAL_MACHINE, REG_DWORD, REG_SZ, REG_VALUE_TYPE, RRF_RT_REG_SZ,
                RegDeleteTreeW, RegGetValueW, RegSetKeyValueW,
            },
            SystemInformation::{GetLocalTime, GetSystemDirectoryW},
            Threading::CREATE_NO_WINDOW,
        },
        UI::Shell::{FOLDERID_CommonPrograms, IShellLinkW, ShellLink},
    },
    core::{HSTRING, Interface, PCWSTR, Result, w},
};

use super::{VERSION, same_path};
use crate::{
    system,
    user_files::{self, as_user},
};

/// The new exe, copied but not yet in place.
pub struct Staged {
    /// `None` if this very exe is the installed one.
    new: Option<PathBuf>,
}

impl Staged {
    pub fn prepare(folder: &Path) -> io::Result<Self> {
        let this = env::current_exe()?;
        if same_path(&this, &super::exe(folder)) {
            return Ok(Self { new: None });
        }
        fs::create_dir_all(folder)?;
        let new = folder.join("deskgrid.exe.new");
        // Only the contents: a copied file would keep the mark that it was downloaded.
        let mut contents = Vec::new();
        let mut this = super::hold_exe()?;
        this.rewind()?;
        this.read_to_end(&mut contents)?;
        let mut file = fs::File::create(&new)?;
        file.write_all(&contents)?;
        file.sync_all()?;
        Ok(Self { new: Some(new) })
    }

    pub fn put(self, exe: &Path) -> io::Result<()> {
        let Some(new) = self.new else {
            return Ok(());
        };
        if exe.exists() && fs::rename(&new, exe).is_err() {
            // Still running, for example as the process that started this one.
            let aside = discard(exe)?;
            if let Err(e) = fs::rename(&new, exe) {
                if let Some(aside) = aside {
                    let _ = fs::rename(aside, exe);
                }
                return Err(e);
            }
            return Ok(());
        }
        if new.exists() {
            fs::rename(&new, exe)?;
        }
        Ok(())
    }
}

/// Deletes a file. One that is in use can't be deleted but it can be moved, so it goes to Windows'
/// own temporary folder, from where Windows deletes it at the next start. Returns where it is then.
fn discard(path: &Path) -> io::Result<Option<PathBuf>> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    match fs::remove_file(path) {
        Ok(()) => return Ok(None),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => {}
    }
    // Never a name that could be in use again by then.
    let name = format!(
        "deskgrid-{}-{}.old",
        process::id(),
        COUNT.fetch_add(1, Relaxed)
    );
    let aside = system::windows_folder().join("Temp").join(name);
    fs::rename(path, &aside)?;
    let later = unsafe {
        MoveFileExW(
            &HSTRING::from(aside.as_path()),
            PCWSTR::null(),
            MOVEFILE_DELAY_UNTIL_REBOOT,
        )
    };
    if let Err(e) = later {
        log::warn!("{} stays behind: {e}", aside.display());
    }
    Ok(Some(aside))
}

/// Deletes the installation, including the exe of this process.
pub fn remove(folder: &Path) -> io::Result<()> {
    let mut left = Vec::new();
    for folder in [folder.join("taskbar"), folder.to_path_buf()] {
        let entries = match fs::read_dir(&folder) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            entries => entries?,
        };
        for entry in entries {
            left.extend(discard(&entry?.path())?);
        }
        fs::remove_dir(&folder)?;
    }
    if let Err(e) = delete_soon(&left) {
        log::warn!("leftovers are deleted when Windows restarts: {e}");
    }
    Ok(())
}

/// Has something else delete these files once this process and the one that started it are gone.
fn delete_soon(files: &[PathBuf]) -> Result<()> {
    if files.is_empty() {
        return Ok(());
    }
    let mut system = [0; 260];
    let len = unsafe { GetSystemDirectoryW(Some(&mut system)) } as usize;
    let system = String::from_utf16_lossy(&system[..len.min(system.len())]);
    let files: Vec<String> = files
        .iter()
        .map(|f| format!("\"{}\"", f.display()))
        .collect();
    let files = files.join(" ");
    // `ping` is the usual way to wait a second here: `timeout` needs a console.
    let script = format!(
        "for /l %i in (1,1,20) do @(\"{system}\\ping.exe\" -n 2 127.0.0.1 >nul & del /f /q {files} 2>nul)"
    );
    process::Command::new(format!("{system}\\cmd.exe"))
        .raw_arg(format!("/d /s /c \"{script}\""))
        .current_dir(&system)
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()?;
    Ok(())
}

/// The log and what a deskgrid that wasn't installed left, and with `purge`, the config.
pub fn delete_user_files(purge: bool) -> io::Result<()> {
    let delete = |folder: &Path| match as_user(|| fs::remove_dir_all(folder)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    };
    let local = user_files::local()?;
    if let Err(e) = delete(&local) {
        // Explorer may still have a taskbar DLL from there.
        log::warn!("{} stays behind: {e}", local.display());
    }
    if purge {
        delete(&user_files::roaming()?)?;
    }
    Ok(())
}

// Settings > Apps

const APPS: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\deskgrid");

fn set(name: &str, kind: REG_VALUE_TYPE, data: &[u8]) -> Result<()> {
    let name = HSTRING::from(name);
    let (data, len) = (Some(data.as_ptr().cast()), data.len() as u32);
    unsafe { RegSetKeyValueW(HKEY_LOCAL_MACHINE, APPS, &name, kind.0, data, len) }.ok()
}

fn set_text(name: &str, text: &str) -> Result<()> {
    let bytes: Vec<u8> = text
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    set(name, REG_SZ, &bytes)
}

fn set_number(name: &str, number: u32) -> Result<()> {
    set(name, REG_DWORD, &number.to_le_bytes())
}

pub fn register(folder: &Path, exe: &Path) -> Result<()> {
    let path = exe.display();
    let today = unsafe { GetLocalTime() };
    let size = fs::metadata(exe).map_or(0, |m| m.len() / 1024);
    set_text("DisplayName", "deskgrid")?;
    set_text("DisplayVersion", VERSION)?;
    set_text("Publisher", "deskgrid")?;
    set_text("DisplayIcon", &format!("{path},0"))?;
    set_text("InstallLocation", &folder.display().to_string())?;
    let date = format!("{:04}{:02}{:02}", today.wYear, today.wMonth, today.wDay);
    set_text("InstallDate", &date)?;
    set_text("UninstallString", &format!("\"{path}\" --uninstall"))?;
    let quiet = format!("\"{path}\" --uninstall --quiet");
    set_text("QuietUninstallString", &quiet)?;
    set_number("EstimatedSize", size as u32)?;
    set_number("NoModify", 1)?;
    set_number("NoRepair", 1)
}

pub fn unregister() -> Result<()> {
    let result = unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, APPS) };
    if result == ERROR_FILE_NOT_FOUND || result == ERROR_PATH_NOT_FOUND {
        return Ok(());
    }
    result.ok()
}

pub fn installed_version() -> Option<String> {
    let mut text = [0u16; 64];
    let mut size = size_of_val(&text) as u32;
    let to = Some(text.as_mut_ptr().cast());
    let name = w!("DisplayVersion");
    unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            APPS,
            name,
            RRF_RT_REG_SZ,
            None,
            to,
            Some(&mut size),
        )
    }
    .ok()
    .ok()?;
    let text = text.split(|c| *c == 0).next()?;
    Some(String::from_utf16_lossy(text))
}

// Start menu

fn shortcut() -> Result<PathBuf> {
    Ok(system::known_folder(&FOLDERID_CommonPrograms)?.join("deskgrid.lnk"))
}

pub fn create_shortcut(exe: &Path) -> Result<()> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(exe))?;
        link.SetDescription(w!("Starts deskgrid, or opens its settings"))?;
        let file: IPersistFile = link.cast()?;
        file.Save(&HSTRING::from(shortcut()?.as_path()), true)
    }
}

pub fn delete_shortcut() -> io::Result<()> {
    match fs::remove_file(shortcut()?) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}
