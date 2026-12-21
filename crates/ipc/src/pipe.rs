//! Either end of the named pipe. Can be read on one thread and written on another at the same time,
//! which a pipe opened the usual way doesn't allow: hence the overlapped I/O.

use std::{
    sync::atomic::{AtomicBool, Ordering::SeqCst},
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED,
            ERROR_PIPE_NOT_CONNECTED, HANDLE,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_APPEND_DATA, FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ,
            FILE_GENERIC_WRITE, FILE_SHARE_NONE, OPEN_EXISTING, ReadFile, SECURITY_IDENTIFICATION,
            SECURITY_SQOS_PRESENT, WriteFile,
        },
        System::{
            IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
            Pipes::ConnectNamedPipe,
            Threading::CreateEventW,
        },
    },
    core::{HSTRING, Result},
};

/// What a client needs. For pipes the right to append means making further instances of the pipe,
/// so clients neither get nor ask for it: `GENERIC_WRITE` would include it.
pub const CLIENT_ACCESS: u32 = FILE_GENERIC_READ.0 | (FILE_GENERIC_WRITE.0 & !FILE_APPEND_DATA.0);

const _: () = assert!(CLIENT_ACCESS == 0x12019b);

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

pub struct Pipe {
    handle: Handle,
    cancelled: AtomicBool,
}

// Kernel handles can be used from any thread.
unsafe impl Send for Pipe {}
unsafe impl Sync for Pipe {}

impl Pipe {
    /// Takes over a pipe handle.
    ///
    /// # Safety
    /// It must have been opened with `FILE_FLAG_OVERLAPPED` and belong to the caller.
    pub unsafe fn from_raw(handle: HANDLE) -> Self {
        Self {
            handle: Handle(handle),
            cancelled: AtomicBool::new(false),
        }
    }

    /// Connects to a server, waiting for it if it isn't there yet or busy.
    pub fn connect(name: &str, timeout: Duration) -> Result<Self> {
        let name = HSTRING::from(name);
        let deadline = Instant::now() + timeout;
        loop {
            let handle = unsafe {
                CreateFileW(
                    &name,
                    CLIENT_ACCESS,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    // The server may know who we are, but not act as us.
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    None,
                )
            };
            match handle {
                Ok(handle) => return Ok(unsafe { Self::from_raw(handle) }),
                Err(e) if Instant::now() > deadline => return Err(e),
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    pub fn raw(&self) -> HANDLE {
        self.handle.0
    }

    /// On the server's end: waits for a client.
    pub fn accept(&self) -> Result<()> {
        let result = self
            .wait_for(|overlapped| unsafe { ConnectNamedPipe(self.handle.0, Some(overlapped)) });
        match result {
            Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => Ok(()),
            result => result.map(|_| ()),
        }
    }

    /// Waits for data. Returns 0 once the other end is gone.
    pub fn read(&self, buffer: &mut [u8]) -> Result<usize> {
        let result = self.wait_for(|overlapped| unsafe {
            ReadFile(self.handle.0, Some(buffer), None, Some(overlapped))
        });
        let gone = [ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED].map(|e| e.to_hresult());
        match result {
            Err(e) if gone.contains(&e.code()) => Ok(0),
            result => result,
        }
    }

    pub fn write(&self, mut bytes: &[u8]) -> Result<()> {
        while !bytes.is_empty() {
            let written = self.wait_for(|overlapped| unsafe {
                WriteFile(self.handle.0, Some(bytes), None, Some(overlapped))
            })?;
            bytes = bytes.get(written..).unwrap_or_default();
        }
        Ok(())
    }

    /// Makes everything that's waiting on another thread fail, and everything from now on.
    pub fn cancel(&self) {
        self.cancelled.store(true, SeqCst);
        let _ = unsafe { CancelIoEx(self.handle.0, None) };
    }

    fn wait_for(&self, start: impl FnOnce(*mut OVERLAPPED) -> Result<()>) -> Result<usize> {
        let event = Handle(unsafe { CreateEventW(None, true, false, None)? });
        let mut overlapped = OVERLAPPED {
            hEvent: event.0,
            ..Default::default()
        };
        match start(&mut overlapped) {
            Err(e) if e.code() != ERROR_IO_PENDING.to_hresult() => return Err(e),
            _ => {}
        }
        // Checked after the start, so that `cancel` either sees the operation or is seen here.
        if self.cancelled.load(SeqCst) {
            let _ = unsafe { CancelIoEx(self.handle.0, Some(&overlapped)) };
        }
        let mut transferred = 0;
        // Windows writes to `overlapped` and the buffer until this returns.
        unsafe { GetOverlappedResult(self.handle.0, &overlapped, &mut transferred, true)? };
        Ok(transferred as usize)
    }
}
