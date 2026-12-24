//! Another program activates its window on desktop 2 while the user is on desktop 1. Can the window
//! come to the user instead of the other way round? Run it elevated.
//!
//!   summon SAMPLES MODE [minimized | hidden] [busy]
//!     none    does nothing about it: how Windows is, or deskgrid if that's running
//!     move    moves the window here as soon as it becomes the foreground window
//!     back    waits for Windows to switch, then moves the window and switches back
//!   minimized, hidden: the window is so before. busy: every core has something to do.
//!   summon SAMPLES leave
//!     closes or minimizes the only window on desktop 1: do the others stay on theirs?
//!
//! `move` and `back` are for when deskgrid is stopped.

mod common;

use std::{
    cell::RefCell,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::SeqCst},
        mpsc,
    },
    time::Duration,
};

use common::{watch::*, *};
use deskgrid_app::{
    listener::{Listener, Seen},
    system,
    vd::{self, Event, Place, Vd},
    window as other,
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::{
        IsIconic, PostMessageW, SW_HIDE, SW_MINIMIZE, SW_RESTORE, SW_SHOW, ShowWindow, WM_CLOSE,
    },
};

const HERE: u32 = 0x00C02020;
const THERE: u32 = 0x0020C020;
const WANTED: u32 = 0x002020C0;

fn sleep(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

thread_local! {
    static VD: RefCell<Option<Vd>> = const { RefCell::new(None) };
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let samples: usize = args[0].parse().unwrap();
    let mode = args[1].clone();
    if mode == "burn" {
        // Ends by itself in case nobody does it.
        let end = std::time::Instant::now() + Duration::from_secs(60);
        let cores = std::thread::available_parallelism().unwrap().get();
        let burn = move || while std::time::Instant::now() < end {};
        let threads: Vec<_> = (0..cores).map(|_| std::thread::spawn(burn)).collect();
        threads.into_iter().for_each(|t| t.join().unwrap());
        return;
    }
    let has = |s: &str| args.iter().any(|a| a == s);
    let (minimized, hidden, busy) = (has("minimized"), has("hidden"), has("busy"));

    vd::init_thread().unwrap();
    let build = system::windows_build();
    let (tx, switches) = mpsc::channel();
    let mut vd = Vd::connect(
        build,
        Box::new(move |e| {
            if let Event::CurrentChanged(id) = e {
                let _ = tx.send((now(), id));
            }
        }),
    )
    .unwrap();
    println!("{} desktops", vd.count());
    let created = vd.count() < 2;
    if created {
        vd.create().unwrap();
        vd.refresh().unwrap();
    }
    vd.switch(0).unwrap();
    sleep(500);

    let make = |name: &'static str, colour, at| {
        let w = on_window_thread(move || window(name, colour, at, (300, 300)).unwrap().0 as usize);
        HWND(w as _)
    };
    let here = make("here", HERE, (50, 100));
    let there = make("there", THERE, (450, 100));
    let wanted = make("wanted", WANTED, (850, 100));
    sleep(500);
    vd.move_window(there, 1).unwrap();
    vd.move_window(wanted, 1).unwrap();

    if mode == "leave" {
        let (mut stayed, mut left_alone) = (0, 0);
        unsafe { PostMessageW(Some(here), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap() };
        for i in 0..samples {
            let only = make("only", HERE, (50, 100));
            sleep(200);
            other::focus(only);
            sleep(200);
            if i % 2 == 0 {
                let _ = unsafe { ShowWindow(only, SW_MINIMIZE) };
                sleep(400);
            }
            unsafe { PostMessageW(Some(only), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap() };
            sleep(400);
            stayed += u32::from(vd.current() == Ok(0));
            let at_home = |w| vd.place(w) == Ok(Some(Place::On(1)));
            left_alone += u32::from(at_home(there) && at_home(wanted));
        }
        println!("closed the only window, of {samples}:");
        println!("  still on desktop 1       {stayed}");
        println!("  others left alone        {left_alone}");
        return;
    }

    let armed = Arc::new(AtomicBool::new(false));
    let reacted = Arc::new(Mutex::new(Vec::new()));
    let target = wanted.0 as usize;
    let _listener = (mode == "move").then(|| {
        let (armed, reacted) = (armed.clone(), reacted.clone());
        Listener::start(move |Seen::Foreground(w)| {
            VD.with_borrow_mut(|vd| {
                let vd = vd.get_or_insert_with(|| {
                    vd::init_thread().unwrap();
                    Vd::connect(system::windows_build(), Box::new(|_| {})).unwrap()
                });
                if w == target && armed.load(SeqCst) {
                    let seen = now();
                    let moved = vd.move_window(HWND(w as _), 0);
                    reacted.lock().unwrap().push((seen, now(), moved.is_ok()));
                }
            });
        })
    });
    other::focus(here);
    sleep(700);

    // In a process of its own: the one with the foreground window gets a priority boost.
    let mut load = busy.then(|| {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["0", "burn"])
            .spawn()
            .unwrap()
    });

    let watch = Watch::new(vec![HERE, THERE, WANTED]);
    let (mut stayed, mut focused, mut brought, mut flashed, mut blinked) = (0, 0, 0, 0, 0);
    let (mut shown, mut heard, mut moved, mut switched) = (vec![], vec![], vec![], vec![]);
    for _ in 0..samples {
        // Back to the start. The focus goes first, or Explorer may follow the window.
        vd.switch(0).unwrap();
        other::focus(here);
        sleep(100);
        vd.move_window(wanted, 1).unwrap();
        if minimized {
            let _ = unsafe { ShowWindow(wanted, SW_MINIMIZE) };
        }
        if hidden {
            let _ = unsafe { ShowWindow(wanted, SW_HIDE) };
        }
        sleep(150);
        other::focus(here);
        sleep(250);
        while switches.try_recv().is_ok() {}
        reacted.lock().unwrap().clear();
        watch.take();
        if vd.current() != Ok(0) {
            println!("could not get back to desktop 1, sample skipped");
            continue;
        }

        armed.store(true, SeqCst);
        let start = now();
        if unsafe { IsIconic(wanted) }.as_bool() {
            let _ = unsafe { ShowWindow(wanted, SW_RESTORE) };
        }
        if hidden {
            let _ = unsafe { ShowWindow(wanted, SW_SHOW) };
        }
        other::focus(wanted);
        if mode == "back" && switches.recv_timeout(Duration::from_millis(300)).is_ok() {
            vd.move_window(wanted, 0).unwrap();
            vd.switch(0).unwrap();
        }
        sleep(400);
        armed.store(false, SeqCst);

        let first = switches.try_iter().next();
        if let Some((at, _)) = first {
            switched.push(at - start);
        }
        if let Some(&(seen, done, ok)) = reacted.lock().unwrap().first() {
            heard.push(seen - start);
            moved.push(done - start);
            if !ok {
                println!("the move failed");
            }
        }
        let frames: Vec<Frame> = watch
            .take()
            .into_iter()
            .filter(|f| f.time > start)
            .collect();
        stayed += u32::from(vd.current() == Ok(0));
        brought += u32::from(vd.place(wanted) == Ok(Some(Place::On(0))));
        focused += u32::from(other::foreground() == Some(wanted));
        flashed += u32::from(frames.iter().any(|f| f.counts[1] > 0));
        blinked += u32::from(frames.iter().any(|f| f.counts[0] == 0));
        if let Some(f) = frames.iter().find(|f| f.counts[2] > 0) {
            shown.push(f.time - start);
        }
    }
    if let Some(load) = &mut load {
        let _ = load.kill();
    }
    println!("{} of {samples}:", args[1..].join(" "));
    println!("  ended on desktop 1       {stayed}");
    println!("  window came along        {brought}");
    println!("  window has the focus     {focused}");
    println!("  desktop 2 was seen       {flashed}");
    println!("  desktop 1 disappeared    {blinked}");
    println!("  ms: we heard of it       {}", Stats(heard));
    println!("  ms: we had moved it      {}", Stats(moved));
    println!("  ms: Windows switched     {}", Stats(switched));
    println!("  ms: window on screen     {}", Stats(shown));
    drop(watch);
    vd.switch(0).unwrap();
    if created {
        vd.remove(1, 0).unwrap();
    }
}
