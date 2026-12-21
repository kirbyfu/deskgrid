//! The low-level keyboard hook, on a thread of its own that does nothing else.
//!
//! Windows makes every key press on the system wait for the hook, and silently drops a hook that
//! is slow too often. So the thread runs at the highest priority, takes no locks and only looks
//! keys up and hands them off. Should Windows drop the hook anyway, raw input shows it: the same
//! key presses also arrive as `WM_INPUT`, and if they do without the hook having been called, it
//! is installed again (see [`HookHealth`]). That costs one message per key press and no polling.
//!
//! That check stops while one of our own windows is open: Windows doesn't call the hook of a process
//! that gets the keyboard as raw input while one of its windows has the focus. Waiting for it to get
//! the focus would be too late, as a key pressed just after would go past the hook.
//!
//! After a switch hotkey it also watches for mouse clicks for a moment, again through raw input.
//! The engine needs to know whether the user did something else: Explorer sometimes goes back to
//! the previous desktop by itself, which looks just like the user doing it.
//!
//! Note for the settings window: a process has only one raw input target for keyboards, so no
//! other part of the app may register one. winit does, which `deskgrid_ui::init` undoes, so that
//! has to come first.

use std::{
    cell::RefCell,
    sync::{
        Arc,
        atomic::{
            AtomicU32,
            Ordering::{Relaxed, SeqCst},
        },
    },
    thread,
    time::{Duration, Instant},
};

use deskgrid_core::{
    hotkey::{Action, HotkeyTable, Mods, UNASSIGNED_KEY},
    keys::{AltGr, Down, HookHealth, KeyFilter, MenuGuard, Verdict},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::{
            LibraryLoader::GetModuleHandleW,
            Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL},
        },
        UI::{
            Input::{
                GetRawInputData, HRAWINPUT,
                KeyboardAndMouse::{
                    GetAsyncKeyState, VIRTUAL_KEY, VK_LCONTROL, VK_LMENU, VK_LWIN, VK_RCONTROL,
                    VK_RMENU, VK_RWIN, VK_SHIFT,
                },
                RAWINPUT, RAWINPUTDEVICE, RAWINPUTDEVICE_FLAGS, RAWINPUTHEADER, RID_INPUT,
                RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE,
                RegisterRawInputDevices,
            },
            WindowsAndMessaging::{
                CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow,
                GetForegroundWindow, HC_ACTION, HHOOK, HWND_MESSAGE, KBDLLHOOKSTRUCT,
                LLKHF_INJECTED, RI_MOUSE_BUTTON_4_DOWN, RI_MOUSE_BUTTON_5_DOWN,
                RI_MOUSE_LEFT_BUTTON_DOWN, RI_MOUSE_MIDDLE_BUTTON_DOWN, RI_MOUSE_RIGHT_BUTTON_DOWN,
                RegisterClassW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL,
                WINDOW_EX_STYLE, WINDOW_STYLE, WM_INPUT, WM_KEYDOWN, WM_SYSKEYDOWN, WNDCLASSW,
            },
        },
    },
    core::{Result, w},
};

use crate::{
    engine::Press,
    mailbox::{Event, Receiver, Sender, mailbox},
    system,
};

enum Command {
    Table(Box<HotkeyTable>),
    Record(bool),
    OwnWindowOpen(bool),
    WatchClicks,
    Quit,
}

/// How long after a switch hotkey clicks are counted. Not always, as every mouse movement wakes
/// the thread meanwhile.
const WATCH_CLICKS: Duration = Duration::from_millis(1500);

/// Recording ends by itself after this long, as it takes the keyboard from everyone else. The
/// settings window gives up sooner, unless it hangs.
const RECORD_AT_MOST: Duration = Duration::from_secs(60);

static OTHER_INPUT: AtomicU32 = AtomicU32::new(0);

/// Changes whenever the user presses a key that isn't part of a hotkey (other than modifiers), or
/// clicks within a second after a switch hotkey.
pub fn other_input() -> u32 {
    OTHER_INPUT.load(Relaxed)
}

fn is_modifier(vk: u16) -> bool {
    matches!(vk, 0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5)
}

/// Gets each hotkey press. Called inside the hook: it mustn't block.
pub type OnHotkey = Box<dyn Fn(Press)>;

/// Gets each key, and whether it went down, while a hotkey is being recorded. Like [`OnHotkey`].
pub type OnKey = Box<dyn Fn(u16, bool)>;

/// Removes the hook when dropped.
pub struct Hook {
    commands: Sender<Command>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Hook {
    /// Starts without any hotkeys.
    pub fn start(
        on_hotkey: impl Fn(Press) + Send + 'static,
        on_key: impl Fn(u16, bool) + Send + 'static,
    ) -> Result<Self> {
        let (commands, inbox) = mailbox()?;
        let to_self = commands.clone();
        let (ready, started) = std::sync::mpsc::channel();
        let thread = thread::Builder::new()
            .name("hook".into())
            .spawn(move || {
                let result = State::install(Box::new(on_hotkey), Box::new(on_key), to_self);
                let window = result.as_ref().ok().copied();
                let _ = ready.send(result.map(|_| ()));
                if let Some(window) = window {
                    run(inbox, window);
                    State::uninstall(window);
                }
            })
            .expect("can't start a thread");
        started.recv().expect("the hook thread answers")?;
        Ok(Self {
            commands,
            thread: Some(thread),
        })
    }

    /// Takes effect between two key presses.
    pub fn set_hotkeys(&self, table: HotkeyTable) {
        self.commands.send(Command::Table(Box::new(table)));
    }

    /// To be called before one of this process' windows can get the keyboard focus, and once it no
    /// longer can.
    pub fn own_window_open(&self, on: bool) {
        self.commands.send(Command::OwnWindowOpen(on));
    }

    /// For recording a hotkey: keys go to `on_key` and nowhere else.
    pub fn record(&self, on: bool) {
        self.commands.send(Command::Record(on));
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        self.commands.send(Command::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(mut inbox: Receiver<Command>, window: HWND) {
    let mut watching_clicks = None;
    loop {
        match inbox.next(watching_clicks) {
            Event::Message(Command::Table(table)) => State::with(|s| s.table = Some(table)),
            Event::Message(Command::Record(on)) => {
                let until = on.then(|| Instant::now() + RECORD_AT_MOST);
                State::with(|s| s.record_until = until);
            }
            Event::Message(Command::OwnWindowOpen(true)) => {
                raw_input(KEYBOARD, RIDEV_REMOVE, HWND::default());
            }
            Event::Message(Command::OwnWindowOpen(false)) => {
                State::with(|s| s.health = HookHealth::default());
                raw_input(KEYBOARD, RIDEV_INPUTSINK, window);
            }
            Event::Message(Command::WatchClicks) => {
                if watching_clicks.is_none() {
                    raw_input(MOUSE, RIDEV_INPUTSINK, window);
                }
                watching_clicks = Some(Instant::now() + WATCH_CLICKS);
            }
            Event::Deadline => {
                raw_input(MOUSE, RIDEV_REMOVE, HWND::default());
                watching_clicks = None;
            }
            Event::Dispatched => {
                // Steady mouse movement would otherwise keep the deadline from being noticed.
                if watching_clicks.is_some_and(|until| Instant::now() >= until) {
                    raw_input(MOUSE, RIDEV_REMOVE, HWND::default());
                    watching_clicks = None;
                }
            }
            Event::Message(Command::Quit) | Event::Closed => return,
        }
    }
}

/// Usages of the HID page for generic desktop controls.
const MOUSE: u16 = 2;
const KEYBOARD: u16 = 6;

fn raw_input(usage: u16, flags: RAWINPUTDEVICE_FLAGS, window: HWND) {
    let device = RAWINPUTDEVICE {
        usUsagePage: 1,
        usUsage: usage,
        dwFlags: flags,
        hwndTarget: window,
    };
    // Hotkeys work without it.
    let size = size_of::<RAWINPUTDEVICE>() as u32;
    if let Err(e) = unsafe { RegisterRawInputDevices(&[device], size) } {
        log::warn!("raw input {usage}: {e}");
    }
}

/// Only touched by the hook thread, which Windows also calls the hook on.
struct State {
    hook: HHOOK,
    health: HookHealth,
    filter: KeyFilter,
    altgr: AltGr,
    menus: MenuGuard,
    presser: Presser,
    table: Option<Box<HotkeyTable>>,
    record_until: Option<Instant>,
    on_hotkey: OnHotkey,
    on_key: OnKey,
    to_self: Sender<Command>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn set_hook() -> Result<HHOOK> {
    unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), None, 0) }
}

impl State {
    fn with(f: impl FnOnce(&mut State)) {
        STATE.with_borrow_mut(|s| {
            if let Some(s) = s {
                f(s);
            }
        });
    }

    /// Returns the window that gets the raw input.
    fn install(on_hotkey: OnHotkey, on_key: OnKey, to_self: Sender<Command>) -> Result<HWND> {
        raise_priority();
        let window = create_window()?;
        let hook = set_hook()?;
        STATE.set(Some(State {
            hook,
            health: HookHealth::default(),
            filter: KeyFilter::default(),
            altgr: AltGr::default(),
            menus: MenuGuard::default(),
            presser: Presser::start(),
            table: None,
            record_until: None,
            on_hotkey,
            on_key,
            to_self,
        }));
        raw_input(KEYBOARD, RIDEV_INPUTSINK, window);
        Ok(window)
    }

    fn uninstall(window: HWND) {
        if let Some(state) = STATE.take() {
            let _ = unsafe { UnhookWindowsHookEx(state.hook) };
        }
        let _ = unsafe { DestroyWindow(window) };
    }

    fn reinstall(&mut self) {
        let _ = unsafe { UnhookWindowsHookEx(self.hook) };
        match set_hook() {
            Ok(hook) => {
                log::warn!("Windows had dropped the keyboard hook, installed it again");
                self.hook = hook;
                self.filter = KeyFilter::default();
            }
            Err(e) => log::error!("the keyboard hook is gone and can't be installed again: {e}"),
        }
    }
}

fn create_window() -> Result<HWND> {
    unsafe {
        let instance = GetModuleHandleW(None)?.into();
        let name = w!("deskgrid-hook");
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            lpszClassName: name,
            ..Default::default()
        };
        RegisterClassW(&class);
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            name,
            name,
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance),
            None,
        )
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_INPUT {
        match read_raw_input(HRAWINPUT(lparam.0 as _)) {
            Some(Raw::Key) => State::with(|s| {
                if s.health.raw_input() {
                    s.reinstall();
                }
            }),
            Some(Raw::Click) => {
                OTHER_INPUT.fetch_add(1, Relaxed);
            }
            None => {}
        }
    }
    // Also frees the raw input.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

enum Raw {
    Key,
    Click,
}

fn read_raw_input(input: HRAWINPUT) -> Option<Raw> {
    const BUTTONS_DOWN: u32 = RI_MOUSE_LEFT_BUTTON_DOWN
        | RI_MOUSE_RIGHT_BUTTON_DOWN
        | RI_MOUSE_MIDDLE_BUTTON_DOWN
        | RI_MOUSE_BUTTON_4_DOWN
        | RI_MOUSE_BUTTON_5_DOWN;
    let mut raw = RAWINPUT::default();
    let mut size = size_of::<RAWINPUT>() as u32;
    unsafe {
        let header = size_of::<RAWINPUTHEADER>() as u32;
        let data = Some((&raw mut raw).cast());
        if GetRawInputData(input, RID_INPUT, data, &mut size, header) == u32::MAX {
            return None;
        }
        if raw.header.dwType == RIM_TYPEKEYBOARD.0 {
            return Some(Raw::Key);
        }
        let buttons = raw.data.mouse.Anonymous.Anonymous.usButtonFlags;
        let click = raw.header.dwType == RIM_TYPEMOUSE.0 && u32::from(buttons) & BUTTONS_DOWN != 0;
        click.then_some(Raw::Click)
    }
}

/// Asked of Windows rather than tracked: a key-up that goes to the lock screen would otherwise
/// leave a modifier stuck.
fn modifiers(altgr: &AltGr) -> Mods {
    let down = |vk: VIRTUAL_KEY| unsafe { GetAsyncKeyState(i32::from(vk.0)) } < 0;
    altgr.mods(Down {
        left_ctrl: down(VK_LCONTROL),
        right_ctrl: down(VK_RCONTROL),
        left_alt: down(VK_LMENU),
        right_alt: down(VK_RMENU),
        shift: down(VK_SHIFT),
        win: down(VK_LWIN) || down(VK_RWIN),
    })
}

/// Presses [`UNASSIGNED_KEY`] from a thread of its own. Every program's keyboard hook gets to see
/// that, and waiting for a slow one inside our own hook could make Windows drop ours. Ends when
/// dropped.
struct Presser {
    thread: thread::Thread,
    state: Arc<AtomicU32>,
}

impl Presser {
    const IDLE: u32 = 0;
    const PRESS: u32 = 1;
    const QUIT: u32 = 2;

    fn start() -> Self {
        let state = Arc::new(AtomicU32::new(Self::IDLE));
        let shared = state.clone();
        let thread = thread::Builder::new()
            .name("presser".into())
            .spawn(move || {
                raise_priority();
                loop {
                    match shared.swap(Self::IDLE, SeqCst) {
                        Self::PRESS => system::press_unassigned_key(),
                        Self::QUIT => return,
                        _ => thread::park(),
                    }
                }
            })
            .expect("can't start a thread");
        let thread = thread.thread().clone();
        Self { thread, state }
    }

    fn set(&self, state: u32) {
        self.state.store(state, SeqCst);
        self.thread.unpark();
    }

    fn press(&self) {
        self.set(Self::PRESS);
    }
}

impl Drop for Presser {
    fn drop(&mut self) {
        self.set(Self::QUIT);
    }
}

fn raise_priority() {
    let set = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) };
    if let Err(e) = set {
        log::warn!("thread priority: {e}");
    }
}

extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let now = Instant::now();
    if code == HC_ACTION as i32 {
        let key = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let down = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        let vk = key.vkCode as u16;
        let ours = vk == UNASSIGNED_KEY && key.flags.contains(LLKHF_INJECTED);
        let mut press_now = false;
        let verdict = STATE.with_borrow_mut(|s| {
            let Some(s) = s else {
                return Verdict::Pass;
            };
            s.health.hook_called();
            press_now = s.menus.key(vk, down);
            if ours {
                return Verdict::Pass;
            }
            s.altgr.key(vk, key.scanCode, down);
            if s.record_until.is_some_and(|until| now < until) {
                if !(down && s.altgr.is_part(vk, key.scanCode)) {
                    (s.on_key)(vk, down);
                }
                return if s.filter.record(vk, down, key.time) {
                    Verdict::Swallow
                } else {
                    Verdict::Pass
                };
            }
            let mods = || modifiers(&s.altgr);
            let verdict = s.filter.key(s.table.as_deref(), vk, down, key.time, mods);
            if let Verdict::Act(action) = verdict {
                (s.on_hotkey)(Press {
                    action,
                    at: now,
                    foreground: unsafe { GetForegroundWindow() }.0 as usize,
                });
                // Otherwise releasing Alt would open the program's menu bar, as it never saw the
                // key.
                s.menus.swallowed();
                s.presser.press();
                if matches!(
                    action,
                    Action::Switch(_) | Action::JumpTo(_) | Action::TakeAlong(_)
                ) {
                    s.to_self.send(Command::WatchClicks);
                }
            }
            verdict
        });
        if press_now {
            // Rare: for example if another program sends the whole combination at once. Comes back
            // through this hook, hence outside of the borrow.
            system::press_unassigned_key();
        }
        match verdict {
            Verdict::Pass => {
                if down && !is_modifier(vk) && !ours {
                    OTHER_INPUT.fetch_add(1, Relaxed);
                }
            }
            Verdict::Swallow | Verdict::Act(_) => return LRESULT(1),
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}
