//! Carries out the hotkeys. Owns everything about desktops and windows, on its own thread, so that
//! neither a slow Explorer nor the app's own windows can hold up the keyboard or each other.
//!
//! The loop: take in what happened, then let [`Engine::advance`] do whatever is due. All waiting
//! is for events or for one of a few deadlines that exist only while something is under way.

use std::{
    collections::{BTreeSet, HashSet},
    os::windows::io::AsRawHandle,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use deskgrid_core::{
    DesktopMap, DesktopSet, Direction, Presence, WindowId,
    config::{Config, FocusElsewhere, GridConfig},
    focus::{self, After, FocusMemory, Focused},
    hotkey::Action,
    switch::{Step, Switcher},
};
use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, WAIT_OBJECT_0},
        System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL, WaitForSingleObject,
        },
        UI::{
            Input::KeyboardAndMouse::VK_LWIN,
            WindowsAndMessaging::{IsIconic, SW_RESTORE, ShowWindowAsync},
        },
    },
    core::Result,
};

use crate::{
    copies::{self, Copies},
    hook,
    label::LabelHider,
    listener::{Listener, Seen},
    mailbox::{Event, Receiver, Sender, mailbox},
    overlay::Overlay,
    system, tracker,
    vd::{self, ConnectError, Place, Vd},
    wallpaper, window,
};

/// A hotkey, as the keyboard hook saw it.
#[derive(Debug, Clone, Copy)]
pub struct Press {
    pub action: Action,
    pub at: Instant,
    /// What had the focus, as an `HWND`. Looked up at once: it may be another by the time that the
    /// engine gets to it.
    pub foreground: usize,
}

enum Message {
    Hotkey(Press),
    Config(Arc<Config>),
    Desktops(vd::Event),
    Window(Seen),
    Tracker(tracker::Handle),
    /// The tracker wants to know where this window belongs.
    Locate(WindowId),
    Closed(WindowId),
    /// From the minimap, where clicking gives the taskbar the focus.
    Jump(u32),
    /// The same, for a click on a window, which is to get the focus.
    Activate(WindowId, u32),
    Send {
        window: WindowId,
        desktop: u32,
        refocus: bool,
    },
    Copy(WindowId, u32),
    Fetch(WindowId),
    Refocus,
    /// Try to get at the desktops again.
    Reconnect,
    /// Explorer has (re)created the taskbar.
    TaskbarCreated,
    Quit,
}

/// What the engine tells the user interface.
#[derive(Debug)]
pub enum Report {
    /// Desktops can't be controlled, with the reason. Hotkeys should go back to Windows.
    Unavailable(String),
    /// They can again.
    Available,
    /// The answer to [`Handle::fetch_window`], whether or not it worked.
    Fetched,
}

pub type OnReport = Box<dyn Fn(Report) + Send>;

/// Explorer's services come up a little after its taskbar, but that can take a while after logon.
const CONNECT_EVERY: Duration = Duration::from_millis(500);
/// So many tries at that pace, then the user hears of it and the gaps grow.
const QUICK_TRIES: u32 = 20;
/// About five minutes in all.
const CONNECT_TRIES: u32 = QUICK_TRIES + 13;
const LONGEST_GAP: Duration = Duration::from_secs(30);

/// How long to wait after so many failures, if it's worth another try.
fn gap_after(failures: u32) -> Option<Duration> {
    let slow = failures.saturating_sub(QUICK_TRIES);
    (failures < CONNECT_TRIES).then(|| (CONNECT_EVERY * (1 << slow)).min(LONGEST_GAP))
}

/// If Explorer hangs, hotkeys have to wait. The user has given up on them after this long, and
/// certainly doesn't expect windows to disappear all at once when it wakes up.
const STALE: Duration = Duration::from_secs(2);
const STALE_FOR_WINDOWS: Duration = Duration::from_millis(500);

fn is_stale(action: Action, age: Duration) -> bool {
    match action {
        Action::Switch(_) | Action::JumpTo(_) | Action::Swallow | Action::Overview => age > STALE,
        Action::TakeAlong(_) | Action::SendTo(_) | Action::CopyTo(_) | Action::Pin => {
            age > STALE_FOR_WINDOWS
        }
    }
}

/// How long the engine gets to put things back at the end. It can't if Explorer hangs, and then
/// the next start does it.
const QUIT_WITHIN: Duration = Duration::from_secs(3);

/// How long the shell gets to focus another window after the focused one was sent away.
const FOCUS_GRACE: Duration = Duration::from_millis(30);
/// For this long a window that was sent away doesn't come back because of having the focus.
const SENT_AWAY: Duration = Duration::from_millis(500);
/// Clicking the minimap closes the Start menu and the like, but that takes a moment, and then the
/// taskbar gets the focus.
const POPUP_GRACE: Duration = Duration::from_millis(100);
const POPUP_CHECKS: u32 = 5;

/// Posts to the engine from any thread.
#[derive(Clone)]
pub struct Handle(Sender<Message>);

impl Handle {
    pub fn hotkey(&self, press: Press) {
        self.0.send(Message::Hotkey(press));
    }

    /// After [`Report::Unavailable`]. The answer is another report.
    pub fn reconnect(&self) {
        self.0.send(Message::Reconnect);
    }

    pub fn set_config(&self, config: Arc<Config>) {
        self.0.send(Message::Config(config));
    }

    pub fn taskbar_created(&self) {
        self.0.send(Message::TaskbarCreated);
    }

    /// Who to tell about desktops and the windows it asks for.
    pub fn set_tracker(&self, tracker: tracker::Handle) {
        self.0.send(Message::Tracker(tracker));
    }

    /// Switches to this desktop, and puts the focus on one of its windows even if it's the current.
    pub fn jump(&self, desktop: u32) {
        self.0.send(Message::Jump(desktop));
    }

    /// Switches to this desktop if needed, and focuses the window.
    pub fn activate(&self, window: WindowId, desktop: u32) {
        self.0.send(Message::Activate(window, desktop));
    }

    /// Moves a window to `desktop` only, without switching.
    pub fn send_window(&self, window: WindowId, desktop: u32) {
        self.0.send(Message::Send {
            window,
            desktop,
            refocus: true,
        });
    }

    /// Moves a window to `desktop` only, without switching or touching the focus (the overview
    /// keeps it).
    pub fn send_window_quiet(&self, window: WindowId, desktop: u32) {
        self.0.send(Message::Send {
            window,
            desktop,
            refocus: false,
        });
    }

    /// Shows a window on `desktop` as well, like the copy hotkey, without switching.
    pub fn copy_window(&self, window: WindowId, desktop: u32) {
        self.0.send(Message::Copy(window, desktop));
    }

    /// Moves a window to the desktop the user is on, and then reports [`Report::Fetched`].
    pub fn fetch_window(&self, window: WindowId) {
        self.0.send(Message::Fetch(window));
    }

    /// Takes the focus back from the taskbar.
    pub fn refocus(&self) {
        self.0.send(Message::Refocus);
    }
}

impl tracker::Engine for Handle {
    fn locate(&self, window: WindowId) {
        self.0.send(Message::Locate(window));
    }

    fn closed(&self, window: WindowId) {
        self.0.send(Message::Closed(window));
    }
}

/// Stops the engine when dropped, after it has put everything back.
pub struct EngineThread {
    handle: Handle,
    thread: Option<thread::JoinHandle<()>>,
}

impl EngineThread {
    /// Doesn't create desktops before the first [`Handle::set_config`] if `config` is only a
    /// stand-in for one that couldn't be read.
    pub fn start(
        config: Arc<Config>,
        stand_in: bool,
        wallpaper: wallpaper::Handle,
        report: OnReport,
    ) -> Result<Self> {
        let (tx, inbox) = mailbox()?;
        let to_self = tx.clone();
        let thread = thread::Builder::new()
            .name("engine".into())
            .spawn(move || run(config, stand_in, wallpaper, report, to_self, inbox))
            .expect("can't start a thread");
        Ok(Self {
            handle: Handle(tx),
            thread: Some(thread),
        })
    }

    pub fn handle(&self) -> Handle {
        self.handle.clone()
    }
}

impl Drop for EngineThread {
    fn drop(&mut self) {
        self.handle.0.send(Message::Quit);
        let Some(thread) = self.thread.take() else {
            return;
        };
        let handle = HANDLE(thread.as_raw_handle());
        let within = QUIT_WITHIN.as_millis() as u32;
        if unsafe { WaitForSingleObject(handle, within) } == WAIT_OBJECT_0 {
            let _ = thread.join();
        } else {
            log::warn!("Explorer doesn't answer, leaving things to the next start");
        }
    }
}

fn run(
    config: Arc<Config>,
    stand_in: bool,
    wallpaper: wallpaper::Handle,
    report: OnReport,
    to_self: Sender<Message>,
    mut inbox: Receiver<Message>,
) {
    unsafe {
        if let Err(e) = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) {
            log::warn!("engine thread priority: {e}");
        }
    }
    let events = to_self.clone();
    let listener = Listener::start(move |seen| events.send(Message::Window(seen)));
    if let Err(e) = vd::init_thread() {
        log::error!("COM: {e}");
    }
    let mut engine = Engine {
        build: system::windows_build(),
        report,
        to_self,
        vd: None,
        connecting: None,
        unavailable: false,
        switcher: Switcher::new(0),
        moving: false,
        focus_before: None,
        pressed: None,
        moved_focus: None,
        carried: None,
        copies: Copies::default(),
        closing: false,
        user_acted: false,
        other_input: 0,
        focus_memory: FocusMemory::default(),
        check_focus: None,
        focus_checks: 0,
        restore_on_arrival: None,
        restoring: None,
        sent: None,
        focus_elsewhere: config.general.focus_elsewhere,
        _listener: listener,
        label: LabelHider::start(),
        overlay: None,
        grid: config.grid,
        create_desktops: !stand_in,
        tracker: None,
        tracked: HashSet::new(),
        to_locate: BTreeSet::new(),
        told: None,
        wallpaper,
    };
    engine.set_config(&config);
    engine.start_connecting();
    loop {
        let deadline = engine.advance();
        match inbox.next(deadline) {
            Event::Message(Message::Quit) | Event::Closed => break,
            Event::Message(message) => engine.handle(message),
            Event::Dispatched | Event::Deadline => {}
        }
    }
    // Copied windows stay on the one desktop where they were last seen.
    engine.settle_carried();
    engine.with_copies("leaving copied windows", Copies::release_all);
}

struct Connecting {
    failures: u32,
    next: Instant,
}

/// A window taken along. It is pinned for the duration of the switch, so that it never disappears.
struct Carried {
    window: HWND,
    to: u32,
    pinned: bool,
    /// A later key press goes on without it.
    dropped: bool,
}

struct Engine {
    build: u32,
    report: OnReport,
    to_self: Sender<Message>,

    /// `None` while Explorer is gone or its interfaces are unusable.
    vd: Option<Vd>,
    connecting: Option<Connecting>,
    /// [`Report::Unavailable`] was the last one about that.
    unavailable: bool,

    switcher: Switcher,
    /// A switch is under way: `arrived` is still to come.
    moving: bool,
    /// What had the focus when the last switch was made.
    focus_before: Option<HWND>,
    /// When the key was pressed whose switch hasn't been made yet, for the latency overlay.
    pressed: Option<Instant>,
    /// When something we did last changed what has the focus.
    moved_focus: Option<Instant>,
    carried: Option<Carried>,
    copies: Copies,
    /// A desktop is being closed.
    closing: bool,
    /// Since the last switch hotkey the user clicked or pressed other keys.
    user_acted: bool,
    /// [`hook::other_input`] at that time.
    other_input: u32,

    focus_memory: FocusMemory,
    /// When to see whether the focus ended up somewhere sensible.
    check_focus: Option<Instant>,
    /// How often to put that off while a popup has the focus.
    focus_checks: u32,
    /// A minimized window to restore once the switch to its desktop arrives.
    restore_on_arrival: Option<(WindowId, u32)>,
    /// A minimized window whose async `SW_RESTORE` is in flight.
    restoring: Option<WindowId>,
    /// The window last sent to another desktop.
    sent: Option<(HWND, Instant)>,
    focus_elsewhere: FocusElsewhere,

    _listener: Listener,
    label: LabelHider,
    overlay: Option<Overlay>,
    grid: GridConfig,
    /// Whether `grid` is what the user wants.
    create_desktops: bool,

    tracker: Option<tracker::Handle>,
    /// The windows it asked for.
    tracked: HashSet<WindowId>,
    /// Those it has to be told about again.
    to_locate: BTreeSet<WindowId>,
    /// The current desktop and the number of desktops, as the tracker knows them.
    told: Option<(u32, u32)>,

    wallpaper: wallpaper::Handle,
}

fn earliest(deadlines: impl IntoIterator<Item = Option<Instant>>) -> Option<Instant> {
    deadlines.into_iter().flatten().min()
}

/// Logs a failure and goes on without the result.
fn attempt<T>(what: &str, result: Result<T>) -> Option<T> {
    result.inspect_err(|e| log::error!("{what}: {e}")).ok()
}

impl Engine {
    fn handle(&mut self, message: Message) {
        match message {
            Message::Hotkey(press) => self.act(press),
            Message::Config(config) => {
                self.create_desktops = true;
                self.set_config(&config);
            }
            Message::Reconnect if self.vd.is_none() => self.start_connecting(),
            Message::Reconnect => (self.report)(Report::Available),
            Message::Desktops(event) => self.desktops_changed(event),
            Message::Window(Seen::Foreground(window)) => self.activated(HWND(window as _)),
            Message::TaskbarCreated => self.taskbar_created(),
            Message::Tracker(tracker) => {
                self.tracker = Some(tracker);
                self.told = None;
                self.relocate_all();
            }
            Message::Locate(window) => {
                self.tracked.insert(window);
                self.to_locate.insert(window);
            }
            Message::Closed(window) => {
                self.tracked.remove(&window);
                self.to_locate.remove(&window);
                self.copies.end(window::hwnd(window));
                self.focus_memory.closed(window);
                if self.restore_on_arrival.is_some_and(|(w, _)| w == window) {
                    self.restore_on_arrival = None;
                }
                if self.restoring == Some(window) {
                    self.restoring = None;
                }
            }
            Message::Jump(desktop) if desktop != self.switcher.target() => {
                self.go(desktop, None, Instant::now());
                self.take_focus_back();
            }
            Message::Jump(_) | Message::Refocus => self.take_focus_back(),
            Message::Activate(window, desktop) => {
                // The focus policy puts it on the desktop's remembered window, after the switch
                // or, on the current desktop, when taking the focus back from the taskbar.
                self.focus_memory.activated(desktop, window);
                let hwnd = window::hwnd(window);
                let minimized = unsafe { IsIconic(hwnd) }.as_bool();
                self.restore_on_arrival = None;
                self.restoring = None;
                if desktop != self.switcher.target() {
                    self.go(desktop, None, Instant::now());
                    if minimized && self.switcher.target() == desktop {
                        self.restore_on_arrival = Some((window, desktop));
                    }
                } else if minimized {
                    if self.moving {
                        self.restore_on_arrival = Some((window, desktop));
                    } else {
                        let _ = unsafe { ShowWindowAsync(hwnd, SW_RESTORE) };
                        self.restoring = Some(window);
                    }
                }
                self.take_focus_back();
            }
            Message::Send {
                window,
                desktop,
                refocus,
            } => {
                self.send(window::hwnd(window), desktop, refocus);
                if refocus {
                    self.take_focus_back();
                }
            }
            Message::Copy(window, desktop) => self.copy(window::hwnd(window), desktop),
            Message::Fetch(window) => {
                self.send(window::hwnd(window), self.switcher.target(), true);
                (self.report)(Report::Fetched);
            }
            Message::Quit => {}
        }
    }

    /// Does everything that is due now. Returns when there is more to do, if at all.
    fn advance(&mut self) -> Option<Instant> {
        let now = Instant::now();
        if self.connecting.as_ref().is_some_and(|c| now >= c.next) {
            self.connect();
        }
        let switching = self.drive_switcher();
        let now = Instant::now();
        if self.check_focus.is_some_and(|at| now >= at) {
            self.check_focus = None;
            let busy = || window::focus_state() == Focused::Popup || system::is_start_open();
            if self.focus_checks > 0 && (self.moving || busy()) {
                self.focus_checks -= 1;
                self.check_focus = Some(now + POPUP_GRACE);
            } else if !self.moving {
                // During a switch the focus is in flux, and gets looked at when it's over.
                let done = self.correct_focus(After::Send, self.switcher.current());
                if done {
                    self.focus_checks = 0;
                } else if self.focus_checks > 0 {
                    self.focus_checks -= 1;
                    self.check_focus = Some(now + POPUP_GRACE);
                }
            }
        }
        let more = self.tell_tracker();
        earliest([
            more,
            self.connecting.as_ref().map(|c| c.next),
            switching,
            self.check_focus,
        ])
    }

    fn set_config(&mut self, config: &Config) {
        self.grid = config.grid;
        self.focus_elsewhere = config.general.focus_elsewhere;
        match (config.debug.latency_overlay, &self.overlay) {
            (true, None) => self.overlay = attempt("latency overlay", Overlay::start()),
            (false, Some(_)) => self.overlay = None,
            _ => {}
        }
        self.create_missing();
    }

    // The minimap

    fn relocate_all(&mut self) {
        self.to_locate.extend(&self.tracked);
    }

    /// Reports what has changed. Returns when to go on, if that was too much for now.
    fn tell_tracker(&mut self) -> Option<Instant> {
        /// Each takes a call to Explorer, and hotkeys have to wait for it.
        const AT_ONCE: usize = 4;
        let tracker = self.tracker.clone()?;
        let desktops = (self.switcher.current(), self.vd.as_ref()?.count());
        if self.told != Some(desktops) {
            self.told = Some(desktops);
            tracker.desktops(desktops.0, desktops.1);
        }
        // Windows are moved and pinned for switches, which is nobody's business.
        if self.moving {
            return None;
        }
        for _ in 0..AT_ONCE {
            let window = self.to_locate.pop_first()?;
            let presence = self.presence(window);
            if self.vd.is_none() {
                self.to_locate.insert(window);
                return None;
            }
            tracker.presence(window, presence);
        }
        (!self.to_locate.is_empty()).then(Instant::now)
    }

    fn presence(&mut self, window: WindowId) -> Option<Presence> {
        if let Some(copied) = self.copies.presence(window) {
            return Some(copied);
        }
        let place = self.with_vd("window's desktop", |vd| vd.place(window::hwnd(window)));
        Some(match place?? {
            Place::On(desktop) => Presence::On(DesktopSet::one(desktop)),
            Place::Pinned | Place::AppPinned => Presence::Pinned,
        })
    }

    /// Where the window belongs may have changed.
    fn relocate(&mut self, window: HWND) {
        let window = window::id(window);
        if self.tracked.contains(&window) {
            self.to_locate.insert(window);
        }
    }

    // Connection to Explorer

    /// Runs a call to Windows. `None` if it failed, which has then been dealt with.
    fn with_vd<T>(&mut self, what: &str, call: impl FnOnce(&mut Vd) -> Result<T>) -> Option<T> {
        match call(self.vd.as_mut()?) {
            Ok(value) => Some(value),
            Err(e) if vd::is_disconnected(&e) => {
                log::warn!("{what}: lost Explorer ({e})");
                self.vd = None;
                self.start_connecting();
                None
            }
            Err(e) => {
                log::error!("{what}: {e}");
                None
            }
        }
    }

    /// The same for calls that concern copied windows.
    fn with_copies<T>(
        &mut self,
        what: &str,
        call: impl FnOnce(&mut Copies, &Vd) -> Result<T>,
    ) -> Option<T> {
        let mut copies = std::mem::take(&mut self.copies);
        let result = self.with_vd(what, |vd| call(&mut copies, vd));
        self.copies = copies;
        result
    }

    fn start_connecting(&mut self) {
        self.connecting = Some(Connecting {
            failures: 0,
            next: Instant::now(),
        });
    }

    fn connect(&mut self) {
        let Some(Connecting { failures, .. }) = self.connecting.take() else {
            return;
        };
        let to_self = self.to_self.clone();
        let sink = Box::new(move |event| to_self.send(Message::Desktops(event)));
        match Vd::connect(self.build, sink) {
            Ok(vd) => {
                log::info!("connected to Explorer, {} desktops", vd.count());
                self.vd = Some(vd);
                self.closing = false;
                self.resync();
                self.create_missing();
                self.relocate_all();
                self.settle_carried();
                self.with_copies("finding copied windows", |copies, vd| {
                    copies.release_all(vd)?;
                    copies.relocate(vd)
                });
                self.with_vd("unpinning leftovers", |vd| copies::unpin_leftovers(vd));
                if std::mem::take(&mut self.unavailable) {
                    (self.report)(Report::Available);
                }
            }
            Err(e) => {
                let failures = failures + 1;
                let gap = match &e {
                    ConnectError::Unsupported(_) => None,
                    ConnectError::Unexpected(_) | ConnectError::Failed(_) => gap_after(failures),
                };
                log::debug!("no access to virtual desktops, next try in {gap:?}: {e}");
                self.connecting = gap.map(|gap| Connecting {
                    failures,
                    next: Instant::now() + gap,
                });
                if failures == QUICK_TRIES || (gap.is_none() && failures < QUICK_TRIES) {
                    log::error!("no access to virtual desktops: {e}");
                    self.unavailable = true;
                    (self.report)(Report::Unavailable(e.to_string()));
                }
            }
        }
    }

    fn taskbar_created(&mut self) {
        // Also sent when only the scaling changed, with the same Explorer.
        let alive = self.vd.as_ref().is_some_and(|vd| vd.current().is_ok());
        if !alive {
            self.vd = None;
            self.start_connecting();
        }
    }

    // The list of desktops

    fn desktops_changed(&mut self, event: vd::Event) {
        match event {
            vd::Event::Closing => self.closing = true,
            vd::Event::ListChanged => self.relist(),
            vd::Event::CurrentChanged(id) => {
                let known = |vd: &Option<Vd>| vd.as_ref().and_then(|vd| vd.index_of(id));
                if known(&self.vd).is_none() {
                    self.relist();
                }
                if let Some(desktop) = known(&self.vd) {
                    self.confirmed(desktop);
                }
            }
            vd::Event::WindowChanged(window) => {
                let window = HWND(window as _);
                self.relocate(window);
                // A closing desktop's windows are dealt with when it's gone.
                if !self.closing && self.carried.as_ref().is_none_or(|c| c.window != window) {
                    self.with_copies("window moved", |copies, vd| copies.changed(vd, window));
                }
            }
        }
    }

    /// Windows is on this desktop now.
    fn confirmed(&mut self, desktop: u32) {
        // Also for switches made by others, such as Task View.
        self.show_wallpaper(desktop);
        if desktop != self.switcher.target() && !self.user_acted {
            self.user_acted = hook::other_input() != self.other_input;
        }
        let external = self
            .switcher
            .confirmed(Instant::now(), desktop, self.user_acted);
        if external {
            log::debug!("something else switched to desktop {}", desktop + 1);
            self.label.switching();
            self.bring_copies(desktop);
        } else if desktop != self.switcher.target() && !self.switcher.is_under_way() {
            log::debug!("bounced to desktop {}", desktop + 1);
        }
    }

    /// Copied windows follow a switch that we didn't make ourselves.
    fn bring_copies(&mut self, desktop: u32) {
        let carried = self.carried.as_ref().map(|c| c.window);
        let brought = self.with_copies("bringing copied windows", |copies, vd| {
            copies.follow(vd, desktop, carried)
        });
        if brought == Some(true) {
            // The shell chose what to focus before they were there.
            self.check_focus = Some(Instant::now() + FOCUS_GRACE);
        }
    }

    fn relist(&mut self) {
        self.closing = false;
        let Some(old) = self.vd.as_ref().map(Vd::ids) else {
            return;
        };
        let Some(new) = self.with_vd("listing desktops", |vd| {
            vd.refresh()?;
            Ok(vd.ids())
        }) else {
            return;
        };
        if old != new {
            log::info!("desktops changed: {} before, {} now", old.len(), new.len());
            let map = DesktopMap::between(&old, &new);
            self.focus_memory.remap(&map);
            if let Some(carried) = &mut self.carried {
                carried.to = map.get(carried.to).unwrap_or(0);
            }
            if let Some((_, desktop)) = &mut self.restore_on_arrival {
                match map.get(*desktop) {
                    Some(d) => *desktop = d,
                    None => self.restore_on_arrival = None,
                }
            }
            self.with_copies("renumbering copied windows", |copies, vd| {
                copies.remap(vd, &map)
            });
            self.resync();
            self.relocate_all();
            self.bring_copies(self.switcher.current());
        }
        self.create_missing();
    }

    /// Takes over the current desktop from Windows.
    fn resync(&mut self) {
        if let Some(current) = self.with_vd("current desktop", |vd| vd.current()) {
            self.switcher.resync(current);
            self.show_wallpaper(current);
        }
    }

    fn show_wallpaper(&self, desktop: u32) {
        if let Some(vd) = &self.vd {
            self.wallpaper.show(desktop, vd.count());
        }
    }

    /// Creates what the grid lacks. Extra desktops are left alone.
    fn create_missing(&mut self) {
        if !self.create_desktops {
            return;
        }
        let wanted = self.grid.size.desktops();
        self.with_vd("creating desktops", |vd| {
            let missing = wanted.saturating_sub(vd.count());
            if missing == 0 {
                return Ok(());
            }
            for _ in 0..missing {
                vd.create()?;
            }
            vd.refresh()?;
            log::info!("created {missing} desktops, now {}", vd.count());
            Ok(())
        });
    }

    // Hotkeys

    fn act(&mut self, press: Press) {
        let Press { action, at, .. } = press;
        let age = at.elapsed();
        if is_stale(action, age) {
            log::warn!("{action:?} ignored, it had to wait for {age:?}");
            return;
        }
        if self.vd.is_none() {
            log::warn!("{action:?} ignored, no connection to Explorer");
            if self.connecting.is_none() && !self.unavailable {
                self.start_connecting();
            }
            return;
        }
        match action {
            Action::Switch(direction) => self.go(self.neighbour(direction), None, at),
            Action::JumpTo(desktop) => self.go(desktop, None, at),
            Action::TakeAlong(direction) => {
                let to = self.neighbour(direction);
                let window = self.window_to_carry(press);
                self.go(to, window, at);
            }
            Action::SendTo(desktop) => self.send_focused(press, desktop),
            Action::CopyTo(desktop) => self.copy_focused(press, desktop),
            Action::Pin => self.pin_focused(press),
            // The main thread gets those, see `app::run`.
            Action::Swallow | Action::Overview => {}
        }
    }

    /// Counted from where earlier key presses lead, not from what is on screen yet.
    fn neighbour(&self, direction: Direction) -> u32 {
        let GridConfig { size, wrap } = self.grid;
        size.step(self.switcher.target(), direction, wrap)
    }

    fn go(&mut self, to: u32, window: Option<HWND>, pressed: Instant) {
        if self.vd.as_ref().is_none_or(|vd| to >= vd.count()) {
            log::warn!("there is no desktop {}", to + 1);
            return;
        }
        if to == self.switcher.target() {
            return;
        }
        if self.restore_on_arrival.is_some_and(|(_, d)| d != to) {
            self.restore_on_arrival = None;
        }
        match (window, &mut self.carried) {
            (Some(window), Some(c)) if c.window == window && !c.dropped => c.to = to,
            (Some(window), _) => {
                self.settle_carried();
                self.carried = Some(Carried {
                    window,
                    to,
                    pinned: false,
                    dropped: false,
                });
            }
            (None, Some(c)) => c.dropped = true,
            (None, None) => {}
        }
        self.pressed = Some(pressed);
        self.user_acted = false;
        self.other_input = hook::other_input();
        self.switcher.press(to);
    }

    /// The window that had the focus when the key was pressed. If we were still busy with an earlier
    /// key then, it's the one that got the focus through that.
    fn focused_at(&self, press: Press) -> Option<HWND> {
        if self.moved_focus.is_some_and(|at| at > press.at) {
            return window::focused();
        }
        window::to_act_on(HWND(press.foreground as _))
    }

    /// The window that a window hotkey acts on, without the pin that it may have for a switch.
    fn window_to_act_on(&mut self, press: Press) -> Option<HWND> {
        let Some(window) = self.focused_at(press) else {
            log::debug!("no window to act on");
            return None;
        };
        if self.carried.as_ref().is_some_and(|c| c.window == window) {
            self.settle_carried();
        }
        self.with_copies("unpinning", |copies, vd| copies.release(vd, window));
        // Ending copies doesn't change anything that Windows would report.
        self.relocate(window);
        Some(window)
    }

    /// Puts the focused window on `desktop` as well. It only moves there once that's switched to.
    fn copy_focused(&mut self, press: Press, desktop: u32) {
        if self.vd.as_ref().is_none_or(|vd| desktop >= vd.count()) {
            log::warn!("there is no desktop {}", desktop + 1);
            return;
        }
        if let Some(window) = self.window_to_act_on(press) {
            self.copy(window, desktop);
        }
    }

    /// The same for any window, which [`Self::window_to_act_on`] has seen to if it's the focused
    /// one.
    fn copy(&mut self, window: HWND, desktop: u32) {
        if self.vd.as_ref().is_none_or(|vd| desktop >= vd.count()) || !window::exists(window) {
            return;
        }
        if self.carried.as_ref().is_some_and(|c| c.window == window) {
            self.settle_carried();
        }
        self.with_copies("unpinning", |copies, vd| copies.release(vd, window));
        self.relocate(window);
        let copied = self.with_copies("copying a window", |copies, vd| {
            copies.add(vd, window, desktop)
        });
        if copied == Some(true) {
            self.focus_memory.activated(desktop, window::id(window));
            if !self.moving {
                self.bring_copies(self.switcher.current());
            }
        }
    }

    /// Shows the focused window on all desktops. Its copies end.
    fn pin_focused(&mut self, press: Press) {
        let Some(window) = self.window_to_act_on(press) else {
            return;
        };
        self.copies.end(window);
        self.with_vd("pinning a window", |vd| match vd.place(window)? {
            Some(Place::On(_)) => vd.set_pinned(window, true),
            _ => Ok(()),
        });
    }

    fn send_focused(&mut self, press: Press, desktop: u32) {
        if let Some(window) = self.window_to_act_on(press) {
            self.send(window, desktop, true);
        }
    }

    /// Moves the window to `desktop` only, which ends its copies.
    fn send(&mut self, window: HWND, desktop: u32, refocus: bool) {
        self.relocate(window);
        if self.carried.as_ref().is_some_and(|c| c.window == window) {
            self.settle_carried();
        }
        self.with_copies("unpinning", |copies, vd| copies.release(vd, window));
        self.copies.end(window);
        let sent = self.with_vd("sending a window", |vd| {
            let Some(place) = vd.place(window)? else {
                log::debug!("{} isn't on any desktop", window::class(window));
                return Ok(false);
            };
            // Unpinned windows land on the current desktop.
            match place {
                Place::On(at) if at == desktop => return Ok(false),
                Place::On(_) => {}
                Place::Pinned => vd.set_pinned(window, false)?,
                Place::AppPinned => vd.unpin_app_of(window)?,
            }
            vd.move_window(window, desktop)?;
            Ok(true)
        });
        if sent.is_some() {
            self.focus_memory.activated(desktop, window::id(window));
        }
        if sent == Some(true) && desktop != self.switcher.current() {
            self.sent = Some((window, Instant::now()));
        }
        if refocus && sent == Some(true) && desktop != self.switcher.current() {
            self.moved_focus = Some(Instant::now());
            self.check_focus = Some(Instant::now() + FOCUS_GRACE);
        }
    }

    // Switching

    /// Makes the switches that are due. Returns when to look again.
    fn drive_switcher(&mut self) -> Option<Instant> {
        loop {
            self.vd.as_ref()?;
            let now = Instant::now();
            if self.switcher.lacks_activation(now) && self.nothing_to_activate() {
                self.switcher.nothing_to_activate();
            }
            match self.switcher.step(now) {
                Step::Wait(until) => return Some(until),
                Step::Switch(desktop) => self.switch(desktop),
                Step::Rest if self.moving => self.arrived(),
                Step::Rest => return None,
            }
        }
    }

    /// The shell activates nothing on an empty desktop if the wallpaper had the focus already, nor
    /// if a pinned window has it.
    fn nothing_to_activate(&self) -> bool {
        if window::is_wallpaper_focused() {
            window::focusable().is_empty()
        } else {
            window::foreground() == self.focus_before
                && matches!(window::focus_state(), Focused::Window(_))
        }
    }

    fn switch(&mut self, to: u32) {
        match &self.carried {
            Some(c) if c.dropped => self.settle_carried(),
            Some(c) if !c.pinned => {
                let (window, to) = (c.window, c.to);
                let pinned = self.with_vd("taking a window along", |vd| {
                    copies::pin_for_switch(vd, window, to)
                });
                match &mut self.carried {
                    Some(c) if pinned.is_some() => c.pinned = true,
                    _ => self.carried = None,
                }
            }
            _ => {}
        }
        let carried = self.carried.as_ref().map(|c| c.window);
        self.with_copies("preparing copied windows", |copies, vd| {
            copies.before_switch(vd, to, carried)
        });
        self.label.switching();
        self.focus_before = window::foreground();
        self.moving = true;
        let switched = self.with_vd("switching", |vd| vd.switch(to));
        let now = Instant::now();
        self.moved_focus = Some(now);
        let pressed = self.pressed.take();
        if switched.is_none() {
            self.resync();
            return;
        }
        // Right away, not to wait for Windows to report it: on the same frame as the windows.
        self.show_wallpaper(to);
        self.switcher.switched(now);
        if let (Some(overlay), Some(pressed)) = (&self.overlay, pressed) {
            overlay.switched(pressed, now);
        }
        // At once, as Windows doesn't always let the shell do it, and until then the keys go to a
        // window on the old desktop. `arrived` checks it again.
        if let Some(c) = &self.carried {
            self.focus_memory.activated(c.to, window::id(c.window));
        }
        self.correct_focus(After::Switch, to);
    }

    /// The shell is done with the last switch.
    fn arrived(&mut self) {
        let Some(current) = self.with_vd("current desktop", |vd| vd.current()) else {
            self.moving = false;
            return;
        };
        self.confirmed(current);
        if current != self.switcher.target() {
            return; // To be corrected, then we get here again.
        }
        self.moving = false;
        self.moved_focus = Some(Instant::now());
        self.settle_carried();
        self.with_copies("unpinning copied windows", Copies::release_all);
        self.bring_copies(current);
        if let Some((window, desktop)) = self.restore_on_arrival.take()
            && desktop == current
        {
            let hwnd = window::hwnd(window);
            if window::exists(hwnd) && unsafe { IsIconic(hwnd) }.as_bool() {
                let _ = unsafe { ShowWindowAsync(hwnd, SW_RESTORE) };
                self.restoring = Some(window);
                self.check_focus = Some(Instant::now() + FOCUS_GRACE);
                self.focus_checks = POPUP_CHECKS;
            }
        }
        self.correct_focus(After::Switch, current);
    }

    // Taking windows along

    fn window_to_carry(&mut self, press: Press) -> Option<HWND> {
        // While it is on its way the focus may be in flux.
        if let Some(c) = self.carried.as_ref().filter(|c| !c.dropped) {
            return Some(c.window);
        }
        let window = self.focused_at(press)?;
        self.with_copies("unpinning", |copies, vd| copies.release(vd, window));
        match self.with_vd("window's desktop", |vd| vd.place(window))?? {
            Place::On(_) => Some(window),
            Place::Pinned | Place::AppPinned => None,
        }
    }

    /// Leaves the carried window on the desktop it was taken to.
    fn settle_carried(&mut self) {
        if self.vd.is_none() {
            return; // Pins survive an Explorer restart, so it's done after that.
        }
        let Some(Carried {
            window, to, pinned, ..
        }) = self.carried.take()
        else {
            return;
        };
        if !window::exists(window) {
            return;
        }
        self.relocate(window);
        self.copies.taken_along(window, to);
        self.with_vd("placing a window taken along", |vd| {
            if pinned {
                copies::unpin_after_switch(vd, window)?;
            }
            if vd.place(window)? != Some(Place::On(to)) {
                vd.move_window(window, to)?;
            }
            Ok(())
        });
        self.focus_memory.activated(to, window::id(window));
    }

    // Focus

    /// After a click on the minimap.
    fn take_focus_back(&mut self) {
        // Windows only closes it for clicks next to the things in the taskbar, and while it's open
        // nothing else can get the focus.
        if system::is_start_open() {
            system::tap_key(VK_LWIN.0);
        }
        self.check_focus = Some(Instant::now());
        self.focus_checks = POPUP_CHECKS;
    }

    /// Brings a window here that got the focus on another desktop. Explorer would go there, but only
    /// some 10 ms later, and has no reason to if the window is here by then. Windows chosen in the
    /// minimap or the overview don't get here: for those the switch comes first.
    fn bring_activated(&mut self, window: HWND) {
        let here = self.switcher.current();
        if self.focus_elsewhere == FocusElsewhere::Switch
            || self.moving
            || self.closing
            || self.switcher.target() != here
            || window::foreground() != Some(window)
        {
            return;
        }
        let window = window::main(window);
        if self
            .sent
            .is_some_and(|(sent, at)| sent == window && at.elapsed() < SENT_AWAY)
        {
            return;
        }
        let elsewhere = self.with_vd("activated window's desktop", |vd| {
            Ok(match vd.place(window)? {
                // If Windows is there already, the switch came first, as from Task View.
                Some(Place::On(at)) => at != here && vd.current()? == here,
                _ => false,
            })
        });
        if elsewhere != Some(true) {
            return;
        }
        log::debug!("{} got the focus elsewhere", window::class(window));
        match self.focus_elsewhere {
            FocusElsewhere::Copy => {
                self.copy(window, here);
                // Also if it was copied here before, but is on another of its desktops.
                self.bring_copies(here);
            }
            FocusElsewhere::Move => self.send(window, here, false),
            FocusElsewhere::Switch => {}
        }
        // Should Explorer have been quicker, this undoes its switch.
        self.user_acted = false;
        self.other_input = hook::other_input();
        self.switcher.hold(Instant::now());
    }

    fn activated(&mut self, window: HWND) {
        // It may be an old event, about a window that has been hidden since.
        if window::foreground().is_some_and(|w| !window::is_cloaked(w)) {
            self.switcher.activated(Instant::now());
        }
        self.bring_activated(window);
        // While moving, windows get activated that nobody chose.
        if !self.moving
            && window::foreground() == Some(window)
            && let Some(window) = window::focused()
            && let Some(Some(place)) = self.with_vd("window's desktop", |vd| vd.place(window))
        {
            let desktop = match place {
                Place::On(desktop) => desktop,
                Place::Pinned | Place::AppPinned => self.switcher.current(),
            };
            self.focus_memory.activated(desktop, window::id(window));
        }
    }

    /// Applies the focus policy, [`focus::correction`]. False if Windows wouldn't have it.
    fn correct_focus(&mut self, after: After, desktop: u32) -> bool {
        if self.restore_on_arrival.is_some_and(|(_, d)| d == desktop) {
            return false;
        }
        let restored = if let Some(window) = self.restoring {
            let hwnd = window::hwnd(window);
            if window::exists(hwnd) && unsafe { IsIconic(hwnd) }.as_bool() {
                if self.focus_checks > 0 {
                    return false;
                }
                self.restoring = None;
                false
            } else {
                self.restoring = None;
                self.focus_memory.activated(desktop, window);
                true
            }
        } else {
            false
        };
        let after = if restored { After::Switch } else { after };
        let state = window::focus_state();
        let candidates: Vec<WindowId> = window::focusable();
        if let Some(target) =
            focus::correction(after, state, &self.focus_memory, desktop, &candidates)
        {
            log::debug!("after {after:?}: focus was on {state:?}, giving it to {target:?}");
            let target = window::hwnd(target);
            // Windows can refuse it to us, which makes the window's taskbar button flash. That's likely
            // after a click on the minimap, as that closes popups. The shell can always do it.
            if self.focus_checks == 0 && window::focus(target) {
                return true;
            }
            if self
                .with_vd("activating a window", |vd| vd.activate(target))
                .is_none()
                && self.focus_checks > 0
                && window::focus(target)
            {
                return true;
            }
            return false;
        } else if state == Focused::Hidden {
            // Better the wallpaper than typing into a window nobody sees.
            window::focus_wallpaper();
        } else if let Focused::Window(window) = state {
            // Activations during the switch weren't recorded.
            self.focus_memory.activated(desktop, window);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connecting_is_given_up_after_some_minutes() {
        let gaps: Vec<Duration> = (1..).map_while(gap_after).collect();
        assert_eq!(gaps.len() as u32, CONNECT_TRIES - 1);
        assert!(gaps.is_sorted());
        assert_eq!(
            (gaps[0], gaps[gaps.len() - 1]),
            (CONNECT_EVERY, LONGEST_GAP)
        );
        let quick: Duration = gaps[..QUICK_TRIES as usize].iter().sum();
        let all: Duration = gaps.iter().sum();
        assert_eq!(quick.as_secs(), 10);
        assert!((240..360).contains(&all.as_secs()), "{all:?}");
    }
}
