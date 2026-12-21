//! Sending messages to a thread that also runs a Win32 message loop and has deadlines to keep.

use std::{
    sync::{
        Arc,
        mpsc::{self, TryRecvError},
    },
    time::Instant,
};

use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0},
        System::Threading::{
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateEventW, CreateWaitableTimerExW, INFINITE,
            SetEvent, SetWaitableTimer, TIMER_ALL_ACCESS,
        },
        UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE,
            PeekMessageW, QS_ALLINPUT, TranslateMessage,
        },
    },
    core::Result,
};

struct Handle(HANDLE);

// Kernel handles can be used from any thread.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

pub struct Sender<T> {
    /// Only `None` while being dropped.
    tx: Option<mpsc::Sender<T>>,
    wake: Arc<Handle>,
}

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            wake: self.wake.clone(),
        }
    }
}

impl<T> Sender<T> {
    /// Never blocks. A receiver that has quit is ignored.
    pub fn send(&self, message: T) {
        if self.tx.as_ref().is_some_and(|tx| tx.send(message).is_ok()) {
            let _ = unsafe { SetEvent(self.wake.0) };
        }
    }
}

impl<T> Drop for Sender<T> {
    fn drop(&mut self) {
        // If this was the last one, the receiver has to wake up to notice.
        self.tx = None;
        let _ = unsafe { SetEvent(self.wake.0) };
    }
}

pub struct Receiver<T> {
    rx: mpsc::Receiver<T>,
    wake: Arc<Handle>,
    timer: Handle,
}

#[derive(Debug)]
pub enum Event<T> {
    Message(T),
    /// Window messages were dispatched, or hooks called. Accessibility events don't end the wait,
    /// see [`crate::listener`].
    Dispatched,
    Deadline,
    /// All senders are gone.
    Closed,
}

pub fn mailbox<T>() -> Result<(Sender<T>, Receiver<T>)> {
    let (tx, rx) = mpsc::channel();
    unsafe {
        let wake = Arc::new(Handle(CreateEventW(None, false, false, None)?));
        // Ordinary timers are only good to about 15 ms.
        let timer = Handle(CreateWaitableTimerExW(
            None,
            None,
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            TIMER_ALL_ACCESS.0,
        )?);
        let sender = Sender {
            tx: Some(tx),
            wake: wake.clone(),
        };
        Ok((sender, Receiver { rx, wake, timer }))
    }
}

impl<T> Receiver<T> {
    /// A message that is waiting, if any, without dispatching anything.
    pub fn try_next(&self) -> Option<T> {
        self.rx.try_recv().ok()
    }

    /// Sleeps until something happens. Without a `deadline` no timer runs.
    pub fn next(&mut self, deadline: Option<Instant>) -> Event<T> {
        loop {
            match self.rx.try_recv() {
                Ok(message) => return Event::Message(message),
                Err(TryRecvError::Disconnected) => return Event::Closed,
                Err(TryRecvError::Empty) => {}
            }
            if dispatch() {
                return Event::Dispatched;
            }
            let handles = [self.wake.0, self.timer.0];
            let mut used = 1;
            if let Some(deadline) = deadline {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Event::Deadline;
                }
                // Negative: relative, in units of 100 ns.
                let due = -(i64::try_from(left.as_nanos() / 100).unwrap_or(i64::MAX)).max(1);
                match unsafe { SetWaitableTimer(self.timer.0, &due, 0, None, None, false) } {
                    Ok(()) => used = 2,
                    Err(e) => {
                        log::error!("timer: {e}");
                        return Event::Deadline;
                    }
                }
            }
            let woken_by = unsafe {
                MsgWaitForMultipleObjectsEx(
                    Some(&handles[..used]),
                    INFINITE,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                )
            };
            if woken_by.0 == WAIT_OBJECT_0.0 + used as u32 {
                // Keyboard hooks are called in there without counting as a message.
                dispatch();
                return Event::Dispatched;
            }
        }
    }
}

/// Dispatches the window messages that are waiting.
fn dispatch() -> bool {
    let mut any = false;
    let mut msg = MSG::default();
    while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
        any = true;
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    any
}
