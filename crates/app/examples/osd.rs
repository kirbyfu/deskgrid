//! Follows the windows in which Explorer shows the desktop's name, the volume and the like. Run it
//! elevated. The arguments are steps, run in order while every event of theirs is printed:
//!   wait=MS
//!   HOTKEY       such as Ctrl+Alt+Right
//!   vk=HEX       any other key: ae volume down, af up, ad mute
//!   find         the windows a new process finds
//!   text         what they contain, according to UI Automation, now (once an event has named them)
//!
//!   label        fails unless a desktop's name is there, transparent
//!   indicator    fails unless something else is there, opaque
//!   opaque       fails unless the window is opaque and hidden
//!   native       fails if the window's style still differs from Windows' own
//!   cover        puts a plain window behind them and records the screen from now on
//!   frames       in how many frames they were visible in front of it since the last time
//!   quiet        print only the steps and checks from now on
//!   kill         ends deskgrid without any cleaning up
//!
//! Example: vk=ae wait=3000 Ctrl+Alt+Right wait=300 vk=ae wait=3000

mod common;

use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    time::{Duration, Instant},
};

use common::{watch::*, *};
use deskgrid_app::window as other;
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND},
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        },
        UI::{Accessibility::*, WindowsAndMessaging::*},
    },
    core::HSTRING,
};

const COVER: u32 = 0x00c0_30c0;
const CLASS: &str = "XamlExplorerHostIslandWindow";

thread_local! {
    static QUIET: Cell<bool> = const { Cell::new(false) };
    static START: Instant = Instant::now();
    /// Whose content to look at once the event has been dealt with.
    static PENDING: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    /// Those seen so far: `EnumWindows` leaves them out.
    static SEEN: RefCell<BTreeSet<usize>> = const { RefCell::new(BTreeSet::new()) };
}

fn describe(hwnd: HWND) -> String {
    let mut alpha = 255;
    let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
    let layered = unsafe {
        GetLayeredWindowAttributes(
            hwnd,
            Some(&mut COLORREF(0)),
            Some(&mut alpha),
            Some(&mut flags),
        )
    };
    let r = other::rect(hwnd).unwrap_or_default();
    format!(
        "{:?} {},{} {}x{} {}{} style {:#x} {}",
        hwnd.0,
        r.left,
        r.top,
        r.width(),
        r.height(),
        if other::is_visible(hwnd) {
            "visible"
        } else {
            "hidden"
        },
        if other::is_cloaked(hwnd) {
            " cloaked"
        } else {
            ""
        },
        unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) },
        if layered.is_ok() {
            format!("alpha {alpha}")
        } else {
            "not layered".into()
        },
    )
}

fn print(line: &str) {
    println!(
        "{:8.1} {line}",
        START.with(|s| s.elapsed().as_secs_f64() * 1000.0)
    );
}

extern "system" fn on_event(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if !QUIET.get() && other::class(hwnd) == CLASS {
        SEEN.with_borrow_mut(|seen| seen.insert(hwnd.0 as usize));
        PENDING.with_borrow_mut(|pending| pending.push(hwnd.0 as usize));
        print(&format!(
            "event {event:#x} {object} {child}: {}",
            describe(hwnd)
        ));
    }
}

fn text(uia: &IUIAutomation) {
    let seen = SEEN.with_borrow(Clone::clone);
    for hwnd in seen
        .into_iter()
        .map(|w| HWND(w as _))
        .filter(|w| other::exists(*w))
    {
        print(&describe(hwnd));
        let start = Instant::now();
        let found = unsafe {
            uia.ElementFromHandle(hwnd).and_then(|root| {
                let all = root.FindAll(TreeScope_Subtree, &uia.CreateTrueCondition()?)?;
                (0..all.Length()?)
                    .map(|i| {
                        let e = all.GetElement(i)?;
                        Ok(format!(
                            "{} {:?} id {:?} class {:?}",
                            e.CurrentControlType()?.0,
                            e.CurrentName()?.to_string(),
                            e.CurrentAutomationId()?.to_string(),
                            e.CurrentClassName()?.to_string()
                        ))
                    })
                    .collect::<windows::core::Result<Vec<_>>>()
            })
        };
        let took = start.elapsed();
        match found {
            Ok(all) => all.iter().for_each(|e| println!("             {e}")),
            Err(e) => println!("             {e}"),
        }
        println!("             took {took:?}");
    }
}

/// The parts with an id, as a short list.
fn content(uia: &IUIAutomation, hwnd: HWND) -> windows::core::Result<String> {
    unsafe {
        let all = uia
            .ElementFromHandle(hwnd)?
            .FindAll(TreeScope_Subtree, &uia.CreateTrueCondition()?)?;
        let mut parts = Vec::new();
        for i in 0..all.Length()? {
            let e = all.GetElement(i)?;
            let id = e.CurrentAutomationId()?.to_string();
            if !id.is_empty() {
                parts.push(format!("{id}={:?}", e.CurrentName()?.to_string()));
            }
        }
        Ok(parts.join(" "))
    }
}

fn wait(uia: &IUIAutomation, time: Duration) {
    let start = Instant::now();
    while start.elapsed() < time {
        pump(Duration::from_millis(1));
        for hwnd in PENDING.take() {
            let asked = Instant::now();
            let content = content(uia, HWND(hwnd as _)).unwrap_or_else(|e| e.to_string());
            print(&format!(
                "  content [{content}], took {:?}",
                asked.elapsed()
            ));
        }
    }
}

/// What a process that has seen no events can find.
fn find() {
    let mut last = None;
    while let Ok(w) = unsafe { FindWindowExW(None, last, &HSTRING::from(CLASS), None) } {
        print(&describe(w));
        last = Some(w);
    }
}

fn alpha(hwnd: HWND) -> Option<u8> {
    let mut alpha = 255;
    unsafe { GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), None) }
        .ok()
        .map(|()| alpha)
}

/// Whether the window is as expected.
fn check(uia: &IUIAutomation, what: &str) -> bool {
    let class = HSTRING::from(CLASS);
    let Ok(hwnd) = (unsafe { FindWindowExW(None, None, &class, None) }) else {
        print("FAILED: no window");
        return false;
    };
    let content = content(uia, hwnd).unwrap_or_else(|e| e.to_string());
    let (visible, alpha) = (other::is_visible(hwnd), alpha(hwnd));
    let name = content.starts_with("confirmatorText=");
    let ok = match what {
        "label" => visible && name && alpha == Some(0),
        "indicator" => visible && !name && !content.is_empty() && alpha.is_none_or(|a| a == 255),
        "opaque" => !visible && alpha.is_none_or(|a| a == 255),
        _ => alpha.is_none(),
    };
    let result = if ok { "ok" } else { "FAILED" };
    print(&format!("{result}: {what}: [{content}] {}", describe(hwnd)));
    ok
}

/// A plain window behind the place where they show, on every desktop, and a recording of it.
fn cover() -> Watch {
    on_window_thread(|| unsafe {
        let hwnd = window("cover", COVER, (300, 600), (680, 150)).unwrap();
        let _ = ShowWindow(hwnd, SW_HIDE);
        // Tool windows don't belong to a desktop.
        SetWindowLongW(
            hwnd,
            GWL_EXSTYLE,
            (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE).0 as i32,
        );
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    });
    let watch = Watch::new(vec![COVER]);
    pump(Duration::from_millis(500));
    watch
}

/// In how many frames since the last time something was in front of the cover.
fn frames(watch: &Watch) {
    let frames = watch.take();
    let count = |f: &Frame| f.counts[0];
    let whole = frames.iter().map(count).max().unwrap_or(0);
    let covered: Vec<&Frame> = frames.iter().filter(|f| count(f) + 40 < whole).collect();
    let span = covered
        .first()
        .zip(covered.last())
        .map_or(0.0, |(a, b)| b.time - a.time);
    print(&format!(
        "{} frames, something shows in {} of them, over {span:.0} ms",
        frames.len(),
        covered.len()
    ));
}

fn main() {
    START.with(|_| ());
    let uia: IUIAutomation = unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).unwrap()
    };
    let _hook = unsafe {
        SetWinEventHook(
            1,
            0x7fff_ffff,
            None,
            Some(on_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        )
    };
    let mut watch = None;
    let mut failed = 0;
    for step in std::env::args().skip(1) {
        print(&format!("> {step}"));
        if let Some(ms) = step.strip_prefix("wait=") {
            wait(&uia, Duration::from_millis(ms.parse().unwrap()));
        } else if let Some(vk) = step.strip_prefix("vk=") {
            let vk = u16::from_str_radix(vk, 16).unwrap();
            send_keys(&[(vk, false), (vk, true)]);
        } else if step == "text" {
            text(&uia);
        } else if matches!(&step[..], "label" | "indicator" | "opaque" | "native") {
            failed += usize::from(!check(&uia, &step));
        } else if step == "quiet" {
            QUIET.set(true);
        } else if step == "kill" {
            let quiet = ["/F", "/IM", "deskgrid.exe"];
            let _ = std::process::Command::new("taskkill").args(quiet).output();
        } else if step == "cover" {
            watch = Some(cover());
        } else if step == "frames" {
            frames(watch.as_ref().expect("needs `cover` first"));
        } else if step == "find" {
            find();
        } else {
            press(step.parse().unwrap());
        }
    }
    println!("{failed} checks failed");
    std::process::exit(i32::from(failed > 0));
}
