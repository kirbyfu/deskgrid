//! Our end of the pipe. Serves one DLL at a time, on a thread of its own.

use std::{
    io,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU32, Ordering::SeqCst},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use deskgrid_ipc::{
    Decoder, PIPE_NAME, PROTOCOL_VERSION, ToApp, ToTap, encode,
    pipe::{CLIENT_ACCESS, Pipe},
};
use windows::{
    Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::{
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
            },
            PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::{
            FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES,
            PIPE_ACCESS_DUPLEX,
        },
        System::Pipes::{
            CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_TYPE_BYTE, PIPE_WAIT,
        },
    },
    core::{Error, HSTRING, Result},
};

use super::feed::Feed;
use crate::system;

const RETRY: Duration = Duration::from_millis(500);

pub enum Event {
    Connected { pid: u32 },
    Message(ToApp),
    Disconnected { pid: u32 },
}

pub struct Server {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

struct Shared {
    /// The only process let in, or 0.
    allowed: AtomicU32,
    stopping: AtomicBool,
    /// Being waited on or talked through.
    current: Mutex<Option<Arc<Pipe>>>,
}

impl Server {
    /// Fails if another program already has a pipe of that name.
    pub fn start(feed: Feed, events: impl Fn(Event) + Send + 'static) -> Result<Self> {
        let security = PipeSecurity::new()?;
        let pipe = create_pipe(&security, true)?;
        let shared = Arc::new(Shared {
            allowed: AtomicU32::new(0),
            stopping: AtomicBool::new(false),
            current: Mutex::new(Some(pipe.clone())),
        });
        let thread = {
            let shared = shared.clone();
            spawn("taskbar pipe", move || {
                serve(&shared, &security, pipe, &feed, &events);
            })?
        };
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    pub fn allow(&self, pid: u32) {
        self.shared.allowed.store(pid, SeqCst);
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.stopping.store(true, SeqCst);
        if let Some(pipe) = &*self.shared.current() {
            pipe.cancel();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Shared {
    fn current(&self) -> MutexGuard<'_, Option<Arc<Pipe>>> {
        self.current.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub fn spawn(name: &str, f: impl FnOnce() + Send + 'static) -> io::Result<JoinHandle<()>> {
    thread::Builder::new().name(name.into()).spawn(f)
}

fn serve(
    shared: &Shared,
    security: &PipeSecurity,
    mut pipe: Arc<Pipe>,
    feed: &Feed,
    events: &impl Fn(Event),
) {
    loop {
        let accepted = pipe.accept();
        if shared.stopping.load(SeqCst) {
            return;
        }
        match accepted.and_then(|()| client(&pipe)) {
            Ok(pid) if pid == shared.allowed.load(SeqCst) => {
                if let Err(e) = talk(&pipe, pid, feed, events) {
                    log::warn!("taskbar pipe: {e}");
                }
            }
            Ok(pid) => log::warn!("taskbar pipe: turned away process {pid}"),
            // For example, it has already left again.
            Err(e) => log::warn!("taskbar pipe: {e}"),
        }
        // The old one only goes once the new one exists, so nobody else can take the name.
        let Some(next) = next_pipe(shared, security) else {
            return;
        };
        *shared.current() = Some(next.clone());
        if shared.stopping.load(SeqCst) {
            return;
        }
        pipe = next;
    }
}

/// Keeps trying. `None` if we're to stop.
fn next_pipe(shared: &Shared, security: &PipeSecurity) -> Option<Arc<Pipe>> {
    let mut failed = false;
    while !shared.stopping.load(SeqCst) {
        match create_pipe(security, false) {
            Ok(pipe) => return Some(pipe),
            Err(e) if !failed => log::error!("taskbar pipe: {e}, trying again"),
            Err(_) => {}
        }
        failed = true;
        thread::sleep(RETRY);
    }
    None
}

fn client(pipe: &Pipe) -> Result<u32> {
    let mut pid = 0;
    unsafe { GetNamedPipeClientProcessId(pipe.raw(), &mut pid)? };
    Ok(pid)
}

/// Until the DLL disconnects.
fn talk(pipe: &Arc<Pipe>, pid: u32, feed: &Feed, events: &impl Fn(Event)) -> Result<()> {
    feed.connected();
    events(Event::Connected { pid });
    let writer = {
        let (pipe, feed) = (pipe.clone(), feed.clone());
        spawn("taskbar writer", move || write(&pipe, &feed))
    };
    let result = if writer.is_ok() {
        read(pipe, events)
    } else {
        Ok(())
    };
    // The writer may be waiting for either.
    feed.disconnected();
    pipe.cancel();
    if let Ok(writer) = writer {
        let _ = writer.join();
    }
    events(Event::Disconnected { pid });
    result
}

fn read(pipe: &Pipe, events: &impl Fn(Event)) -> Result<()> {
    let mut decoder = Decoder::<ToApp>::new();
    let mut buffer = [0; 4096];
    loop {
        let read = pipe.read(&mut buffer)?;
        if read == 0 {
            return Ok(());
        }
        decoder.push(&buffer[..read]);
        while let Some(message) = decoder.next() {
            match message {
                Ok(ToApp::Hello { version, .. }) if version != PROTOCOL_VERSION => {
                    // It finds out from our hello, and goes.
                    log::warn!("the taskbar DLL speaks version {version}");
                }
                Ok(ToApp::Hello { .. }) => {}
                Ok(message) => events(Event::Message(message)),
                Err(e) => {
                    log::error!("message from the taskbar: {e}");
                    return Ok(());
                }
            }
        }
    }
}

fn write(pipe: &Pipe, feed: &Feed) {
    let hello = ToTap::Hello {
        version: PROTOCOL_VERSION,
    };
    let mut batch = Some(vec![hello]);
    while let Some(messages) = batch {
        let mut bytes = Vec::new();
        for message in &messages {
            match encode(message) {
                Ok(frame) => bytes.extend(frame),
                Err(e) => log::error!("for the taskbar: {e}"),
            }
        }
        if pipe.write(&bytes).is_err() {
            return; // the reader notices as well
        }
        batch = feed.next();
    }
}

fn create_pipe(security: &PipeSecurity, first: bool) -> Result<Arc<Pipe>> {
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: security.0.0,
        bInheritHandle: false.into(),
    };
    let first = if first {
        FILE_FLAG_FIRST_PIPE_INSTANCE
    } else {
        FILE_FLAGS_AND_ATTRIBUTES(0)
    };
    let mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | first;
    let kind = PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
    let name = HSTRING::from(PIPE_NAME);
    let pipe =
        unsafe { CreateNamedPipeW(&name, mode, kind, 2, 65536, 65536, 0, Some(&attributes)) };
    if pipe.is_invalid() {
        return Err(Error::from_thread());
    }
    Ok(Arc::new(unsafe { Pipe::from_raw(pipe) }))
}

/// Lets the user's own non-elevated processes in, of which [`serve`] only keeps Explorer. By default
/// a pipe made by an elevated process only grants administrators full access and is labelled high
/// integrity, which stops Explorer from writing to it.
struct PipeSecurity(PSECURITY_DESCRIPTOR);

// Just memory.
unsafe impl Send for PipeSecurity {}

impl PipeSecurity {
    fn new() -> Result<Self> {
        let sid = system::user_sid()?;
        let access = if system::is_elevated() {
            // Only administrators (BA) can do more than connect, such as offering the same pipe
            // themselves. They also have to own it: an owner can change all this.
            format!("O:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;{CLIENT_ACCESS:#x};;;{sid})")
        } else {
            format!("D:P(A;;GA;;;SY)(A;;GA;;;{sid})")
        };
        // NW: no write from below the medium (ME) integrity level.
        let sddl = HSTRING::from(format!("{access}S:(ML;;NW;;;ME)"));
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &sddl,
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )?;
        }
        Ok(Self(descriptor))
    }
}

impl Drop for PipeSecurity {
    fn drop(&mut self) {
        unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
    }
}
