//! Records what reaches the screen, with DWM's own present times (Desktop Duplication).

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread,
};

use windows::{
    Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::*,
            Dxgi::{Common::*, *},
        },
        System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
    },
    core::{Interface, Result},
};

/// Milliseconds on the performance counter's clock, which DXGI also uses.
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

/// One composed frame: how many sampled pixels have each of the colours.
#[derive(Clone, Debug)]
pub struct Frame {
    /// When DWM presented it.
    pub time: f64,
    pub counts: Vec<u32>,
}

pub struct Watch {
    frames: Arc<Mutex<Vec<Frame>>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Watch {
    /// `colours` are 0xBBGGRR.
    pub fn new(colours: Vec<u32>) -> Self {
        let frames = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (f, s) = (frames.clone(), stop.clone());
        let thread = thread::spawn(move || {
            if let Err(e) = record(&colours, &f, &s) {
                println!("Desktop Duplication failed: {e}");
            }
        });
        Self {
            frames,
            stop,
            thread: Some(thread),
        }
    }

    /// The frames since the last call.
    pub fn take(&self) -> Vec<Frame> {
        std::mem::take(&mut self.frames.lock().unwrap())
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn record(colours: &[u32], frames: &Mutex<Vec<Frame>>, stop: &AtomicBool) -> Result<()> {
    // Frames are B8G8R8A8; colours are COLORREFs.
    let wanted: Vec<u32> = colours
        .iter()
        .map(|c| (c & 0xFF) << 16 | (c & 0xFF00) | (c >> 16 & 0xFF))
        .collect();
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
                let mut counts = vec![0; wanted.len()];
                for y in (0..mode.Height).step_by(4) {
                    let row = (map.pData as *const u8)
                        .add((y * map.RowPitch) as usize)
                        .cast::<u32>();
                    for x in (0..mode.Width as usize).step_by(4) {
                        let pixel = *row.add(x) & 0xFF_FFFF;
                        if let Some(i) = wanted.iter().position(|w| *w == pixel) {
                            counts[i] += 1;
                        }
                    }
                }
                context.Unmap(&staging, 0);
                frames.lock().unwrap().push(Frame {
                    time: ms(info.LastPresentTime),
                    counts,
                });
            }
            duplication.ReleaseFrame()?;
        }
    }
    Ok(())
}
