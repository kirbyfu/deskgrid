//! Drives a running deskgrid with key presses and checks what Windows does. Run it elevated.
//!
//!   state                      desktops, current one, focused window and its place
//!   keys HOTKEY...             presses each, waits, prints the state (`wait=MS` changes the wait)
//!   storm ROUNDS PRESSES GAP [nowrap] [random] [windows [copies]] [load]
//!                              random switch hotkeys GAP ms apart (up to that with `random`); does
//!                              each round end on the right desktop? `windows` puts two on each,
//!                              `copies` copies three of them and checks where they end up,
//!                              `load` keeps every core busy, `hog` does so in the process that
//!                              owns the windows, which is harsher than real life
//!   latency SAMPLES [GAP]      key press to presented frame, with a coloured window on desktops
//!                              1 to 3; with GAP, of the second of two presses
//!   flicker SAMPLES [GAP] [external]
//!                              copies a window to desktop 2, switches to and fro; is it missing
//!                              from any frame? With GAP, two more switches that far apart first;
//!                              `external`: not through deskgrid
//!   apps                       send, take along and copy elevated, ordinary, packaged and UWP windows
//!   survive                    with a window copied to desktops 1 and 2, kills deskgrid during a
//!                              switch, waits for it to be started again, sees what is left
//!   place TITLE                where the windows with this in their title are
//!   dropped                    makes Windows drop the keyboard hook, checks that it comes back
//!   menus SAMPLES              does releasing Alt after a hotkey open the window's menu?
//!   hang                       window hotkeys pressed while Explorer hangs: do they act on the
//!                              window that had the focus, and not at all if it takes long?
//!   typing SECONDS             a text box with the German layout, shows what was typed; for AltGr
//!   idle SECONDS               deskgrid's CPU time and context switches meanwhile
//!   settings SAMPLES           from asking for the settings window to having it (light theme)
//!   close DESKTOP              closes it like a user would, windows go to the first

mod common;

use std::{
    process::exit,
    time::{Duration, Instant},
};

use common::{watch::*, *};
use deskgrid_app::{
    config, system,
    vd::{self, Vd},
    window as other,
};
use deskgrid_core::{Direction, hotkey::Slot};
use windows::Win32::Foundation::HWND;

fn burn() {
    // Ends by itself in case nobody does it.
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(180) {
        std::hint::spin_loop();
    }
}

fn sleep(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// xorshift: repeatable, and good enough to mash keys.
struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

fn state(vd: &mut Vd) -> String {
    vd.refresh().unwrap();
    let focus = other::foreground().map_or("nothing".into(), |w| {
        format!(
            "{:?} ({}) on {:?}",
            title(w),
            other::class(w),
            vd.place(w).ok().flatten()
        )
    });
    format!(
        "desktop {} of {}, focus: {focus}",
        vd.current().unwrap() + 1,
        vd.count()
    )
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    vd::init_thread().unwrap();
    let mut vd = Vd::connect(system::windows_build(), Box::new(|_| {})).unwrap_or_else(|e| {
        println!("{e}");
        exit(1)
    });
    match args[..] {
        ["state"] => println!("{}", state(&mut vd)),
        ["keys", ref keys @ ..] => {
            let mut wait = 500;
            println!("{}", state(&mut vd));
            for key in keys {
                if let Some(ms) = key.strip_prefix("wait=") {
                    wait = ms.parse().unwrap();
                    continue;
                }
                press(key.parse().unwrap());
                sleep(wait);
                println!("{key}: {}", state(&mut vd));
            }
        }
        ["storm", rounds, presses, gap, ref rest @ ..] => {
            // `load`: other processes keep every core busy. `hog`: the one that owns the windows.
            let cores = std::thread::available_parallelism().unwrap().get();
            let exe = std::env::current_exe().unwrap();
            let mut burners = Vec::new();
            if rest.contains(&"load") {
                let burner = || {
                    std::process::Command::new(&exe)
                        .arg("burn")
                        .spawn()
                        .unwrap()
                };
                burners = (0..cores).map(|_| burner()).collect();
            }
            if rest.contains(&"hog") {
                for _ in 0..cores {
                    std::thread::spawn(burn);
                }
            }
            let mut copies: Vec<(HWND, Vec<u32>)> = Vec::new();
            if rest.contains(&"windows") {
                let windows = on_window_thread(|| {
                    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11].map(|i| {
                        let at = (40 + i * 20, 20 + i * 15);
                        let colour = 0x0030_1080 + i as u32 * 0x1510;
                        window(&format!("storm {i}"), colour, at, (500, 400))
                            .unwrap()
                            .0 as usize
                    })
                });
                sleep(500);
                for (i, w) in windows.iter().enumerate() {
                    vd.move_window(HWND(*w as _), i as u32 % vd.count().min(6))
                        .unwrap();
                }
                sleep(500);
                if rest.contains(&"copies") {
                    for (i, on) in [(0, vec![0, 1, 3, 4]), (6, vec![0, 2]), (1, vec![1, 5])] {
                        let window = HWND(windows[i] as _);
                        press(format!("Ctrl+Alt+{}", on[0] + 1).parse().unwrap());
                        sleep(500);
                        other::focus(window);
                        sleep(200);
                        for desktop in &on[1..] {
                            press(format!("Alt+Shift+{}", desktop + 1).parse().unwrap());
                            sleep(100);
                        }
                        copies.push((window, on));
                    }
                }
            }
            let wrong = storm(
                &vd,
                &copies,
                rounds.parse().unwrap(),
                presses.parse().unwrap(),
                gap.parse().unwrap(),
                rest.contains(&"random"),
                !rest.contains(&"nowrap"),
            );
            for mut burner in burners {
                let _ = burner.kill();
            }
            exit(i32::from(wrong > 0));
        }
        ["burn"] => burn(),
        ["latency", samples] => latency(&vd, samples.parse().unwrap(), None),
        ["latency", samples, gap] => {
            latency(&vd, samples.parse().unwrap(), Some(gap.parse().unwrap()))
        }
        ["flicker", samples] => flicker(&vd, samples.parse().unwrap(), None, false),
        ["flicker", samples, "external"] => flicker(&vd, samples.parse().unwrap(), None, true),
        ["flicker", samples, gap] => flicker(
            &vd,
            samples.parse().unwrap(),
            Some(gap.parse().unwrap()),
            false,
        ),
        ["survive"] => survive(&vd),
        ["place", name] => {
            for w in other::all()
                .into_iter()
                .filter(|w| title(*w).contains(name))
            {
                println!("{:?}: {:?}", title(w), vd.place(w));
            }
        }
        ["dropped"] => dropped(&vd),
        ["menus", samples] => menus(samples.parse().unwrap()),
        ["hang"] => hang(&vd),
        ["typing", seconds] => typing(seconds.parse().unwrap()),
        ["idle", seconds] => idle(seconds.parse().unwrap()),
        ["apps"] => apps(&mut vd),
        ["settings", samples] => settings(samples.parse().unwrap()),
        ["close", desktop] => {
            vd.remove(desktop.parse::<u32>().unwrap() - 1, 0).unwrap();
            sleep(700);
            println!("{}", state(&mut vd));
        }
        _ => {
            println!("see the top of drive.rs for the arguments");
            exit(2);
        }
    }
}

/// Returns how many rounds ended on the wrong desktop.
fn storm(
    vd: &Vd,
    copies: &[(HWND, Vec<u32>)],
    rounds: u32,
    presses: u32,
    gap: u64,
    random: bool,
    wrap: bool,
) -> u32 {
    let config = config::load().config;
    let grid = config.grid.size;
    let slots: Vec<Slot> = Direction::ALL
        .map(Slot::Switch)
        .into_iter()
        .chain((0..grid.desktops()).map(Slot::JumpTo))
        .collect();
    let mut rng = Random(0x9E37_79B9_7F4A_7C15);
    let (mut wrong, mut misplaced) = (0, 0);
    let mut settled = Vec::new();
    for round in 0..rounds {
        let mut expected = vd.current().unwrap();
        let mut pressed = Vec::new();
        for _ in 0..presses {
            let slot = slots[rng.below(slots.len() as u64) as usize];
            expected = match slot {
                Slot::Switch(d) => grid.step(expected, d, wrap),
                Slot::JumpTo(d) => d,
                _ => unreachable!(),
            };
            press(
                config
                    .hotkeys
                    .get(slot)
                    .expect("all switch slots have hotkeys"),
            );
            pressed.push(slot.config_key());
            sleep(if random { rng.below(gap + 1) } else { gap });
        }
        // From the last press to the last time that the desktop was wrong.
        let start = Instant::now();
        let mut right_since = 0.0;
        while start.elapsed() < Duration::from_millis(700) {
            if vd.current() != Ok(expected) {
                right_since = start.elapsed().as_secs_f64() * 1e3;
            }
            sleep(2);
        }
        let current = vd.current().unwrap();
        settled.push(right_since);
        for (window, on) in copies {
            let ok = match vd.place(*window) {
                Ok(Some(vd::Place::On(at))) => {
                    at == current || on.contains(&at) && !on.contains(&current)
                }
                _ => false,
            };
            if !ok {
                misplaced += 1;
                println!(
                    "round {round}: on {}, a window copied to {on:?} (from 0) is {:?}",
                    current + 1,
                    vd.place(*window)
                );
            }
        }
        if current != expected {
            wrong += 1;
            println!(
                "round {round}: on {} instead of {} after {}",
                current + 1,
                expected + 1,
                pressed.join(" ")
            );
        }
    }
    println!("{wrong} of {rounds} rounds ended on the wrong desktop, {misplaced} copies misplaced");
    println!("settled after the last press, ms: {}", Stats(settled));
    wrong
}

fn latency(vd: &Vd, samples: u32, gap: Option<u64>) {
    const COLOURS: [u32; 3] = [0x2020D0, 0x20C020, 0xD06020];
    let config = config::load().config;
    let home = vd.current().unwrap();
    let windows = on_window_thread(|| {
        COLOURS.map(|c| {
            let name = format!("latency {c:06x}");
            window(&name, c, (200, 100), (700, 500)).unwrap().0 as usize
        })
    });
    sleep(500);
    for (i, w) in windows.iter().enumerate() {
        vd.move_window(HWND(*w as _), i as u32).unwrap();
    }
    let jump = |d: u32| press(config.hotkeys.get(Slot::JumpTo(d)).unwrap());
    let watch = Watch::new(COLOURS.to_vec());
    let mut times = Vec::new();
    let mut never = 0;
    jump(0);
    sleep(1000);
    for i in 0..samples {
        let (via, to) = ((i * 2 + 1) % 3, (i * 2 + 2) % 3);
        // Not in step with the display.
        sleep(400 + u64::from(i * 7 % 17));
        let to = match gap {
            Some(gap) => {
                jump(via);
                sleep(gap);
                to
            }
            None => (i + 1) % 3,
        };
        watch.take();
        let start = now();
        jump(to);
        sleep(400);
        let frames = watch.take();
        // Only the target's colour, from this frame on.
        let clean = |f: &Frame| {
            let counts = f.counts.iter().enumerate();
            counts
                .into_iter()
                .all(|(c, n)| (c == to as usize) == (*n > 0))
        };
        let first = frames.iter().rposition(|f| !clean(f)).map_or(0, |i| i + 1);
        match frames.get(first) {
            Some(frame) => times.push(frame.time - start),
            None => never += 1,
        }
    }
    println!("key press to presented frame, ms: {}", Stats(times));
    println!("never seen: {never}");
    vd.switch(home).unwrap();
}

fn settings(samples: u32) {
    use windows::Win32::{
        Foundation::{LPARAM, WPARAM},
        UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE},
    };
    let watch = Watch::new(vec![0xF3F3F3]);
    let open = || {
        let window = other::foreground()?;
        (title(window) == "deskgrid settings").then_some(window)
    };
    let (mut focused, mut seen, mut never) = (Vec::new(), Vec::new(), 0);
    sleep(500);
    for _ in 0..samples {
        watch.take();
        let start = now();
        deskgrid_app::install::open_settings_elsewhere(Duration::ZERO);
        while open().is_none() && now() - start < 3000.0 {
            sleep(1);
        }
        focused.push(now() - start);
        sleep(800);
        // Every 16th pixel is counted, and the window's margins alone are more than this.
        match watch.take().iter().find(|f| f.counts[0] > 4000) {
            Some(frame) => seen.push(frame.time - start),
            None => never += 1,
        }
        if let Some(window) = open() {
            unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) }.unwrap();
        }
        sleep(800);
    }
    println!("until it has the focus, ms: {}", Stats(focused));
    println!(
        "until it's on the screen, after Windows' fading in, ms: {}",
        Stats(seen)
    );
    println!("never seen: {never}");
}

fn apps(vd: &mut Vd) {
    let shell = |target: &'static str| ("explorer.exe", target);
    for (name, (exe, arg), wanted) in [
        ("elevated", ("charmap.exe", ""), "Character Map"),
        (
            "not elevated",
            shell("C:\\Windows\\System32\\winver.exe"),
            "About Windows",
        ),
        (
            "packaged",
            shell("shell:AppsFolder\\Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"),
            "Notepad",
        ),
        ("UWP", shell("ms-settings:about"), "Settings"),
        (
            "UWP",
            shell("shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"),
            "Calculator",
        ),
    ] {
        press("Ctrl+Alt+4".parse().unwrap());
        sleep(500);
        let mut command = std::process::Command::new(exe);
        if !arg.is_empty() {
            command.arg(arg);
        }
        #[allow(clippy::zombie_processes, reason = "on Windows there are none")]
        command.spawn().unwrap();
        let start = Instant::now();
        let window = loop {
            let found = other::focusable()
                .into_iter()
                .map(other::hwnd)
                .find(|w| title(*w).contains(wanted));
            if found.is_some() || start.elapsed() > Duration::from_secs(20) {
                break found;
            }
            sleep(100);
        };
        let Some(window) = window else {
            println!("{name} ({wanted}): no window appeared");
            continue;
        };
        sleep(1500);
        other::focus(window);
        sleep(300);
        let mut steps = Vec::new();
        for (key, desktop, place) in [
            ("Alt+5", 3, 4),
            ("Ctrl+Alt+5", 4, 4),
            ("Ctrl+Alt+Shift+Right", 5, 5),
            ("Ctrl+Alt+Shift+Up", 2, 2),
            ("Alt+Shift+1", 2, 2),
            ("Ctrl+Alt+1", 0, 0),
            ("Ctrl+Alt+3", 2, 2),
        ] {
            press(key.parse().unwrap());
            sleep(500);
            let focus = other::foreground().is_some_and(|w| title(w).contains(wanted));
            let ok = vd.current() == Ok(desktop)
                && vd.place(window) == Ok(Some(vd::Place::On(place)))
                && focus == (desktop == place);
            steps.push(format!(
                "{key} {}",
                if ok { "ok".into() } else { state(vd) }
            ));
        }
        println!("{name} ({wanted}): {}", steps.join(", "));
        unsafe {
            use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
            let _ = PostMessageW(
                Some(window),
                WM_CLOSE,
                Default::default(),
                Default::default(),
            );
        }
        sleep(500);
    }
}

/// Process id of deskgrid, and its threads with their names.
fn deskgrid_threads() -> (u32, Vec<(u32, String)>) {
    use windows::Win32::{
        Foundation::CloseHandle,
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32NextW, TH32CS_SNAPPROCESS,
                TH32CS_SNAPTHREAD, THREADENTRY32, Thread32Next,
            },
            Threading::{GetThreadDescription, OpenThread, THREAD_QUERY_LIMITED_INFORMATION},
        },
    };
    unsafe {
        let all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS | TH32CS_SNAPTHREAD, 0).unwrap();
        let mut process = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut pid = 0;
        while Process32NextW(all, &mut process).is_ok() {
            if String::from_utf16_lossy(&process.szExeFile).starts_with("deskgrid.exe") {
                pid = process.th32ProcessID;
            }
        }
        if pid == 0 {
            return (0, Vec::new());
        }
        let mut thread = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        let mut threads = Vec::new();
        while Thread32Next(all, &mut thread).is_ok() {
            if thread.th32OwnerProcessID == pid {
                let id = thread.th32ThreadID;
                let handle = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, false, id).unwrap();
                let name = GetThreadDescription(handle).map(|n| n.to_string().unwrap());
                let _ = CloseHandle(handle);
                threads.push((id, name.unwrap_or_default()));
            }
        }
        let _ = CloseHandle(all);
        (pid, threads)
    }
}

fn dropped(vd: &Vd) {
    use windows::Win32::System::Threading::{
        OpenThread, ResumeThread, SuspendThread, THREAD_SUSPEND_RESUME,
    };
    let (_, threads) = deskgrid_threads();
    let hook = threads
        .iter()
        .find(|t| t.1 == "hook")
        .expect("a hook thread")
        .0;
    let works = || {
        press("Ctrl+Alt+1".parse().unwrap());
        sleep(400);
        press("Ctrl+Alt+2".parse().unwrap());
        sleep(400);
        vd.current() == Ok(1)
    };
    println!("works before: {}", works());
    const F24: u16 = 0x87;
    let start = Instant::now();
    unsafe {
        let thread = OpenThread(THREAD_SUSPEND_RESUME, false, hook).unwrap();
        SuspendThread(thread);
        for _ in 0..15 {
            send_keys(&[(F24, false), (F24, true)]);
        }
        ResumeThread(thread);
    }
    println!(
        "hook thread was stopped for {:.1} s",
        start.elapsed().as_secs_f64()
    );
    sleep(1000);
    println!("works afterwards: {}", works());
    for _ in 0..3 {
        send_keys(&[(F24, false), (F24, true)]);
        sleep(50);
    }
    println!("works after a few more keys: {}", works());
}

fn idle(seconds: u64) {
    use windows::Win32::{
        Foundation::FILETIME,
        System::Threading::{
            GetProcessTimes, OpenProcess, OpenThread, PROCESS_QUERY_LIMITED_INFORMATION,
            THREAD_QUERY_LIMITED_INFORMATION,
        },
        System::WindowsProgramming::QueryThreadCycleTime,
    };
    let (pid, threads) = deskgrid_threads();
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.unwrap();
    let cpu_ms = || {
        let mut t = [FILETIME::default(); 4];
        let [a, b, kernel, user] = &mut t;
        unsafe { GetProcessTimes(process, a, b, kernel, user) }.unwrap();
        let ms = |t: &FILETIME| f64::from(t.dwLowDateTime) / 1e4;
        ms(kernel) + ms(user)
    };
    let cycles = || -> Vec<u64> {
        threads
            .iter()
            .map(|(id, _)| unsafe {
                let mut n = 0;
                let thread = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, false, *id).unwrap();
                let _ = QueryThreadCycleTime(thread, &mut n);
                n
            })
            .collect()
    };
    let before = (cpu_ms(), cycles());
    sleep(seconds * 1000);
    let after = (cpu_ms(), cycles());
    println!("{:.1} ms of CPU time in {seconds} s", after.0 - before.0);
    for ((b, a), (_, name)) in before.1.iter().zip(&after.1).zip(&threads) {
        println!("  {name:<10} {:>9} cycles", a - b);
    }
}

fn flicker(vd: &Vd, samples: u32, gap: Option<u64>, external: bool) {
    const COLOURS: [u32; 3] = [0x2020D0, 0x20C020, 0xD06020];
    let key = |key: &str| press(key.parse().unwrap());
    let windows = on_window_thread(|| {
        [0, 1, 2].map(|i| {
            let at = (40 + i as i32 * 400, 100);
            window("flicker", COLOURS[i], at, (380, 400)).unwrap().0 as usize
        })
    });
    let copied = HWND(windows[2] as _);
    key("Ctrl+Alt+1");
    sleep(600);
    for (w, to) in windows.iter().zip([0, 1, 0]) {
        vd.move_window(HWND(*w as _), to).unwrap();
    }
    sleep(400);
    other::focus(copied);
    sleep(200);
    key("Alt+Shift+2");
    sleep(400);
    let watch = Watch::new(COLOURS.to_vec());
    let to = |desktop: u32| {
        if external {
            vd.switch(desktop).unwrap();
        } else {
            key(["Ctrl+Alt+1", "Ctrl+Alt+2"][desktop as usize]);
        }
    };
    // Something has to change for a frame to arrive.
    to(1);
    sleep(500);
    to(0);
    sleep(700);
    let full = watch.take().last().expect("frames").counts[2];
    println!("the copied window has {full} sampled pixels");
    // The focused neighbour's shadow covers its edge.
    let enough = full * 95 / 100;
    let mut least = full;
    let (mut gaps, mut arrived, mut misplaced) = (Vec::new(), Vec::new(), 0);
    for i in 0..samples {
        let target = (i + 1) % 2;
        // Every other pair with the copied window focused, the rest with the one below.
        let focused = if i / 2 % 2 == 0 { 2 } else { (i % 2) as usize };
        other::focus(HWND(windows[focused] as _));
        sleep(300 + u64::from(i * 7 % 17));
        watch.take();
        let start = now();
        if let Some(gap) = gap {
            for desktop in [target, 1 - target] {
                to(desktop);
                sleep(gap);
            }
        }
        to(target);
        sleep(500);
        let frames = watch.take();
        least = frames.iter().map(|f| f.counts[2]).fold(least, u32::min);
        if let Some(gone) = frames.iter().position(|f| f.counts[2] < enough) {
            let back = frames[gone..].iter().find(|f| f.counts[2] >= enough);
            gaps.push(back.map_or(f64::NAN, |f| f.time - frames[gone].time));
        }
        if let Some(f) = frames.iter().find(|f| f.counts[target as usize] > 0) {
            arrived.push(f.time - start);
        }
        if vd.place(copied) != Ok(Some(vd::Place::On(target))) || vd.current() != Ok(target) {
            misplaced += 1;
        }
    }
    println!(
        "missing from a frame in {} of {samples} rounds, for ms: {}",
        gaps.len(),
        Stats(gaps)
    );
    println!("target presented after ms: {}", Stats(arrived));
    println!("least seen of the copied window: {least} pixels");
    println!("misplaced at the end: {misplaced}");
}

fn survive(vd: &Vd) {
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    let key = |key: &str| press(key.parse().unwrap());
    let windows = on_window_thread(|| {
        [0x2020D0, 0xD06020]
            .map(|c| window("survivor", c, (200, 100), (400, 400)).unwrap().0 as usize)
    });
    let [carried, copied] = windows.map(|w| HWND(w as _));
    let show = |when: &str| {
        println!(
            "{when}: current {:?}, copied {:?}, carried {:?}",
            vd.current(),
            vd.place(copied),
            vd.place(carried)
        );
    };
    let (pid, _) = deskgrid_threads();
    let process = unsafe { OpenProcess(PROCESS_TERMINATE, false, pid) }.unwrap();
    sleep(500);
    key("Ctrl+Alt+1");
    sleep(500);
    for w in [carried, copied] {
        vd.move_window(w, 0).unwrap();
    }
    sleep(300);
    other::focus(copied);
    sleep(200);
    key("Alt+Shift+2");
    sleep(200);
    other::focus(carried);
    sleep(200);
    show("before");
    key("Ctrl+Alt+Shift+Right");
    let start = Instant::now();
    while vd.place(copied) != Ok(Some(vd::Place::Pinned)) && start.elapsed().as_secs() < 2 {}
    unsafe { TerminateProcess(process, 1) }.unwrap();
    sleep(300);
    show("killed");
    while deskgrid_threads().0 == 0 || deskgrid_threads().0 == pid {
        sleep(200);
    }
    sleep(1500);
    show("started again");
    key("Ctrl+Alt+1");
    sleep(500);
    show("on desktop 1");
    key("Ctrl+Alt+2");
    sleep(500);
    show("on desktop 2");
}

fn menus(samples: u32) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GUI_INMENUMODE, GUITHREADINFO, GetGUIThreadInfo,
    };
    const ALT: u16 = 0x12;
    const ESC: u16 = 0x1b;
    press("Ctrl+Alt+1".parse().unwrap());
    sleep(500);
    let window = on_window_thread(|| {
        let window = window("menus", 0x0040_8040, (200, 100), (500, 300)).unwrap();
        window.0 as usize
    });
    other::focus(HWND(window as _));
    sleep(300);
    let open = || {
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        sleep(60);
        unsafe { GetGUIThreadInfo(0, &mut info) }.unwrap();
        let open = info.flags.contains(GUI_INMENUMODE);
        if open {
            send_keys(&[(ESC, false), (ESC, true)]);
            sleep(60);
        }
        open
    };
    send_keys(&[(ALT, false), (ALT, true)]);
    println!(
        "Alt alone: {}",
        if open() {
            "opens"
        } else {
            "doesn't open, so this test is no use"
        }
    );
    // To where the window is already, so that nothing happens.
    let hotkey = "Alt+1".parse().unwrap();
    let at_once = (0..samples).filter(|_| {
        press(hotkey);
        open()
    });
    println!("all keys at once: opened {} times", at_once.count());
    for gap in [0, 1, 5] {
        let opened = (0..samples).filter(|_| {
            for key in [(ALT, false), (0x31, false), (0x31, true), (ALT, true)] {
                send_keys(&[key]);
                if gap > 0 {
                    sleep(gap);
                }
            }
            open()
        });
        println!("{gap} ms apart: opened {} times", opened.count());
    }
}

fn hang(vd: &Vd) {
    use windows::{
        Win32::{
            Foundation::{CloseHandle, HANDLE},
            System::{
                LibraryLoader::{GetModuleHandleW, GetProcAddress},
                Threading::{OpenProcess, PROCESS_SUSPEND_RESUME},
            },
            UI::WindowsAndMessaging::{FindWindowW, SetForegroundWindow},
        },
        core::{PCSTR, s, w},
    };
    let ntdll = |name: PCSTR| unsafe {
        let f = GetProcAddress(GetModuleHandleW(w!("ntdll.dll")).unwrap(), name).unwrap();
        std::mem::transmute::<_, unsafe extern "system" fn(HANDLE) -> i32>(f)
    };
    let (suspend, resume) = (ntdll(s!("NtSuspendProcess")), ntdll(s!("NtResumeProcess")));
    let explorer = unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }.unwrap();
    let explorer = other::process(explorer);
    for (key, ms, acts) in [
        ("Alt+2", 250, true),
        ("Alt+2", 1500, false),
        ("Alt+Shift+2", 1500, false),
        ("Ctrl+Alt+Shift+Right", 1500, false),
        ("Ctrl+Alt+Right", 1000, true),
        ("Ctrl+Alt+Right", 3000, false),
    ] {
        press("Ctrl+Alt+1".parse().unwrap());
        sleep(600);
        let windows = on_window_thread(|| {
            [("hang a", 0x0040_8040), ("hang b", 0x0080_4040)]
                .map(|(name, c)| window(name, c, (200, 100), (500, 300)).unwrap().0 as usize)
        });
        let [a, b] = windows.map(|w| HWND(w as _));
        sleep(300);
        other::focus(a);
        sleep(200);
        unsafe {
            let process = OpenProcess(PROCESS_SUSPEND_RESUME, false, explorer).unwrap();
            suspend(process);
            // Keeps the engine busy, as otherwise it only gets stuck on the hotkey itself.
            press("Ctrl+Alt+1".parse().unwrap());
            press("Alt+1".parse().unwrap());
            sleep(50);
            press(key.parse().unwrap());
            sleep(50);
            let focused = SetForegroundWindow(b).as_bool();
            sleep(ms);
            resume(process);
            let _ = CloseHandle(process);
            if !focused {
                println!("the second window didn't get the focus");
            }
        }
        sleep(1200);
        println!(
            "{key}, {ms} ms: on desktop {}, pressed in {:?}, then focused {:?}; should {}",
            vd.current().unwrap() + 1,
            vd.place(a).unwrap(),
            vd.place(b).unwrap(),
            if acts { "act" } else { "do nothing" }
        );
        for w in [a, b] {
            let _ = unsafe {
                windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    Some(w),
                    windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                    Default::default(),
                    Default::default(),
                )
            };
        }
        sleep(300);
    }
}

fn typing(seconds: u64) {
    use windows::{
        Win32::{
            Foundation::{LPARAM, LRESULT, WPARAM},
            UI::{
                Input::KeyboardAndMouse::{KLF_ACTIVATE, LoadKeyboardLayoutW, SetFocus},
                WindowsAndMessaging::*,
            },
        },
        core::w,
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || unsafe {
        // Before deskgrid's, which swallows some.
        extern "system" fn hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            let key = unsafe { &*(lp.0 as *const KBDLLHOOKSTRUCT) };
            let up = key.flags.contains(LLKHF_UP);
            let way = if up { "up" } else { "down" };
            println!("  {:#x} scan code {:#x} {way}", key.vkCode, key.scanCode);
            unsafe { CallNextHookEx(None, code, wp, lp) }
        }
        SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), None, 0).unwrap();
        let edit = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            w!(""),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            200,
            100,
            500,
            300,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        other::focus(edit);
        let _ = SetFocus(Some(edit));
        LoadKeyboardLayoutW(w!("00000407"), KLF_ACTIVATE).unwrap();
        tx.send(edit.0 as usize).unwrap();
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
    let edit = HWND(rx.recv().unwrap() as _);
    sleep(seconds * 1000);
    println!("typed: {:?}", title(edit));
}
