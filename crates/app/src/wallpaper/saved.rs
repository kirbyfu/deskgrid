//! Windows' own per-desktop wallpapers, kept aside while deskgrid draws its own.
//!
//! Each such entry costs Explorer a reload of the picture at every switch to that desktop, and
//! with large pictures holds the whole switch back. So while ours are on, the entries are moved
//! into `windows-wallpapers.txt` in the config folder, and put back when ours go off, when deskgrid
//! quits or is uninstalled, or at the next start if it didn't get to. The file is written before
//! anything is removed from the registry, so the user's settings can't get lost.

use std::{fs, io, path::PathBuf};

use deskgrid_core::wallpaper::saved::{self, Entries};
use windows::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, WIN32_ERROR},
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW,
            RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW, RegSetValueExW,
        },
    },
    core::{GUID, HSTRING, PWSTR, w},
};

use crate::{user_files, vd};

const DESKTOPS: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\VirtualDesktops\Desktops";

fn file() -> io::Result<PathBuf> {
    Ok(user_files::roaming()?.join("windows-wallpapers.txt"))
}

fn win32(e: WIN32_ERROR) -> io::Error {
    io::Error::from_raw_os_error(e.0 as i32)
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

fn open(
    path: &str,
    access: windows::Win32::System::Registry::REG_SAM_FLAGS,
) -> io::Result<Option<Key>> {
    let mut key = HKEY::default();
    match unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(path),
            None,
            access,
            &mut key,
        )
    } {
        e if e == ERROR_FILE_NOT_FOUND => Ok(None),
        e if e.is_ok() => Ok(Some(Key(key))),
        e => Err(win32(e)),
    }
}

/// The value is called `Wallpaper`, sometimes spelt `WallPaper`; names aren't case-sensitive.
fn wallpaper_value(key: &Key) -> io::Result<Option<(String, String)>> {
    for i in 0.. {
        let mut name = [0u16; 64];
        let mut name_len = name.len() as u32;
        let mut data = vec![0u8; 2048];
        let mut data_len = data.len() as u32;
        let mut kind = 0;
        let e = unsafe {
            RegEnumValueW(
                key.0,
                i,
                Some(PWSTR(name.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut kind),
                Some(data.as_mut_ptr()),
                Some(&mut data_len),
            )
        };
        if e == ERROR_NO_MORE_ITEMS {
            return Ok(None);
        }
        if e.is_err() {
            // Too long for a path we'd want, or gone meanwhile: not ours to judge.
            continue;
        }
        let name = String::from_utf16_lossy(&name[..name_len as usize]);
        if !name.eq_ignore_ascii_case("Wallpaper") || kind != REG_SZ.0 {
            continue;
        }
        let words: Vec<u16> = data[..data_len as usize]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .take_while(|c| *c != 0)
            .collect();
        let path = String::from_utf16_lossy(&words);
        if !path.is_empty() {
            return Ok(Some((name, path)));
        }
    }
    Ok(None)
}

/// Desktop key name (`{GUID}`), value name, path.
fn in_registry() -> io::Result<Vec<(String, String, String)>> {
    let Some(desktops) = open(DESKTOPS, KEY_READ)? else {
        return Ok(Vec::new());
    };
    let mut found = Vec::new();
    for i in 0.. {
        let mut name = [0u16; 64];
        let mut len = name.len() as u32;
        let e = unsafe {
            RegEnumKeyExW(
                desktops.0,
                i,
                Some(PWSTR(name.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
        };
        if e == ERROR_NO_MORE_ITEMS {
            break;
        }
        if e.is_err() {
            continue;
        }
        let desktop = String::from_utf16_lossy(&name[..len as usize]);
        if let Some(key) = open(&format!(r"{DESKTOPS}\{desktop}"), KEY_READ)?
            && let Some((value, path)) = wallpaper_value(&key)?
        {
            found.push((desktop, value, path));
        }
    }
    Ok(found)
}

fn read_file() -> io::Result<Option<Entries>> {
    match fs::read_to_string(file()?) {
        Ok(text) => Ok(Some(saved::parse(&text))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn write_file(entries: &Entries) -> io::Result<()> {
    let path = file()?;
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let temporary = path.with_extension("txt.new");
    {
        use io::Write;
        let mut f = fs::File::create(&temporary)?;
        f.write_all(saved::format(entries).as_bytes())?;
        f.sync_all()?;
    }
    fs::rename(&temporary, &path)
}

/// Moves Windows' per-desktop wallpapers aside. Entries made since an earlier time are added to
/// what was kept then.
pub fn take_over() -> io::Result<()> {
    user_files::as_user(|| {
        let now = in_registry()?;
        if now.is_empty() {
            return Ok(());
        }
        let kept = read_file()?.unwrap_or_default();
        let found: Entries = now.iter().map(|(d, _, p)| (d.clone(), p.clone())).collect();
        write_file(&saved::merge(kept, &found))?;
        for (desktop, value, _) in &now {
            if let Some(key) = open(&format!(r"{DESKTOPS}\{desktop}"), KEY_SET_VALUE)? {
                let e = unsafe { RegDeleteValueW(key.0, &HSTRING::from(value.as_str())) };
                if e.is_err() && e != ERROR_FILE_NOT_FOUND {
                    return Err(win32(e));
                }
            }
        }
        log::info!("moved {} of Windows' desktop wallpapers aside", now.len());
        Ok(())
    })
}

/// Puts them back into the registry, and tells Explorer for the desktops that exist, so that it
/// shows at once. COM has to be set up on this thread.
///
/// Explorer alone isn't enough: it only writes the registry when the picture differs from the one
/// it has in memory, which it still has from before they were moved aside.
pub fn give_back() -> io::Result<()> {
    let Some((kept, newer)) = user_files::as_user(|| {
        let Some(kept) = read_file()? else {
            return Ok(None);
        };
        // Set in Windows' settings while ours were on: newer than what was kept.
        let newer: Vec<String> = in_registry()?.into_iter().map(|(d, _, _)| d).collect();
        Ok(Some((kept, newer)))
    })?
    else {
        return Ok(());
    };
    let kept: Entries = kept
        .into_iter()
        .filter(|(d, _)| !newer.iter().any(|n| n.eq_ignore_ascii_case(d)))
        .collect();
    let id = |desktop: &str| GUID::try_from(desktop.trim_matches(['{', '}'])).ok();
    let by_id: Vec<(GUID, String)> = kept
        .iter()
        .filter_map(|(d, p)| Some((id(d)?, p.clone())))
        .collect();
    // Explorer may be away, then the registry has to do until it's back.
    let applied = vd::set_windows_wallpapers(&by_id)
        .inspect_err(|e| log::warn!("Explorer can't take back desktop wallpapers now: {e}"))
        .unwrap_or_default();
    user_files::as_user(|| {
        let mut written = 0;
        for (desktop, path) in &kept {
            let Some(key) = open(&format!(r"{DESKTOPS}\{desktop}"), KEY_SET_VALUE)? else {
                continue; // That desktop is gone for good.
            };
            let data: Vec<u8> = path
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect();
            let e = unsafe { RegSetValueExW(key.0, w!("Wallpaper"), None, REG_SZ, Some(&data)) };
            if e.is_err() {
                return Err(win32(e));
            }
            written += 1;
        }
        fs::remove_file(file()?)?;
        let gone = kept.len() - written;
        log::info!(
            "gave back {written} of Windows' desktop wallpapers, {} of them through Explorer; {gone} \
             were for desktops that are gone",
            applied.len()
        );
        Ok(())
    })
}
