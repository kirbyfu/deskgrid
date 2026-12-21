//! The command line: running, installing and uninstalling. All in the one exe that users get.
//!
//! The installed deskgrid runs elevated, so nothing that it loads or starts may lie where programs
//! without those rights can write: the exe and the taskbar DLL are in Program Files, DLLs come from
//! System32 only (see `main.rs` and `build.rs`), and folders are asked of Windows instead of taken
//! from environment variables, which each user can set. What is left in the user's folders, the
//! config and the log, is only data, and accessed with the user's rights (see `user_files.rs`).

mod dialog;
mod files;
mod task;

use std::{
    env,
    fs::File,
    io,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::OnceLock,
    thread,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_CANCELLED, HWND, LPARAM, WPARAM},
        Storage::FileSystem::FILE_SHARE_READ,
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32NextW, TH32CS_SNAPPROCESS,
            },
            Threading::{
                EVENT_MODIFY_STATE, GetExitCodeProcess, INFINITE, OpenEventW, OpenProcess,
                PROCESS_TERMINATE, SetEvent, TerminateProcess, WaitForSingleObject,
            },
        },
        UI::{
            Shell::{
                FOLDERID_ProgramFiles, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS,
                SHELLEXECUTEINFOW, ShellExecuteExW,
            },
            WindowsAndMessaging::{
                AllowSetForegroundWindow, FindWindowW, PostMessageW, RegisterWindowMessageW,
                SW_SHOWNORMAL,
            },
        },
    },
    core::{HSTRING, PCWSTR, w},
};

use crate::{system, user_files, wallpaper, window};
use dialog::{Button, ask, show_error};

pub use task::set_start_at_logon;

/// Signalled to make the running deskgrid quit. It exists for as long as one is running.
pub const QUIT_EVENT: PCWSTR = w!("Global\\deskgrid-quit");

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// How long a running deskgrid gets to take the minimap away and put windows back.
const QUIT_WITHIN: Duration = Duration::from_secs(10);
const START_WITHIN: Duration = Duration::from_secs(15);

const USAGE: &str = "\
deskgrid                  start, or open the settings if it's running; offers to install
deskgrid --run            start without installing
deskgrid --install        install or update, then start
deskgrid --uninstall      remove everything but the settings
    --purge               remove the settings too
    --quiet               no windows, for scripts

Exit codes: 0 done, 1 failed, 2 wrong arguments, 3 cancelled.";

/// Why something failed, in words for the user.
type Outcome<T = ()> = Result<T, Failure>;

#[derive(Debug)]
enum Failure {
    Cancelled,
    /// The elevated process has told the user, and ended with this code.
    Reported(u8),
    Error(String),
}

impl Failure {
    fn new(what: &str, why: impl std::fmt::Display) -> Self {
        Self::Error(format!("{what}: {why}"))
    }
}

/// `.because("doing this")?`
trait Because<T> {
    fn because(self, what: &str) -> Outcome<T>;
}

impl<T, E: std::fmt::Display> Because<T> for Result<T, E> {
    fn because(self, what: &str) -> Outcome<T> {
        self.map_err(|e| Failure::new(what, e))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verb {
    Start,
    Run,
    Install,
    Uninstall,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Command {
    verb: Verb,
    quiet: bool,
    purge: bool,
    /// Already confirmed by the user, whose SID this is. Only passed to our own elevated process.
    confirmed_by: Option<String>,
}

impl Command {
    fn parse(args: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut command = Self {
            verb: Verb::Start,
            quiet: false,
            purge: false,
            confirmed_by: None,
        };
        for arg in args {
            let verb = match arg.as_str() {
                "--run" => Verb::Run,
                "--install" => Verb::Install,
                "--uninstall" => Verb::Uninstall,
                "--quiet" => {
                    command.quiet = true;
                    continue;
                }
                "--purge" => {
                    command.purge = true;
                    continue;
                }
                _ => match arg.strip_prefix("--confirmed-by=") {
                    Some(sid) => {
                        command.confirmed_by = Some(sid.into());
                        continue;
                    }
                    None => return Err(format!("unknown argument {arg}")),
                },
            };
            if command.verb != Verb::Start {
                return Err("only one of --run, --install and --uninstall at a time".into());
            }
            command.verb = verb;
        }
        if command.purge && command.verb != Verb::Uninstall {
            return Err("--purge only goes with --uninstall".into());
        }
        if command.quiet && command.verb == Verb::Start {
            return Err("--quiet goes with --run, --install or --uninstall".into());
        }
        Ok(command)
    }
}

/// `run` is the app itself.
pub fn main(run: impl FnOnce() -> windows::core::Result<()>) -> ExitCode {
    let command = match Command::parse(env::args().skip(1)) {
        Ok(command) => command,
        Err(why) => {
            log::error!("{why}");
            dialog::print(&format!("{why}\n\n{USAGE}"));
            if !env::args().any(|a| a == "--quiet") {
                show_error(&why, USAGE);
            }
            return ExitCode::from(2);
        }
    };
    let quiet = command.quiet;
    match carry_out(command, run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Cancelled) => ExitCode::from(3),
        Err(Failure::Reported(code)) => ExitCode::from(code),
        Err(Failure::Error(why)) => {
            log::error!("{why}");
            if quiet {
                dialog::print(&why);
            } else {
                show_error("deskgrid has a problem", &why);
            }
            ExitCode::FAILURE
        }
    }
}

fn carry_out(command: Command, run: impl FnOnce() -> windows::core::Result<()>) -> Outcome {
    let run = || run().because("running deskgrid");
    match command.verb {
        Verb::Run => run(),
        Verb::Install => install(&command),
        Verb::Uninstall => uninstall(&command),
        // The logon task comes here too.
        Verb::Start if is_installed() && system::is_elevated() => run(),
        Verb::Start if is_installed() => {
            if open_settings_elsewhere(Duration::ZERO) {
                return Ok(());
            }
            com();
            task::run().or_else(|e| {
                log::warn!("starting the logon task: {e}");
                elevate("--run", false)
            })
        }
        Verb::Start => offer(),
    }
}

/// For an exe that was just downloaded or copied here.
fn offer() -> Outcome {
    let running = is_running();
    let (title, text, install_label) = match files::installed_version() {
        None => (
            "Install deskgrid?".into(),
            "It goes to Program Files and starts when you sign in. You can remove it again under \
             Settings > Apps.",
            "Install",
        ),
        Some(v) if v == VERSION => (
            format!("deskgrid {v} is already installed"),
            "Install it again with this file? Your settings stay.",
            "Install again",
        ),
        Some(v) => (
            format!("Update deskgrid from {v} to {VERSION}?"),
            "Your settings stay.",
            "Update",
        ),
    };
    let mut buttons = vec![Button::new(1, install_label)];
    if !running {
        buttons.push(Button::new(2, "Run once"));
    }
    match ask(&title, text, &buttons, None).because("asking what to do")? {
        (1, _) => install(&Command {
            verb: Verb::Install,
            quiet: false,
            purge: false,
            confirmed_by: None,
        }),
        (2, _) => elevate("--run", false),
        _ => Err(Failure::Cancelled),
    }
}

// Where things are

/// `Program Files\deskgrid`.
fn folder() -> windows::core::Result<PathBuf> {
    Ok(system::known_folder(&FOLDERID_ProgramFiles)?.join("deskgrid"))
}

fn exe(folder: &Path) -> PathBuf {
    folder.join("deskgrid.exe")
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
}

/// Whether this process runs from the installed exe.
pub fn is_installed() -> bool {
    let installed = folder().map(|f| exe(&f));
    matches!((installed, env::current_exe()), (Ok(a), Ok(b)) if same_path(&a, &b))
}

/// Where the taskbar DLL is unpacked, which also holds the crash guard's notes. Next to the
/// installed exe, or with the user's data if deskgrid isn't installed.
pub struct TaskbarFolder {
    path: PathBuf,
    users: bool,
}

impl TaskbarFolder {
    pub fn find() -> io::Result<Self> {
        let users = !is_installed();
        let base = if users {
            user_files::local()?
        } else {
            folder()?
        };
        let path = base.join("taskbar");
        Ok(Self { path, users })
    }

    /// For all access to files in there.
    pub fn with<T>(&self, f: impl FnOnce(&Path) -> io::Result<T>) -> io::Result<T> {
        if self.users {
            user_files::as_user(|| f(&self.path))
        } else {
            f(&self.path)
        }
    }
}

/// This exe, open. Unless it's the installed one, that keeps others from changing or replacing it:
/// one that was downloaded lies where every program can, and it may be started again with
/// administrator rights, or get installed. The first call should come early.
pub fn hold_exe() -> io::Result<&'static File> {
    static HELD: OnceLock<io::Result<File>> = OnceLock::new();
    let open = || {
        let mut options = File::options();
        // The installed one is safe where it is, and has to be moved away to uninstall it.
        if !is_installed() {
            options.share_mode(FILE_SHARE_READ.0);
        }
        options.read(true).open(env::current_exe()?)
    };
    let held = HELD.get_or_init(open).as_ref();
    held.map_err(|e| io::Error::other(format!("deskgrid.exe is in use by another program: {e}")))
}

// Other processes

fn com() {
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
}

pub fn is_running() -> bool {
    match unsafe { OpenEventW(EVENT_MODIFY_STATE, false, QUIT_EVENT) } {
        Ok(event) => {
            let _ = unsafe { CloseHandle(event) };
            true
        }
        // An elevated one's event is off limits to others.
        Err(e) => e.code() == windows::Win32::Foundation::E_ACCESSDENIED,
    }
}

fn wait_until(mut done: impl FnMut() -> bool, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    while !done() {
        if Instant::now() > deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(50));
    }
    true
}

/// The message that asks a running deskgrid to open its settings.
pub fn open_settings_message() -> u32 {
    unsafe { RegisterWindowMessageW(w!("deskgrid-open-settings")) }
}

/// Opens the settings of the deskgrid that is running, if there is one. It may have just started
/// and not have its window yet.
pub fn open_settings_elsewhere(within: Duration) -> bool {
    wait_until(
        || unsafe {
            let Ok(window) = FindWindowW(w!("deskgrid"), w!("deskgrid")) else {
                return false;
            };
            // This process was started by the user, so it can pass on the right to the foreground.
            let _ = AllowSetForegroundWindow(window::process(window));
            PostMessageW(Some(window), open_settings_message(), WPARAM(0), LPARAM(0)).is_ok()
        },
        within,
    )
}

/// Starts this exe again with administrator rights. Returns when that process has ended, or with
/// `wait` off, as soon as it has started.
fn elevate(args: &str, wait: bool) -> Outcome {
    hold_exe().because("asking for administrator rights")?;
    let exe = HSTRING::from(env::current_exe().because("finding this exe")?.as_path());
    let args = HSTRING::from(args);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        hwnd: HWND::default(),
        lpVerb: w!("runas"),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    com();
    unsafe {
        if let Err(e) = ShellExecuteExW(&mut info) {
            return Err(if e.code() == ERROR_CANCELLED.to_hresult() {
                Failure::Cancelled
            } else {
                Failure::new("asking for administrator rights", e)
            });
        }
        let mut code = 0;
        if wait && !info.hProcess.is_invalid() {
            WaitForSingleObject(info.hProcess, INFINITE);
            let _ = GetExitCodeProcess(info.hProcess, &mut code);
        }
        let _ = CloseHandle(info.hProcess);
        match code {
            0 => Ok(()),
            3 => Err(Failure::Cancelled),
            code => Err(Failure::Reported(u8::try_from(code).unwrap_or(1))),
        }
    }
}

/// Returns true if this process can go on, false if an elevated one has done the job.
fn elevated(command: &Command, args: &str) -> Outcome<bool> {
    let user = system::user_sid().because("finding out who you are")?;
    if system::is_elevated() {
        return match &command.confirmed_by {
            // Someone else's password was typed in. deskgrid would be set up for them.
            Some(asked) if *asked != user => Err(Failure::Error(
                "Your account needs administrator rights of its own to use deskgrid.".into(),
            )),
            _ => Ok(true),
        };
    }
    if command.confirmed_by.is_some() {
        return Err(Failure::Error(
            "Windows didn't give deskgrid administrator rights.".into(),
        ));
    }
    let quiet = if command.quiet { " --quiet" } else { "" };
    elevate(&format!("{args} --confirmed-by={user}{quiet}"), true)?;
    Ok(false)
}

/// Makes the running deskgrid quit, from wherever it was started. It puts everything back first.
fn stop_running() -> Outcome {
    let Ok(event) = (unsafe { OpenEventW(EVENT_MODIFY_STATE, false, QUIT_EVENT) }) else {
        return Ok(());
    };
    unsafe {
        let _ = SetEvent(event);
        // Our handle would keep it in existence.
        let _ = CloseHandle(event);
    }
    if wait_until(|| !is_running(), QUIT_WITHIN) {
        return Ok(());
    }
    log::warn!("the running deskgrid doesn't quit, killing it");
    kill_others().because("ending the running deskgrid")?;
    if wait_until(|| !is_running(), QUIT_WITHIN) {
        Ok(())
    } else {
        Err(Failure::Error(
            "The running deskgrid can't be ended. Try again after restarting Windows.".into(),
        ))
    }
}

/// Spares this process and the one that started it, which waits for this one.
fn kill_others() -> windows::core::Result<()> {
    let mut found = Vec::new();
    let mut parent = 0;
    unsafe {
        let all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?;
        let mut process = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        while Process32NextW(all, &mut process).is_ok() {
            let name = process.szExeFile.split(|c| *c == 0).next();
            let name = String::from_utf16_lossy(name.unwrap_or_default());
            if process.th32ProcessID == std::process::id() {
                parent = process.th32ParentProcessID;
            } else if name.eq_ignore_ascii_case("deskgrid.exe") {
                found.push(process.th32ProcessID);
            }
        }
        let _ = CloseHandle(all);
        for pid in found.into_iter().filter(|pid| *pid != parent) {
            let process = OpenProcess(PROCESS_TERMINATE, false, pid)?;
            let killed = TerminateProcess(process, 1);
            let _ = CloseHandle(process);
            killed?;
        }
    }
    Ok(())
}

// Installing

fn install(command: &Command) -> Outcome {
    if elevated(command, "--install")? {
        log::info!("installing deskgrid {VERSION}");
        com();
        let folder = folder().because("finding Program Files")?;
        let exe = exe(&folder);
        // Before anything is stopped: this may well fail, and then the old version goes on.
        let files = files::Staged::prepare(&folder).because("copying deskgrid to Program Files")?;
        stop_running()?;
        let installed = files
            .put(&exe)
            .because("replacing the old deskgrid.exe")
            .and_then(|()| {
                let user = system::user_sid().because("finding out who you are")?;
                let loaded = crate::config::load();
                let at_logon = match task::starts_at_logon() {
                    Ok(as_before) if loaded.stand_in => as_before,
                    _ => loaded.config.general.start_at_logon,
                };
                task::register(&exe, &user, at_logon)
                    .because("setting deskgrid up to start when you sign in")?;
                files::register(&folder, &exe).because("adding deskgrid to the list of apps")?;
                if let Err(e) = files::create_shortcut(&exe) {
                    log::warn!("no entry in the start menu: {e}");
                }
                Ok(())
            });
        // Also after a failure, if there is something to start.
        let started = task::run();
        installed?;
        started.because("starting deskgrid")?;
        if !wait_until(is_running, START_WITHIN) {
            return Err(Failure::Error(
                "deskgrid is installed but doesn't start. Are you signed in to this PC's desktop?"
                    .into(),
            ));
        }
        log::info!("installed");
    }
    // By the process that the user started, which may bring windows to the front. Shows them that
    // it worked, and where to go next.
    if !command.quiet && command.confirmed_by.is_none() {
        open_settings_elsewhere(START_WITHIN);
    }
    Ok(())
}

fn uninstall(command: &Command) -> Outcome {
    let mut purge = command.purge;
    if !command.quiet && command.confirmed_by.is_none() {
        let also = (!purge).then_some("Delete my settings too");
        let answer = ask(
            "Uninstall deskgrid?",
            "Copied windows stay on the desktop where you last saw them. The desktops stay too.",
            &[Button::new(1, "Uninstall")],
            also,
        );
        match answer.because("asking whether to uninstall")? {
            (1, ticked) => purge |= ticked,
            _ => return Err(Failure::Cancelled),
        }
    }
    let args = if purge {
        "--uninstall --purge"
    } else {
        "--uninstall"
    };
    if !elevated(command, args)? {
        return Ok(());
    }
    log::info!("uninstalling deskgrid");
    com();
    stop_running()?;
    // While the config folder, where they are kept, is still there.
    if let Err(e) = wallpaper::saved::give_back() {
        log::error!("giving back Windows' desktop wallpapers: {e}");
        // Then they stay in the config folder at least.
        purge = false;
    }
    // As much as possible goes, even if some of it doesn't. The entry in the list of apps goes
    // last, so that it can be tried again from there.
    let folder = folder().because("finding Program Files")?;
    let mut problems = Vec::new();
    let mut remove = |what: &str, result: io::Result<()>| {
        if let Err(e) = result {
            log::error!("removing {what}: {e}");
            problems.push(format!("{what}: {e}"));
        }
    };
    remove("the logon task", task::delete().map_err(Into::into));
    remove("the start menu entry", files::delete_shortcut());
    remove("the program files", files::remove(&folder));
    remove("the log and settings", files::delete_user_files(purge));
    if problems.is_empty() {
        files::unregister().because("removing deskgrid from the list of apps")?;
        log::info!("uninstalled");
        Ok(())
    } else {
        Err(Failure::new(
            "Some things could not be removed",
            problems.join("\n"),
        ))
    }
}

/// Installs this exe from within the running app, which gets stopped and replaced.
pub fn start_installer() -> io::Result<()> {
    hold_exe()?;
    std::process::Command::new(env::current_exe()?)
        .arg("--install")
        .spawn()
        .map(drop)
}
