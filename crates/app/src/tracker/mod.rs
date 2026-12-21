//! Follows other programs' windows and feeds the minimap. What counts as a window and what is told
//! when is decided in the `deskgrid-tracker` crate; this is the Windows side of it.
//!
//! One pass over all windows at the start, then WinEvent hooks, on a thread of its own with a low
//! priority that sleeps while nothing happens. Moves and titles are only listened to for programs
//! that have a window in the minimap: listening to everyone means being woken up for every move of
//! the mouse.
//!
//! Which desktops a window is on is the engine's business: see [`Engine`].

mod icons;
mod look;
mod moving;

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    io,
    sync::mpsc,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use deskgrid_core::{Presence, WindowId};
use deskgrid_ipc::{Icon, Settings, ToTap};
use deskgrid_tracker::model::{Event, Model, Output};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::{
            LibraryLoader::GetModuleHandleW,
            Threading::{
                GetCurrentThread, GetCurrentThreadId, SetThreadPriority,
                THREAD_PRIORITY_BELOW_NORMAL,
            },
        },
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
            HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext},
            WindowsAndMessaging::{
                CHILDID_SELF, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
                EVENT_OBJECT_CLOAKED, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE,
                EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_REORDER,
                EVENT_OBJECT_SHOW, EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART, GetDesktopWindow,
                GetMessageW, KillTimer, MSG, OBJID_WINDOW, PM_NOREMOVE, PeekMessageW,
                PostThreadMessageW, RegisterClassW, SetTimer, WINDOW_EX_STYLE,
                WINEVENT_OUTOFCONTEXT, WM_APP, WM_DISPLAYCHANGE, WM_TIMER, WNDCLASSW, WS_POPUP,
            },
        },
    },
    core::w,
};

pub use moving::{move_window, place_window, restored};

use crate::window::{hwnd, id, process};
use look::Desktop;

/// What the tracker needs from whoever controls the desktops. Both are called on the tracker's
/// thread and must not block: just post a message.
pub trait Engine: Send + 'static {
    /// Find out where this window belongs and report it with [`Handle::presence`], now and whenever
    /// that changes. Can be asked again for the same window.
    fn locate(&self, window: WindowId);
    /// It's gone for good, and its handle may be used again.
    fn closed(&self, window: WindowId);
}

/// Wakes the thread up: there are messages or events. Accessibility events alone don't make
/// `GetMessage` return, and `MsgWaitForMultipleObjectsEx` (so [`crate::mailbox`]) doesn't even
/// receive them.
const WM_WAKE: u32 = WM_APP + 1;
/// Events wait this long if the thread is going to wake up by then anyway.
const SOON: Duration = Duration::from_millis(50);

enum Message {
    Presence(WindowId, Option<Presence>),
    Desktops { current: u32, count: u32 },
    Settings(Settings),
    Icon(WindowId, Option<Icon>),
    Watch(Option<Watcher>),
    Quit,
}

/// Gets what the minimap is told as well, on the tracker's thread. Must not block.
pub type Watcher = Box<dyn Fn(ToTap) + Send>;

/// Reports to the tracker from any thread. Never blocks.
#[derive(Clone)]
pub struct Handle {
    tx: mpsc::Sender<Message>,
    thread_id: u32,
}

impl Handle {
    fn send(&self, message: Message) {
        if self.tx.send(message).is_ok() {
            wake(self.thread_id);
        }
    }

    /// Where a window belongs, copies included. `None` if the shell doesn't know it (yet).
    pub fn presence(&self, window: WindowId, presence: Option<Presence>) {
        self.send(Message::Presence(window, presence));
    }

    /// Which desktop is current, from 0, and how many there are. The minimap shows nothing before
    /// the first time.
    pub fn desktops(&self, current: u32, count: u32) {
        self.send(Message::Desktops { current, count });
    }

    pub fn settings(&self, settings: Settings) {
        self.send(Message::Settings(settings));
    }

    /// Someone else to tell everything the minimap is told, starting with all that it knows, or
    /// `None` to stop. One at a time: the overview, while it's open.
    pub fn watch(&self, watcher: Option<Watcher>) {
        self.send(Message::Watch(watcher));
    }
}

/// Stops when dropped.
pub struct Tracker {
    handle: Handle,
    thread: Option<JoinHandle<()>>,
}

impl Tracker {
    /// `tell` gets what's for the minimap, on the tracker's thread.
    pub fn start(
        settings: Settings,
        engine: impl Engine,
        tell: impl Fn(ToTap) + Send + 'static,
    ) -> io::Result<Self> {
        let (tx, inbox) = mpsc::channel();
        let (ready, started) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("window tracker".into())
            .spawn(move || {
                // Creates the message queue, so that posting to it works from now on.
                let _ = unsafe { PeekMessageW(&mut MSG::default(), None, 0, 0, PM_NOREMOVE) };
                let handle = Handle {
                    tx,
                    thread_id: unsafe { GetCurrentThreadId() },
                };
                let _ = ready.send(handle.clone());
                match icons::start(move |window, icon| handle.send(Message::Icon(window, icon))) {
                    Ok(icons) => run(settings, &engine, &tell, &icons, &inbox),
                    Err(e) => log::error!("following windows: {e}"),
                }
            })?;
        Ok(Self {
            handle: started.recv().map_err(io::Error::other)?,
            thread: Some(thread),
        })
    }

    pub fn handle(&self) -> &Handle {
        &self.handle
    }
}

impl Drop for Tracker {
    fn drop(&mut self) {
        self.handle.send(Message::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(
    settings: Settings,
    engine: &impl Engine,
    tell: &impl Fn(ToTap),
    icons: &mpsc::Sender<WindowId>,
    inbox: &mpsc::Receiver<Message>,
) {
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        // The programs in examples/ have no manifest that says so.
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let window = create_window()
        .inspect_err(|e| log::error!("won't notice changes to the monitors: {e}"))
        .ok();
    // Before the first look, so that nothing is missed.
    let mut hooks = Hooks::new();
    let mut model = Model::new(settings);
    let mut watcher: Option<Watcher> = None;
    model.set_monitors(monitors());
    model.rescan(Instant::now(), &Desktop);
    'run: loop {
        let outputs = model.flush(Instant::now(), &Desktop);
        let mut changed = false;
        for output in outputs {
            match output {
                Output::Tell(message) => {
                    if let Some(watcher) = &watcher {
                        watcher(message.clone());
                    }
                    tell(message);
                }
                Output::Locate(window) => {
                    engine.locate(window);
                    changed = true;
                }
                Output::Closed(window) => {
                    engine.closed(window);
                    changed = true;
                }
                Output::FetchIcon(window) => {
                    let _ = icons.send(window);
                }
            }
        }
        if changed {
            for window in hooks.follow(model.tracked()) {
                model.event(Event::Moved, window, Instant::now());
            }
        }
        sleep(model.deadline());
        let now = Instant::now();
        for (event, window) in EVENTS.take() {
            model.event(event, window, now);
        }
        if DISPLAY_CHANGED.take() {
            model.set_monitors(monitors());
            model.rescan(now, &Desktop);
        }
        for message in inbox.try_iter() {
            match message {
                Message::Presence(window, presence) => model.set_presence(window, presence),
                Message::Desktops { current, count } => model.set_desktops(current, count),
                Message::Settings(settings) => model.set_settings(settings),
                Message::Icon(window, icon) => model.set_icon(window, icon),
                Message::Watch(new) => {
                    if let Some(new) = &new {
                        model.replay().into_iter().for_each(new);
                    }
                    watcher = new;
                }
                Message::Quit => break 'run,
            }
        }
    }
    if let Some(window) = window {
        let _ = unsafe { DestroyWindow(window) };
    }
}

fn wake(thread_id: u32) {
    let _ = unsafe { PostThreadMessageW(thread_id, WM_WAKE, WPARAM(0), LPARAM(0)) };
}

/// Until [`wake`] is called, or the deadline. Without one no timer runs.
fn sleep(deadline: Option<Instant>) {
    let left = deadline.map(|d| d.saturating_duration_since(Instant::now()));
    if left.is_some_and(|left| left.is_zero()) {
        return;
    }
    SOON_AWAKE.set(left.is_some_and(|left| left <= SOON));
    let timer = left.map(|left| unsafe { SetTimer(None, 0, left.as_millis() as u32 + 1, None) });
    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        if msg.message == WM_WAKE || msg.message == WM_TIMER && msg.hwnd.is_invalid() {
            break;
        }
        unsafe { DispatchMessageW(&msg) };
    }
    if let Some(timer) = timer {
        let _ = unsafe { KillTimer(None, timer) };
    }
    WOKEN.set(false);
}

fn monitors() -> Vec<deskgrid_core::Rect> {
    look::monitors().iter().map(|m| m.bounds).collect()
}

// Set while messages are dispatched.
thread_local! {
    static SOON_AWAKE: Cell<bool> = const { Cell::new(false) };
    /// An event has called [`wake`] already.
    static WOKEN: Cell<bool> = const { Cell::new(false) };
    static EVENTS: RefCell<Vec<(Event, WindowId)>> = const { RefCell::new(Vec::new()) };
    static DISPLAY_CHANGED: Cell<bool> = const { Cell::new(false) };
}

extern "system" fn on_event(
    _: HWINEVENTHOOK,
    event: u32,
    window: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    // Most events are about parts of windows.
    let itself = object == OBJID_WINDOW.0 && child == CHILDID_SELF as i32 && !window.is_invalid();
    let kind = match event {
        EVENT_SYSTEM_FOREGROUND => Event::Activated,
        EVENT_OBJECT_REORDER => {
            // The order of top-level windows is the desktop's order of children.
            if window != unsafe { GetDesktopWindow() } {
                return;
            }
            Event::Reordered
        }
        EVENT_SYSTEM_MINIMIZESTART => Event::Vanished,
        EVENT_SYSTEM_MINIMIZEEND => Event::Appeared,
        _ if !itself => return,
        EVENT_OBJECT_LOCATIONCHANGE => Event::Moved,
        EVENT_OBJECT_NAMECHANGE => Event::Renamed,
        EVENT_OBJECT_DESTROY => Event::Destroyed,
        EVENT_OBJECT_HIDE | EVENT_OBJECT_CLOAKED => Event::Vanished,
        EVENT_OBJECT_SHOW | EVENT_OBJECT_UNCLOAKED if !look::is_child(window) => Event::Appeared,
        _ => return,
    };
    EVENTS.with_borrow_mut(|events| {
        let entry = (kind, id(window));
        // Dragging sends many of the same.
        if events.last() != Some(&entry) {
            events.push(entry);
        }
    });
    if !SOON_AWAKE.get() {
        wake_self();
    }
}

/// `GetMessage` calls hooks and window procedures without returning.
fn wake_self() {
    if !WOKEN.replace(true) {
        wake(unsafe { GetCurrentThreadId() });
    }
}

struct Hook(HWINEVENTHOOK);

impl Hook {
    /// `process` 0 means all.
    fn new(first: u32, last: u32, process: u32) -> Option<Self> {
        let flags = WINEVENT_OUTOFCONTEXT;
        let hook = unsafe { SetWinEventHook(first, last, None, Some(on_event), process, 0, flags) };
        if hook.is_invalid() {
            log::error!("can't follow window events {first:#x} to {last:#x} of process {process}");
            return None;
        }
        Some(Self(hook))
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        let _ = unsafe { UnhookWinEvent(self.0) };
    }
}

struct Hooks {
    _all: Vec<Hook>,
    /// Moves and titles, for each program that has windows we show.
    by_process: HashMap<u32, Option<Hook>>,
}

impl Hooks {
    fn new() -> Self {
        let ranges = [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_OBJECT_DESTROY, EVENT_OBJECT_REORDER),
            (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
        ];
        Self {
            _all: ranges
                .iter()
                .filter_map(|(first, last)| Hook::new(*first, *last, 0))
                .collect(),
            by_process: HashMap::new(),
        }
    }

    /// Returns the windows whose events may have been missed so far.
    fn follow(&mut self, windows: impl Iterator<Item = WindowId>) -> Vec<WindowId> {
        let windows: Vec<(WindowId, u32)> = windows
            .map(|w| (w, process(hwnd(w))))
            .filter(|(_, process)| *process != 0)
            .collect();
        let wanted: HashSet<u32> = windows.iter().map(|(_, process)| *process).collect();
        self.by_process
            .retain(|process, _| wanted.contains(process));
        let new: HashSet<u32> = wanted
            .into_iter()
            .filter(|process| !self.by_process.contains_key(process))
            .collect();
        for process in &new {
            let (first, last) = (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_NAMECHANGE);
            let hook = Hook::new(first, last, *process);
            self.by_process.insert(*process, hook);
        }
        let missed = windows.into_iter().filter(|(_, p)| new.contains(p));
        missed.map(|(window, _)| window).collect()
    }
}

/// Never shown. Only top-level windows hear of changes to the monitors.
fn create_window() -> windows::core::Result<HWND> {
    extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if msg == WM_DISPLAYCHANGE {
            DISPLAY_CHANGED.set(true);
            wake_self();
        }
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }
    unsafe {
        let instance = GetModuleHandleW(None)?.into();
        let name = w!("deskgrid-tracker");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: name,
            ..Default::default()
        });
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            name,
            name,
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )
    }
}
