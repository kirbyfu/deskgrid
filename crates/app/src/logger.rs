//! Plain file logger: `%LOCALAPPDATA%\deskgrid\deskgrid.log`. When it gets too big it becomes
//! `.old`, replacing the previous one, and a new one is started.

use std::{
    backtrace::Backtrace,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    thread,
};

use log::{LevelFilter, Log, Metadata, Record};
use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::user_files;

const MAX_SIZE: u64 = 1024 * 1024;

struct Output {
    path: PathBuf,
    /// `None` if it couldn't be opened again after it got too big.
    file: Option<File>,
    size: u64,
}

impl Output {
    fn open(path: &Path) -> io::Result<(File, u64)> {
        let file = user_files::as_user(|| OpenOptions::new().create(true).append(true).open(path))?;
        let size = file.metadata()?.len();
        Ok((file, size))
    }

    fn write(&mut self, line: &str) {
        if self.size + line.len() as u64 > MAX_SIZE {
            self.file = None; // Windows doesn't rename open files.
            let old = self.path.with_extension("log.old");
            let _ = user_files::as_user(|| fs::rename(&self.path, old));
        }
        if self.file.is_none()
            && let Ok((file, size)) = Self::open(&self.path)
        {
            (self.file, self.size) = (Some(file), size);
        }
        if let Some(file) = &mut self.file
            && file.write_all(line.as_bytes()).is_ok()
        {
            self.size += line.len() as u64;
        }
    }
}

struct FileLogger(Mutex<Output>);

impl Log for FileLogger {
    fn enabled(&self, _: &Metadata) -> bool {
        true
    }

    fn log(&self, record: &Record) {
        let t = unsafe { GetLocalTime() };
        // One write per line, so lines survive a crash.
        let line = format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03} {:<5} {}\r\n",
            t.wYear,
            t.wMonth,
            t.wDay,
            t.wHour,
            t.wMinute,
            t.wSecond,
            t.wMilliseconds,
            record.level(),
            record.args()
        );
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .write(&line);
    }

    fn flush(&self) {}
}

pub fn init() -> io::Result<()> {
    // First, so that a panic ends the process even if there is no log to write it to.
    std::panic::set_hook(Box::new(|info| {
        let thread = thread::current();
        let name = thread.name().unwrap_or("unnamed");
        log::error!("thread {name} {info}\r\n{}", Backtrace::force_capture());
        crate::label::restore_after_panic();
        // Without one of its threads deskgrid would go on swallowing hotkeys for nothing. Aborting
        // leaves a crash dump.
        std::process::abort();
    }));
    let folder = user_files::local()?;
    user_files::as_user(|| fs::create_dir_all(&folder))?;
    let path = folder.join("deskgrid.log");
    let (file, size) = Output::open(&path)?;
    let output = Output {
        path,
        file: Some(file),
        size,
    };
    log::set_boxed_logger(Box::new(FileLogger(Mutex::new(output)))).map_err(io::Error::other)?;
    log::set_max_level(LevelFilter::Debug);
    Ok(())
}
