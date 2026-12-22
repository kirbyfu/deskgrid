//! Receives Windows' accessibility events, on a thread of its own: only `GetMessage` wakes up for
//! them. `MsgWaitForMultipleObjectsEx`, which [`crate::mailbox`] needs for its timer, sleeps on,
//! and they'd arrive with the next message, seconds later.

use std::{cell::RefCell, sync::mpsc, thread};

use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    System::Threading::{
        GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
    },
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        WindowsAndMessaging::{
            EVENT_SYSTEM_FOREGROUND, GetMessageW, MSG, PM_NOREMOVE, PeekMessageW,
            PostThreadMessageW, WINEVENT_OUTOFCONTEXT, WM_QUIT,
        },
    },
};

/// Windows are passed on as plain numbers, as they can't be sent between threads otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seen {
    /// This window became the foreground window.
    Foreground(usize),
}

type Sink = Box<dyn Fn(Seen)>;

thread_local! {
    static SINK: RefCell<Option<Sink>> = const { RefCell::new(None) };
}

/// Stops when dropped.
pub struct Listener {
    thread_id: u32,
    thread: Option<thread::JoinHandle<()>>,
}

impl Listener {
    pub fn start(sink: impl Fn(Seen) + Send + 'static) -> Self {
        let (ready, started) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("listener".into())
            .spawn(move || {
                SINK.set(Some(Box::new(sink)));
                unsafe {
                    // Creates the message queue, so that posting to it works from now on.
                    let _ = PeekMessageW(&mut MSG::default(), None, 0, 0, PM_NOREMOVE);
                    if let Err(e) =
                        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL)
                    {
                        log::warn!("listener thread priority: {e}");
                    }
                    let _ = ready.send(GetCurrentThreadId());
                }
                run();
            })
            .expect("can't start a thread");
        Self {
            thread_id: started.recv().expect("the listener thread answers"),
            thread: Some(thread),
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_ok()
            && let Some(thread) = self.thread.take()
        {
            let _ = thread.join();
        }
    }
}

/// Calls `f` for these events, first and last, of a process or, with 0, of all. The calling thread
/// gets the calls in `GetMessage`.
pub fn hook(
    events: (u32, u32),
    process: u32,
    f: extern "system" fn(HWINEVENTHOOK, u32, HWND, i32, i32, u32, u32),
) -> Option<HWINEVENTHOOK> {
    let (first, last) = events;
    let hook = unsafe {
        SetWinEventHook(
            first,
            last,
            None,
            Some(f),
            process,
            0,
            WINEVENT_OUTOFCONTEXT,
        )
    };
    if hook.is_invalid() {
        log::error!("can't follow window events {first:#x} to {last:#x}");
        return None;
    }
    Some(hook)
}

pub fn unhook(hook: Option<HWINEVENTHOOK>) {
    if let Some(hook) = hook {
        let _ = unsafe { UnhookWinEvent(hook) };
    }
}

fn run() {
    let foreground = hook(
        (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
        0,
        on_event,
    );
    let mut msg = MSG::default();
    // There are no windows on this thread, so nothing to dispatch.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {}
    unhook(foreground);
}

extern "system" fn on_event(_: HWINEVENTHOOK, _: u32, hwnd: HWND, _: i32, _: i32, _: u32, _: u32) {
    SINK.with_borrow(|sink| {
        if let Some(sink) = sink {
            sink(Seen::Foreground(hwnd.0 as usize));
        }
    });
}
