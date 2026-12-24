//! The settings window.
//!
//! It knows nothing of the app: it shows a [`Config`] and reports what the user does as
//! [`Event`]s. It is created hidden at startup, so that opening it only means showing it.
//!
//! On Windows, the UI owns the main thread's message loop: [`init`], then [`Settings::new`], then
//! [`run`]. That loop also serves every other window of the thread. `PostQuitMessage` doesn't end
//! it, [`quit`] does.

mod recorder;
mod rows;
mod wallpapers;

use std::{
    cell::RefCell,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

use deskgrid_core::{
    Grid,
    colour::{self, Rgb},
    config::{Config, FocusElsewhere},
    hotkey::Slot,
    icon::{self, IconColours},
    minimap::{Background, Opacity, Size, Taskbars, Tint},
    wallpaper::{Fit, Monitor},
};
use slint::{
    CloseRequestResponse, ComponentHandle, Model, ModelRc, PlatformError, Rgba8Pixel,
    SharedPixelBuffer, VecModel,
    winit_030::{
        EventResult, WinitWindowAccessor,
        winit::{
            event::{ElementState, WindowEvent},
            keyboard::PhysicalKey,
        },
    },
};

use recorder::Heard;
use rows::Recording;

#[allow(clippy::all)]
#[doc(hidden)]
pub mod generated {
    slint::include_modules!();
}
use generated::{
    HotkeyGroup, HotkeyRow, Hotkeys, Settings as Values, SettingsWindow, StatusLine, WallpaperPage,
};

/// For "Custom colour" before one is typed: the dark taskbar's own grey.
const DEFAULT_COLOUR: Rgb = Rgb(0x20, 0x20, 0x20);

/// How long after a change the app may still report an older one, see [`Settings::set_config`].
const ECHO_WITHIN: Duration = Duration::from_secs(3);

/// A recording without any key presses ends after this long: meanwhile all keys are kept from
/// Windows.
const RECORD_WITHIN: Duration = Duration::from_secs(15);

/// What the user did.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Use and save this config.
    Config(Box<Config>),
    /// Follows the [`Event::Config`] that holds the new value.
    StartAtLogon(bool),
    /// While recording, hotkeys mustn't do anything, and key presses should go to
    /// [`Settings::key_event`]. The hook should keep those presses from Windows, or Win+Ctrl+Left
    /// still switches desktops, and then also the release of every key whose press it kept, even
    /// after recording has ended. Releases of earlier presses have to go through.
    Recording(bool),
    /// The window was closed, or rather hidden.
    Closed,
    /// The button of the status with this id was pressed.
    StatusAction(&'static str),
    /// Show a file dialog for the picture of this desktop (0-based) on this monitor, and answer
    /// with [`Settings::picture_chosen`]. `current` is the picture it has now.
    PickPicture {
        desktop: u32,
        monitor: String,
        current: Option<String>,
    },
}

/// Something the user should know, shown under General.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub id: &'static str,
    pub text: String,
    /// The label of a button.
    pub action: Option<String>,
}

/// Sets up the UI on this thread, which from then on is the only one that may use it.
///
/// On Windows this must come before the keyboard hook starts: creating the event loop takes over
/// the process' raw keyboard input, which is released again before this returns.
pub fn init() -> Result<(), PlatformError> {
    slint::BackendSelector::new()
        .backend_name("winit".into())
        // Starts faster and takes far less memory than loading a graphics driver.
        .renderer_name("software".into())
        .with_winit_window_attributes_hook(|attributes| {
            #[cfg(windows)]
            let attributes = {
                use slint::winit_030::winit::platform::windows::WindowAttributesExtWindows;
                // Nothing to drop here, and it would initialize COM on the main thread.
                attributes.with_drag_and_drop(false)
            };
            attributes
        })
        .select()?;
    #[cfg(windows)]
    release_raw_input();
    Ok(())
}

/// winit registers for raw mouse and keyboard input as it creates its event loop. A process can
/// have only one target for it, and the keyboard hook's watchdog needs that.
#[cfg(windows)]
fn release_raw_input() {
    use windows::Win32::UI::Input::{RAWINPUTDEVICE, RIDEV_REMOVE, RegisterRawInputDevices};
    let remove = |usage| RAWINPUTDEVICE {
        usUsagePage: 1, // generic desktop controls
        usUsage: usage,
        dwFlags: RIDEV_REMOVE,
        ..Default::default()
    };
    let devices = [remove(2), remove(6)]; // mouse, keyboard
    if let Err(e) = unsafe { RegisterRawInputDevices(&devices, size_of::<RAWINPUTDEVICE>() as u32) }
    {
        log::warn!("can't release the raw input: {e}");
    }
}

/// Centres a window on the monitor with the mouse, and makes it fit there. Windows itself would
/// open it ever further down, until it's partly off the screen.
#[cfg(windows)]
fn centre(hwnd: isize) {
    use windows::Win32::{
        Foundation::{HWND, POINT, RECT},
        Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint},
        UI::WindowsAndMessaging::{
            GetCursorPos, GetWindowRect, IsZoomed, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
            SetWindowPos,
        },
    };
    let hwnd = HWND(hwnd as _);
    let centre = || unsafe {
        let mut mouse = POINT::default();
        GetCursorPos(&mut mouse)?;
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(MonitorFromPoint(mouse, MONITOR_DEFAULTTOPRIMARY), &mut info).ok()?;
        let area = info.rcWork;
        let flags = SWP_NOZORDER | SWP_NOACTIVATE;
        // Going there first gives it that monitor's scaling, and with it its final size.
        SetWindowPos(hwnd, None, area.left, area.top, 0, 0, flags | SWP_NOSIZE)?;
        let mut rect = RECT::default();
        GetWindowRect(hwnd, &mut rect)?;
        let (room_x, room_y) = (area.right - area.left, area.bottom - area.top);
        let width = (rect.right - rect.left).min(room_x);
        let height = (rect.bottom - rect.top).min(room_y);
        let x = area.left + (room_x - width) / 2;
        let y = area.top + (room_y - height) / 2;
        SetWindowPos(hwnd, None, x, y, width, height, flags)
    };
    if !unsafe { IsZoomed(hwnd) }.as_bool()
        && let Err(e) = centre()
    {
        log::warn!("can't centre the settings window: {e}");
    }
}

/// Runs the event loop until [`quit`].
pub fn run() -> Result<(), PlatformError> {
    slint::run_event_loop_until_quit()
}

/// Ends [`run`]. Can be called from any thread.
pub fn quit() {
    if let Err(e) = slint::quit_event_loop() {
        log::error!("can't stop the event loop: {e}");
    }
}

/// The settings window. Dropping it closes it.
pub struct Settings(Rc<Inner>);

struct Inner {
    this: Weak<Inner>,
    window: SettingsWindow,
    state: RefCell<State>,
    /// Ends a forgotten recording.
    timeout: slint::Timer,
    on_event: Box<dyn Fn(Event)>,
}

struct State {
    config: Config,
    recording: Option<Recording>,
    status: Vec<Status>,
    groups: Vec<Group>,
    /// Configs reported lately, oldest first.
    reported: Vec<(Instant, Config)>,
    wallpapers: wallpapers::View,
}

/// A group as it's shown now.
struct Group {
    slots: Vec<Slot>,
    rows: Rc<VecModel<HotkeyRow>>,
}

impl State {
    fn slot(&self, group: i32, row: i32) -> Option<Slot> {
        let group = self.groups.get(usize::try_from(group).ok()?)?;
        group.slots.get(usize::try_from(row).ok()?).copied()
    }

    /// Updates the rows in place, so that the keyboard focus and the scroll position stay.
    fn show_hotkeys(&mut self) {
        let desktops = self.config.grid.size.desktops();
        for (shown, wanted) in self.groups.iter_mut().zip(rows::groups(desktops)) {
            let row = |(slot, label): &(Slot, String)| {
                rows::row(&self.config, self.recording.as_ref(), *slot, label)
            };
            for (i, wanted) in wanted.slots.iter().map(row).enumerate() {
                match shown.rows.row_data(i) {
                    None => shown.rows.push(wanted),
                    Some(now) if now != wanted => shown.rows.set_row_data(i, wanted),
                    Some(_) => {}
                }
            }
            while shown.rows.row_count() > wanted.slots.len() {
                shown.rows.remove(wanted.slots.len());
            }
            shown.slots = wanted.slots.into_iter().map(|(slot, _)| slot).collect();
        }
    }

    /// Returns whether a recording ended, as its desktop is gone.
    fn drop_orphaned_recording(&mut self) -> bool {
        let desktops = self.config.grid.size.desktops();
        let orphaned = |r: &mut Recording| !Slot::all(desktops).any(|slot| slot == r.slot);
        self.recording.take_if(orphaned).is_some()
    }
}

impl Settings {
    /// Creates the window, hidden. `on_event` may be called from within any method here except
    /// this one, so it's best to only queue the event.
    pub fn new(config: &Config, on_event: impl Fn(Event) + 'static) -> Result<Self, PlatformError> {
        let window = SettingsWindow::new()?;
        window.set_app_icon(app_icon());

        let mut groups = Vec::new();
        let mut models = Vec::new();
        for group in rows::groups(0) {
            let rows = Rc::new(VecModel::default());
            models.push(HotkeyGroup {
                title: group.title.into(),
                note: group.note.into(),
                rows: rows.clone().into(),
            });
            groups.push(Group {
                slots: Vec::new(),
                rows,
            });
        }
        window
            .global::<Hotkeys>()
            .set_groups(ModelRc::new(VecModel::from(models)));
        let values = window.global::<Values>();
        values.set_version(env!("CARGO_PKG_VERSION").into());
        values.set_max_side(Grid::MAX_SIDE as i32);
        values.set_max_desktops(Grid::MAX_DESKTOPS as i32);
        values.set_min_size(Size::MIN.into());
        values.set_max_size(Size::MAX.into());

        let inner = Rc::new_cyclic(|this| Inner {
            this: this.clone(),
            window,
            state: RefCell::new(State {
                config: config.clone(),
                recording: None,
                status: Vec::new(),
                groups,
                reported: Vec::new(),
                wallpapers: wallpapers::View::default(),
            }),
            timeout: slint::Timer::default(),
            on_event: Box::new(on_event),
        });
        inner.show_config();
        inner.connect();
        Ok(Self(inner))
    }

    /// Opens the window, or brings it to the front if it's open.
    pub fn show(&self) {
        let window = self.0.window.window();
        #[cfg(windows)]
        let was_visible = window.is_visible();
        if let Err(e) = window.show() {
            log::error!("can't show the settings window: {e}");
            return;
        }
        #[cfg(windows)]
        if !was_visible && let Some(hwnd) = self.hwnd() {
            centre(hwnd);
        }
        window.set_minimized(false);
        window.with_winit_window(|w| w.focus_window());
    }

    /// The window's `HWND`, once it exists.
    #[cfg(windows)]
    pub fn hwnd(&self) -> Option<isize> {
        use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let handle = |w: &slint::winit_030::winit::window::Window| match w.window_handle() {
            Ok(handle) => match handle.as_raw() {
                RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
                _ => None,
            },
            Err(_) => None,
        };
        self.0.window.window().with_winit_window(handle).flatten()
    }

    /// As if the user had closed it.
    pub fn hide(&self) {
        self.0.on_close();
        if let Err(e) = self.0.window.window().hide() {
            log::error!("can't hide the settings window: {e}");
        }
    }

    pub fn is_visible(&self) -> bool {
        self.0.window.window().is_visible()
    }

    /// Shows a config that was changed elsewhere. A recording goes on, unless its desktop is gone.
    ///
    /// It's fine to pass back what [`Event::Config`] reported, even if the user has made further
    /// changes since: for a moment, older reports are ignored.
    pub fn set_config(&self, config: &Config) {
        let ended = {
            let mut state = self.0.state.borrow_mut();
            state.reported.retain(|(at, _)| at.elapsed() < ECHO_WITHIN);
            if state.config == *config || state.reported.iter().any(|(_, c)| c == config) {
                return;
            }
            state.reported.clear();
            state.config = config.clone();
            state.drop_orphaned_recording()
        };
        self.0.show_config();
        if ended {
            self.0.emit(Event::Recording(false));
        }
    }

    /// Replaces the status lines. General gets a mark in the list of pages while there are any.
    pub fn set_status(&self, status: &[Status]) {
        let lines: Vec<StatusLine> = status
            .iter()
            .map(|s| StatusLine {
                text: s.text.as_str().into(),
                action: s.action.as_deref().unwrap_or_default().into(),
            })
            .collect();
        self.0.state.borrow_mut().status = status.to_vec();
        let values = self.0.window.global::<Values>();
        values.set_status(ModelRc::new(VecModel::from(lines)));
    }

    /// The monitors, for the Wallpapers page.
    pub fn set_monitors(&self, monitors: Vec<Monitor>) {
        self.0.state.borrow_mut().wallpapers.monitors = monitors;
        self.0.show_wallpapers();
    }

    /// A small version of a picture in the config, RGBA, and the size of the picture itself.
    pub fn set_thumbnail(
        &self,
        path: &str,
        width: u32,
        height: u32,
        rgba: &[u8],
        original: (u32, u32),
    ) {
        let Some(thumbnail) = wallpapers::Thumbnail::new(width, height, rgba, original) else {
            log::warn!("thumbnail of {path} doesn't fit its size");
            return;
        };
        (self.0.state.borrow_mut().wallpapers.thumbnails).insert(path.to_owned(), thumbnail);
        self.0.show_wallpapers();
    }

    /// The answer to [`Event::PickPicture`].
    pub fn picture_chosen(&self, desktop: u32, monitor: &str, path: &str) {
        let path = path.to_owned();
        self.0
            .edit(|c| wallpapers::choose(c, desktop, monitor, path));
    }

    /// A key press or release, as the keyboard hook sees it. Ignored unless recording.
    pub fn key_event(&self, vk: u16, down: bool) {
        self.0.key(vk, down);
    }

    /// The window itself, for tests and screenshots.
    #[doc(hidden)]
    pub fn window(&self) -> &SettingsWindow {
        &self.0.window
    }
}

impl Drop for Settings {
    fn drop(&mut self) {
        let _ = self.0.window.hide();
    }
}

impl Inner {
    fn emit(&self, event: Event) {
        (self.on_event)(event);
    }

    /// Calls `f` with this and the arguments of a UI callback.
    fn weakly<A: 'static>(self: &Rc<Self>, f: fn(&Self, A)) -> impl Fn(A) + 'static {
        let weak: Weak<Self> = Rc::downgrade(self);
        move |args| {
            if let Some(this) = weak.upgrade() {
                f(&this, args);
            }
        }
    }

    fn connect(self: &Rc<Self>) {
        let values = self.window.global::<Values>();
        let f = self.weakly(|this, ()| this.grid_edited());
        values.on_grid_edited(move || f(()));
        let f = self.weakly(|this, ()| this.minimap_edited());
        values.on_minimap_edited(move || f(()));
        let f = self.weakly(|this, ()| this.start_at_logon_toggled());
        values.on_start_at_logon_toggled(move || f(()));
        let f = self.weakly(|this, ()| this.focus_elsewhere_edited());
        values.on_focus_elsewhere_edited(move || f(()));
        values.on_status_action(self.weakly(|this, index: i32| this.status_action(index)));

        let page = self.window.global::<WallpaperPage>();
        let f = self.weakly(|this, ()| this.wallpapers_toggled());
        page.on_enabled_toggled(move || f(()));
        let f = self.weakly(|this, (desktop, monitor)| this.select_monitor(desktop, monitor));
        page.on_select(move |desktop, monitor| f((desktop, monitor)));
        let f = self.weakly(|this, ()| this.pick_picture());
        page.on_choose(move || f(()));
        page.on_fit_chosen(self.weakly(|this, index: i32| {
            let fit = Fit::ALL[index.clamp(0, Fit::ALL.len() as i32 - 1) as usize];
            this.edit_wallpaper(|c, desktop, monitor| c.wallpaper.set_fit(desktop, monitor, fit));
        }));
        let f = self.weakly(|this, ()| this.edit_wallpaper(wallpapers::every_desktop));
        page.on_every_desktop(move || f(()));
        let f = self.weakly(|this, ()| this.edit_wallpaper(wallpapers::every_monitor));
        page.on_every_monitor(move || f(()));
        let f = self.weakly(|this, ()| this.edit_wallpaper(wallpapers::clear));
        page.on_clear(move || f(()));

        let hotkeys = self.window.global::<Hotkeys>();
        let f = self.weakly(|this, (group, row)| this.record(group, row));
        hotkeys.on_record(move |group, row| f((group, row)));
        let f = self.weakly(|this, (group, row)| this.cancel(group, row));
        hotkeys.on_cancel(move |group, row| f((group, row)));
        let f = self.weakly(|this, ()| this.stop_recording());
        hotkeys.on_cancel_any(move || f(()));
        let f = self.weakly(|this, (group, row)| this.assign(group, row, |_| None));
        hotkeys.on_clear(move |group, row| f((group, row)));
        let f = self.weakly(|this, (group, row)| this.assign(group, row, Slot::default_hotkey));
        hotkeys.on_reset(move |group, row| f((group, row)));

        let window = self.window.window();
        let f = self.weakly(|this, ()| this.on_close());
        window.on_close_requested(move || {
            f(());
            CloseRequestResponse::HideWindow
        });
        let weak = Rc::downgrade(self);
        window.on_winit_window_event(move |_, event| {
            let WindowEvent::KeyboardInput { event, .. } = event else {
                return EventResult::Propagate;
            };
            let Some(this) = weak.upgrade().filter(|this| this.is_recording()) else {
                return EventResult::Propagate;
            };
            if let PhysicalKey::Code(code) = event.physical_key
                && !event.repeat
                && let Some(vk) = recorder::vk_of(code)
            {
                this.key(vk, event.state == ElementState::Pressed);
            }
            EventResult::PreventDefault
        });
    }

    fn show_config(&self) {
        let mut state = self.state.borrow_mut();
        let Config {
            grid,
            minimap,
            general,
            ..
        } = &state.config;
        let values = self.window.global::<Values>();
        values.set_rows(grid.size.rows() as i32);
        values.set_columns(grid.size.cols() as i32);
        values.set_wrap(grid.wrap);
        values.set_taskbars(match minimap.taskbars {
            Taskbars::Primary => 0,
            Taskbars::All => 1,
        });
        values.set_tint(match minimap.tint {
            Tint::Soft => 0,
            Tint::Neutral => 1,
        });
        values.set_size(minimap.size.percent().into());
        values.set_background(match minimap.background {
            Background::Taskbar => 0,
            Background::Classic => 1,
            Background::Colour(_) => 2,
        });
        // Not while it's being typed, if it means the same.
        if let Background::Colour(c) = minimap.background
            && colour::parse_hex(&values.get_colour()) != Some(c)
        {
            values.set_colour(colour::hex(c).into());
        }
        values.set_opacity(minimap.opacity.percent().into());
        values.set_start_at_logon(general.start_at_logon);
        values.set_focus_elsewhere(match general.focus_elsewhere {
            FocusElsewhere::Copy => 0,
            FocusElsewhere::Move => 1,
            FocusElsewhere::Switch => 2,
        });
        state.show_hotkeys();
        drop(state);
        self.show_wallpapers();
    }

    fn show_wallpapers(&self) {
        let state = &mut *self.state.borrow_mut();
        let page = self.window.global::<WallpaperPage>();
        state.wallpapers.show(&page, &state.config);
    }

    fn wallpapers_toggled(&self) {
        let on = self.window.global::<WallpaperPage>().get_enabled();
        self.edit(|c| c.wallpaper.enabled = on);
    }

    fn select_monitor(&self, desktop: i32, monitor: i32) {
        {
            let mut state = self.state.borrow_mut();
            state.wallpapers.desktop = desktop.max(0) as u32;
            state.wallpapers.monitor = monitor.max(0) as usize;
        }
        self.show_wallpapers();
    }

    /// Changes the selected monitor of the selected desktop.
    fn edit_wallpaper(&self, change: impl FnOnce(&mut Config, u32, &str)) {
        let selected = {
            let state = self.state.borrow();
            let selected = state.wallpapers.selected();
            selected.map(|(desktop, monitor)| (desktop, monitor.id.clone()))
        };
        if let Some((desktop, monitor)) = selected {
            self.edit(|c| change(c, desktop, &monitor));
        }
    }

    fn pick_picture(&self) {
        let event = {
            let state = self.state.borrow();
            let Some((desktop, monitor)) = state.wallpapers.selected() else {
                return;
            };
            let current = state.config.wallpaper.resolve(desktop, &monitor.id);
            Event::PickPicture {
                desktop,
                monitor: monitor.id.clone(),
                current: current.map(|(_, p)| p.path.clone()),
            }
        };
        self.emit(event);
    }

    /// Takes over a change made in the window and reports it. Returns whether it changed anything.
    fn edit(&self, change: impl FnOnce(&mut Config)) -> bool {
        let (config, ended) = {
            let mut state = self.state.borrow_mut();
            let before = state.config.clone();
            change(&mut state.config);
            if state.config == before {
                return false;
            }
            let config = state.config.clone();
            state.reported.retain(|(at, _)| at.elapsed() < ECHO_WITHIN);
            state.reported.push((Instant::now(), before));
            // If the user went back to an earlier config, that one is news again.
            state.reported.retain(|(_, c)| *c != config);
            (config, state.drop_orphaned_recording())
        };
        self.show_config();
        if ended {
            self.emit(Event::Recording(false));
        }
        self.emit(Event::Config(Box::new(config)));
        true
    }

    fn grid_edited(&self) {
        let values = self.window.global::<Values>();
        let (rows, cols) = (values.get_rows(), values.get_columns());
        match Grid::new(rows.max(0) as u32, cols.max(0) as u32) {
            Ok(size) => {
                self.edit(|c| {
                    c.grid.size = size;
                    c.grid.wrap = values.get_wrap();
                });
            }
            Err(_) => self.show_config(),
        }
    }

    fn minimap_edited(&self) {
        let values = self.window.global::<Values>();
        self.edit(|c| {
            c.minimap.taskbars = match values.get_taskbars() {
                0 => Taskbars::Primary,
                _ => Taskbars::All,
            };
            c.minimap.tint = match values.get_tint() {
                0 => Tint::Soft,
                _ => Tint::Neutral,
            };
            c.minimap.size = Size::new(values.get_size().round() as u16).unwrap_or(c.minimap.size);
            c.minimap.background = match values.get_background() {
                0 => Background::Taskbar,
                1 => Background::Classic,
                // Until it's a colour, the last one stays.
                _ => match (
                    colour::parse_hex(&values.get_colour()),
                    c.minimap.background,
                ) {
                    (Some(c), _) => Background::Colour(c),
                    (None, Background::Colour(c)) => Background::Colour(c),
                    (None, _) => Background::Colour(DEFAULT_COLOUR),
                },
            };
            let opacity = values.get_opacity().round().clamp(0.0, 100.0) as u8;
            c.minimap.opacity = Opacity::new(opacity).unwrap_or(c.minimap.opacity);
        });
    }

    fn start_at_logon_toggled(&self) {
        let on = self.window.global::<Values>().get_start_at_logon();
        if self.edit(|c| c.general.start_at_logon = on) {
            self.emit(Event::StartAtLogon(on));
        }
    }

    fn focus_elsewhere_edited(&self) {
        let choice = match self.window.global::<Values>().get_focus_elsewhere() {
            0 => FocusElsewhere::Copy,
            1 => FocusElsewhere::Move,
            _ => FocusElsewhere::Switch,
        };
        self.edit(|c| c.general.focus_elsewhere = choice);
    }

    fn status_action(&self, index: i32) {
        let id = {
            let state = self.state.borrow();
            state.status.get(index.max(0) as usize).map(|s| s.id)
        };
        if let Some(id) = id {
            self.emit(Event::StatusAction(id));
        }
    }

    fn is_recording(&self) -> bool {
        self.state.borrow().recording.is_some()
    }

    fn record(&self, group: i32, row: i32) {
        let started = {
            let mut state = self.state.borrow_mut();
            let Some(slot) = state.slot(group, row) else {
                return;
            };
            let before = state.recording.replace(Recording {
                slot,
                recorder: Default::default(),
                problem: None,
            });
            state.show_hotkeys();
            before.is_none()
        };
        self.restart_timeout();
        if started {
            self.emit(Event::Recording(true));
        }
    }

    fn restart_timeout(&self) {
        let this = self.this.clone();
        let mode = slint::TimerMode::SingleShot;
        self.timeout.start(mode, RECORD_WITHIN, move || {
            if let Some(this) = this.upgrade() {
                this.stop_recording();
            }
        });
    }

    /// Only if it's this one that is being recorded: by the time a field learns that it lost the
    /// focus, recording may already have started for another one.
    fn cancel(&self, group: i32, row: i32) {
        let slot = self.state.borrow().slot(group, row);
        if self.state.borrow().recording.as_ref().map(|r| r.slot) == slot {
            self.stop_recording();
        }
    }

    fn stop_recording(&self) {
        {
            let mut state = self.state.borrow_mut();
            if state.recording.take().is_none() {
                return;
            }
            state.show_hotkeys();
        }
        self.timeout.stop();
        self.emit(Event::Recording(false));
    }

    fn key(&self, vk: u16, down: bool) {
        if down && self.is_recording() {
            self.restart_timeout();
        }
        let recorded = {
            let mut state = self.state.borrow_mut();
            let Some(recording) = &mut state.recording else {
                return;
            };
            match recording.recorder.key(vk, down) {
                Heard::Nothing => return,
                Heard::Mods(_) => {
                    recording.problem = None;
                    state.show_hotkeys();
                    return;
                }
                Heard::Rejected(problem) => {
                    recording.problem = Some(problem);
                    state.show_hotkeys();
                    return;
                }
                Heard::Cancelled => None,
                Heard::Hotkey(hotkey) => Some((recording.slot, hotkey)),
            }
        };
        self.stop_recording();
        if let Some((slot, hotkey)) = recorded {
            self.edit(|c| c.hotkeys.set(slot, Some(hotkey)));
        }
    }

    fn assign(
        &self,
        group: i32,
        row: i32,
        hotkey: fn(Slot) -> Option<deskgrid_core::hotkey::Hotkey>,
    ) {
        self.cancel(group, row);
        let slot = self.state.borrow().slot(group, row);
        if let Some(slot) = slot {
            self.edit(|c| c.hotkeys.set(slot, hotkey(slot)));
        }
    }

    fn on_close(&self) {
        self.stop_recording();
        self.window.invoke_release_focus();
        self.emit(Event::Closed);
    }
}

/// For the title bar and the taskbar, in colours that suit light and dark.
fn app_icon() -> slint::Image {
    const SIZE: u32 = 64;
    let colours = IconColours {
        cell: Rgb(0x8a, 0x8a, 0x8a),
        current: Rgb(0x00, 0x78, 0xd4),
    };
    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(SIZE, SIZE);
    let drawn = icon::draw(SIZE, colours);
    for (to, from) in pixels.make_mut_slice().iter_mut().zip(drawn) {
        if let Some(Rgb(r, g, b)) = from {
            *to = Rgba8Pixel { r, g, b, a: 0xff };
        }
    }
    slint::Image::from_rgba8(pixels)
}
