//! Every composed frame, sampled on a grid (Desktop Duplication, with DWM's present times), and
//! how it compares to the steady state of each desktop.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread,
};

use windows::{
    Win32::{
        Foundation::{HMODULE, RECT},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::*,
            Dxgi::{Common::*, *},
        },
        System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
    },
    core::{Interface, Result},
};

/// Sample every STEP-th pixel in both directions.
pub const STEP: usize = 4;

pub fn now() -> f64 {
    let mut t = 0;
    unsafe { QueryPerformanceCounter(&mut t).unwrap() };
    ms(t)
}

fn ms(count: i64) -> f64 {
    let mut per_second = 0;
    unsafe { QueryPerformanceFrequency(&mut per_second).unwrap() };
    count as f64 * 1000.0 / per_second as f64
}

pub struct Frame {
    pub time: f64,
    /// RGB, row-major, `cols` per row.
    pub pixels: Vec<u8>,
}

pub struct Recorder {
    frames: Arc<Mutex<Vec<Frame>>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
    pub cols: usize,
    pub rows: usize,
}

impl Recorder {
    pub fn new() -> Self {
        let frames = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (f, s) = (frames.clone(), stop.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = thread::spawn(move || {
            if let Err(e) = record(&f, &s, &tx) {
                println!("Desktop Duplication failed: {e}");
                let _ = tx.send((0, 0));
            }
        });
        let (w, h) = rx.recv().unwrap();
        Self {
            frames,
            stop,
            thread: Some(thread),
            cols: w.div_ceil(STEP),
            rows: h.div_ceil(STEP),
        }
    }

    pub fn take(&self) -> Vec<Frame> {
        std::mem::take(&mut self.frames.lock().unwrap())
    }

    /// The last frame, as the steady state.
    pub fn last(&self) -> Option<Vec<u8>> {
        self.frames.lock().unwrap().last().map(|f| f.pixels.clone())
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn record(
    frames: &Mutex<Vec<Frame>>,
    stop: &AtomicBool,
    size: &std::sync::mpsc::Sender<(usize, usize)>,
) -> Result<()> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let adapter = factory.EnumAdapters1(0)?;
        let (mut device, mut context) = (None, None);
        D3D11CreateDevice(
            &adapter.cast::<IDXGIAdapter>()?,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
        let (device, context) = (device.unwrap(), context.unwrap());
        let output: IDXGIOutput1 = adapter.EnumOutputs(0)?.cast()?;
        let duplication = output.DuplicateOutput(&device)?;
        let mode = duplication.GetDesc().ModeDesc;
        let (w, h) = (mode.Width as usize, mode.Height as usize);
        let _ = size.send((w, h));
        let desc = D3D11_TEXTURE2D_DESC {
            Width: mode.Width,
            Height: mode.Height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let mut staging = None;
        device.CreateTexture2D(&desc, None, Some(&mut staging))?;
        let staging = staging.unwrap();
        while !stop.load(Relaxed) {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            match duplication.AcquireNextFrame(100, &mut info, &mut resource) {
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => continue,
                result => result?,
            }
            if info.LastPresentTime != 0 {
                let texture: ID3D11Texture2D = resource.unwrap().cast()?;
                context.CopyResource(&staging, &texture);
                let mut map = D3D11_MAPPED_SUBRESOURCE::default();
                context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
                let mut pixels = Vec::with_capacity(w.div_ceil(STEP) * h.div_ceil(STEP) * 3);
                for y in (0..h).step_by(STEP) {
                    let row = (map.pData as *const u8).add(y * map.RowPitch as usize);
                    for x in (0..w).step_by(STEP) {
                        let p = row.add(x * 4);
                        pixels.extend_from_slice(&[*p.add(2), *p.add(1), *p]);
                    }
                }
                context.Unmap(&staging, 0);
                frames.lock().unwrap().push(Frame {
                    time: ms(info.LastPresentTime),
                    pixels,
                });
            }
            duplication.ReleaseFrame()?;
        }
    }
    Ok(())
}

/// Which sampled pixels belong to a region.
pub struct Mask(pub Vec<bool>);

impl Mask {
    /// Sample points inside `inside` (if any) and outside every rect of `outside`.
    pub fn new(cols: usize, rows: usize, inside: Option<RECT>, outside: &[RECT]) -> Self {
        let mut m = Vec::with_capacity(cols * rows);
        for r in 0..rows {
            for c in 0..cols {
                let (x, y) = ((c * STEP) as i32, (r * STEP) as i32);
                let within =
                    |rc: &RECT| x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom;
                m.push(inside.as_ref().is_none_or(within) && !outside.iter().any(within));
            }
        }
        Self(m)
    }

    /// Share of the region's points that differ noticeably.
    pub fn differ(&self, a: &[u8], b: &[u8]) -> f64 {
        let (mut n, mut d) = (0u32, 0u32);
        for (i, on) in self.0.iter().enumerate() {
            if *on {
                n += 1;
                let p = &a[i * 3..i * 3 + 3];
                let q = &b[i * 3..i * 3 + 3];
                if p.iter().zip(q).any(|(x, y)| x.abs_diff(*y) > 24) {
                    d += 1;
                }
            }
        }
        d as f64 / n.max(1) as f64
    }

    pub fn brightness(&self, a: &[u8]) -> f64 {
        let (mut n, mut s) = (0u64, 0u64);
        for (i, on) in self.0.iter().enumerate() {
            if *on {
                n += 3;
                s += a[i * 3..i * 3 + 3].iter().map(|v| *v as u64).sum::<u64>();
            }
        }
        s as f64 / n.max(1) as f64
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Old,
    New,
    Black,
    Mixed,
}

pub fn classify(mask: &Mask, frame: &[u8], old: &[u8], new: &[u8]) -> State {
    const SAME: f64 = 0.01;
    if mask.differ(frame, new) < SAME {
        State::New
    } else if mask.differ(frame, old) < SAME {
        State::Old
    } else if mask.brightness(frame) < 12.0 {
        State::Black
    } else {
        State::Mixed
    }
}

/// What one switch looked like in a region.
#[derive(Default, Debug)]
pub struct Outcome {
    /// From the switch to the first frame after which the region stays new.
    pub done: Option<f64>,
    pub old_frames: u32,
    pub black_frames: u32,
    pub mixed_frames: u32,
    /// Frames that went back to old after something else was shown.
    pub regressions: u32,
}

pub fn outcome(mask: &Mask, frames: &[Frame], t0: f64, old: &[u8], new: &[u8]) -> Outcome {
    let mut o = Outcome::default();
    let mut last_not_new: Option<usize> = None;
    let mut seen_other = false;
    let states: Vec<State> = frames
        .iter()
        .map(|f| classify(mask, &f.pixels, old, new))
        .collect();
    for (i, s) in states.iter().enumerate() {
        match s {
            State::Old => {
                o.old_frames += 1;
                if seen_other {
                    o.regressions += 1;
                }
            }
            State::Black => o.black_frames += 1,
            State::Mixed => o.mixed_frames += 1,
            State::New => {}
        }
        if *s != State::Old {
            seen_other = true;
        }
        if *s != State::New {
            last_not_new = Some(i);
        }
    }
    let first_new = match last_not_new {
        None => 0,
        Some(i) => i + 1,
    };
    if first_new < frames.len() {
        o.done = Some(frames[first_new].time - t0);
    }
    o
}
