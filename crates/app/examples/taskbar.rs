//! Shows the minimap with a made-up desktop state, and tests what keeps it in the taskbar. Run it
//! while deskgrid is stopped. Clicks and drops change the made-up state like the app would.
//!
//! The arguments are steps, run in order:
//!   wait=SECONDS         (default 1)
//!   shown                wait up to 60 s for the minimap to show
//!   monitors=N           1 (the primary's size, the default) or 2
//!   grid=ROWSxCOLUMNS    desktops=N    current=N (from 1)    size=PERCENT
//!   tint=soft|neutral    taskbars=primary|all
//!   background=taskbar|classic|#RRGGBB             opacity=PERCENT
//!   ignore=on|off        whether clicks and drops have an effect (off: they do, the default)
//!   busy=SECONDS         move a window around all the time, 100 changes a second
//!   burst=N              N changes at once
//!   test=COMMAND         for the DLL: see crates/tap/src/test.rs
//!   stop | start         take the minimap away, put it back
//!   enable               after the crash guard switched it off
//!   crash                end Explorer with the exit code of an access violation
//!   usage                Explorer's handles, GDI/USER objects, memory and CPU time
//!   serve                run the steps written to C:\deskgrid-run\steps.txt, one on each line,
//!                        until one is `quit`
//!   repeat=N             run everything after it N times
//!
//! Example: shown usage busy=10 usage test="height 34" wait=60

#[path = "../../minimap/examples/common/sample.rs"]
mod sample;

use std::{
    fs,
    sync::{
        Condvar, Mutex, MutexGuard, OnceLock,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    thread,
    time::{Duration, Instant},
};

use deskgrid_app::{
    taskbar::{Event, Status, Taskbar},
    window,
};
use deskgrid_core::{
    DesktopSet, Grid, Presence, Rect, WindowId,
    minimap::{Background, Opacity, Size, Taskbars, Tint},
};
use deskgrid_ipc::{Settings, State, ToTap, Window};
use windows::{
    Win32::{
        Foundation::{CloseHandle, FILETIME, HWND, LPARAM, LRESULT, WPARAM},
        System::{
            LibraryLoader::GetModuleHandleW,
            ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            Threading::{
                GR_GDIOBJECTS, GR_USEROBJECTS, GetGuiResources, GetProcessHandleCount,
                GetProcessTimes, OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_TERMINATE,
                PROCESS_VM_READ, TerminateProcess,
            },
        },
        UI::WindowsAndMessaging::{
            ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW, DispatchMessageW,
            FindWindowW, GetMessageW, GetSystemMetrics, MSG, MSGFLT_ALLOW, RegisterClassW,
            RegisterWindowMessageW, SM_CXSCREEN, SM_CYSCREEN, WINDOW_EX_STYLE, WNDCLASSW, WS_POPUP,
        },
    },
    core::{Result, w},
};

static TASKBAR: Mutex<Option<Taskbar>> = Mutex::new(None);
/// The made-up state, which the app's window tracker will have for real.
static STATE: Mutex<Option<State>> = Mutex::new(None);
static STATUS: Mutex<Option<Status>> = Mutex::new(None);
static STATUS_CHANGED: Condvar = Condvar::new();
static IGNORE: AtomicBool = AtomicBool::new(false);
static TASKBAR_CREATED: OnceLock<u32> = OnceLock::new();

type AnyResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

struct Printer;

impl log::Log for Printer {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, record: &log::Record) {
        say(&format!("  {}: {}", record.level(), record.args()));
    }
    fn flush(&self) {}
}

fn say(text: &str) {
    static START: OnceLock<Instant> = OnceLock::new();
    let t = START.get_or_init(Instant::now).elapsed().as_secs_f64();
    println!("{t:8.3} {text}");
}

fn main() {
    say("start");
    let _ = log::set_logger(&Printer);
    log::set_max_level(log::LevelFilter::Debug);
    thread::spawn(|| {
        if let Err(e) = watch_for_taskbars() {
            say(&format!("window failed: {e}"));
        }
    });
    *STATE.lock().unwrap() = Some(made_up(1));
    let steps: Vec<String> = std::env::args().skip(1).collect();
    let result = start().and_then(|()| run(&steps));
    stop();
    if let Err(e) = result {
        say(&format!("FAILED: {e}"));
        std::process::exit(1);
    }
    say("end");
}

fn run(steps: &[String]) -> AnyResult {
    for (i, step) in steps.iter().enumerate() {
        let (name, value) = step.split_once('=').unwrap_or((step, ""));
        say(&format!("> {step}"));
        let seconds = |default: f64| -> AnyResult<Duration> {
            let seconds = if value.is_empty() {
                default
            } else {
                value.parse()?
            };
            Ok(Duration::from_secs_f64(seconds))
        };
        match name {
            "wait" => thread::sleep(seconds(1.0)?),
            "shown" => shown()?,
            "monitors" => {
                let settings = state().settings;
                let new = State {
                    settings,
                    ..made_up(value.parse()?)
                };
                state().clone_from(&new);
                send(ToTap::Snapshot(new));
            }
            "desktops" => {
                let count = value.parse()?;
                state().desktop_count = count;
                send(ToTap::DesktopCount(count));
            }
            "current" => handle(Event::SwitchTo(value.parse::<u32>()? - 1)),
            "grid" => {
                let (rows, cols) = value.split_once('x').ok_or("not ROWSxCOLUMNS")?;
                let grid = Grid::new(rows.parse()?, cols.parse()?);
                let grid = grid.map_err(|_| "no such grid")?;
                set(|s| s.grid = grid);
            }
            "size" => {
                let size = Size::new(value.parse()?).ok_or("no such size")?;
                set(|s| s.minimap.size = size);
            }
            "tint" => set(|s| {
                s.minimap.tint = match value {
                    "neutral" => Tint::Neutral,
                    _ => Tint::Soft,
                }
            }),
            "taskbars" => set(|s| {
                s.minimap.taskbars = match value {
                    "all" => Taskbars::All,
                    _ => Taskbars::Primary,
                }
            }),
            "background" => {
                let background = Background::try_from(value.to_owned())?;
                set(|s| s.minimap.background = background);
            }
            "opacity" => {
                let opacity = Opacity::new(value.parse()?).ok_or("0 to 100")?;
                set(|s| s.minimap.opacity = opacity);
            }
            "ignore" => IGNORE.store(value != "off", SeqCst),
            "busy" => {
                let end = Instant::now() + seconds(10.0)?;
                let mut step = 0;
                while Instant::now() < end {
                    wiggle(step);
                    step += 1;
                    thread::sleep(Duration::from_millis(10));
                }
            }
            "burst" => (0..value.parse()?).for_each(wiggle),
            "test" => send(ToTap::Test(value.into())),
            "stop" => stop(),
            "start" => start()?,
            "enable" => {
                if let Some(taskbar) = &*TASKBAR.lock().unwrap() {
                    taskbar.enable();
                }
            }
            "crash" => crash()?,
            "usage" => usage()?,
            "serve" => return serve(),
            "repeat" => {
                for _ in 0..value.parse()? {
                    run(&steps[i + 1..])?;
                }
                return Ok(());
            }
            _ => return Err(format!("unknown step {step}").into()),
        }
    }
    Ok(())
}

fn serve() -> AnyResult {
    let file = r"C:\deskgrid-run\steps.txt";
    loop {
        if let Ok(text) = fs::read_to_string(file) {
            let _ = fs::remove_file(file);
            let steps: Vec<String> = text.lines().map(|l| l.trim().to_owned()).collect();
            if steps.iter().any(|s| s == "quit") {
                return Ok(());
            }
            if let Err(e) = run(&steps) {
                say(&format!("FAILED: {e}"));
            }
        }
        thread::sleep(Duration::from_millis(100));
    }
}

// The made-up app

fn made_up(monitors: usize) -> State {
    let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let all = [Rect::new(0, 0, w, h), Rect::new(w, 0, 2 * w, h)];
    sample::state(&all[..monitors.clamp(1, 2)])
}

fn state() -> impl std::ops::DerefMut<Target = State> {
    struct Guard(MutexGuard<'static, Option<State>>);
    impl std::ops::Deref for Guard {
        type Target = State;
        fn deref(&self) -> &State {
            self.0.as_ref().unwrap()
        }
    }
    impl std::ops::DerefMut for Guard {
        fn deref_mut(&mut self) -> &mut State {
            self.0.as_mut().unwrap()
        }
    }
    Guard(STATE.lock().unwrap())
}

fn send(message: ToTap) {
    if let Some(taskbar) = &*TASKBAR.lock().unwrap() {
        taskbar.feed().send(message);
    }
}

fn set(change: impl FnOnce(&mut Settings)) {
    let mut state = state();
    change(&mut state.settings);
    send(ToTap::Settings(state.settings));
}

fn update(id: WindowId, change: impl FnOnce(&mut Window)) {
    let mut state = state();
    if let Some(window) = state.windows.iter_mut().find(|w| w.id == id) {
        change(window);
        send(ToTap::WindowUpsert(window.clone()));
    }
}

fn move_to(window: &mut Window, x: i32, y: i32) {
    let r = window.rect;
    window.rect = Rect::new(x, y, x + r.right - r.left, y + r.bottom - r.top);
}

/// Moves one window along a line and back.
fn wiggle(step: i32) {
    let id = state().windows[0].id;
    let offset = 300 - (step * 10 % 600 - 300).abs();
    update(id, |w| move_to(w, offset * 2, offset));
}

/// Runs on the taskbar module's threads.
fn handle(event: Event) {
    say(&format!("* {event:?}"));
    if IGNORE.load(SeqCst) && !matches!(event, Event::Status(_)) {
        return;
    }
    match event {
        Event::SwitchTo(desktop) | Event::Activate { desktop, .. } => {
            state().current_desktop = desktop;
            send(ToTap::CurrentDesktop(desktop));
        }
        Event::MoveToDesktop { window, desktop } => update(window, |w| {
            w.presence = Presence::On(DesktopSet::one(desktop));
        }),
        Event::Released => {}
        Event::MoveOnScreen { window, x, y } => update(window, |w| move_to(w, x, y)),
        Event::Status(status) => {
            *STATUS.lock().unwrap() = Some(status);
            STATUS_CHANGED.notify_all();
        }
    }
}

fn start() -> AnyResult {
    stop();
    *STATUS.lock().unwrap() = None;
    // On another thread, as an event may need `TASKBAR` while it's being started or stopped.
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || rx.into_iter().for_each(handle));
    let taskbar = Taskbar::start(move |event| {
        let _ = tx.send(event);
    })?;
    for icon in sample::icons() {
        taskbar.feed().send(icon);
    }
    taskbar.feed().send(ToTap::Snapshot(state().clone()));
    *TASKBAR.lock().unwrap() = Some(taskbar);
    Ok(())
}

fn stop() {
    let taskbar = TASKBAR.lock().unwrap().take();
    if taskbar.is_some() {
        let started = Instant::now();
        drop(taskbar);
        say(&format!("stopped after {:?}", started.elapsed()));
    }
}

fn shown() -> AnyResult {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut status = STATUS.lock().unwrap();
    loop {
        match &*status {
            Some(Status::Shown { .. }) => return Ok(()),
            Some(Status::Failed(why) | Status::Off(why)) => return Err(why.clone().into()),
            _ => {}
        }
        let left = deadline
            .checked_duration_since(Instant::now())
            .ok_or("the minimap doesn't show")?;
        status = STATUS_CHANGED.wait_timeout(status, left).unwrap().0;
    }
}

// Explorer

fn explorer() -> AnyResult<u32> {
    let taskbar = unsafe { FindWindowW(w!("Shell_TrayWnd"), None)? };
    Ok(window::process(taskbar))
}

fn crash() -> AnyResult {
    unsafe {
        let process = OpenProcess(PROCESS_TERMINATE, false, explorer()?)?;
        let result = TerminateProcess(process, 0xc000_0005);
        let _ = CloseHandle(process);
        result?;
    }
    *STATUS.lock().unwrap() = None;
    Ok(())
}

fn usage() -> AnyResult {
    let pid = explorer()?;
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, false, pid)?;
        let mut handles = 0;
        GetProcessHandleCount(process, &mut handles)?;
        let mut memory = PROCESS_MEMORY_COUNTERS::default();
        GetProcessMemoryInfo(process, &mut memory, size_of_val(&memory) as u32)?;
        let mut times = [FILETIME::default(); 4];
        let [created, exited, kernel, user] = &mut times;
        GetProcessTimes(process, created, exited, kernel, user)?;
        let ms = |t: &FILETIME| {
            ((u64::from(t.dwHighDateTime) << 32) + u64::from(t.dwLowDateTime)) / 10_000
        };
        say(&format!(
            "explorer {pid}: {handles} handles, {} GDI, {} USER, {} KB private, {} ms CPU",
            GetGuiResources(process, GR_GDIOBJECTS),
            GetGuiResources(process, GR_USEROBJECTS),
            memory.PagefileUsage / 1024,
            ms(kernel) + ms(user),
        ));
        let _ = CloseHandle(process);
    }
    Ok(())
}

/// Explorer broadcasts `TaskbarCreated` after a restart; only top-level windows get it.
fn watch_for_taskbars() -> Result<()> {
    unsafe {
        let name = w!("deskgrid-taskbar-test");
        let instance = GetModuleHandleW(None)?.into();
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            lpszClassName: name,
            ..Default::default()
        });
        let message = RegisterWindowMessageW(w!("TaskbarCreated"));
        let _ = TASKBAR_CREATED.set(message);
        let window = CreateWindowExW(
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
        )?;
        ChangeWindowMessageFilterEx(window, message, MSGFLT_ALLOW, None)?;
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

extern "system" fn wndproc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if Some(&message) == TASKBAR_CREATED.get() {
        say("TaskbarCreated");
        if let Some(taskbar) = &*TASKBAR.lock().unwrap() {
            taskbar.taskbar_created();
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}
