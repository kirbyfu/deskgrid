//! Checks a running deskgrid with the default config, by pressing its hotkeys and looking at what
//! Windows did with a few test windows. Run it elevated and keep your hands off meanwhile.
//! Arguments: names of the checks to run (parts of them will do), or none for all.

mod common;

use std::{process::exit, time::Duration};

use common::*;
use deskgrid_app::{
    system,
    vd::{self, Place, Vd},
    window as other,
};
use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        GWLP_HWNDPARENT, SW_MINIMIZE, SW_SHOWNOACTIVATE, SetWindowLongPtrW, ShowWindowAsync,
    },
};

const NAMES: [&str; 4] = ["A", "B", "C", "D"];
const A: usize = 0;
const B: usize = 1;
const C: usize = 2;
const D: usize = 3;

struct Test {
    vd: Vd,
    windows: Vec<HWND>,
    failed: u32,
}

fn sleep(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

impl Test {
    fn check(&mut self, what: &str, ok: bool) {
        if !ok {
            self.failed += 1;
            println!("  FAIL  {what}: {}", self.state());
        }
    }

    fn state(&self) -> String {
        let places: Vec<String> = NAMES
            .iter()
            .zip(&self.windows)
            .map(|(n, w)| format!("{n} {:?}", self.vd.place(*w).ok().flatten()))
            .collect();
        let focus = other::foreground().map(|w| (title(w), other::class(w)));
        format!(
            "current {:?}, focus {focus:?}, {}",
            self.vd.current().ok(),
            places.join(", ")
        )
    }

    fn key(&self, hotkey: &str) {
        self.quick(hotkey);
        sleep(350);
    }

    fn quick(&self, hotkey: &str) {
        press(hotkey.parse().unwrap());
    }

    fn focus(&self, window: usize) {
        other::focus(self.windows[window]);
        sleep(80);
    }

    /// Puts the windows on these desktops, shown and unpinned, the first one topmost and focused
    /// last on its desktop, and goes to desktop 0.
    fn arrange(&mut self, places: [u32; 4]) {
        for w in &self.windows {
            let _ = unsafe { ShowWindowAsync(*w, SW_SHOWNOACTIVATE) };
            if self.vd.place(*w) == Ok(Some(Place::Pinned)) {
                self.vd.set_pinned(*w, false).unwrap();
            }
        }
        let last = places.iter().max().unwrap();
        for desktop in (0..=*last).rev() {
            let digit = desktop + 1;
            self.key(&format!("Ctrl+Alt+{digit}"));
            for i in (0..4).rev().filter(|i| places[*i] == desktop) {
                // Through deskgrid, so that copies end.
                if self.vd.place(self.windows[i]) != Ok(Some(Place::On(desktop))) {
                    self.vd.move_window(self.windows[i], desktop).unwrap();
                    sleep(60);
                }
                self.focus(i);
                self.key(&format!("Alt+{digit}"));
            }
        }
        let placed: Vec<_> = self.windows.iter().map(|w| self.vd.place(*w)).collect();
        for (i, p) in placed.into_iter().enumerate() {
            self.check("arrange", p == Ok(Some(Place::On(places[i]))));
        }
    }

    fn on(&mut self, what: &str, desktop: u32) {
        let ok = self.vd.current() == Ok(desktop);
        self.check(&format!("{what}: on desktop {desktop}"), ok);
    }

    fn focused(&mut self, what: &str, window: usize) {
        let ok = other::foreground() == Some(self.windows[window]);
        self.check(&format!("{what}: focus on {}", NAMES[window]), ok);
    }

    fn place(&mut self, what: &str, window: usize, place: Place) {
        let ok = self.vd.place(self.windows[window]) == Ok(Some(place));
        self.check(&format!("{what}: {} {place:?}", NAMES[window]), ok);
    }
}

fn switching(t: &mut Test) {
    t.arrange([0, 1, 2, 5]);
    for (key, to) in [
        ("Ctrl+Alt+Right", 1),
        ("Ctrl+Alt+Right", 2),
        ("Ctrl+Alt+Right", 0),
        ("Ctrl+Alt+Left", 2),
        ("Ctrl+Alt+Down", 5),
        ("Ctrl+Alt+Down", 2),
        ("Ctrl+Alt+Up", 5),
        ("Win+Ctrl+Left", 4),
        ("Win+Ctrl+Right", 5),
        ("Ctrl+Alt+1", 0),
        ("Ctrl+Alt+2", 1),
        ("Ctrl+Alt+3", 2),
        ("Ctrl+Alt+4", 3),
        ("Ctrl+Alt+5", 4),
        ("Ctrl+Alt+6", 5),
        ("Ctrl+Alt+6", 5),
        ("Ctrl+Alt+1", 0),
    ] {
        t.key(key);
        t.on(key, to);
    }
    let count = t.vd.count();
    for key in ["Win+Ctrl+D", "Win+Ctrl+F4"] {
        t.key(key);
        sleep(500);
        t.vd.refresh().unwrap();
        t.on(key, 0);
        let ok = t.vd.count() == count;
        t.check("desktop count unchanged", ok);
    }
    t.focused("nothing opened", A);
}

fn sending(t: &mut Test) {
    t.arrange([0, 0, 1, 1]);
    t.focus(A);
    t.key("Alt+2");
    t.on("sent", 0);
    t.place("sent", A, Place::On(1));
    t.focused("focus moves on", B);
    t.key("Alt+3");
    t.place("sent", B, Place::On(2));
    // Nothing to send.
    other::focus_wallpaper();
    sleep(80);
    t.key("Alt+3");
    t.key("Ctrl+Alt+2");
    t.focused("sent window wins over the last active", A);
    t.key("Ctrl+Alt+3");
    t.focused("sent window", B);
    t.key("Alt+3");
    t.place("sent to where it is", B, Place::On(2));
}

fn holding(t: &mut Test) {
    t.arrange([0, 0, 0, 0]);
    t.focus(A);
    let (alt, two) = (0x12, 0x32);
    send_keys(&[(alt, false), (two, false)]);
    for _ in 0..15 {
        sleep(33);
        send_keys(&[(two, false)]);
    }
    send_keys(&[(two, true), (alt, true)]);
    sleep(300);
    t.place("held Alt+2", A, Place::On(1));
    for w in [B, C, D] {
        t.place("held Alt+2", w, Place::On(0));
    }
}

fn memory(t: &mut Test) {
    t.arrange([0, 0, 1, 1]);
    t.focus(B);
    t.key("Ctrl+Alt+2");
    t.focus(D);
    t.key("Ctrl+Alt+1");
    t.focused("last active", B);
    t.key("Ctrl+Alt+2");
    t.focused("last active", D);
    let _ = unsafe { ShowWindowAsync(t.windows[D], SW_MINIMIZE) };
    sleep(400);
    t.key("Ctrl+Alt+1");
    t.key("Ctrl+Alt+2");
    t.focused("minimised one passed over", C);
    for _ in 0..3 {
        t.quick("Ctrl+Alt+1");
        sleep(60);
        t.quick("Ctrl+Alt+2");
        sleep(60);
    }
    t.key("Ctrl+Alt+1");
    t.focused("after quick switches", B);
}

fn taking_along(t: &mut Test) {
    t.arrange([0, 0, 1, 2]);
    t.focus(A);
    t.key("Ctrl+Alt+Shift+Right");
    t.on("taken along", 1);
    t.place("taken along", A, Place::On(1));
    t.focused("taken along", A);
    for gap in [0, 5, 20, 60] {
        for _ in 0..4 {
            t.quick("Ctrl+Alt+Shift+Right");
            sleep(gap);
        }
        sleep(400);
        let what = format!("four times, {gap} ms apart");
        t.on(&what, 2);
        t.place(&what, A, Place::On(2));
        t.focused(&what, A);
        t.key("Ctrl+Alt+Shift+Left");
        t.on("back", 1);
    }
    for gap in [0, 5, 20, 60] {
        t.quick("Ctrl+Alt+Shift+Right");
        sleep(gap);
        t.quick("Ctrl+Alt+Right");
        sleep(400);
        let what = format!("left behind after {gap} ms");
        t.on(&what, 0);
        t.place(&what, A, Place::On(2));
        t.focused(&what, B);
        t.key("Ctrl+Alt+3");
        t.focused("remembered where it was taken", A);
        t.key("Ctrl+Alt+Shift+Left");
    }
}

fn pinned(t: &mut Test) {
    t.arrange([0, 0, 1, 1]);
    t.vd.set_pinned(t.windows[A], true).unwrap();
    sleep(100);
    t.key("Ctrl+Alt+2");
    t.focus(D);
    t.key("Ctrl+Alt+1");
    t.focus(A);
    t.key("Ctrl+Alt+2");
    t.focused("remembered one beats the pinned one", D);
    t.focus(A);
    t.key("Ctrl+Alt+1");
    t.key("Ctrl+Alt+2");
    t.focused("pinned one remembered", A);
    t.key("Alt+3");
    t.place("sending unpins", A, Place::On(2));
}

fn dialogs(t: &mut Test) {
    t.arrange([0, 0, 1, 1]);
    // B becomes a dialog of A.
    unsafe { SetWindowLongPtrW(t.windows[B], GWLP_HWNDPARENT, t.windows[A].0 as isize) };
    sleep(100);
    t.focus(B);
    t.key("Alt+2");
    t.place("owner", A, Place::On(1));
    let hidden = other::is_cloaked(t.windows[B]);
    t.check("dialog went along", hidden);
    t.key("Ctrl+Alt+2");
    let shown = !other::is_cloaked(t.windows[B]);
    t.check("dialog is back", shown);
    t.focused("dialog", B);
    t.key("Ctrl+Alt+Shift+Right");
    t.place("taken along", A, Place::On(2));
    let shown = !other::is_cloaked(t.windows[B]);
    t.check("dialog taken along", shown);
    unsafe { SetWindowLongPtrW(t.windows[B], GWLP_HWNDPARENT, 0) };
    sleep(100);
}

fn closing(t: &mut Test) {
    t.arrange([0, 1, 2, 3]);
    t.vd.refresh().unwrap();
    t.vd.remove(1, 0).unwrap();
    sleep(700);
    t.vd.refresh().unwrap();
    let six = t.vd.count() == 6;
    t.check("closed desktop replaced", six);
    t.place("closed", B, Place::On(0));
    t.place("renumbered", C, Place::On(1));
    t.key("Ctrl+Alt+2");
    t.focused("renumbered", C);
    t.vd.remove(1, 0).unwrap();
    sleep(700);
    t.vd.refresh().unwrap();
    t.on("closed the current one", 0);
    t.key("Ctrl+Alt+Right");
    t.on("still works", 1);
    t.focused("renumbered", D);
}

fn copying(t: &mut Test) {
    t.arrange([0, 0, 1, 2]);
    t.focus(A);
    for _ in 0..2 {
        t.key("Alt+Shift+2");
        t.on("copied", 0);
        t.place("copied, no toggling", A, Place::On(0));
        t.focused("copied", A);
    }
    t.key("Ctrl+Alt+2");
    t.place("copy", A, Place::On(1));
    t.focused("the copy is the remembered window", A);
    t.focus(C);
    t.key("Ctrl+Alt+1");
    t.place("copy", A, Place::On(0));
    t.focused("copy", A);
    t.key("Ctrl+Alt+2");
    t.focused("remembered one beats the copy", C);
    t.key("Ctrl+Alt+3");
    t.place("not on this one", A, Place::On(1));
    t.focused("not on this one", D);
    t.key("Ctrl+Alt+1");
    t.place("from elsewhere", A, Place::On(0));
    t.focused("from elsewhere", A);
    t.key("Alt+Shift+3");
    for (key, desktop) in [("Ctrl+Alt+3", 2), ("Ctrl+Alt+2", 1), ("Ctrl+Alt+1", 0)] {
        t.key(key);
        t.place("three copies", A, Place::On(desktop));
    }
    t.key("Alt+2");
    t.place("sent", A, Place::On(1));
    t.focused("sent", B);
    for key in ["Ctrl+Alt+3", "Ctrl+Alt+1"] {
        t.key(key);
        t.place("sending ended the copies", A, Place::On(1));
    }
}

fn quick_copies(t: &mut Test) {
    t.arrange([0, 0, 1, 2]);
    t.focus(A);
    t.key("Alt+Shift+2");
    for gap in [0, 5, 20, 60, 120] {
        // Ends on 1, with A, then on 2, without it.
        for (round, keys) in [
            ["Ctrl+Alt+2", "Ctrl+Alt+1", "Ctrl+Alt+2"],
            ["Ctrl+Alt+1", "Ctrl+Alt+2", "Ctrl+Alt+3"],
            ["Ctrl+Alt+2", "Ctrl+Alt+3", "Ctrl+Alt+1"],
        ]
        .iter()
        .enumerate()
        {
            for key in keys {
                t.quick(key);
                sleep(gap);
            }
            sleep(400);
            let what = format!("{gap} ms apart, {}", keys.join(" "));
            let current = [1, 2, 0][round];
            t.on(&what, current);
            if current == 2 {
                let place = t.vd.place(t.windows[A]);
                let ok = matches!(place, Ok(Some(Place::On(0 | 1))));
                t.check(&what, ok);
                t.focused(&what, D);
            } else {
                t.place(&what, A, Place::On(current));
            }
        }
    }
}

fn moving_copies(t: &mut Test) {
    t.arrange([0, 0, 1, 2]);
    t.focus(A);
    t.key("Alt+Shift+3");
    t.key("Ctrl+Alt+Shift+Right");
    t.place("took a copy along", A, Place::On(1));
    t.focused("took a copy along", A);
    t.key("Ctrl+Alt+1");
    t.place("no longer here", A, Place::On(1));
    t.key("Ctrl+Alt+3");
    t.place("the other copy stayed", A, Place::On(2));

    // Like Task View does it.
    t.key("Ctrl+Alt+2");
    t.vd.move_window(t.windows[A], 3).unwrap();
    sleep(200);
    t.key("Ctrl+Alt+1");
    t.key("Ctrl+Alt+2");
    t.place("dragged away", A, Place::On(3));
    t.key("Ctrl+Alt+3");
    t.place("the other copy stayed", A, Place::On(2));
    sleep(1000); // Sooner, and without a click, it would be taken for Explorer's own doing.
    t.vd.switch(3).unwrap();
    sleep(300);
    t.place("followed a switch by others", A, Place::On(3));
    t.on("followed a switch by others", 3);
    t.focused("followed a switch by others", A);
    t.vd.switch(2).unwrap();
    sleep(300);
    t.place("followed back", A, Place::On(2));

    t.vd.refresh().unwrap();
    t.vd.remove(0, 1).unwrap();
    sleep(700);
    t.vd.refresh().unwrap();
    t.on("closed desktop 1", 1);
    t.place("renumbered", A, Place::On(1));
    t.key("Ctrl+Alt+3");
    t.place("renumbered copy", A, Place::On(2));
    t.vd.remove(2, 0).unwrap();
    sleep(700);
    t.vd.refresh().unwrap();
    t.place("closed the desktop it was on", A, Place::On(1));
}

fn pinning(t: &mut Test) {
    t.arrange([0, 0, 1, 2]);
    t.key("Ctrl+Alt+2");
    t.key("Ctrl+Alt+1");
    t.focus(A);
    t.key("Alt+Shift+2");
    for _ in 0..2 {
        t.key("Alt+Shift+0");
        t.place("pinned, no toggling", A, Place::Pinned);
    }
    t.key("Ctrl+Alt+3");
    t.place("stays pinned", A, Place::Pinned);
    t.focused("pinning isn't remembered elsewhere", D);
    t.focus(A);
    t.key("Alt+Shift+2");
    t.place("copying a pinned one changes nothing", A, Place::Pinned);
    t.key("Alt+3");
    t.place("sent here: unpinned", A, Place::On(2));
    t.key("Ctrl+Alt+2");
    t.place("no copies left", A, Place::On(2));
}

type Check = (&'static str, fn(&mut Test));

const CHECKS: &[Check] = &[
    ("switching", switching),
    ("sending", sending),
    ("holding", holding),
    ("memory", memory),
    ("taking-along", taking_along),
    ("pinned", pinned),
    ("dialogs", dialogs),
    ("closing", closing),
    ("copying", copying),
    ("quick-copies", quick_copies),
    ("moving-copies", moving_copies),
    ("pinning", pinning),
];

fn main() {
    let wanted: Vec<String> = std::env::args().skip(1).collect();
    vd::init_thread().unwrap();
    let vd = Vd::connect(system::windows_build(), Box::new(|_| {})).unwrap_or_else(|e| {
        println!("{e}");
        exit(1)
    });
    let windows = on_window_thread(|| {
        [0x2020D0, 0x20C020, 0xD06020, 0x20C0C0].map(|c| {
            let i = c as usize % 7;
            let at = (80 + 60 * i as i32, 60 + 40 * i as i32);
            window("", c, at, (420, 300)).unwrap().0 as usize
        })
    });
    let windows: Vec<HWND> = windows.iter().map(|w| HWND(*w as _)).collect();
    for (w, name) in windows.iter().zip(NAMES) {
        set_title(*w, name);
    }
    sleep(500);
    let mut test = Test {
        vd,
        windows,
        failed: 0,
    };
    for (name, check) in CHECKS {
        if wanted.is_empty() || wanted.iter().any(|w| name.contains(w.as_str())) {
            let before = test.failed;
            println!("{name}");
            check(&mut test);
            if test.failed == before {
                println!("  ok");
            }
        }
    }
    test.key("Ctrl+Alt+1");
    println!("{} failed", test.failed);
    exit(i32::from(test.failed > 0));
}
