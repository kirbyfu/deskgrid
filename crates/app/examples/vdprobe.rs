//! Do the private desktop interfaces work on this build of Windows? Run it after a Windows update,
//! with deskgrid stopped. Calls everything in the `vd` module on a window of its own, reports the
//! notifications, and puts everything back.

mod common;

use std::{
    process::exit,
    sync::mpsc,
    time::{Duration, Instant},
};

use common::*;
use deskgrid_app::{
    system,
    vd::{self, Event, Place, Vd},
};
use windows::Win32::Foundation::HWND;

fn main() {
    let build = system::windows_build();
    println!("Windows build {build}");
    vd::init_thread().unwrap();
    let (tx, rx) = mpsc::channel();
    let start = Instant::now();
    let mut vd = match Vd::connect(
        build,
        Box::new(move |e| {
            let _ = tx.send(e);
        }),
    ) {
        Ok(vd) => vd,
        Err(e) => {
            println!("FAIL  {e}");
            exit(1);
        }
    };
    println!("connected in {:.1} ms", start.elapsed().as_secs_f64() * 1e3);

    let mut failed = 0;
    let mut check = |name: &str, ok: bool, events: Option<fn(&Event) -> bool>| {
        // Notifications come a little later.
        std::thread::sleep(Duration::from_millis(400));
        let seen: Vec<Event> = rx.try_iter().collect();
        let ok = ok && events.is_none_or(|wanted| seen.iter().any(wanted));
        println!(
            "{}  {name}: {} notifications",
            if ok { "ok  " } else { "FAIL" },
            seen.len()
        );
        failed += u32::from(!ok);
    };
    let list_changed: fn(&Event) -> bool = |e| *e == Event::ListChanged;
    let window_changed: fn(&Event) -> bool = |e| matches!(e, Event::WindowChanged(_));
    let current_changed: fn(&Event) -> bool = |e| matches!(e, Event::CurrentChanged(_));

    let (home, before) = (vd.current().unwrap(), vd.count());
    println!("{before} desktops, on {}", home + 1);
    let window = on_window_thread(|| {
        window("vdprobe", 0x3030C0, (100, 100), (400, 300))
            .unwrap()
            .0 as usize
    });
    let window = HWND(window as _);
    std::thread::sleep(Duration::from_millis(500));

    vd.create().unwrap();
    vd.refresh().unwrap();
    let new = before;
    check("create", vd.count() == before + 1, Some(list_changed));
    check("place", vd.place(window) == Ok(Some(Place::On(home))), None);
    vd.move_window(window, new).unwrap();
    check(
        "move",
        vd.place(window) == Ok(Some(Place::On(new))),
        Some(window_changed),
    );
    vd.switch(new).unwrap();
    check("switch", vd.current() == Ok(new), Some(current_changed));
    vd.set_pinned(window, true).unwrap();
    check("pin", vd.place(window) == Ok(Some(Place::Pinned)), None);
    vd.switch(home).unwrap();
    check(
        "switch back",
        vd.current() == Ok(home),
        Some(current_changed),
    );
    vd.set_pinned(window, false).unwrap();
    check("unpin", vd.place(window) == Ok(Some(Place::On(home))), None);

    let time = |name: &str, f: &mut dyn FnMut(&Vd, u32)| {
        let samples = (0..50)
            .map(|i| {
                std::thread::sleep(Duration::from_millis(20));
                let start = Instant::now();
                f(&vd, i);
                start.elapsed().as_secs_f64() * 1e6
            })
            .collect();
        println!("      {name}, us: {}", Stats(samples));
    };
    time("current", &mut |vd, _| drop(vd.current()));
    time("place", &mut |vd, _| drop(vd.place(window)));
    time("move", &mut |vd, i| {
        vd.move_window(window, if i % 2 == 0 { new } else { home })
            .unwrap()
    });
    time("pin or unpin", &mut |vd, i| {
        vd.set_pinned(window, i % 2 == 0).unwrap()
    });

    vd.remove(new, home).unwrap();
    vd.refresh().unwrap();
    check("remove", vd.count() == before, Some(list_changed));
    println!("{failed} failed");
    exit(i32::from(failed > 0));
}
