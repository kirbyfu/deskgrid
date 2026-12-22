//! Hides the "Desktop N" label that Windows shows above the taskbar for 2 s after every switch.
//! There is no setting for it. Explorer shows it in the same window as its indicators for volume,
//! brightness and the like, so the window is only made transparent while it shows the label:
//! [`deskgrid_core::label`] decides, this carries it out.
//!
//! What the window shows is known from UI Automation. That means waiting for Explorer, so it
//! happens on a thread of its own, which sleeps except for a moment after each switch.

use std::{
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicUsize, Ordering::SeqCst},
        mpsc,
    },
    thread,
    time::Instant,
};

use deskgrid_core::label::{Content, Policy, can_be_label, is_desktop_name};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, WPARAM},
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
            Registry::{
                HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW,
                RegGetValueW, RegOpenKeyExW,
            },
            Threading::GetCurrentThreadId,
        },
        UI::{
            Accessibility::{
                CUIAutomation8, HWINEVENTHOOK, IUIAutomation2, IUIAutomationCacheRequest,
                TreeScope_Subtree, UIA_AutomationIdPropertyId, UIA_NamePropertyId,
            },
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{
                CHILDID_SELF, EVENT_OBJECT_SHOW, EVENT_OBJECT_UNCLOAKED, FindWindowExW,
                GWL_EXSTYLE, GetLayeredWindowAttributes, GetMessageW, GetShellWindow,
                GetWindowLongW, KillTimer, LWA_ALPHA, MSG, OBJID_WINDOW, PM_NOREMOVE, PeekMessageW,
                PostThreadMessageW, SetLayeredWindowAttributes, SetTimer, SetWindowLongW, WM_APP,
                WM_QUIT, WM_TIMER, WS_EX_LAYERED,
            },
        },
    },
    core::{HSTRING, PCWSTR, PWSTR, Result, w},
};

use crate::{
    listener::{hook, unhook},
    vd, window,
};

const CLASS: &str = "XamlExplorerHostIslandWindow";
/// The text in the window, which the indicators without a slider also have.
const TEXT_ID: &str = "confirmatorText";
const NAMES: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\VirtualDesktops\Desktops";
/// Explorer normally answers within 10 ms.
const TIMEOUT_MS: u32 = 500;

const WM_SWITCHING: u32 = WM_APP + 1;
/// With a window in `wparam`.
const WM_CHANGED: u32 = WM_APP + 2;

/// The window that may be transparent now, for [`restore_after_panic`].
static CHANGED: AtomicUsize = AtomicUsize::new(0);

#[derive(Default)]
struct Shared {
    policy: Policy,
    /// Layered by us, so that its opacity can be changed without asking Explorer.
    window: Option<usize>,
}

impl Shared {
    fn window(&self) -> Option<HWND> {
        self.window
            .map(|w| HWND(w as _))
            .filter(|w| window::exists(*w))
    }

    fn apply(&self) {
        if let Some(window) = self.window() {
            set_opaque(window, !self.policy.is_transparent(Instant::now()));
        }
    }
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

/// Undoes everything when dropped.
pub struct LabelHider {
    shared: Arc<Mutex<Shared>>,
    thread_id: u32,
    thread: Option<thread::JoinHandle<()>>,
}

impl LabelHider {
    pub fn start() -> Self {
        let shared = Arc::<Mutex<Shared>>::default();
        let (ready, started) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("label".into())
            .spawn({
                let shared = shared.clone();
                move || {
                    unsafe {
                        // Creates the message queue, so that posting to it works from now on.
                        let _ = PeekMessageW(&mut MSG::default(), None, 0, 0, PM_NOREMOVE);
                        let _ = ready.send(GetCurrentThreadId());
                    }
                    Watcher::new(shared).run();
                }
            })
            .expect("can't start a thread");
        Self {
            shared,
            thread_id: started.recv().expect("the label thread answers"),
            thread: Some(thread),
        }
    }

    /// We are about to switch desktops, or somebody else just did. Doesn't wait for Explorer.
    pub fn switching(&self) {
        {
            let mut shared = lock(&self.shared);
            let visible = shared.window().is_some_and(window::is_visible);
            shared.policy.switching(Instant::now(), visible);
            // Now, as the label shows up within milliseconds.
            shared.apply();
        }
        if let Err(e) = post(self.thread_id, WM_SWITCHING, 0) {
            log::warn!("desktop label: {e}");
        }
    }
}

impl Drop for LabelHider {
    fn drop(&mut self) {
        if post(self.thread_id, WM_QUIT, 0).is_ok()
            && let Some(thread) = self.thread.take()
        {
            let _ = thread.join();
        }
    }
}

/// For the panic hook: the process is about to end without any cleaning up.
pub fn restore_after_panic() {
    let window = HWND(CHANGED.load(SeqCst) as _);
    if !window.is_invalid() {
        set_opaque(window, true);
    }
}

fn post(thread: u32, message: u32, wparam: usize) -> Result<()> {
    unsafe { PostThreadMessageW(thread, message, WPARAM(wparam), LPARAM(0)) }
}

/// Doesn't send the window a message, so it can't get stuck in Explorer.
fn set_opaque(window: HWND, opaque: bool) {
    let alpha = if opaque { 255 } else { 0 };
    // Fails if the window has just gone.
    let _ = unsafe { SetLayeredWindowAttributes(window, COLORREF(0), alpha, LWA_ALPHA) };
}

/// What the label's thread owns.
struct Watcher {
    shared: Arc<Mutex<Shared>>,
    /// Made when it is first needed, and again if that fails, which it sometimes does.
    reader: Option<Reader>,
    /// Extended style of the window before we changed it.
    style: i32,
    /// Explorer's process and the hook that follows its windows.
    following: Option<(u32, Option<HWINEVENTHOOK>)>,
    timer: usize,
}

impl Watcher {
    fn new(shared: Arc<Mutex<Shared>>) -> Self {
        if let Err(e) = vd::init_thread() {
            log::warn!("desktop label, COM: {e}");
        }
        Self {
            shared,
            reader: None,
            style: 0,
            following: None,
            timer: 0,
        }
    }

    fn run(mut self) {
        // Also makes it visible again if a deskgrid that was killed left it transparent.
        self.find();
        let mut msg = MSG::default();
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
            match msg.message {
                WM_SWITCHING => self.look(),
                WM_CHANGED => self.changed(HWND(msg.wParam.0 as _)),
                WM_TIMER if msg.wParam.0 == self.timer => self.look(),
                _ => {}
            }
        }
        self.follow(None);
        self.release();
    }

    /// Finds out what the window shows and acts on it.
    fn look(&mut self) {
        let mut window = lock(&self.shared).window();
        if window.is_none() {
            self.find();
            window = lock(&self.shared).window();
        }
        let content = match window {
            Some(window) if window::is_visible(window) => self.content(window),
            _ => Content::Nothing,
        };
        let next = {
            let mut shared = lock(&self.shared);
            shared.policy.saw(content);
            shared.apply();
            shared.policy.look_again(Instant::now())
        };
        unsafe {
            if self.timer != 0 {
                let _ = KillTimer(None, self.timer);
                self.timer = 0;
            }
            if let Some(next) = next {
                self.timer = SetTimer(None, 0, next.as_millis() as u32, None);
            }
        }
        self.follow(next.map(|_| explorer()));
    }

    fn content(&mut self, window: HWND) -> Content {
        if self.reader.is_none() {
            self.reader = Reader::new()
                .inspect_err(|e| log::warn!("can't recognise Windows' desktop label: {e}"))
                .ok();
        }
        let Some(reader) = &self.reader else {
            return Content::Unknown;
        };
        match reader.parts(window) {
            Ok(parts) => match &parts[..] {
                [] => Content::Unknown,
                [(id, text)] if id == TEXT_ID && is_desktop_name(text, &desktop_names()) => {
                    Content::DesktopName
                }
                _ => Content::Indicator,
            },
            Err(e) => {
                log::debug!("reading Windows' desktop label: {e}");
                Content::Unknown
            }
        }
    }

    /// Gets to know about changes of this process's windows, until told otherwise.
    fn follow(&mut self, process: Option<u32>) {
        let process = process.filter(|p| *p != 0);
        if self.following.map(|(p, _)| p) == process {
            return;
        }
        if let Some((_, old)) = self.following.take() {
            unhook(old);
        }
        self.following = process.map(|process| {
            let events = (EVENT_OBJECT_SHOW, EVENT_OBJECT_UNCLOAKED);
            (process, hook(events, process, on_event))
        });
    }

    /// One of Explorer's windows of that class has changed.
    fn changed(&mut self, changed: HWND) {
        let known = lock(&self.shared).window();
        if known != Some(changed) {
            // A new one, still hidden, or the one that is in use now.
            if !is_candidate(changed) || known.is_some() && !window::is_visible(changed) {
                return;
            }
            self.adopt(changed);
        }
        self.look();
    }

    /// Looks for the window. `EnumWindows` leaves it out.
    fn find(&mut self) {
        let mut last = None;
        let class = HSTRING::from(CLASS);
        while let Ok(window) = unsafe { FindWindowExW(None, last, &class, None) } {
            if is_candidate(window) {
                return self.adopt(window);
            }
            last = Some(window);
        }
    }

    fn adopt(&mut self, window: HWND) {
        self.release();
        unsafe {
            let mut style = GetWindowLongW(window, GWL_EXSTYLE);
            let layered = WS_EX_LAYERED.0 as i32;
            let mut alpha = 255;
            if style & layered != 0
                && GetLayeredWindowAttributes(window, None, Some(&mut alpha), None).is_ok()
                && alpha == 0
            {
                log::info!("Windows' desktop label was left transparent");
                style &= !layered;
            }
            self.style = style;
            // Waits for Explorer, so not while holding the lock.
            SetWindowLongW(window, GWL_EXSTYLE, style | layered);
        }
        CHANGED.store(window.0 as usize, SeqCst);
        let mut shared = lock(&self.shared);
        shared.window = Some(window.0 as usize);
        // Without this a layered window doesn't show at all.
        shared.apply();
        log::info!("Windows' desktop label is in window {:?}", window.0);
    }

    fn release(&mut self) {
        let mut shared = lock(&self.shared);
        let window = shared.window();
        shared.window = None;
        drop(shared);
        CHANGED.store(0, SeqCst);
        if let Some(window) = window {
            set_opaque(window, true);
            unsafe { SetWindowLongW(window, GWL_EXSTYLE, self.style) };
        }
    }
}

fn explorer() -> u32 {
    window::process(unsafe { GetShellWindow() })
}

fn is_candidate(hwnd: HWND) -> bool {
    window::class(hwnd) == CLASS
        && window::process(hwnd) == explorer()
        && window::rect(hwnd).is_some_and(|r| can_be_label(r, unsafe { GetDpiForWindow(hwnd) }))
}

extern "system" fn on_event(
    _: HWINEVENTHOOK,
    _: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if object == OBJID_WINDOW.0 && child == CHILDID_SELF as i32 && window::class(hwnd) == CLASS {
        // Dealt with outside of the hook.
        let _ = post(unsafe { GetCurrentThreadId() }, WM_CHANGED, hwnd.0 as usize);
    }
}

/// Reads what a window shows.
struct Reader {
    automation: IUIAutomation2,
    /// Gets everything in one call to Explorer.
    request: IUIAutomationCacheRequest,
}

impl Reader {
    fn new() -> Result<Self> {
        unsafe {
            let automation: IUIAutomation2 =
                CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
            automation.SetConnectionTimeout(TIMEOUT_MS)?;
            automation.SetTransactionTimeout(TIMEOUT_MS)?;
            let request = automation.CreateCacheRequest()?;
            request.AddProperty(UIA_AutomationIdPropertyId)?;
            request.AddProperty(UIA_NamePropertyId)?;
            Ok(Self {
                automation,
                request,
            })
        }
    }

    /// Id and text of the parts that have an id.
    fn parts(&self, window: HWND) -> Result<Vec<(String, String)>> {
        let mut parts = Vec::new();
        unsafe {
            let found = self
                .automation
                .ElementFromHandle(window)?
                .FindAllBuildCache(
                    TreeScope_Subtree,
                    &self.automation.CreateTrueCondition()?,
                    &self.request,
                )?;
            for i in 0..found.Length()? {
                let part = found.GetElement(i)?;
                let id = part.CachedAutomationId()?.to_string();
                if !id.is_empty() {
                    parts.push((id, part.CachedName()?.to_string()));
                }
            }
        }
        Ok(parts)
    }
}

/// The names the user gave to desktops.
fn desktop_names() -> Vec<String> {
    let mut names = Vec::new();
    unsafe {
        let mut desktops = HKEY::default();
        let path = HSTRING::from(NAMES);
        if RegOpenKeyExW(HKEY_CURRENT_USER, &path, None, KEY_READ, &mut desktops).is_err() {
            return names;
        }
        for i in 0.. {
            let mut id = [0u16; 64];
            let mut len = id.len() as u32;
            let id_out = Some(PWSTR(id.as_mut_ptr()));
            if RegEnumKeyExW(desktops, i, id_out, &mut len, None, None, None, None).is_err() {
                break;
            }
            let mut name = [0u16; 512];
            let mut size = size_of_val(&name) as u32;
            let read = RegGetValueW(
                desktops,
                PCWSTR(id.as_ptr()),
                w!("Name"),
                RRF_RT_REG_SZ,
                None,
                Some(name.as_mut_ptr().cast()),
                Some(&mut size),
            );
            if read.is_ok() {
                let len = name.iter().position(|c| *c == 0).unwrap_or(name.len());
                names.push(String::from_utf16_lossy(&name[..len]));
            }
        }
        let _ = RegCloseKey(desktops);
    }
    names
}
