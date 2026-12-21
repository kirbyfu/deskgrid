//! The main thread: starts the others, and handles what comes from the tray, the settings window,
//! the config file and Windows.

use std::{
    cell::RefCell,
    mem,
    process::Command as Process,
    sync::{
        Arc, Mutex, OnceLock,
        mpsc::{self, Receiver, Sender},
    },
    time::Duration,
};

use deskgrid_core::{
    config::Config,
    hotkey::{Action, HotkeyTable},
};
use deskgrid_ui::{Event as Ui, Settings};
use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM},
        System::{
            LibraryLoader::GetModuleHandleW,
            Threading::{GetCurrentProcess, INFINITE, TerminateProcess, WaitForSingleObject},
        },
        UI::WindowsAndMessaging::{
            ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW, DestroyWindow,
            DispatchMessageW, GetMessageW, MSG, MSGFLT_ALLOW, PBT_APMRESUMEAUTOMATIC, PostMessageW,
            PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SPI_SETDESKWALLPAPER,
            TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY,
            WM_DISPLAYCHANGE, WM_DPICHANGED, WM_LBUTTONUP, WM_POWERBROADCAST, WM_RBUTTONUP,
            WM_SETTINGCHANGE, WNDCLASSW, WS_POPUP,
        },
    },
    core::{Result, w},
};

use crate::{
    config::{self, Change, Loaded},
    engine::{EngineThread, Report},
    hook::Hook,
    install,
    minimap::Minimap,
    overview::{self, Overview},
    status, system,
    taskbar::Status,
    tray::{self, Tray},
    wallpaper::{self, WallpaperThread, picker},
    window,
};

/// Less than the installer waits.
const QUIT_AT_MOST: Duration = Duration::from_secs(7);

/// Something is in the main thread's queue.
const WM_MAIL: u32 = WM_APP + 2;

/// Sent by a deskgrid that was started while this one is running.
static OPEN_SETTINGS: OnceLock<u32> = OnceLock::new();

/// Broadcast by Explorer whenever it (re)creates the taskbar.
static TASKBAR_CREATED: OnceLock<u32> = OnceLock::new();

enum Message {
    Config(Change),
    Engine(Report),
    Minimap(Status),
    Ui(Ui),
    /// The overview's hotkey was pressed, with what had the focus then (an `HWND`).
    ToggleOverview(usize),
    /// The overview has closed.
    OverviewClosed,
    /// A key while a hotkey is being recorded, and whether it went down.
    Key(u16, bool),
    OpenSettings,
    /// The settings window is open and needs the focus.
    FocusSettings,
    /// Whether deskgrid could be set up to start at logon (or not to).
    LogonTask(std::result::Result<(), String>),
    TaskbarCreated,
    /// Theme, scaling or monitors.
    LookChanged,
    /// Resolution, scaling or monitors.
    DisplayChanged,
    /// Back from sleep.
    Resumed,
    /// The user set a wallpaper in Windows' settings.
    WallpaperSet,
    Wallpaper(wallpaper::Report),
    /// What the file dialog for this desktop and monitor gave.
    Picked(u32, String, std::result::Result<picker::Picked, String>),
}

/// Posts to the main thread. Through window messages, so that it also works while a menu is open.
#[derive(Clone)]
struct Mail {
    tx: Sender<Message>,
    window: usize,
}

impl Mail {
    fn send(&self, message: Message) {
        if self.tx.send(message).is_ok() {
            let window = HWND(self.window as _);
            let _ = unsafe { PostMessageW(Some(window), WM_MAIL, WPARAM(0), LPARAM(0)) };
        }
    }
}

/// What a thread is to set up, see [`App::set_start_at_logon`].
#[derive(Default)]
struct LogonTask {
    wanted: Option<bool>,
    running: bool,
}

/// Fields are dropped in this order: first no more hotkeys, then the engine puts things back.
struct App {
    /// Closes before anything it uses goes.
    overview: Overview,
    /// If Win+Tab was pressed again while the overview was closing, reopen it once closed.
    reopen_overview: Option<usize>,
    /// `None` if the window can't be created. Then Windows' own message loop runs.
    settings: Option<Settings>,
    status: status::Lines,
    hook: Option<Hook>,
    minimap: Option<Minimap>,
    engine: EngineThread,
    /// After the engine, which shows what it says.
    wallpaper: WallpaperThread,
    /// A file dialog is open.
    picking: bool,
    tray: Tray,
    config: Arc<Config>,
    /// `config` only stands in for one that can't be read, so the logon task stays as it is.
    stand_in: bool,
    logon_task: Arc<Mutex<LogonTask>>,
    /// False if desktops can't be controlled; the hotkeys are left to Windows then.
    available: bool,
    /// The crash guard switched the minimap off.
    minimap_off: bool,
    mail: Receiver<Message>,
    to_self: Mail,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static MAIL: RefCell<Option<Mail>> = const { RefCell::new(None) };
}

/// Runs until the user quits or `quit` is signalled.
pub fn run(quit: HANDLE) -> Result<()> {
    let window = create_window()?;
    let (tx, mail) = mpsc::channel();
    let to_self = Mail {
        tx,
        window: window.0 as usize,
    };
    MAIL.set(Some(to_self.clone()));

    let mut tray = Tray::new(window);
    if let Err(e) = tray.show() {
        log::warn!("no tray icon yet: {e}");
    }
    let Loaded {
        config,
        problem,
        stand_in,
    } = config::load();
    if let Some(problem) = &problem {
        log::error!("config file: {problem}");
        tray.notify("Config file not used, running with defaults", problem);
    }
    let config = Arc::new(config);
    // Before the hook, see there.
    let events = to_self.clone();
    let settings = deskgrid_ui::init()
        .and_then(|()| Settings::new(&config, move |event| events.send(Message::Ui(event))))
        .inspect_err(|e| log::error!("no settings window: {e}"))
        .ok();
    let has_settings = settings.is_some();

    let reports = to_self.clone();
    let wallpaper = WallpaperThread::start(
        &config,
        stand_in,
        Box::new(move |report| reports.send(Message::Wallpaper(report))),
    )?;
    let reports = to_self.clone();
    let engine = EngineThread::start(
        config.clone(),
        stand_in,
        wallpaper.handle(),
        Box::new(move |report| reports.send(Message::Engine(report))),
    )?;
    let statuses = to_self.clone();
    let on_status = move |status| statuses.send(Message::Minimap(status));
    let minimap = Minimap::start(&config, engine.handle(), on_status)
        .inspect_err(|e| log::error!("no minimap: {e}"))
        .ok();
    let handle = engine.handle();
    let keys = to_self.clone();
    let overview = to_self.clone();
    let hook = Hook::start(
        move |press| match press.action {
            Action::Overview => overview.send(Message::ToggleOverview(press.foreground)),
            _ => handle.hotkey(press),
        },
        move |vk, down| keys.send(Message::Key(vk, down)),
    );
    if let Err(e) = &hook {
        log::error!("no keyboard hook: {e}");
        tray.notify("Hotkeys don't work", &e.to_string());
    }
    let hook_problem = hook
        .as_ref()
        .err()
        .map(|e| format!("Hotkeys don't work: {e}"));
    let hook = hook.ok();
    let mut app = App {
        settings,
        status: status::Lines::default(),
        hook,
        minimap,
        engine,
        wallpaper,
        overview: Overview::default(),
        reopen_overview: None,
        picking: false,
        tray,
        config: config.clone(),
        stand_in,
        logon_task: Arc::default(),
        available: true,
        minimap_off: false,
        mail,
        to_self: to_self.clone(),
    };
    app.apply_hotkeys();
    app.set_status("hook", hook_problem, None);
    app.set_status("config", problem, None);
    app.check_installation();
    APP.set(Some(app));
    config::watch((*config).clone(), stand_in, move |change| {
        to_self.send(Message::Config(change));
    });
    close_on_signal(window, quit);

    if has_settings {
        if let Err(e) = deskgrid_ui::run() {
            log::error!("message loop: {e}");
        }
    } else {
        let mut msg = MSG::default();
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
    quit_within(QUIT_AT_MOST);
    drop(APP.take());
    Ok(())
}

/// Removing the tray icon, for one, waits for Explorer, however long that hangs. Without us nothing
/// is missing then: Explorer removes the icon by itself, and the next start tidies up the rest.
fn quit_within(time: Duration) {
    std::thread::spawn(move || {
        std::thread::sleep(time);
        log::warn!("quitting takes too long, probably because Explorer hangs");
        let _ = unsafe { TerminateProcess(GetCurrentProcess(), 0) };
    });
}

fn close_on_signal(window: HWND, signal: HANDLE) {
    // Handles are plain numbers, valid on any thread.
    let (signal, window) = (signal.0 as usize, window.0 as usize);
    std::thread::spawn(move || unsafe {
        WaitForSingleObject(HANDLE(signal as _), INFINITE);
        log::info!("quit requested");
        let _ = PostMessageW(Some(HWND(window as _)), WM_CLOSE, WPARAM(0), LPARAM(0));
    });
}

impl App {
    fn apply_hotkeys(&self) {
        let table = if self.available {
            let grid = self.config.grid.size;
            for (hotkey, slots) in self.config.hotkeys.clashes(grid) {
                let slots: Vec<String> = slots.iter().map(|s| s.config_key()).collect();
                log::warn!(
                    "{hotkey} is used for {}: only the first works",
                    slots.join(", ")
                );
            }
            self.config.hotkeys.table(grid)
        } else {
            HotkeyTable::new([])
        };
        if let Some(hook) = &self.hook {
            hook.set_hotkeys(table);
        }
    }

    fn apply(&mut self, config: Config) {
        log::info!("config changed");
        if config.grid != self.config.grid {
            self.reopen_overview = None;
            self.overview.close();
        }
        let logon = mem::take(&mut self.stand_in)
            || config.general.start_at_logon != self.config.general.start_at_logon;
        self.config = Arc::new(config);
        self.engine.handle().set_config(self.config.clone());
        self.wallpaper.handle().set_config(&self.config);
        if let Some(minimap) = &self.minimap {
            minimap.set_config(&self.config);
        }
        self.apply_hotkeys();
        if let Some(settings) = &self.settings {
            settings.set_config(&self.config);
        }
        if logon {
            self.set_start_at_logon();
        }
    }

    /// Text and a button's label for the settings window, or nothing if all is well again.
    fn set_status(&mut self, id: &'static str, text: Option<String>, action: Option<&str>) {
        if self.status.set(id, text, action)
            && let Some(settings) = &self.settings
        {
            settings.set_status(self.status.all());
        }
    }

    fn check_installation(&mut self) {
        if install::is_installed() {
            // In case the config file was changed while deskgrid wasn't running.
            self.set_start_at_logon();
        } else {
            let text = "deskgrid isn't installed, so it won't start when you sign in.";
            self.set_status(status::INSTALL, Some(text.into()), Some("Install"));
        }
        if !system::is_elevated() {
            let text = "deskgrid runs without administrator rights: hotkeys don't work while a \
                        program that has them is in front.";
            self.set_status("rights", Some(text.into()), None);
        }
    }

    /// Not on this thread, as the Task Scheduler takes its time. Never on two threads at once, so
    /// that the last setting wins.
    fn set_start_at_logon(&self) {
        if !install::is_installed() || self.stand_in {
            return;
        }
        {
            let mut task = self.logon_task.lock().unwrap_or_else(|e| e.into_inner());
            task.wanted = Some(self.config.general.start_at_logon);
            if mem::replace(&mut task.running, true) {
                return;
            }
        }
        let (task, done) = (self.logon_task.clone(), self.to_self.clone());
        std::thread::spawn(move || {
            loop {
                let mut state = task.lock().unwrap_or_else(|e| e.into_inner());
                let Some(on) = state.wanted.take() else {
                    state.running = false;
                    return;
                };
                drop(state);
                let result = install::set_start_at_logon(on).map_err(|e| e.to_string());
                done.send(Message::LogonTask(result));
            }
        });
    }

    fn enable_minimap(&self) {
        if let Some(minimap) = &self.minimap {
            minimap.enable();
        }
    }

    fn open_settings(&self) {
        let Some(settings) = &self.settings else {
            self.tray.notify(
                "The settings window doesn't work on this PC",
                "Edit config.toml in the config folder instead. Changes apply when you save.",
            );
            return;
        };
        // Open on another desktop. Giving it the focus there would switch to it.
        if settings.is_visible()
            && let Some(window) = settings.hwnd()
            && window::is_cloaked(HWND(window as _))
        {
            self.engine
                .handle()
                .fetch_window(window::id(HWND(window as _)));
            return;
        }
        self.show_settings();
    }

    fn show_settings(&self) {
        let Some(settings) = &self.settings else {
            return;
        };
        if let Some(hook) = &self.hook {
            hook.own_window_open(true);
        }
        settings.show();
        self.wallpaper.handle().want_thumbnails();
        // Once the window has dealt with being shown.
        self.to_self.send(Message::FocusSettings);
    }

    /// Whether the hook has to look out for one of our windows having the focus.
    fn own_windows_changed(&self) {
        let open = self.settings.as_ref().is_some_and(Settings::is_visible)
            || self.overview.is_open();
        if let Some(hook) = &self.hook {
            hook.own_window_open(open);
        }
    }

    fn toggle_overview(&mut self, foreground: usize) {
        if self.overview.is_open() {
            if self.overview.is_closing() {
                self.reopen_overview = match self.reopen_overview {
                    None => Some(foreground),
                    Some(_) => None,
                };
            } else {
                self.overview.close();
            }
            return;
        }
        // Before it can get the focus.
        if let Some(hook) = &self.hook {
            hook.own_window_open(true);
        }
        let closed = self.to_self.clone();
        self.overview.open(overview::Setup {
            engine: self.engine.handle(),
            tracker: self.minimap.as_ref().map(|m| m.tracker().clone()),
            config: self.config.clone(),
            foreground,
            closed: Box::new(move || closed.send(Message::OverviewClosed)),
        });
    }

    fn handle_ui(&mut self, event: Ui) {
        match event {
            Ui::Config(config) => {
                let saved = config::save(&config);
                if let Err(e) = &saved {
                    log::error!("saving the config: {e}");
                }
                let problem = saved
                    .err()
                    .map(|e| format!("Your settings apply but could not be saved: {e}"));
                self.set_status("config", problem, None);
                self.apply(*config);
            }
            // `apply` sees to it, as the config file can change it too.
            Ui::StartAtLogon(_) => {}
            Ui::Recording(on) => {
                if let Some(hook) = &self.hook {
                    hook.record(on);
                }
            }
            Ui::Closed => self.own_windows_changed(),
            Ui::StatusAction(status::INSTALL) => {
                if let Err(e) = install::start_installer() {
                    log::error!("starting the installer: {e}");
                }
            }
            Ui::StatusAction(status::MINIMAP) => self.enable_minimap(),
            Ui::StatusAction(status::DESKTOPS) => {
                let line = "Connecting to Windows' desktops…";
                self.set_status(status::DESKTOPS, Some(line.into()), None);
                self.engine.handle().reconnect();
            }
            Ui::StatusAction(id) => log::warn!("nothing to do for {id}"),
            Ui::PickPicture {
                desktop,
                monitor,
                current,
            } => self.pick_picture(desktop, monitor, current),
        }
    }

    /// On a thread of its own, as the dialog takes as long as the user does.
    fn pick_picture(&mut self, desktop: u32, monitor: String, current: Option<String>) {
        if mem::replace(&mut self.picking, true) {
            return;
        }
        let owner = self
            .settings
            .as_ref()
            .and_then(Settings::hwnd)
            .map(|h| h as usize);
        let done = self.to_self.clone();
        std::thread::spawn(move || {
            let owner = owner.map(|h| HWND(h as _));
            let picked = picker::pick(owner, current.as_deref()).map_err(|e| e.to_string());
            done.send(Message::Picked(desktop, monitor, picked));
        });
    }

    fn handle_wallpaper(&mut self, report: wallpaper::Report) {
        match report {
            wallpaper::Report::Status(line) => self.set_status("wallpaper", line, None),
            wallpaper::Report::Monitors(monitors) => {
                if let Some(settings) = &self.settings {
                    settings.set_monitors(monitors);
                }
            }
            wallpaper::Report::Thumbnail {
                path,
                width,
                height,
                rgba,
                original,
            } => {
                if let Some(settings) = &self.settings {
                    settings.set_thumbnail(&path, width, height, &rgba, original);
                }
            }
        }
    }

    fn handle(&mut self, message: Message) {
        match message {
            Message::Config(Change::New(config)) => {
                self.set_status("config", None, None);
                self.apply(*config);
            }
            Message::Ui(event) => self.handle_ui(event),
            Message::Key(vk, down) => {
                if let Some(settings) = &self.settings {
                    settings.key_event(vk, down);
                }
            }
            Message::ToggleOverview(foreground) => self.toggle_overview(foreground),
            Message::OverviewClosed => {
                self.overview.closed();
                self.own_windows_changed();
                if let Some(fg) = self.reopen_overview.take() {
                    self.toggle_overview(fg);
                }
            }
            Message::OpenSettings => self.open_settings(),
            Message::FocusSettings => {
                if let Some(window) = self.settings.as_ref().and_then(Settings::hwnd) {
                    window::focus(HWND(window as _));
                }
            }
            Message::LogonTask(result) => {
                let problem = result
                    .err()
                    .map(|e| format!("Starting when you sign in could not be set up: {e}"));
                self.set_status("logon", problem, None);
            }
            Message::Config(Change::Bad(why)) => {
                log::error!("config file: {why}");
                let line = format!("The config file has an error and isn't used: {why}");
                self.set_status("config", Some(line), None);
                let title = "Config file has an error, keeping the previous settings";
                self.tray.notify(title, &why);
            }
            Message::Engine(Report::Unavailable(why)) => {
                self.reopen_overview = None;
                self.overview.close();
                if mem::take(&mut self.available) {
                    self.apply_hotkeys();
                    self.tray.notify("Desktop hotkeys are switched off", &why);
                }
                if let Some(minimap) = &self.minimap {
                    minimap.set_available(false);
                }
                let line = format!("Desktop hotkeys are switched off: {why}");
                self.set_status(status::DESKTOPS, Some(line), Some("Try again"));
            }
            Message::Engine(Report::Fetched) => self.show_settings(),
            Message::Engine(Report::Available) => {
                self.available = true;
                self.apply_hotkeys();
                if let Some(minimap) = &self.minimap {
                    minimap.set_available(true);
                }
                self.set_status(status::DESKTOPS, None, None);
            }
            Message::Minimap(status) => {
                self.minimap_off = matches!(status, Status::Off(_));
                let (text, action) = status::minimap(&status);
                self.set_status(status::MINIMAP, text, action);
                if let Status::Off(why) = status {
                    let text = format!("{why}. To try again, right-click the deskgrid icon.");
                    self.tray.notify("The minimap has been switched off", &text);
                }
            }
            Message::Wallpaper(report) => self.handle_wallpaper(report),
            Message::Picked(desktop, monitor, picked) => {
                self.picking = false;
                match picked {
                    Ok(picked) => {
                        if picked.elevated {
                            log::warn!("the file dialog ran with administrator rights");
                        }
                        if let (Some(path), Some(settings)) = (picked.path, &self.settings) {
                            settings.picture_chosen(desktop, &monitor, &path);
                        }
                    }
                    Err(e) => {
                        log::error!("file dialog: {e}");
                        let line = format!("The file dialog didn't open: {e}");
                        self.set_status("wallpaper", Some(line), None);
                    }
                }
            }
            Message::DisplayChanged => {
                self.reopen_overview = None;
                self.overview.close();
                self.wallpaper.handle().display_changed();
            }
            Message::Resumed => self.wallpaper.handle().resumed(),
            Message::WallpaperSet => self.wallpaper.handle().wallpaper_set(),
            Message::TaskbarCreated => {
                self.reopen_overview = None;
                self.overview.close();
                self.wallpaper.handle().taskbar_created();
                if let Some(minimap) = &self.minimap {
                    minimap.taskbar_created();
                }
                self.engine.handle().taskbar_created();
                match self.tray.show() {
                    Ok(()) => log::info!("taskbar created, tray icon added"),
                    Err(e) => log::error!("tray icon: {e}"),
                }
            }
            Message::LookChanged => {
                self.tray.refresh();
                // The settings window heard of it too, but was told the old theme.
                system::refresh_theme();
                if let Some(window) = self.settings.as_ref().and_then(Settings::hwnd) {
                    let window = HWND(window as _);
                    let _ = unsafe {
                        PostMessageW(Some(window), WM_SETTINGCHANGE, WPARAM(0), LPARAM(0))
                    };
                }
            }
        }
    }

    fn command(&mut self, command: tray::Command, window: HWND) {
        match command {
            tray::Command::Settings => self.open_settings(),
            tray::Command::OpenConfigFolder => {
                // Hands the folder to the running Explorer, so the window isn't elevated.
                let explorer = system::windows_folder().join("explorer.exe");
                let opened =
                    config::folder().and_then(|folder| Process::new(explorer).arg(folder).spawn());
                if let Err(e) = opened {
                    log::error!("opening the config folder: {e}");
                }
            }
            tray::Command::EnableMinimap => self.enable_minimap(),
            tray::Command::Quit => {
                let _ = unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            }
        }
    }
}

/// Not to be called from a handler for a message that other programs *send*: those also come in
/// while `f` itself waits for the taskbar. They are turned into [`Message`]s instead.
fn with_app(f: impl FnOnce(&mut App)) {
    APP.with(|app| match app.try_borrow_mut() {
        Ok(mut app) => {
            if let Some(app) = app.as_mut() {
                f(app);
            }
        }
        Err(_) => log::error!("a message arrived while handling another one"),
    });
}

fn mail(message: Message) {
    MAIL.with_borrow(|mail| {
        if let Some(mail) = mail {
            mail.send(message);
        }
    });
}

/// A hidden top-level window: message-only windows don't receive broadcasts like `TaskbarCreated`.
fn create_window() -> Result<HWND> {
    unsafe {
        let instance = GetModuleHandleW(None)?.into();
        let name = w!("deskgrid");
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            lpszClassName: name,
            ..Default::default()
        };
        RegisterClassW(&class);
        let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
        let _ = TASKBAR_CREATED.set(taskbar_created);

        let hwnd = CreateWindowExW(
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
        // We are elevated and Explorer isn't, so its messages are blocked unless allowed.
        let open_settings = install::open_settings_message();
        let _ = OPEN_SETTINGS.set(open_settings);
        for message in [taskbar_created, tray::WM_TRAY, open_settings] {
            ChangeWindowMessageFilterEx(hwnd, message, MSGFLT_ALLOW, None)?;
        }
        Ok(hwnd)
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_MAIL => with_app(|app| {
            while let Ok(message) = app.mail.try_recv() {
                app.handle(message);
            }
        }),
        tray::WM_TRAY => {
            if lparam.0 as u32 == WM_LBUTTONUP {
                mail(Message::OpenSettings);
            } else if matches!(lparam.0 as u32, WM_RBUTTONUP | WM_CONTEXTMENU) {
                // Without the app borrowed, as messages are dispatched meanwhile.
                // It can be borrowed already: this message also comes in while it waits for the
                // taskbar.
                let minimap_off = APP.with(|app| {
                    let app = app.try_borrow();
                    app.is_ok_and(|app| app.as_ref().is_some_and(|a| a.minimap_off))
                });
                match tray::show_menu(hwnd, minimap_off) {
                    Ok(Some(command)) => with_app(|app| app.command(command, hwnd)),
                    Ok(None) => {}
                    Err(e) => log::error!("tray menu: {e}"),
                }
            }
        }
        WM_CLOSE => {
            let _ = unsafe { DestroyWindow(hwnd) };
        }
        WM_DESTROY => {
            // Whichever loop is running.
            deskgrid_ui::quit();
            unsafe { PostQuitMessage(0) };
        }
        WM_SETTINGCHANGE | WM_DISPLAYCHANGE | WM_DPICHANGED => {
            mail(Message::LookChanged);
            if msg != WM_SETTINGCHANGE {
                mail(Message::DisplayChanged);
            } else if wparam.0 == SPI_SETDESKWALLPAPER.0 as usize {
                mail(Message::WallpaperSet);
            }
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_POWERBROADCAST => {
            if wparam.0 == PBT_APMRESUMEAUTOMATIC as usize {
                mail(Message::Resumed);
            }
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        m if Some(&m) == TASKBAR_CREATED.get() => mail(Message::TaskbarCreated),
        m if Some(&m) == OPEN_SETTINGS.get() => mail(Message::OpenSettings),
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    LRESULT(0)
}
