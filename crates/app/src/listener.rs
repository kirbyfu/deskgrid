//! Receives Windows' accessibility events, on a thread of its own: only `GetMessage` wakes up for
//! them. `MsgWaitForMultipleObjectsEx`, which [`crate::mailbox`] needs for its timer, sleeps on,
//! and they'd arrive with the next message, seconds later.

use std::{cell::RefCell, sync::mpsc, thread};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::Threading::{
            GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
        },
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
            WindowsAndMessaging::{
                CHILDID_SELF, EVENT_OBJECT_SHOW, EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_FOREGROUND,
                GetMessageW, MSG, OBJID_WINDOW, PM_NOREMOVE, PeekMessageW, PostThreadMessageW,
                WINEVENT_OUTOFCONTEXT, WM_APP, WM_QUIT,
            },
        },
    },
    core::Result,
};

/// Windows are passed on as plain numbers, as they can't be sent between threads otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seen {
    /// This window became the foreground window.
    Foreground(usize),
    /// A window of the watched process was shown, moved or the like.
    Changed(usize),
}

type Sink = Box<dyn Fn(Seen)>;

thread_local! {
    static SINK: RefCell<Option<Sink>> = const { RefCell::new(None) };
}

/// With the id of the process to watch in `wparam`, or 0.
const WM_WATCH: u32 = WM_APP + 1;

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

    /// Reports [`Seen::Changed`] for the windows of this process from now on, or no more.
    pub fn watch(&self, process: Option<u32>) {
        let process = WPARAM(process.unwrap_or(0) as usize);
        if let Err(e) = self.post(WM_WATCH, process) {
            log::warn!("watching windows: {e}");
        }
    }

    fn post(&self, message: u32, wparam: WPARAM) -> Result<()> {
        unsafe { PostThreadMessageW(self.thread_id, message, wparam, LPARAM(0)) }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if self.post(WM_QUIT, WPARAM(0)).is_ok()
            && let Some(thread) = self.thread.take()
        {
            let _ = thread.join();
        }
    }
}

fn hook(events: (u32, u32), process: u32) -> Option<HWINEVENTHOOK> {
    let (first, last) = events;
    let hook = unsafe {
        SetWinEventHook(
            first,
            last,
            None,
            Some(on_event),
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

fn unhook(hook: Option<HWINEVENTHOOK>) {
    if let Some(hook) = hook {
        let _ = unsafe { UnhookWinEvent(hook) };
    }
}

fn run() {
    let foreground = hook((EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND), 0);
    let mut watching = None;
    let mut msg = MSG::default();
    // There are no windows on this thread, so nothing to dispatch.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        if msg.message == WM_WATCH {
            unhook(watching.take());
            if msg.wParam.0 != 0 {
                let events = (EVENT_OBJECT_SHOW, EVENT_OBJECT_UNCLOAKED);
                watching = hook(events, msg.wParam.0 as u32);
            }
        }
    }
    unhook(watching);
    unhook(foreground);
}

extern "system" fn on_event(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    let window = hwnd.0 as usize;
    let seen = if event == EVENT_SYSTEM_FOREGROUND {
        Seen::Foreground(window)
    } else if object == OBJID_WINDOW.0 && child == CHILDID_SELF as i32 {
        Seen::Changed(window)
    } else {
        return;
    };
    SINK.with_borrow(|sink| {
        if let Some(sink) = sink {
            sink(seen);
        }
    });
}
