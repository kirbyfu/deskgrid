//! deskgrid's own wallpapers: a picture per desktop and monitor, drawn in a layer of our own
//! behind the desktop icons ([`layer`]), and swapped right after a switch.
//!
//! A thread of its own sleeps until something happens: a switch, a new config, Explorer
//! restarting, the displays changing. Pictures are decoded on another thread that ends when it is
//! done ([`decode`]), each exactly the size of the monitor that shows it, and once for all the
//! desktops and monitors that show the same. They then stay on the graphics card, so a switch only
//! tells the visuals what to show: about 30 µs.
//!
//! Where deskgrid has no picture, or it can't be shown, Windows' own wallpaper shows through.
//! Windows' per-desktop wallpapers are kept aside meanwhile ([`saved`]).

pub(crate) mod decode;
mod layer;
pub mod monitors;
pub mod picker;
pub mod saved;

use std::{
    collections::{HashMap, HashSet},
    os::windows::io::AsRawHandle,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use deskgrid_core::{
    config::Config,
    wallpaper::{self as plan, Monitor, Piece, Plan, Wallpapers},
};
use windows::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0},
    Graphics::DirectComposition::IDCompositionSurface,
    System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL, WaitForSingleObject,
    },
};

use crate::{
    mailbox::{Event, Receiver, Sender, mailbox},
    vd,
};
use decode::Done;
use layer::{Device, Window};

/// What the wallpaper thread tells the user interface.
#[derive(Debug)]
pub enum Report {
    /// A line for the settings window, or `None` when all is well again.
    Status(Option<String>),
    /// At the start and whenever they change.
    Monitors(Vec<Monitor>),
    /// A small version of a picture, RGBA.
    Thumbnail {
        path: String,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        /// Of the picture itself.
        original: (u32, u32),
    },
}

pub type OnReport = Box<dyn Fn(Report) + Send>;

enum Message {
    Config(Wallpapers, u32),
    /// The desktop in [`Handle::shown`] changed.
    Show,
    TaskbarCreated,
    DisplayChanged,
    Resumed,
    /// The user set a wallpaper in Windows' settings.
    WallpaperSet,
    /// The settings window is open.
    Thumbnails,
    Decoded(Done),
    Quit,
}

/// Displays settle in steps: one change is made of several messages.
const SETTLE: Duration = Duration::from_millis(300);
/// After Explorer restarts, its desktop window can come a little after the taskbar.
const RETRY_EVERY: Duration = Duration::from_secs(1);
const RETRIES: u32 = 10;
/// Giving back Windows' wallpapers can wait for Explorer.
const QUIT_WITHIN: Duration = Duration::from_secs(3);

/// Posts to the wallpaper thread from any thread.
#[derive(Clone)]
pub struct Handle {
    tx: Sender<Message>,
    /// The current desktop and, in the upper half, how many there are. `u64::MAX` until known.
    shown: Arc<AtomicU64>,
}

impl Handle {
    /// Right after a switch, from the engine. Costs next to nothing if it's already shown.
    pub fn show(&self, desktop: u32, desktops: u32) {
        let value = u64::from(desktops) << 32 | u64::from(desktop);
        if self.shown.swap(value, Ordering::AcqRel) != value {
            self.tx.send(Message::Show);
        }
    }

    pub fn set_config(&self, config: &Config) {
        let desktops = config.grid.size.desktops();
        self.tx
            .send(Message::Config(config.wallpaper.clone(), desktops));
    }

    pub fn taskbar_created(&self) {
        self.tx.send(Message::TaskbarCreated);
    }

    /// Resolution, scaling, or monitors added or removed.
    pub fn display_changed(&self) {
        self.tx.send(Message::DisplayChanged);
    }

    /// Back from sleep or hibernation.
    pub fn resumed(&self) {
        self.tx.send(Message::Resumed);
    }

    pub fn wallpaper_set(&self) {
        self.tx.send(Message::WallpaperSet);
    }

    /// Thumbnails of the pictures in the config from now on, also while wallpapers are off.
    pub fn want_thumbnails(&self) {
        self.tx.send(Message::Thumbnails);
    }
}

/// Stops the thread when dropped, after giving Windows' wallpapers back.
pub struct WallpaperThread {
    handle: Handle,
    thread: Option<thread::JoinHandle<()>>,
}

impl WallpaperThread {
    /// Nothing lasting happens before the first [`Handle::set_config`] if `config` only stands in
    /// for one that couldn't be read.
    pub fn start(config: &Config, stand_in: bool, report: OnReport) -> windows::core::Result<Self> {
        let (tx, inbox) = mailbox()?;
        let handle = Handle {
            tx: tx.clone(),
            shown: Arc::new(AtomicU64::new(u64::MAX)),
        };
        if !stand_in {
            handle.set_config(config);
        }
        let shown = handle.shown.clone();
        let thread = thread::Builder::new()
            .name("wallpaper".into())
            .spawn(move || run(report, tx, inbox, shown))
            .expect("can't start a thread");
        Ok(Self {
            handle,
            thread: Some(thread),
        })
    }

    pub fn handle(&self) -> Handle {
        self.handle.clone()
    }
}

impl Drop for WallpaperThread {
    fn drop(&mut self) {
        self.handle.tx.send(Message::Quit);
        let Some(thread) = self.thread.take() else {
            return;
        };
        let handle = HANDLE(thread.as_raw_handle());
        if unsafe { WaitForSingleObject(handle, QUIT_WITHIN.as_millis() as u32) } == WAIT_OBJECT_0 {
            let _ = thread.join();
        } else {
            log::warn!("Explorer doesn't answer, Windows' wallpapers come back at the next start");
        }
    }
}

struct Wallpaper {
    report: OnReport,
    to_self: Sender<Message>,
    shown: Arc<AtomicU64>,

    /// `None` until the first real config.
    config: Option<Wallpapers>,
    /// In the grid.
    desktops: u32,
    monitors: Vec<Monitor>,
    plan: Plan,
    /// The desktops that `plan` covers.
    planned: u32,

    device: Option<Device>,
    window: Option<Window>,
    /// Prepared pictures, on the graphics card.
    surfaces: HashMap<Piece, IDCompositionSurface>,
    /// Paths that can't be shown, and why. Tried again when the config changes.
    failed: HashMap<String, String>,
    /// Of the decoder that runs, if any.
    cancel: Arc<AtomicBool>,

    /// Windows' per-desktop wallpapers are kept aside.
    took_over: bool,
    thumbnails_wanted: bool,
    thumbnails: HashSet<String>,

    /// When the displays will have settled.
    settled: Option<Instant>,
    /// When to try again to get into Explorer's desktop, and how often that has failed.
    retry: Option<(Instant, u32)>,
    layer_problem: Option<String>,
    status: Option<String>,
}

fn run(
    report: OnReport,
    to_self: Sender<Message>,
    mut inbox: Receiver<Message>,
    shown: Arc<AtomicU64>,
) {
    unsafe {
        // Like the engine, so that the swap after a switch doesn't wait for other programs.
        if let Err(e) = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) {
            log::warn!("wallpaper thread priority: {e}");
        }
    }
    if let Err(e) = vd::init_thread() {
        log::error!("COM: {e}");
    }
    let monitors = monitors::list();
    log_monitors(&monitors);
    report(Report::Monitors(monitors.clone()));
    let mut w = Wallpaper {
        report,
        to_self,
        shown,
        config: None,
        desktops: 0,
        monitors,
        plan: Plan::default(),
        planned: 0,
        device: None,
        window: None,
        surfaces: HashMap::new(),
        failed: HashMap::new(),
        cancel: Arc::new(AtomicBool::new(false)),
        took_over: false,
        thumbnails_wanted: false,
        thumbnails: HashSet::new(),
        settled: None,
        retry: None,
        layer_problem: None,
        status: None,
    };
    loop {
        let deadline = [w.settled, w.retry.map(|r| r.0)]
            .into_iter()
            .flatten()
            .min();
        match inbox.next(deadline) {
            Event::Message(Message::Quit) | Event::Closed => break,
            Event::Message(message) => w.handle(message),
            Event::Deadline => w.deadline(),
            Event::Dispatched => {}
        }
    }
    w.cancel.store(true, Ordering::Relaxed);
    w.drop_layer();
    if w.took_over {
        w.give_back();
    }
}

/// Their ids are what the config needs.
fn log_monitors(monitors: &[Monitor]) {
    for m in monitors {
        log::info!("monitor {:?} at {:?}, id {}", m.name, m.rect, m.id);
    }
}

impl Wallpaper {
    fn enabled(&self) -> bool {
        self.config.as_ref().is_some_and(|c| c.enabled)
    }

    fn handle(&mut self, message: Message) {
        match message {
            Message::Show => self.show(),
            Message::Config(config, desktops) => {
                // Most changes to the config are about something else.
                if self.config.as_ref() == Some(&config) && self.desktops == desktops {
                    return;
                }
                let first = self.config.is_none();
                self.config = Some(config);
                self.desktops = desktops;
                self.failed.clear();
                if self.enabled() {
                    self.take_over();
                } else if first || self.took_over {
                    // Also after a crash, at the next start.
                    self.give_back();
                }
                self.refresh();
            }
            Message::TaskbarCreated => {
                log::info!("Explorer restarted, wallpaper layer goes back in");
                self.window = None;
                self.retry = None;
                if self.enabled() {
                    // Explorer may have written its own back on the way out.
                    self.take_over();
                }
                self.refresh();
            }
            Message::DisplayChanged => self.settled = Some(Instant::now() + SETTLE),
            Message::Resumed => {
                self.check_device();
                self.settled = Some(Instant::now() + SETTLE);
            }
            Message::WallpaperSet if self.enabled() => self.take_over(),
            Message::WallpaperSet => {}
            Message::Thumbnails => {
                self.thumbnails_wanted = true;
                self.decode();
            }
            Message::Decoded(done) => self.decoded(done),
            Message::Quit => {}
        }
    }

    fn deadline(&mut self) {
        let now = Instant::now();
        if self.settled.is_some_and(|t| t <= now) {
            self.settled = None;
            let monitors = monitors::list();
            if monitors != self.monitors {
                log_monitors(&monitors);
                self.monitors = monitors;
                (self.report)(Report::Monitors(self.monitors.clone()));
            }
            // Explorer's desktop has a new size, and the monitors may be elsewhere on it.
            self.window = None;
            self.refresh();
        }
        if self.retry.is_some_and(|(t, _)| t <= now) {
            self.refresh();
        }
    }

    /// Brings everything in line with the config, the monitors and the desktops.
    fn refresh(&mut self) {
        if !self.enabled() {
            self.cancel.store(true, Ordering::Relaxed);
            self.drop_layer();
            self.plan = Plan::default();
            self.retry = None;
            self.layer_problem = None;
            self.decode(); // Thumbnails only.
            self.update_status();
            return;
        }
        let Some(config) = &self.config else {
            return;
        };
        let (_, known) = self.current();
        self.planned = self.desktops.max(known.unwrap_or(0));
        self.plan = plan::plan(config, &self.monitors, self.planned);
        let wanted: HashSet<&Piece> = self.plan.pieces.iter().collect();
        self.surfaces.retain(|piece, _| wanted.contains(piece));
        log::info!(
            "wallpapers: {} pictures, {} on the graphics card",
            self.plan.pieces.len(),
            plan::describe_bytes(self.plan.bytes())
        );
        self.attach();
        self.decode();
        self.show();
        self.update_status();
    }

    /// Everything on the graphics card, pictures before the device that made them.
    fn drop_layer(&mut self) {
        self.window = None;
        self.surfaces.clear();
        self.device = None;
    }

    /// Makes the layer, if it isn't there.
    fn attach(&mut self) {
        if self.device.is_none() {
            match Device::new() {
                Ok(device) => self.device = Some(device),
                Err(e) => {
                    log::error!("wallpaper graphics: {e}");
                    self.layer_problem = Some(format!("Wallpapers can't be shown: {e}"));
                    return;
                }
            }
        }
        if self.window.as_ref().is_some_and(Window::is_alive) {
            return;
        }
        self.window = None;
        let device = self.device.as_ref().expect("made above");
        match Window::new(device, &self.monitors) {
            Ok(window) => {
                self.window = Some(window);
                self.retry = None;
                self.layer_problem = None;
            }
            Err(e) => {
                let tries = self.retry.map_or(0, |r| r.1) + 1;
                log::warn!("wallpaper layer, try {tries}: {e}");
                self.retry = (tries < RETRIES).then(|| (Instant::now() + RETRY_EVERY, tries));
                if self.retry.is_none() {
                    let line =
                        format!("Wallpapers can't be shown, Explorer's desktop is missing: {e}");
                    self.layer_problem = Some(line);
                }
            }
        }
    }

    /// The current desktop and the number of desktops, if known.
    fn current(&self) -> (Option<u32>, Option<u32>) {
        match self.shown.load(Ordering::Acquire) {
            u64::MAX => (None, None),
            v => (Some(v as u32), Some((v >> 32) as u32)),
        }
    }

    /// Shows the current desktop's pictures.
    fn show(&mut self) {
        let (Some(desktop), Some(desktops)) = self.current() else {
            return;
        };
        if desktops > self.planned && self.enabled() {
            // Desktops were added beyond the grid.
            return self.refresh();
        }
        let (Some(window), Some(device)) = (&self.window, &self.device) else {
            return;
        };
        let row = self.plan.shown.get(desktop as usize);
        let shown: Vec<Option<&IDCompositionSurface>> = (0..self.monitors.len())
            .map(|m| {
                let piece = row?.get(m).copied().flatten()?;
                self.surfaces.get(&self.plan.pieces[piece])
            })
            .collect();
        if let Err(e) = window.show(device, &shown) {
            log::warn!("showing wallpapers: {e}");
            self.check_device();
        }
    }

    /// Starts over if the graphics card has lost our pictures.
    fn check_device(&mut self) {
        if self.device.as_ref().is_some_and(Device::is_lost) {
            log::warn!("graphics device lost, preparing wallpapers again");
            self.drop_layer();
            if self.enabled() {
                self.refresh();
            }
        }
    }

    /// Starts decoding what is missing, in place of what was being decoded.
    fn decode(&mut self) {
        let mut jobs: Vec<decode::Job> = Vec::new();
        let failed = &self.failed;
        let job = |jobs: &mut Vec<decode::Job>, path: &str| -> Option<usize> {
            if failed.contains_key(path) {
                return None;
            }
            Some(match jobs.iter().position(|j| j.path == path) {
                Some(i) => i,
                None => {
                    jobs.push(decode::Job {
                        path: path.to_owned(),
                        pieces: Vec::new(),
                        thumbnail: false,
                        previews: Vec::new(),
                    });
                    jobs.len() - 1
                }
            })
        };
        if self.device.is_some() {
            for piece in &self.plan.pieces {
                if !self.surfaces.contains_key(piece)
                    && let Some(i) = job(&mut jobs, &piece.path)
                {
                    jobs[i].pieces.push(piece.clone());
                }
            }
        }
        if self.thumbnails_wanted
            && let Some(config) = &self.config
        {
            for path in config.paths() {
                if !self.thumbnails.contains(path)
                    && let Some(i) = job(&mut jobs, path)
                {
                    jobs[i].thumbnail = true;
                }
            }
        }
        self.cancel.store(true, Ordering::Relaxed);
        if jobs.is_empty() {
            return;
        }
        // The current desktop's pictures first.
        if let (Some(desktop), _) = self.current()
            && let Some(row) = self.plan.shown.get(desktop as usize)
        {
            let now: HashSet<&str> = row
                .iter()
                .flatten()
                .map(|&i| self.plan.pieces[i].path.as_str())
                .collect();
            jobs.sort_by_key(|j| !now.contains(j.path.as_str()));
        }
        self.cancel = Arc::new(AtomicBool::new(false));
        let to_self = self.to_self.clone();
        decode::start(jobs, self.cancel.clone(), move |done| {
            to_self.send(Message::Decoded(done));
        });
    }

    fn decoded(&mut self, done: Done) {
        match done {
            Done::Piece(piece, pixels) => {
                // It may not be wanted any more.
                let Some(i) = self.plan.pieces.iter().position(|p| *p == piece) else {
                    return;
                };
                let Some(device) = &self.device else {
                    return;
                };
                match device.surface(piece.size(), &pixels) {
                    Ok(surface) => {
                        drop(pixels);
                        self.surfaces.insert(piece, surface);
                        let (desktop, _) = self.current();
                        let on_screen = desktop
                            .and_then(|d| self.plan.shown.get(d as usize))
                            .is_some_and(|row| row.contains(&Some(i)));
                        if on_screen {
                            self.show();
                        }
                    }
                    Err(e) => {
                        log::error!("wallpaper surface: {e}");
                        self.check_device();
                    }
                }
            }
            Done::Thumbnail {
                path,
                width,
                height,
                rgba,
                original,
            } => {
                self.thumbnails.insert(path.clone());
                (self.report)(Report::Thumbnail {
                    path,
                    width,
                    height,
                    rgba,
                    original,
                });
            }
            // Only the overview asks for those.
            Done::Preview { .. } => {}
            Done::Failed(path, why) => {
                self.failed.insert(path, why);
                self.update_status();
            }
        }
    }

    fn update_status(&mut self) {
        let used: HashSet<&str> = match &self.config {
            Some(c) if c.enabled => self.plan.pieces.iter().map(|p| p.path.as_str()).collect(),
            Some(c) => c.paths().into_iter().collect(),
            None => HashSet::new(),
        };
        let mut failed: Vec<(&String, &String)> = self
            .failed
            .iter()
            .filter(|(path, _)| used.contains(path.as_str()))
            .collect();
        failed.sort();
        let status = self.layer_problem.clone().or_else(|| {
            let (path, why) = failed.first()?;
            let more = match failed.len() {
                1 => String::new(),
                2 => ", and 1 more picture".into(),
                n => format!(", and {} more pictures", n - 1),
            };
            let shown = if self.enabled() {
                " Windows' wallpaper shows instead."
            } else {
                ""
            };
            Some(format!(
                "Wallpaper {path} can't be shown: {why}{more}.{shown}"
            ))
        });
        if status != self.status {
            self.status = status.clone();
            (self.report)(Report::Status(status));
        }
    }

    fn take_over(&mut self) {
        match saved::take_over() {
            Ok(()) => self.took_over = true,
            // Ours still show; Windows' just keep costing time at each switch.
            Err(e) => log::error!("moving Windows' desktop wallpapers aside: {e}"),
        }
    }

    fn give_back(&mut self) {
        match saved::give_back() {
            Ok(()) => self.took_over = false,
            Err(e) => log::error!("giving back Windows' desktop wallpapers: {e}"),
        }
    }
}
