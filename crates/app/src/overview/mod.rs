//! The overview: every desktop at once, full screen on every monitor, like Dexpot's. Shown and
//! hidden by [`Action::Overview`](deskgrid_core::hotkey::Action::Overview) (Win+Tab by default).
//!
//! The keyboard hook sends the hotkey to the main thread as `Message::ToggleOverview` (see
//! `app::run`), not through the engine, so it never waits behind a desktop switch. The main
//! thread starts a thread of its own for the overview, which ends when it closes: nothing of it
//! exists meanwhile. What it shows and does is decided in the `deskgrid-overview` crate; this is
//! the Windows side of it.
//!
//! - The window tracker tells it everything it tells the minimap, for as long as it's open
//!   ([`tracker::Handle::watch`]): windows, desktops, icons, titles. So it follows windows opening,
//!   closing and changing while it's open.
//! - Each monitor gets a window of its own ([`screens`]), whose background is the cells and their
//!   wallpapers ([`backgrounds`]). The windows are live DWM thumbnails on it ([`thumbnails`]); DWM
//!   draws those over the window's own content, so captions, labels and outlines are on a
//!   see-through window above it ([`paint`]), which also hides what a window in front hides.
//! - What the user chooses goes to the engine, like a click on the minimap.
//!
//! The overview takes the keyboard focus, so Esc and the arrows go to it directly. The main thread
//! calls `hook.own_window_open(true)` before it opens and `(false)` once it's closed, as for the
//! settings window, or the hotkeys (Win+Tab to close it among them) stop while it has the focus.
//! Window hotkeys never act on it (see [`window::to_act_on`]), and the tracker doesn't see its
//! windows, as they are tool windows.

mod backgrounds;
mod paint;
mod screens;
mod thumbnails;

use std::{
    collections::HashMap,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use deskgrid_core::{Point, Presence, Rect, WindowId, config::Config};
use deskgrid_ipc::{Mirror, ToTap};
use deskgrid_overview::{Drag, Input, Key, Move, Outcome, Window};
use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{IsIconic, IsZoomed},
};

use crate::{
    engine,
    mailbox::{Event, Receiver, Sender, mailbox},
    tracker,
    wallpaper::decode::Done,
    window,
};
use backgrounds::Backgrounds;
use paint::Drawn;
use screens::{DragWindow, Screen, UserInput};
use thumbnails::Thumbnails;

/// The window classes all start with this.
pub const CLASS: &str = "deskgrid-overview";

/// How long the first picture may wait for the tracker to say what there is. It's usually there
/// within a few milliseconds.
const WAIT_FOR_WINDOWS: Duration = Duration::from_millis(150);
/// How long a move made from the overview is kept ahead of the tracker.
const PENDING_TIMEOUT: Duration = Duration::from_secs(2);

/// What the main thread needs to open it.
pub struct Setup {
    pub engine: engine::Handle,
    /// `None` without a minimap: then the cells are empty.
    pub tracker: Option<tracker::Handle>,
    pub config: Arc<Config>,
    /// What had the focus when the hotkey was pressed, as an `HWND`.
    pub foreground: usize,
    /// Called on the overview's thread once its windows are gone. Must not block.
    pub closed: Box<dyn FnOnce() + Send>,
}

enum Message {
    Tracker(ToTap),
    Background(Done),
    Close,
}

/// The main thread's handle on the overview.
#[derive(Default)]
pub struct Overview {
    running: Option<Running>,
    closing: bool,
}

struct Running {
    tx: Sender<Message>,
    thread: thread::JoinHandle<()>,
}

impl Overview {
    /// Open, or closing and not yet closed.
    pub fn is_open(&self) -> bool {
        self.running.is_some()
    }

    pub fn is_closing(&self) -> bool {
        self.closing
    }

    pub fn open(&mut self, setup: Setup) {
        if self.running.is_some() {
            return;
        }
        let (tx, inbox) = match mailbox() {
            Ok(mailbox) => mailbox,
            Err(e) => {
                log::error!("overview: {e}");
                (setup.closed)();
                return;
            }
        };
        let to_self = tx.clone();
        let thread = thread::Builder::new()
            .name("overview".into())
            .spawn(move || run(setup, to_self, inbox))
            .expect("can't start a thread");
        self.closing = false;
        self.running = Some(Running { tx, thread });
    }

    /// Without choosing anything. [`Setup::closed`] is called when it's done.
    pub fn close(&mut self) {
        if let Some(running) = &self.running {
            self.closing = true;
            running.tx.send(Message::Close);
        }
    }

    /// After [`Setup::closed`] was called.
    pub fn closed(&mut self) {
        self.closing = false;
        if let Some(running) = self.running.take() {
            drop(running.tx);
            let _ = running.thread.join();
        }
    }
}

impl Drop for Overview {
    fn drop(&mut self) {
        self.close();
        self.closed();
    }
}

/// How it ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    Close,
    LostFocus,
    Activate { window: WindowId, desktop: u32 },
    SwitchTo(u32),
}

fn run(setup: Setup, to_self: Sender<Message>, mut inbox: Receiver<Message>) {
    let Setup {
        engine,
        tracker,
        config,
        foreground,
        closed,
    } = setup;
    let started = Instant::now();
    if let Some(tracker) = &tracker {
        let tx = to_self.clone();
        tracker.watch(Some(Box::new(move |m| tx.send(Message::Tracker(m)))));
    }
    let mut mirror = Mirror::default();
    let mut end = None;
    // The tracker says nothing before it knows the desktops.
    while tracker.is_some() && !mirror.is_ready() {
        match inbox.next(Some(started + WAIT_FOR_WINDOWS)) {
            Event::Message(Message::Tracker(m)) => {
                mirror.apply(&m);
            }
            Event::Message(Message::Close) | Event::Closed => {
                end = Some(End::Close);
                break;
            }
            Event::Deadline => {
                log::warn!("overview: the window tracker didn't answer, showing no windows");
                break;
            }
            Event::Message(Message::Background(_)) | Event::Dispatched => {}
        }
    }
    if end.is_none() {
        match Shown::open(engine.clone(), &config, HWND(foreground as _), mirror, to_self) {
            Ok(mut shown) => {
                log::debug!("overview open after {:?}", started.elapsed());
                let end = loop {
                    match inbox.next(None) {
                        Event::Message(message) => {
                            shown.message(message);
                            while let Some(message) = inbox.try_next() {
                                shown.message(message);
                            }
                        }
                        Event::Closed => shown.end = Some(End::Close),
                        Event::Dispatched | Event::Deadline => {}
                    }
                    if let Some(end) = shown.update() {
                        break end;
                    }
                };
                if let Some(tracker) = &tracker {
                    tracker.watch(None);
                }
                shown.finish(end);
            }
            Err(e) => log::error!("overview: {e}"),
        }
    }
    if let Some(tracker) = &tracker {
        tracker.watch(None);
    }
    closed();
}

/// A move made from the overview that the tracker hasn't reported yet. Until it does, the overview
/// keeps showing the window where it was dropped.
struct Pending {
    presence: Option<Presence>,
    /// Where it was and where it goes.
    rect: Option<(Rect, Rect)>,
    at: Instant,
}

struct Shown {
    engine: engine::Handle,
    mirror: Mirror,
    overview: deskgrid_overview::Overview,
    grid: deskgrid_core::Grid,
    desktop_count: u32,
    screens: Vec<Screen>,
    thumbnails: Thumbnails,
    backgrounds: Backgrounds,
    /// What had the focus before, to give it back.
    foreground: HWND,
    focused: Option<WindowId>,
    pending: HashMap<WindowId, Pending>,
    drag: Option<(DragWindow, Drag)>,
    /// Where the pointer was last, for Shift going down or up during a drag.
    pointer: Point,
    accent: deskgrid_core::colour::Rgb,
    /// The mirror changed.
    changed: bool,
    redraw: bool,
    end: Option<End>,
}

impl Shown {
    fn open(
        engine: engine::Handle,
        config: &Config,
        foreground: HWND,
        mirror: Mirror,
        to_self: Sender<Message>,
    ) -> windows::core::Result<Self> {
        let focused = window::to_act_on(foreground).map(window::id);
        let monitors = screens::monitors();
        let grid = config.grid.size;
        let mut shown = Self {
            engine,
            overview: deskgrid_overview::Overview::new(Input::default()),
            grid,
            desktop_count: mirror.state().desktop_count,
            mirror,
            screens: Vec::new(),
            thumbnails: Thumbnails::new(monitors.len()),
            backgrounds: Backgrounds::default(),
            foreground,
            focused,
            pending: HashMap::new(),
            drag: None,
            pointer: Point { x: 0, y: 0 },
            accent: paint::accent(),
            changed: false,
            redraw: true,
            end: None,
        };
        let input = shown.input(monitors.iter().map(|m| m.monitor).collect());
        shown.overview = deskgrid_overview::Overview::new(input);
        for (i, monitor) in monitors.into_iter().enumerate() {
            shown.screens.push(Screen::new(i, monitor)?);
        }
        let cells: Vec<backgrounds::Cell> = shown
            .overview
            .layout()
            .monitors
            .iter()
            .enumerate()
            .flat_map(|(m, layout)| {
                layout.cells.iter().map(move |c| backgrounds::Cell {
                    monitor: m,
                    desktop: c.desktop,
                    rect: c.rect,
                    bounds: layout.bounds,
                })
            })
            .collect();
        let (backgrounds, colours) = Backgrounds::start(&cells, config, move |done| {
            to_self.send(Message::Background(done));
        });
        shown.backgrounds = backgrounds;
        for (monitor, desktop, background) in colours {
            if let Some(screen) = shown.screens.get(monitor) {
                screen.set_background(desktop, background);
            }
        }
        shown.draw();
        let pointer = screens::cursor();
        let first = shown
            .screens
            .iter()
            .position(|s| s.monitor.bounds.contains(pointer))
            .unwrap_or(0);
        for screen in &shown.screens {
            screen.show();
        }
        if let Some(screen) = shown.screens.get(first) {
            screen.focus();
        }
        Ok(shown)
    }

    fn message(&mut self, message: Message) {
        match message {
            Message::Tracker(m) => {
                if self.mirror.apply(&m) {
                    self.changed = true;
                }
                let state = self.mirror.state();
                if self.desktop_count == 0 && state.desktop_count > 0 {
                    self.desktop_count = state.desktop_count;
                }
                let monitors_changed = matches!(m, ToTap::Monitors(_));
                if state.desktop_count != self.desktop_count || monitors_changed {
                    log::info!("overview closed: the desktops or monitors changed");
                    self.end = Some(End::Close);
                }
            }
            Message::Background(done) => match done {
                Done::Preview { id, size, pixels } => {
                    let background = backgrounds::picture(size, pixels);
                    for &(monitor, desktop) in self.backgrounds.cells(id) {
                        if let Some(screen) = self.screens.get(monitor) {
                            screen.set_background(desktop, background.clone());
                        }
                    }
                }
                Done::Failed(path, why) => {
                    log::warn!("overview: wallpaper {path}: {why}");
                    let fallback =
                        backgrounds::Background::Colour(self.backgrounds.fallback_colour());
                    for &(monitor, desktop) in self.backgrounds.cells_for_path(&path) {
                        if let Some(screen) = self.screens.get(monitor) {
                            screen.set_background(desktop, fallback.clone());
                        }
                    }
                }
                Done::Piece(..) | Done::Thumbnail { .. } => {}
            },
            Message::Close => self.end = Some(End::Close),
        }
    }

    /// Takes in what the user did and draws what changed. Returns how it ended, if it did.
    fn update(&mut self) -> Option<End> {
        for event in screens::take_input() {
            if self.end.is_some() {
                break;
            }
            self.user_input(event);
        }
        if self.end.is_some() {
            return self.end;
        }
        if std::mem::take(&mut self.changed) {
            let monitors = self.screens.iter().map(|s| s.monitor.monitor).collect();
            let input = self.input(monitors);
            self.overview.set_input(input);
            self.follow_drag();
            self.redraw = true;
        }
        if std::mem::take(&mut self.redraw) {
            self.draw();
        }
        None
    }

    fn user_input(&mut self, event: UserInput) {
        let outcome = match event {
            UserInput::Press(at) => {
                self.pointer = at;
                self.overview.press(at);
                None
            }
            UserInput::Move(at, shift) => {
                self.pointer = at;
                if self.overview.moved(at, shift) {
                    self.follow_drag();
                }
                None
            }
            UserInput::Shift(shift) => {
                if self.overview.drag().is_some() && self.overview.moved(self.pointer, shift) {
                    self.follow_drag();
                }
                None
            }
            UserInput::Release(at, shift) => {
                let dragged = self.overview.drag().and_then(|d| {
                    let w = self.overview.input().window(d.window)?;
                    Some((w.rect, w.presence.clone()))
                });
                let outcome = self.overview.release(at, shift);
                if let (Some(Outcome::Move(m)), Some(before)) = (outcome, dragged) {
                    self.carry_out(&m, before);
                }
                self.follow_drag();
                outcome
            }
            UserInput::RightClick => {
                let outcome = Some(self.overview.right_click());
                self.follow_drag();
                outcome
            }
            UserInput::Key(key) => {
                let outcome = self.overview.key(key);
                self.follow_drag();
                outcome
            }
            UserInput::Cancel => {
                self.overview.cancel();
                self.follow_drag();
                None
            }
            UserInput::LostFocus => {
                self.end = Some(End::LostFocus);
                None
            }
            UserInput::Close => Some(Outcome::Close),
        };
        match outcome {
            None => {}
            Some(Outcome::Redraw | Outcome::Move(_)) => self.redraw = true,
            Some(Outcome::Close) => self.end = Some(End::Close),
            Some(Outcome::Activate { window, desktop }) => {
                self.end = Some(End::Activate { window, desktop });
            }
            Some(Outcome::SwitchTo(desktop)) => self.end = Some(End::SwitchTo(desktop)),
        }
    }

    /// The window being dragged follows the pointer; the picture behind changes when it's over
    /// another cell.
    fn follow_drag(&mut self) {
        let Some(drag) = self.overview.drag() else {
            if self.drag.take().is_some() {
                screens::release_capture();
                self.redraw = true;
            }
            return;
        };
        match &mut self.drag {
            Some((window, last)) if last.window == drag.window => {
                window.move_to(&drag);
                if (last.target, last.copy) != (drag.target, drag.copy) {
                    self.redraw = true;
                }
                *last = drag;
            }
            _ => {
                let scale = self
                    .screens
                    .get(drag.from.0)
                    .map_or(1.0, |s| f64::from(s.monitor.monitor.scale));
                let card = self.thumbnails.is_card(drag.from, drag.window);
                let (title, icon) = info(&self.mirror, drag.window);
                match DragWindow::new(&drag, card, scale, title, icon) {
                    Ok(window) => self.drag = Some((window, drag)),
                    Err(e) => log::warn!("overview: dragged window: {e}"),
                }
                self.redraw = true;
            }
        }
    }

    /// Sends, copies or moves the window as it was dropped. `before` is where it was and on which
    /// desktops.
    fn carry_out(&mut self, m: &Move, (rect, presence): (Rect, Presence)) {
        log::debug!("overview: {m:?}");
        if let Some(desktop) = m.desktop {
            if m.copy {
                self.engine.copy_window(m.window, desktop);
            } else {
                self.engine.send_window_quiet(m.window, desktop);
            }
        }
        let moved = m.rect != rect;
        if moved
            && let Some(monitor) = self.overview.input().monitors.get(m.monitor)
        {
            tracker::place_window(m.window, m.rect, monitor.work);
        }
        let now = self.overview.input().window(m.window).map(|w| w.presence.clone());
        let pending = self.pending.entry(m.window).or_insert(Pending {
            presence: None,
            rect: None,
            at: Instant::now(),
        });
        pending.at = Instant::now();
        if now.as_ref() != Some(&presence) {
            pending.presence = now;
        }
        if moved {
            let from = pending.rect.map_or(rect, |(orig_from, _)| orig_from);
            pending.rect = Some((from, m.rect));
        }
    }

    /// What the overview is to show, from what the tracker said.
    fn input(&mut self, monitors: Vec<deskgrid_overview::Monitor>) -> Input {
        let state = self.mirror.state();
        let now = Instant::now();
        let pending = &mut self.pending;
        pending.retain(|id, p| {
            now.saturating_duration_since(p.at) < PENDING_TIMEOUT
                && state.windows.iter().any(|w| w.id == *id)
        });
        let windows = state
            .windows
            .iter()
            .map(|w| {
                let hwnd = window::hwnd(w.id);
                let mut rect = match w.minimized {
                    true => tracker::restored(hwnd).unwrap_or(w.rect),
                    false => w.rect,
                };
                let mut presence = w.presence.clone();
                if let Some(p) = pending.get_mut(&w.id) {
                    if p.presence.as_ref() == Some(&presence) {
                        p.presence = None;
                    } else if let Some(wanted) = &p.presence {
                        presence = wanted.clone();
                    }
                    match p.rect {
                        Some((from, to)) if rect == from => rect = to,
                        _ => p.rect = None,
                    }
                }
                Window {
                    id: w.id,
                    rect,
                    presence,
                    maximized: !w.minimized && unsafe { IsZoomed(hwnd) }.as_bool(),
                    minimized: w.minimized,
                }
            })
            .collect();
        pending.retain(|_, p| p.presence.is_some() || p.rect.is_some());
        Input {
            monitors,
            grid: self.grid,
            current_desktop: state.current_desktop,
            windows,
            focused: self.focused,
        }
    }

    fn draw(&mut self) {
        let dragged = self.drag.as_ref().map(|(_, d)| (d.from, d.window));
        let target = self
            .drag
            .as_ref()
            .and_then(|(_, d)| Some((d.target?, d.copy)));
        let layout = self.overview.layout();
        for (i, screen) in self.screens.iter_mut().enumerate() {
            let Some(monitor) = layout.monitors.get(i) else {
                continue;
            };
            let dim = dragged.filter(|(from, _)| from.0 == i);
            let cards = self.thumbnails.update(
                i,
                screen.window(),
                screen.origin(),
                monitor,
                self.overview.input(),
                dim.map(|((_, desktop), window)| (desktop, window)),
            );
            let drawn = Drawn {
                layout: monitor,
                cards: &cards,
                info: &|id| info(&self.mirror, id),
                dragged: dim.map(|((_, desktop), window)| (desktop, window)),
                target: target
                    .filter(|(t, _)| t.0 == i)
                    .map(|((_, desktop), copy)| (desktop, copy)),
                accent: self.accent,
            };
            screen.draw(&drawn);
        }
    }

    /// Gives the focus to what the user chose, or back to where it was, then closes.
    fn finish(self, end: End) {
        let current = self.overview.input().current_desktop;
        let foreground = self.foreground;
        // Not to one on another desktop, which would switch back there.
        let give_back = || {
            let back = window::exists(foreground) && !window::is_cloaked(foreground);
            back && window::focus(foreground)
        };
        let mut then = None;
        match end {
            End::Close => {
                if !give_back() {
                    then = Some(Then::Refocus);
                }
            }
            End::LostFocus => {}
            End::SwitchTo(desktop) if desktop == current => {
                if !give_back() {
                    then = Some(Then::Refocus);
                }
            }
            End::SwitchTo(desktop) => {
                give_back();
                then = Some(Then::Jump(desktop));
            }
            End::Activate { window, desktop } => {
                let hwnd = window::hwnd(window);
                let minimized = unsafe { IsIconic(hwnd) }.as_bool();
                if desktop == current && !minimized {
                    if !window::focus(hwnd) {
                        then = Some(Then::Activate(window, desktop));
                    }
                } else {
                    if desktop != current {
                        give_back();
                    }
                    then = Some(Then::Activate(window, desktop));
                }
            }
        }
        let engine = self.engine.clone();
        // The windows go first: the engine mustn't find them in the way.
        drop(self);
        match then {
            Some(Then::Refocus) => engine.refocus(),
            Some(Then::Jump(desktop)) => engine.jump(desktop),
            Some(Then::Activate(window, desktop)) => engine.activate(window, desktop),
            None => {}
        }
        log::debug!("overview closed: {end:?}");
    }
}

/// What the engine does once the overview is gone.
enum Then {
    /// Focus a window on the current desktop, as the focus wasn't given back.
    Refocus,
    Jump(u32),
    Activate(WindowId, u32),
}

/// A window's title and icon, as the tracker told them.
fn info(mirror: &Mirror, id: WindowId) -> (&str, Option<&deskgrid_ipc::Icon>) {
    match mirror.window(id) {
        Some(w) => (w.title.as_str(), w.icon.and_then(|i| mirror.icon(i))),
        None => ("", None),
    }
}

/// Lets go of everything in the right order: thumbnails before the windows they're on.
impl Drop for Shown {
    fn drop(&mut self) {
        self.drag = None;
        self.thumbnails.clear();
        self.screens.clear();
    }
}

/// For [`screens`]: what the keys mean.
fn key(vk: u16) -> Option<Key> {
    use deskgrid_core::Direction::*;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SPACE, VK_UP,
    };
    Some(match windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY(vk) {
        VK_LEFT => Key::Arrow(Left),
        VK_RIGHT => Key::Arrow(Right),
        VK_UP => Key::Arrow(Up),
        VK_DOWN => Key::Arrow(Down),
        VK_RETURN | VK_SPACE => Key::Enter,
        VK_ESCAPE => Key::Escape,
        _ => return None,
    })
}
