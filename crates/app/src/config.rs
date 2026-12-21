//! The config file on disk, `%APPDATA%\deskgrid\config.toml`: creating, saving and following it.

use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    thread,
};

use deskgrid_core::config::{Config, Reload, Reloader};
use windows::{
    Win32::{
        Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
        Storage::FileSystem::{
            FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
            FindFirstChangeNotificationW, FindNextChangeNotification,
        },
        System::Threading::{INFINITE, WaitForSingleObject},
    },
    core::HSTRING,
};

use crate::user_files::{self, as_user};

const HEADER: &str = "\
# deskgrid's settings. Changes apply as soon as the file is saved.
# Hotkeys are written like \"Ctrl+Alt+Right\"; \"\" leaves an action without one.

";

/// Saving takes an editor several steps. The file is read once it has been quiet for this long.
const QUIET_MS: u32 = 100;
/// In case an editor or virus scanner still has the file open.
const READ_TRIES: u32 = 5;

pub use user_files::roaming as folder;

fn file(folder: &Path) -> PathBuf {
    folder.join("config.toml")
}

/// The text we saved last, until someone else changes the file: [`watch`] doesn't report that.
/// Locked while the file is written or read, so that an older version of ours is never taken for
/// someone else's.
static SAVED: Mutex<Option<String>> = Mutex::new(None);

/// Replaces the file in one step, so that it is never half written. Only touches the values that
/// changed. An unusable file is kept as `config.toml.bak`.
pub fn save(config: &Config) -> io::Result<()> {
    let folder = folder()?;
    as_user(|| save_in(&folder, config))
}

fn save_in(folder: &Path, config: &Config) -> io::Result<()> {
    let path = file(folder);
    fs::create_dir_all(folder)?;
    let mut saved = SAVED.lock().unwrap_or_else(|e| e.into_inner());
    let old = read(&path)?.unwrap_or_default();
    let text = config.update_toml(&old).filter(|_| !old.trim().is_empty());
    let text = match text {
        // The TOML library only writes the Unix kind of line ends.
        Some(text) if old.contains("\r\n") => text.replace("\r\n", "\n").replace('\n', "\r\n"),
        Some(text) => text,
        None => {
            if !old.trim().is_empty() {
                fs::copy(&path, folder.join("config.toml.bak"))?;
            }
            format!("{HEADER}{}", config.to_toml()).replace('\n', "\r\n")
        }
    };
    if text == old {
        return Ok(());
    }
    let temporary = folder.join("config.toml.new");
    let mut new = File::create(&temporary)?;
    new.write_all(text.as_bytes())?;
    // Or the new name could be on the disk before the contents, if the power fails.
    new.sync_all()?;
    drop(new);
    fs::rename(&temporary, &path)?;
    *saved = Some(text);
    Ok(())
}

/// The config to start with.
pub struct Loaded {
    pub config: Config,
    /// What is wrong with the file, if anything.
    pub problem: Option<String>,
    /// `config` is only a stand-in for a file that can't be used. Nothing lasting may be done
    /// because of it.
    pub stand_in: bool,
}

/// Creates the file if there is none, but never touches an unusable one.
pub fn load() -> Loaded {
    let stand_in = |problem| Loaded {
        config: Config::default(),
        problem: Some(problem),
        stand_in: true,
    };
    match folder().and_then(|f| read(&file(&f))) {
        Ok(Some(text)) => match Config::from_toml(&text) {
            Ok(config) => Loaded {
                config,
                problem: None,
                stand_in: false,
            },
            Err(e) => stand_in(e.to_string()),
        },
        Ok(None) => {
            let config = Config::default();
            let problem = save(&config).err().map(|e| format!("can't create it: {e}"));
            Loaded {
                config,
                problem,
                stand_in: false,
            }
        }
        Err(e) => stand_in(e.to_string()),
    }
}

#[derive(Debug)]
pub enum Change {
    New(Box<Config>),
    /// The file can't be used, with the reason. Everything stays as it was.
    Bad(String),
}

/// Reports changes to the file for as long as the process runs. The thread sleeps in between.
/// `current` is the config in force, see [`Loaded`] for `stand_in`.
pub fn watch(current: Config, stand_in: bool, on_change: impl Fn(Change) + Send + 'static) {
    thread::Builder::new()
        .name("config".into())
        .spawn(move || {
            if let Err(e) = follow(Reloader::new(current, stand_in), on_change) {
                log::error!("changes to the config file won't be noticed: {e}");
            }
        })
        .expect("can't start a thread");
}

fn follow(mut reloader: Reloader, on_change: impl Fn(Change)) -> io::Result<()> {
    let folder = folder()?;
    let notifications: HANDLE = as_user(|| unsafe {
        fs::create_dir_all(&folder)?;
        // The folder rather than the file: many editors write a new file and rename it.
        Ok(FindFirstChangeNotificationW(
            &HSTRING::from(folder.as_path()),
            false,
            FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE,
        )?)
    })?;
    loop {
        // Also once at the start, in case it changed after it was loaded.
        let mut wait = QUIET_MS;
        loop {
            match unsafe { WaitForSingleObject(notifications, wait) } {
                WAIT_OBJECT_0 => {
                    unsafe { FindNextChangeNotification(notifications)? };
                    wait = QUIET_MS;
                }
                WAIT_TIMEOUT => break,
                _ => return Err(io::Error::last_os_error()),
            }
        }
        let (text, ours) = {
            let mut saved = SAVED.lock().unwrap_or_else(|e| e.into_inner());
            let text = read(&file(&folder));
            let ours = matches!(&text, Ok(Some(text)) if saved.as_ref() == Some(text));
            if !ours {
                *saved = None;
            }
            (text, ours)
        };
        match text {
            Ok(Some(text)) => match reloader.read(&text) {
                Reload::Unchanged => {}
                _ if ours => {}
                Reload::New(config) => on_change(Change::New(config)),
                Reload::Bad(why) => on_change(Change::Bad(why)),
            },
            Ok(None) => log::info!("there is no config file, keeping the settings"),
            Err(e) => on_change(Change::Bad(e.to_string())),
        }
        if unsafe { WaitForSingleObject(notifications, INFINITE) } != WAIT_OBJECT_0 {
            return Err(io::Error::last_os_error());
        }
        unsafe { FindNextChangeNotification(notifications)? };
    }
}

/// `None` if the file doesn't exist.
fn read(path: &Path) -> io::Result<Option<String>> {
    let mut tries = 1;
    loop {
        match as_user(|| fs::read_to_string(path)) {
            Ok(text) => return Ok(Some(text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) if tries == READ_TRIES => return Err(e),
            Err(_) => {
                tries += 1;
                thread::sleep(std::time::Duration::from_millis(100));
            }
        }
    }
}
