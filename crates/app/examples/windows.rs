//! The minimap with the real windows, without the rest of deskgrid: a small stand-in for the engine
//! asks the shell where windows are and carries out clicks and drops. No copies, no hotkeys. Run it
//! elevated while deskgrid is stopped.
//!
//! The arguments are steps, run in order:
//!   minimap            show it in the taskbar (otherwise only the messages are there)
//!   verbose            print every message for the minimap
//!   wait=SECONDS
//!   state              what the minimap would show, topmost first
//!   stats              messages since the last time, and CPU time used
//!   move=TITLE,X,Y     moves the topmost window whose title contains TITLE
//!   repeat=N           run everything after it N times
//!
//! Example: wait=2 state minimap wait=60 stats state

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        mpsc::{self, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use deskgrid_app::{
    system,
    taskbar::{self, Feed, Taskbar},
    tracker::{self, Engine, Handle, Tracker},
    vd::{self, Place, Vd},
    window::{class, hwnd},
};
use deskgrid_core::{DesktopSet, Point, Presence, WindowId};
use deskgrid_ipc::{Mirror, Settings, ToTap};
use windows::Win32::{
    Foundation::FILETIME,
    System::Threading::{GetCurrentProcess, GetProcessTimes},
};

enum Job {
    Tracker(Handle),
    Locate(WindowId),
    Closed(WindowId),
    Desktops(vd::Event),
    SwitchTo(u32),
    Send(WindowId, u32),
}

/// What the real engine's handle will do.
struct Stub(Sender<Job>);

impl Engine for Stub {
    fn locate(&self, window: WindowId) {
        let _ = self.0.send(Job::Locate(window));
    }
    fn closed(&self, window: WindowId) {
        let _ = self.0.send(Job::Closed(window));
    }
}

type AnyResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Printer;

impl log::Log for Printer {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, record: &log::Record) {
        println!("  {}: {}", record.level(), record.args());
    }
    fn flush(&self) {}
}

fn main() -> AnyResult {
    let _ = log::set_logger(&Printer);
    log::set_max_level(log::LevelFilter::Debug);

    let (jobs, inbox) = mpsc::channel();
    let sink = jobs.clone();
    thread::spawn(move || {
        if let Err(e) = run_engine(&sink, &inbox) {
            println!("engine: {e}");
        }
    });

    let feed = Feed::default();
    let mirror = Arc::new(Mutex::new(Mirror::default()));
    let verbose = Arc::new(AtomicBool::new(false));
    let count = Arc::new(AtomicUsize::new(0));
    let tell = {
        let (feed, mirror, verbose) = (feed.clone(), mirror.clone(), verbose.clone());
        let count = count.clone();
        move |message: ToTap| {
            count.fetch_add(1, SeqCst);
            if verbose.load(SeqCst) {
                println!("{message:?}");
            }
            mirror.lock().unwrap().apply(&message);
            feed.send(message);
        }
    };
    let tracker = Tracker::start(Settings::default(), Stub(jobs.clone()), tell)?;
    jobs.send(Job::Tracker(tracker.handle().clone()))?;

    let mut test = Test {
        feed,
        mirror,
        verbose,
        count,
        jobs,
        taskbar: None,
        last: (Instant::now(), cpu()),
    };
    test.run(&std::env::args().skip(1).collect::<Vec<_>>())
}

struct Test {
    feed: Feed,
    mirror: Arc<Mutex<Mirror>>,
    verbose: Arc<AtomicBool>,
    count: Arc<AtomicUsize>,
    jobs: Sender<Job>,
    taskbar: Option<Taskbar>,
    last: (Instant, Duration),
}

impl Test {
    fn run(&mut self, steps: &[String]) -> AnyResult {
        for (i, step) in steps.iter().enumerate() {
            let (name, value) = step.split_once('=').unwrap_or((step, ""));
            println!("> {step}");
            match name {
                "minimap" => self.start_minimap()?,
                "verbose" => self.verbose.store(true, SeqCst),
                "wait" => thread::sleep(Duration::from_secs_f64(value.parse()?)),
                "state" => self.print_state(),
                "stats" => {
                    let (now, used) = (Instant::now(), cpu());
                    println!(
                        "{} messages, {:?} CPU in {:?}",
                        self.count.swap(0, SeqCst),
                        used - self.last.1,
                        now - self.last.0,
                    );
                    self.last = (now, used);
                }
                "move" => {
                    let mut parts = value.rsplitn(3, ',');
                    let y = parts.next().ok_or("no y")?.parse()?;
                    let x = parts.next().ok_or("no x")?.parse()?;
                    let title = parts.next().ok_or("no title")?;
                    let mirror = self.mirror.lock().unwrap();
                    let mut windows = mirror.state().windows.iter();
                    let window = windows.find(|w| w.title.contains(title));
                    tracker::move_window(window.ok_or("no such window")?.id, Point { x, y });
                }
                "repeat" => {
                    for _ in 0..value.parse()? {
                        self.run(&steps[i + 1..])?;
                    }
                    return Ok(());
                }
                _ => return Err(format!("unknown step {step}").into()),
            }
        }
        Ok(())
    }

    fn start_minimap(&mut self) -> AnyResult {
        let jobs = self.jobs.clone();
        let on_event = move |event| {
            println!("* {event:?}");
            let job = match event {
                taskbar::Event::SwitchTo(desktop) | taskbar::Event::Activate { desktop, .. } => {
                    Job::SwitchTo(desktop)
                }
                taskbar::Event::MoveToDesktop { window, desktop } => Job::Send(window, desktop),
                taskbar::Event::MoveOnScreen { window, x, y } => {
                    return tracker::move_window(window, Point { x, y });
                }
                taskbar::Event::Released | taskbar::Event::Status(_) => return,
            };
            let _ = jobs.send(job);
        };
        self.taskbar = Some(Taskbar::start_with(self.feed.clone(), on_event)?);
        Ok(())
    }

    fn print_state(&self) {
        let mirror = self.mirror.lock().unwrap();
        let state = mirror.state();
        println!(
            "desktop {} of {}, monitors {:?}",
            state.current_desktop + 1,
            state.desktop_count,
            state.monitors
        );
        for w in &state.windows {
            println!(
                "{} {:#x} {:?} {} {:?} {:?} {:?} ({})",
                if state.foreground == Some(w.id) {
                    '*'
                } else {
                    ' '
                },
                w.id.0,
                w.presence,
                if w.minimized { "minimized" } else { "" },
                w.rect,
                w.icon.and_then(|i| mirror.icon(i)),
                w.title,
                class(hwnd(w.id)),
            );
        }
    }
}

fn run_engine(jobs: &Sender<Job>, inbox: &mpsc::Receiver<Job>) -> AnyResult {
    vd::init_thread()?;
    let events = Mutex::new(jobs.clone());
    let sink = move |event| {
        let _ = events.lock().unwrap().send(Job::Desktops(event));
    };
    let mut vd = Vd::connect(system::windows_build(), Box::new(sink)).map_err(|e| e.to_string())?;
    let mut windows: Vec<WindowId> = Vec::new();
    let mut tracker: Option<Handle> = None;
    for job in inbox {
        let mut locate = Vec::new();
        match job {
            Job::Tracker(handle) => {
                handle.desktops(vd.current()?, vd.count());
                tracker = Some(handle);
                locate.clone_from(&windows);
            }
            Job::Locate(window) => {
                if !windows.contains(&window) {
                    windows.push(window);
                }
                locate.push(window);
            }
            Job::Closed(window) => windows.retain(|w| *w != window),
            Job::Desktops(vd::Event::WindowChanged(window)) => {
                let window = WindowId(window as u64);
                locate.extend(windows.contains(&window).then_some(window));
            }
            Job::Desktops(event) => {
                if event == vd::Event::ListChanged {
                    vd.refresh()?;
                    locate.clone_from(&windows);
                }
                if let Some(tracker) = &tracker {
                    tracker.desktops(vd.current()?, vd.count());
                }
            }
            Job::SwitchTo(desktop) => vd.switch(desktop)?,
            Job::Send(window, desktop) => {
                let window = hwnd(window);
                if vd.place(window)? == Some(Place::Pinned) {
                    vd.set_pinned(window, false)?;
                }
                vd.move_window(window, desktop)?;
            }
        }
        let Some(tracker) = &tracker else { continue };
        for window in locate {
            let place = vd.place(hwnd(window)).ok().flatten();
            tracker.presence(
                window,
                place.map(|place| match place {
                    Place::On(desktop) => Presence::On(DesktopSet::one(desktop)),
                    Place::Pinned | Place::AppPinned => Presence::Pinned,
                }),
            );
        }
    }
    Ok(())
}

/// Of this whole process so far.
fn cpu() -> Duration {
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    let _ = unsafe { GetProcessTimes(GetCurrentProcess(), created, exited, kernel, user) };
    let ticks = |t: &FILETIME| (u64::from(t.dwHighDateTime) << 32) + u64::from(t.dwLowDateTime);
    Duration::from_nanos((ticks(kernel) + ticks(user)) * 100)
}
