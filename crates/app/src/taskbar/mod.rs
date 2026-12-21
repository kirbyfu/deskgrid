//! The minimap in the taskbar: gets our DLL into Explorer, keeps it there across Explorer restarts,
//! and talks to it.
//!
//! ```text
//! Feed::send ──► feed ──► writer thread ──► pipe ──► DLL
//! on_event ◄── pipe thread ◄── pipe ◄──────────────── DLL
//!                    └──► manager thread ──► attaches, watches Explorer, crash guard
//! ```
//!
//! Nothing is loaded into Explorer before there is something to show.
//!
//! The manager sleeps until something happens; its only timeouts are for things that should follow
//! but may not.

mod dll;
mod explorer;
mod feed;
mod server;

use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::SeqCst},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use deskgrid_core::{
    WindowId,
    crashguard::{Attempt, Backoff, CrashGuard},
};
use deskgrid_ipc::{Status as Report, ToApp};

pub use feed::Feed;

use self::{
    explorer::Explorer,
    server::{Server, spawn},
};
use crate::{install::TaskbarFolder, system};

/// From loading the DLL to hearing from it.
const CONNECT: Duration = Duration::from_secs(15);
/// From then until the minimap shows.
const SHOW: Duration = Duration::from_secs(15);
/// From losing the DLL until Explorer has ended, if that's why.
const EXIT: Duration = Duration::from_secs(5);
/// For the DLL to take the minimap away.
const LEAVE: Duration = Duration::from_secs(5);
/// The same when we quit.
const QUIT: Duration = Duration::from_secs(2);
/// A minimap that lasted this long counts as working.
const STABLE: Duration = Duration::from_secs(60);

/// What the user did to the minimap, and what became of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Clicked next to the windows. Also for the current desktop: the click gave the taskbar the
    /// focus.
    SwitchTo(u32),
    /// Clicked on a window: switch to this desktop and focus it.
    Activate {
        window: WindowId,
        desktop: u32,
    },
    /// Dropped on another desktop's cell: move it there, and end its copies.
    MoveToDesktop {
        window: WindowId,
        desktop: u32,
    },
    /// Dragged within a cell: move its top-left corner here (virtual-screen coordinates).
    MoveOnScreen {
        window: WindowId,
        x: i32,
        y: i32,
    },
    /// Nothing of that, but the taskbar has got the focus.
    Released,
    Status(Status),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// On its way, or waiting for Explorer to have a taskbar or for something to show.
    Starting,
    /// On this many taskbars.
    Shown { taskbars: u32 },
    /// It failed for this reason, and will be tried again.
    Retrying(String),
    /// It failed for this reason. Only an Explorer restart or [`Taskbar::enable`] leads to another
    /// attempt.
    Failed(String),
    /// The crash guard switched it off, also for the next starts of deskgrid, until
    /// [`Taskbar::enable`] or an update. The user should be told.
    Off(String),
}

enum Message {
    TaskbarCreated,
    /// There is something to show.
    Ready,
    Available(bool),
    Enable,
    Stop,
    Loaded {
        pid: u32,
        result: Result<(), String>,
    },
    Connected {
        pid: u32,
    },
    Report(Report),
    Disconnected {
        pid: u32,
    },
    Exited {
        pid: u32,
        code: u32,
    },
}

/// The running minimap. Dropping it takes the minimap out of the taskbar, which can take a moment.
pub struct Taskbar {
    feed: Feed,
    manager: Sender<Message>,
    thread: Option<JoinHandle<()>>,
}

impl Taskbar {
    /// `on_event` is called from other threads and must not block.
    pub fn start(on_event: impl Fn(Event) + Send + Sync + 'static) -> io::Result<Self> {
        Self::start_with(Feed::default(), on_event)
    }

    /// With a feed that is in use already. Each is only good for one start.
    pub fn start_with(
        feed: Feed,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let on_event: OnEvent = Arc::new(on_event);
        let thread = {
            let (feed, tx) = (feed.clone(), tx.clone());
            spawn("taskbar", move || {
                match Manager::new(feed, tx, on_event.clone()) {
                    Ok(mut manager) => manager.run(&rx),
                    Err(e) => {
                        log::error!("no minimap: {e}");
                        on_event(Event::Status(Status::Failed(e.to_string())));
                    }
                }
            })?
        };
        Ok(Self {
            feed,
            manager: tx,
            thread: Some(thread),
        })
    }

    /// Takes the state to show. Can be cloned for other threads.
    pub fn feed(&self) -> &Feed {
        &self.feed
    }

    /// To be called for the `TaskbarCreated` message. It also comes without a new Explorer, for
    /// example when the scale changes; that does no harm.
    pub fn taskbar_created(&self) {
        let _ = self.manager.send(Message::TaskbarCreated);
    }

    /// Whether there are desktops to show. If not, nothing is loaded into Explorer, and the minimap
    /// goes if it's there. True at first.
    pub fn set_available(&self, available: bool) {
        let _ = self.manager.send(Message::Available(available));
    }

    /// Another try, also after the crash guard switched the minimap off.
    pub fn enable(&self) {
        let _ = self.manager.send(Message::Enable);
    }
}

impl Drop for Taskbar {
    fn drop(&mut self) {
        let _ = self.manager.send(Message::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

type OnEvent = Arc<dyn Fn(Event) + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Stage {
    /// XAML is being asked to load the DLL.
    Loading,
    /// It did. The DLL should connect.
    Loaded,
    Connected {
        since: Instant,
    },
    /// We told the DLL to go.
    Leaving,
    /// It has gone, or it will be turned away.
    Detached,
    /// The pipe broke. Either Explorer is ending, or the DLL left.
    Lost,
    /// Waiting for the next attempt, if there is one.
    Failed,
}

struct Manager {
    feed: Feed,
    tx: Sender<Message>,
    on_event: OnEvent,
    /// For the loader, if it's still at it.
    stop: Arc<AtomicBool>,
    folder: TaskbarFolder,
    /// These two once they have worked, see [`Manager::prepare`].
    server: Option<Server>,
    dll: Option<PathBuf>,

    guard: CrashGuard,
    backoff: Backoff,
    available: bool,
    /// The Explorer dealt with at the moment.
    explorer: Option<(u32, Stage)>,
    /// Every Explorer still running that we have tried, also if another has taken its place.
    attempts: HashMap<u32, Attempt>,
    /// After a crash.
    not_before: Option<Instant>,
    /// When to wake up for what `explorer` is waiting for, or else to attach.
    due: Option<Instant>,
    last_error: Option<String>,
    status: Status,
}

impl Manager {
    fn new(feed: Feed, tx: Sender<Message>, on_event: OnEvent) -> io::Result<Self> {
        let folder = TaskbarFolder::find()?;
        let setup = format!("{} {}", dll::version(), system::windows_version());
        let guard = folder
            .with(|folder| fs::read_to_string(folder.join(GUARD_FILE)))
            .unwrap_or_default();
        Ok(Self {
            feed,
            tx,
            on_event,
            stop: Arc::default(),
            folder,
            server: None,
            dll: None,
            guard: CrashGuard::load(&guard, &setup),
            backoff: Backoff::default(),
            available: true,
            explorer: None,
            attempts: HashMap::new(),
            not_before: None,
            due: None,
            last_error: None,
            status: Status::Starting,
        })
    }

    fn run(&mut self, rx: &Receiver<Message>) {
        (self.on_event)(Event::Status(self.status.clone()));
        let tx = self.tx.clone();
        self.feed.when_ready(move || drop(tx.send(Message::Ready)));
        self.attach(); // reports if it's off
        loop {
            let message = match self.due {
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(due) => rx.recv_timeout(due.saturating_duration_since(Instant::now())),
            };
            match message {
                Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(message) => self.handle(message),
                Err(RecvTimeoutError::Timeout) => self.overdue(),
            }
        }
        self.stop.store(true, SeqCst);
        self.feed.close();
        self.allow(0);
        let deadline = Instant::now() + QUIT;
        while let Some((_, Stage::Connected { .. } | Stage::Leaving)) = self.explorer {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(Message::Disconnected { .. }) => self.explorer = None,
                Ok(_) => {}
                Err(_) => {
                    log::warn!("the taskbar DLL doesn't answer, leaving it behind");
                    break;
                }
            }
        }
    }

    fn handle(&mut self, message: Message) {
        // Messages about an Explorer that has been replaced since don't matter any more.
        let stage = |pid: u32| self.explorer.filter(|(p, _)| *p == pid).map(|(_, s)| s);
        match message {
            Message::TaskbarCreated => {
                // With the same Explorer, the next attempt is due when it's due.
                let failed = matches!(self.explorer, Some((pid, Stage::Failed))
                    if explorer::pid() == Some(pid));
                if !failed {
                    self.attach();
                }
            }
            Message::Ready => self.attach(),
            Message::Available(available) => {
                self.available = available;
                if !available {
                    self.detach();
                }
                self.attach();
            }
            Message::Enable => self.enable(),
            Message::Loaded { pid, result } if stage(pid) == Some(Stage::Loading) => match result {
                Ok(()) => self.wait_in(pid, Stage::Loaded, CONNECT),
                Err(e) => self.failed(format!("loading the taskbar DLL: {e}")),
            },
            // Can come before `Loaded`, and after we gave up on it.
            Message::Connected { pid } if stage(pid).is_some() => {
                log::info!("taskbar DLL connected from Explorer {pid}");
                self.attempts.entry(pid).or_default().begin();
                if stage(pid) == Some(Stage::Detached) {
                    self.wait_in(pid, Stage::Leaving, LEAVE);
                } else {
                    let since = Instant::now();
                    self.wait_in(pid, Stage::Connected { since }, SHOW);
                }
            }
            Message::Report(report) => self.report(report),
            Message::Disconnected { pid } => match stage(pid) {
                Some(stage @ Stage::Connected { .. }) => {
                    self.lasted(stage);
                    self.wait_in(pid, Stage::Lost, EXIT);
                }
                Some(Stage::Leaving) => {
                    self.end(Stage::Detached);
                    self.due = None;
                    self.attach();
                }
                _ => {}
            },
            Message::Exited { pid, code } => {
                log::info!("Explorer {pid} ended with {code:#x}");
                self.exited(pid, code);
            }
            Message::Stop | Message::Loaded { .. } | Message::Connected { .. } => {}
        }
    }

    fn enable(&mut self) {
        if matches!(self.status, Status::Shown { .. }) {
            return;
        }
        self.guard.reset();
        self.save_guard();
        self.backoff.reset();
        self.not_before = None;
        self.set_status(Status::Starting);
        if let Some((_, Stage::Connected { .. })) = self.explorer {
            // It's in there but found no tray. It only looks around when it comes in.
            self.detach();
        }
        self.attach();
    }

    fn wait_in(&mut self, pid: u32, stage: Stage, time: Duration) {
        self.explorer = Some((pid, stage));
        self.due = Some(Instant::now() + time);
    }

    /// The DLL isn't in there any more, as far as we know.
    fn end(&mut self, stage: Stage) {
        if let Some((pid, current)) = &mut self.explorer {
            *current = stage;
            if let Some(attempt) = self.attempts.get_mut(pid) {
                attempt.end(Instant::now());
            }
        }
    }

    fn lasted(&mut self, stage: Stage) {
        if let Stage::Connected { since } = stage
            && since.elapsed() > STABLE
        {
            self.backoff.reset();
        }
    }

    fn overdue(&mut self) {
        self.due = None;
        match self.explorer.map(|(_, stage)| stage) {
            Some(Stage::Loaded | Stage::Leaving) => {
                self.failed("the taskbar DLL doesn't respond".into());
            }
            Some(Stage::Connected { .. }) => {
                if self.guard.off().is_none() {
                    let why = self.last_error.take();
                    let why = why.unwrap_or("no tray found in the taskbar".into());
                    self.set_status(Status::Failed(why));
                }
            }
            Some(Stage::Lost) => {
                let why = self.last_error.take();
                self.failed(why.unwrap_or("the taskbar DLL has gone".into()));
            }
            Some(Stage::Loading) => {}
            Some(Stage::Failed | Stage::Detached) | None => self.attach(),
        }
    }

    fn is_wanted(&self) -> bool {
        self.available && self.feed.is_ready() && self.guard.off().is_none()
    }

    /// What has to work first, and may not the first time: another program can have the pipe.
    fn prepare(&mut self) -> Result<PathBuf, String> {
        if self.server.is_none() {
            let (tx, on_event) = (self.tx.clone(), self.on_event.clone());
            let events = move |event| forward(event, &tx, &on_event);
            let server = Server::start(self.feed.clone(), events);
            self.server = Some(server.map_err(|e| format!("taskbar pipe: {e}"))?);
        }
        if let Some(dll) = &self.dll {
            return Ok(dll.clone());
        }
        let dll = self.folder.with(dll::unpack);
        let dll = dll.map_err(|e| format!("unpacking the taskbar DLL: {e}"))?;
        self.dll = Some(dll.clone());
        Ok(dll)
    }

    fn allow(&self, pid: u32) {
        if let Some(server) = &self.server {
            server.allow(pid);
        }
    }

    /// Gets the DLL into Explorer, unless it's there already or on its way, or isn't wanted.
    fn attach(&mut self) {
        if !self.is_wanted() {
            let status = match self.guard.off() {
                Some(why) => Status::Off(why.into()),
                None => Status::Starting,
            };
            self.detach();
            self.set_status(status);
            return;
        }
        if let Some(wait) = self.not_before.filter(|t| *t > Instant::now()) {
            self.due = Some(wait);
            return;
        }
        // `TaskbarCreated` announces the next one.
        let Some(pid) = explorer::pid() else {
            self.due = None;
            self.set_status(Status::Starting);
            return;
        };
        if let Some((known, stage)) = self.explorer
            && known == pid
            && !matches!(stage, Stage::Failed | Stage::Detached)
        {
            return;
        }
        let dll = match self.prepare() {
            Ok(dll) => dll,
            Err(e) => return self.failed(e),
        };
        if !self.attempts.contains_key(&pid)
            && let Err(e) = self.watch(pid)
        {
            self.explorer = None;
            return self.failed(format!("Explorer {pid}: {e}"));
        }
        self.attempts.entry(pid).or_default().begin();
        self.stop = Arc::default();
        self.explorer = Some((pid, Stage::Loading));
        self.due = None;
        self.last_error = None;
        self.feed.open();
        self.allow(pid);
        let (tx, stop) = (self.tx.clone(), self.stop.clone());
        let started = spawn("taskbar loader", move || {
            let result = explorer::load_dll(pid, &dll, &stop).map_err(|e| e.to_string());
            let _ = tx.send(Message::Loaded { pid, result });
        });
        if let Err(e) = started {
            self.failed(e.to_string());
        }
    }

    /// Takes the minimap away, and the DLL with it.
    fn detach(&mut self) {
        let Some((pid, stage)) = self.explorer else {
            self.due = None;
            return;
        };
        match stage {
            Stage::Connected { .. } => {
                self.feed.close();
                self.allow(0);
                self.wait_in(pid, Stage::Leaving, LEAVE);
            }
            Stage::Loading | Stage::Loaded => {
                self.stop.store(true, SeqCst);
                self.feed.close();
                self.allow(0);
                self.end(Stage::Detached);
                self.due = None;
            }
            Stage::Failed | Stage::Detached => self.due = None,
            // Over soon anyway.
            Stage::Leaving | Stage::Lost => {}
        }
    }

    /// Reports when this Explorer ends.
    fn watch(&self, pid: u32) -> io::Result<()> {
        let explorer = Explorer::open(pid)?;
        let tx = self.tx.clone();
        spawn("explorer watch", move || {
            let code = explorer.wait();
            let pid = explorer.pid;
            let _ = tx.send(Message::Exited { pid, code });
        })?;
        Ok(())
    }

    fn failed(&mut self, why: String) {
        self.end(Stage::Failed);
        if !self.is_wanted() {
            self.attach(); // which only reports that
            return;
        }
        log::error!("minimap: {why}");
        // Goes on from one Explorer to the next, in case it's our doing that there is a next one.
        let wait = self.backoff.failed();
        self.due = wait.map(|wait| Instant::now() + wait);
        self.set_status(match wait {
            Some(_) => Status::Retrying(why),
            None => Status::Failed(why),
        });
    }

    fn exited(&mut self, pid: u32, code: u32) {
        let attempt = self.attempts.remove(&pid);
        // Its successor may have turned up already.
        let current = self.explorer.filter(|(p, _)| *p == pid);
        if let Some((_, stage)) = current {
            self.lasted(stage);
            self.explorer = None;
            self.due = None;
            self.allow(0);
        }
        let ours = attempt.is_some_and(|a| a.is_to_blame(Instant::now()));
        if !(explorer::is_crash(code) && ours) {
            if current.is_some() && self.guard.off().is_none() {
                self.set_status(Status::Starting);
            }
            return;
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let wait = self.guard.crashed(now.unwrap_or_default().as_secs());
        self.save_guard();
        match wait {
            Some(wait) => {
                log::warn!("Explorer crashed, trying again in {wait:?}");
                let until = Instant::now() + wait;
                self.not_before = Some(until);
                if self.explorer.is_none() {
                    self.due = Some(until);
                    self.set_status(Status::Retrying("Explorer crashed".into()));
                }
            }
            None => self.attach(), // which reports that it's off, and takes it away
        }
    }

    fn report(&mut self, report: Report) {
        match report {
            Report::Attached { taskbars } => {
                let here = matches!(self.explorer, Some((_, Stage::Connected { .. })));
                if taskbars > 0 && here {
                    self.due = None;
                    self.set_status(Status::Shown { taskbars });
                }
            }
            Report::Note(text) => log::info!("taskbar DLL: {text}"),
            Report::Error(text) => {
                log::error!("taskbar DLL: {text}");
                self.last_error = Some(text);
            }
            Report::Crashed {
                count,
                disabled,
                details,
            } => {
                log::error!("taskbar DLL: panic {count}: {details}");
                if disabled {
                    self.guard
                        .switch_off(&format!("the minimap failed {count} times: {details}"));
                    self.save_guard();
                    self.set_status(Status::Off(self.guard.off().unwrap_or_default().into()));
                }
            }
        }
    }

    fn save_guard(&self) {
        let save = |folder: &Path| {
            fs::create_dir_all(folder)?;
            fs::write(folder.join(GUARD_FILE), self.guard.save())
        };
        if let Err(e) = self.folder.with(save) {
            log::error!("saving the crash guard's state: {e}");
        }
    }

    fn set_status(&mut self, status: Status) {
        if self.status != status {
            log::info!("minimap: {status:?}");
            self.status = status.clone();
            (self.on_event)(Event::Status(status));
        }
    }
}

const GUARD_FILE: &str = "crashes.txt";

/// On the pipe's thread.
fn forward(event: server::Event, manager: &Sender<Message>, on_event: &OnEvent) {
    let message = match event {
        server::Event::Connected { pid } => Message::Connected { pid },
        server::Event::Disconnected { pid } => Message::Disconnected { pid },
        server::Event::Message(ToApp::Status(report)) => Message::Report(report),
        server::Event::Message(ToApp::SwitchTo(desktop)) => {
            return on_event(Event::SwitchTo(desktop));
        }
        server::Event::Message(ToApp::MoveToDesktop { window, desktop }) => {
            return on_event(Event::MoveToDesktop { window, desktop });
        }
        server::Event::Message(ToApp::MoveOnScreen { window, x, y }) => {
            return on_event(Event::MoveOnScreen { window, x, y });
        }
        server::Event::Message(ToApp::Activate { window, desktop }) => {
            return on_event(Event::Activate { window, desktop });
        }
        server::Event::Message(ToApp::Released) => return on_event(Event::Released),
        server::Event::Message(ToApp::Hello { .. }) => return,
    };
    let _ = manager.send(message);
}
