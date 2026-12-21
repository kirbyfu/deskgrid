//! Wallpaper spike: how long the wallpaper takes to change after a desktop switch, with Windows'
//! own per-desktop wallpaper and with one we draw ourselves. Run it with deskgrid stopped and
//! nothing else on desktops 1 and 2. See docs/spikes/wallpaper.md in the git history.
//!
//! - `tree`: Progman's window structure.
//! - `info`: each desktop's wallpaper.
//! - `native A B N [WAIT_MS]`: desktop 1 gets image A, desktop 2 image B, through Windows'
//!   per-desktop wallpaper; then N switches between them, each watched for WAIT_MS.
//! - `own A B N [WAIT_MS] [VARIANT]`: the same, but drawn by our own window behind the icons.
//! - `restore PATH`: every desktop's wallpaper back to PATH.

#[path = "../common/mod.rs"]
mod common;
mod own;
mod record;
mod shell;

use std::time::Duration;

use record::{Mask, Recorder, now, outcome};
use shell::Shell;
use windows::{
    Win32::{
        Foundation::{CloseHandle, FILETIME, HWND, LPARAM, RECT},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            ProcessStatus::{
                GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
            },
            Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
        },
        UI::WindowsAndMessaging::*,
    },
    core::{BOOL, w},
};

fn main() {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map(String::as_str);
    match arg(0) {
        Some("tree") => tree(),
        Some("info") => {
            let shell = Shell::connect().unwrap();
            for (i, d) in shell.desktops().unwrap().iter().enumerate() {
                println!("desktop {}: {:?}", i + 1, shell::wallpaper(d));
            }
        }
        Some("set") => {
            let shell = Shell::connect().unwrap();
            let d = &shell.desktops().unwrap()[arg(1).unwrap().parse::<usize>().unwrap() - 1];
            let t = now();
            println!(
                "{:?} in {:.1} ms",
                shell.set_wallpaper(d, arg(2).unwrap()),
                now() - t
            );
            println!("now {:?}", shell::wallpaper(d));
        }
        Some("global") => {
            // IDesktopWallpaper: what Settings uses; also ends Spotlight.
            use windows::Win32::{
                System::Com::{CLSCTX_ALL, CoCreateInstance},
                UI::Shell::*,
            };
            let dw: IDesktopWallpaper =
                unsafe { CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL) }.unwrap();
            let t = now();
            let r =
                unsafe { dw.SetWallpaper(None, &windows::core::HSTRING::from(arg(1).unwrap())) };
            println!("{r:?} in {:.1} ms", now() - t);
            if let Some(p) = arg(2) {
                let pos = match p {
                    "span" => DWPOS_SPAN,
                    "fit" => DWPOS_FIT,
                    "stretch" => DWPOS_STRETCH,
                    "center" => DWPOS_CENTER,
                    _ => DWPOS_FILL,
                };
                println!("position {:?}", unsafe { dw.SetPosition(pos) });
            }
        }
        Some("hold") => {
            // hold IMAGE VARIANT SECONDS: show our window with IMAGE, then tree, then wait.
            let own = own::Own::new(&[arg(1).unwrap()], arg(2).unwrap()).unwrap();
            std::thread::sleep(Duration::from_millis(500));
            tree();
            let _ = own.hwnd();
            std::thread::sleep(Duration::from_secs(arg(3).unwrap().parse().unwrap()));
        }
        Some("restore") => {
            let shell = Shell::connect().unwrap();
            for d in shell.desktops().unwrap() {
                shell.set_wallpaper(&d, arg(1).unwrap()).unwrap();
            }
            shell.set_wallpaper_all(arg(1).unwrap()).unwrap();
        }
        Some(mode @ ("native" | "own")) => {
            let n = arg(3).map_or(10, |s| s.parse().unwrap());
            let wait = arg(4).map_or(6000, |s| s.parse().unwrap());
            run(
                mode,
                arg(1).unwrap(),
                arg(2).unwrap(),
                n,
                wait,
                arg(5).unwrap_or("gdi"),
            );
        }
        _ => println!("usage: see the top of examples/wallpaper/main.rs"),
    }
}

fn class(hwnd: HWND) -> String {
    let mut buf = [0u16; 100];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..n])
}

fn describe(hwnd: HWND, depth: usize) {
    unsafe {
        let mut r = RECT::default();
        let _ = GetWindowRect(hwnd, &mut r);
        println!(
            "{:indent$}{:?} {} style {:08x} ex {:08x} visible {} ({},{} {}x{})",
            "",
            hwnd.0,
            class(hwnd),
            GetWindowLongW(hwnd, GWL_STYLE),
            GetWindowLongW(hwnd, GWL_EXSTYLE),
            IsWindowVisible(hwnd).as_bool(),
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            indent = depth * 2
        );
        let mut child = GetWindow(hwnd, GW_CHILD).ok();
        while let Some(c) = child {
            describe(c, depth + 1);
            child = GetWindow(c, GW_HWNDNEXT).ok();
        }
    }
}

fn tree() {
    unsafe {
        let progman = FindWindowW(w!("Progman"), None).unwrap();
        describe(progman, 0);
        extern "system" fn each(hwnd: HWND, _: LPARAM) -> BOOL {
            if class(hwnd) == "WorkerW" {
                describe(hwnd, 0);
            }
            true.into()
        }
        let _ = EnumWindows(Some(each), LPARAM(0));
    }
}

/// CPU time used so far, ms, and private bytes, MB.
fn usage(pid: u32) -> (f64, f64) {
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return (0.0, 0.0);
        };
        let (mut a, mut b, mut k, mut u) = Default::default();
        let _ = GetProcessTimes(p, &mut a, &mut b, &mut k, &mut u);
        let t =
            |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 1e4;
        let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
        let _ = GetProcessMemoryInfo(
            p,
            &mut m as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
            size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        );
        let _ = CloseHandle(p);
        (t(k) + t(u), m.PrivateUsage as f64 / 1048576.0)
    }
}

fn pids(name: &str) -> Vec<u32> {
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).unwrap();
        let mut e = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            let n = String::from_utf16_lossy(
                &e.szExeFile[..e.szExeFile.iter().position(|c| *c == 0).unwrap()],
            );
            if n.eq_ignore_ascii_case(name) {
                out.push(e.th32ProcessID);
            }
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

fn stats(name: &str, mut v: Vec<f64>) {
    if v.is_empty() {
        println!("{name}: no samples");
        return;
    }
    v.sort_by(f64::total_cmp);
    let q = |p: f64| v[((v.len() - 1) as f64 * p).round() as usize];
    println!(
        "{name}: median {:.0} / p95 {:.0} / max {:.0} ms ({} samples)",
        q(0.5),
        q(0.95),
        v[v.len() - 1],
        v.len()
    );
}

fn run(mode: &str, a: &str, b: &str, n: usize, wait: u64, variant: &str) {
    let shell = Shell::connect().unwrap();
    let desktops = shell.desktops().unwrap();
    let originals: Vec<_> = desktops[..2]
        .iter()
        .map(|d| shell::wallpaper(d).unwrap())
        .collect();
    println!("wallpapers before: {originals:?}");

    let mut own = None;
    if mode == "native" {
        shell.set_wallpaper(&desktops[0], a).unwrap();
        shell.set_wallpaper(&desktops[1], b).unwrap();
    } else if variant != "none" {
        let t = now();
        own = Some(own::Own::new(&[a, b], variant).unwrap());
        println!("prepared both images and the window in {:.0} ms", now() - t);
    }

    // One test window per desktop, at the same place, to time the windows' part of the switch.
    let win_rect = RECT {
        left: 440,
        top: 250,
        right: 840,
        bottom: 550,
    };
    let windows: Vec<HWND> = [0x30A030u32, 0x3060E0]
        .iter()
        .map(|c| {
            let c = *c;
            HWND(common::on_window_thread(move || {
                common::window("wallpaper spike", c, (440, 250), (400, 300))
                    .unwrap()
                    .0 as usize
            }) as _)
        })
        .collect();
    std::thread::sleep(Duration::from_millis(300));
    shell.switch(&desktops[0]).unwrap();
    shell.move_window(windows[0], &desktops[0]).unwrap();
    shell.move_window(windows[1], &desktops[1]).unwrap();

    let rec = Recorder::new();
    let switch = |to: usize, own: &Option<own::Own>| {
        let t = now();
        let after = std::env::args().any(|a| a == "after");
        if let Some(o) = own.as_ref().filter(|_| !after) {
            o.show(to);
        }
        shell.switch(&desktops[to]).unwrap();
        if let Some(o) = own.as_ref().filter(|_| after) {
            o.show(to);
        }
        now() - t
    };
    let mut refs = Vec::new();
    for to in [0, 1] {
        switch(to, &own);
        std::thread::sleep(Duration::from_millis(wait.max(3000) + 2000));
        refs.push(rec.last().expect("no frames"));
        rec.take();
    }
    let taskbar = RECT {
        left: 0,
        top: rec.rows as i32 * 4 - 60,
        right: 100000,
        bottom: 100000,
    };
    let paper = Mask::new(rec.cols, rec.rows, None, &[win_rect, taskbar]);
    let wins = Mask::new(rec.cols, rec.rows, Some(win_rect), &[]);
    println!(
        "references differ: wallpaper {:.0}%, windows {:.0}%",
        paper.differ(&refs[0], &refs[1]) * 100.0,
        wins.differ(&refs[0], &refs[1]) * 100.0
    );

    let watched: Vec<u32> = pids("explorer.exe")
        .into_iter()
        .chain(pids("dwm.exe"))
        .collect();
    let me = std::process::id();
    let before: Vec<_> = watched.iter().chain([&me]).map(|p| usage(*p)).collect();
    let (mut paper_done, mut win_done, mut calls) = (Vec::new(), Vec::new(), Vec::new());
    for i in 0..n {
        let to = (i + 1) % 2;
        std::thread::sleep(Duration::from_millis(200));
        rec.take();
        let t0 = now();
        calls.push(switch(to, &own));
        std::thread::sleep(Duration::from_millis(wait));
        let frames = rec.take();
        let p = outcome(&paper, &frames, t0, &refs[1 - to], &refs[to]);
        let w = outcome(&wins, &frames, t0, &refs[1 - to], &refs[to]);
        println!(
            "switch {i:2} to {}: windows {:>6} ms, wallpaper {:>6} ms; wallpaper frames old {} black {} mixed {} back-to-old {}; {} frames",
            to + 1,
            w.done.map_or("never".into(), |d| format!("{d:.0}")),
            p.done.map_or("never".into(), |d| format!("{d:.0}")),
            p.old_frames,
            p.black_frames,
            p.mixed_frames,
            p.regressions,
            frames.len()
        );
        if std::env::args().any(|a| a == "dump") {
            for f in &frames {
                println!(
                    "    {:7.1} paper {:?} new {:.3} old {:.3} bright {:.0}",
                    f.time - t0,
                    record::classify(&paper, &f.pixels, &refs[1 - to], &refs[to]),
                    paper.differ(&f.pixels, &refs[to]),
                    paper.differ(&f.pixels, &refs[1 - to]),
                    paper.brightness(&f.pixels)
                );
            }
        }
        paper_done.extend(p.done);
        win_done.extend(w.done);
    }
    let after: Vec<_> = watched.iter().chain([&me]).map(|p| usage(*p)).collect();
    stats("switch call", calls);
    {
        let mut v = std::mem::take(&mut *own::SHOW_US.lock().unwrap());
        v.sort_by(f64::total_cmp);
        if !v.is_empty() {
            println!(
                "our swap on its thread: median {:.0} / max {:.0} us",
                v[v.len() / 2],
                v[v.len() - 1]
            );
        }
    }
    stats("windows complete", win_done);
    stats("wallpaper complete", paper_done);
    for (i, p) in watched.iter().chain([&me]).enumerate() {
        let name = if *p == me {
            "spike".into()
        } else if i < watched.len() - pids("dwm.exe").len() {
            format!("explorer {p}")
        } else {
            format!("dwm {p}")
        };
        println!(
            "{name}: {:.1} ms CPU per switch, private {:.0} -> {:.0} MB",
            (after[i].0 - before[i].0) / n as f64,
            before[i].1,
            after[i].1
        );
    }

    drop(rec);
    if mode == "native" {
        for (d, p) in desktops.iter().zip(&originals) {
            shell.set_wallpaper(d, p).unwrap();
        }
    }
    drop(own);
    shell.switch(&desktops[0]).unwrap();
    for w in windows {
        unsafe {
            let _ = PostMessageW(Some(w), WM_CLOSE, Default::default(), Default::default());
        }
    }
    std::thread::sleep(Duration::from_millis(300));
}
