//! Connection to the app.

use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::Path,
    sync::{
        Arc, Mutex, PoisonError,
        mpsc::{self, Receiver, Sender},
    },
    thread::JoinHandle,
    time::Duration,
};

use deskgrid_ipc::{PIPE_NAME, Status, ToApp, encode, pipe::Pipe};
use windows::core::Result;

const CONNECT: Duration = Duration::from_secs(10);
const MAX_LOG: u64 = 256 * 1024;

struct Link {
    pipe: Arc<Pipe>,
    out: Sender<ToApp>,
    writer: JoinHandle<()>,
    last_error: String,
}

static LINK: Mutex<Option<Link>> = Mutex::new(None);

/// Never blocks, so it can be used on Explorer's UI threads. Without a connection the message is
/// lost, except that problems go to a log file.
pub fn send(message: ToApp) {
    let mut link = LINK.lock().unwrap_or_else(PoisonError::into_inner);
    match (&mut *link, message) {
        (Some(link), message) => {
            if let ToApp::Status(Status::Error(text)) = &message {
                // The same thing can go wrong at every repaint.
                if link.last_error == *text {
                    return;
                }
                link.last_error.clone_from(text);
            }
            let _ = link.out.send(message);
        }
        (None, ToApp::Status(Status::Error(text) | Status::Crashed { details: text, .. })) => {
            log(&text);
        }
        _ => {}
    }
}

pub fn note(text: String) {
    send(ToApp::Status(Status::Note(text)));
}

pub fn error(text: String) {
    send(ToApp::Status(Status::Error(text)));
}

/// `%LOCALAPPDATA%\deskgrid\tap.log`, for what the app can't be told.
pub fn log(line: &str) {
    let write = || -> io::Result<()> {
        let base = std::env::var_os("LOCALAPPDATA").ok_or_else(|| io::Error::other("no folder"))?;
        let dir = Path::new(&base).join("deskgrid");
        fs::create_dir_all(&dir)?;
        let path = dir.join("tap.log");
        let full = fs::metadata(&path).is_ok_and(|m| m.len() > MAX_LOG);
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .append(!full)
            .truncate(full)
            .open(path)?;
        file.write_all(format!("{line}\r\n").as_bytes())
    };
    let _ = write();
}

/// Connects. The caller reads from the pipe, a thread writes to it.
pub fn connect() -> Result<Arc<Pipe>> {
    let pipe = Arc::new(Pipe::connect(PIPE_NAME, CONNECT)?);
    let (out, messages) = mpsc::channel();
    let writer = {
        let pipe = pipe.clone();
        std::thread::spawn(move || write(&pipe, messages))
    };
    let link = Link {
        pipe: pipe.clone(),
        out,
        writer,
        last_error: String::new(),
    };
    *LINK.lock().unwrap_or_else(PoisonError::into_inner) = Some(link);
    Ok(pipe)
}

fn write(pipe: &Pipe, messages: Receiver<ToApp>) {
    for message in messages {
        let Ok(bytes) = encode(&message) else {
            continue;
        };
        if pipe.write(&bytes).is_err() {
            break;
        }
    }
}

/// Makes the reading side stop, which ends the session.
pub fn hang_up() {
    let link = LINK.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(link) = &*link else { return };
    let pipe = link.pipe.clone();
    // Not right away: what was said last should still get through.
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        pipe.cancel();
    });
}

/// Returns once everything said so far is written and no thread of ours uses the pipe any more.
pub fn disconnect() {
    let link = LINK.lock().unwrap_or_else(PoisonError::into_inner).take();
    let Some(link) = link else { return };
    drop(link.out);
    for _ in 0..50 {
        if link.writer.is_finished() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // Only matters if the app hangs.
    link.pipe.cancel();
    let _ = link.writer.join();
}
