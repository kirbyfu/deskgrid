//! Turning picture files into pixels, on a thread of its own that ends when it is done.
//!
//! The file is read with the user's own rights (see [`user_files`]), then decoded with WIC from
//! memory, once per file however many monitors and desktops show it.

use std::{
    fs,
    io::{self, Read},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use deskgrid_core::{
    colour::Rgb,
    wallpaper::{self, Piece},
};
use windows::Win32::{
    Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, GUID_WICPixelFormat32bppRGBA,
        IWICBitmapSource, IWICImagingFactory, WICBitmapDitherTypeNone,
        WICBitmapInterpolationModeFant, WICBitmapInterpolationModeHighQualityCubic,
        WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand, WICRect,
    },
    System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx},
};

use crate::user_files;

/// Larger files are surely no pictures to put on a screen.
const MAX_FILE: u64 = 256 * 1024 * 1024;
/// Pixels, about 20000 x 20000.
const MAX_PIXELS: u64 = 400_000_000;
/// The box a thumbnail for the settings window fits in.
pub const THUMBNAIL: (u32, u32) = (256, 160);

/// Everything wanted from one file.
pub struct Job {
    pub path: String,
    pub pieces: Vec<Piece>,
    pub thumbnail: bool,
    pub previews: Vec<Preview>,
}

/// A piece at another size, for the overview's cells.
pub struct Preview {
    /// Whatever the caller knows it by.
    pub id: usize,
    pub piece: Piece,
    pub size: (u32, u32),
    /// Colour where the picture doesn't reach (`Fit::Fit` / `Fit::Center`), or black.
    pub fill: Option<Rgb>,
}

pub enum Done {
    /// Premultiplied BGRA, exactly the piece's size.
    Piece(Piece, Vec<u8>),
    /// RGBA, not premultiplied.
    Thumbnail {
        path: String,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        /// Of the picture itself.
        original: (u32, u32),
    },
    /// Premultiplied BGRA, the preview's size.
    Preview {
        id: usize,
        size: (u32, u32),
        pixels: Vec<u8>,
    },
    /// The file can't be shown, for people.
    Failed(String, String),
}

/// Works through `jobs` on a new thread, unless `cancel` is set meanwhile.
pub fn start(jobs: Vec<Job>, cancel: Arc<AtomicBool>, done: impl Fn(Done) + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name("wallpaper decoder".into())
        .spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            for job in jobs {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let path = job.path.clone();
                if let Err(why) = decode(job, &cancel, &done) {
                    log::warn!("wallpaper picture {path}: {why}");
                    done(Done::Failed(path, why));
                }
            }
        });
    if let Err(e) = spawned {
        log::error!("no thread to decode pictures: {e}");
    }
}

fn read(path: &str) -> Result<Vec<u8>, String> {
    if !Path::new(path).is_absolute() {
        return Err("not a full path".into());
    }
    let bytes = user_files::as_user(|| {
        let mut file = fs::File::open(path)?;
        if file.metadata()?.len() > MAX_FILE {
            return Err(io::Error::other("the file is too large"));
        }
        let mut bytes = Vec::new();
        file.by_ref().take(MAX_FILE + 1).read_to_end(&mut bytes)?;
        Ok(bytes)
    });
    bytes.map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => "the file isn't there".into(),
        io::ErrorKind::PermissionDenied => "you aren't allowed to read the file".into(),
        _ => e.to_string(),
    })
}

fn decode(job: Job, cancel: &AtomicBool, done: &impl Fn(Done)) -> Result<(), String> {
    let bytes = read(&job.path)?;
    let not_a_picture = |e: windows::core::Error| {
        // WINCODEC_ERR_COMPONENTNOTFOUND and WINCODEC_ERR_UNKNOWNIMAGEFORMAT: no decoder for it.
        if [0x88982F50_u32, 0x88982F07].contains(&(e.code().0 as u32)) {
            "not a picture Windows can read".to_owned()
        } else {
            format!("the picture can't be read ({e})")
        }
    };
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| e.to_string())?;
        let stream = wic.CreateStream().map_err(|e| e.to_string())?;
        stream
            .InitializeFromMemory(&bytes)
            .map_err(|e| e.to_string())?;
        let decoder = wic
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .map_err(not_a_picture)?;
        let frame = decoder.GetFrame(0).map_err(not_a_picture)?;
        let (mut w, mut h) = (0, 0);
        frame.GetSize(&mut w, &mut h).map_err(not_a_picture)?;
        if w == 0 || h == 0 {
            return Err("the picture is empty".into());
        }
        if u64::from(w) * u64::from(h) > MAX_PIXELS {
            return Err(format!("the picture is too large ({w} x {h})"));
        }
        let frame: IWICBitmapSource = frame.into();
        for piece in job.pieces {
            if cancel.load(Ordering::Relaxed) {
                return Ok(());
            }
            let pixels = render(&wic, &frame, &piece, piece.size(), (w, h), None);
            done(Done::Piece(piece, pixels.map_err(not_a_picture)?));
        }
        for preview in job.previews {
            if cancel.load(Ordering::Relaxed) {
                return Ok(());
            }
            let size = preview.size;
            let pixels = render(&wic, &frame, &preview.piece, size, (w, h), preview.fill);
            done(Done::Preview {
                id: preview.id,
                size,
                pixels: pixels.map_err(not_a_picture)?,
            });
        }
        if job.thumbnail {
            let (tw, th) = thumbnail_size((w, h));
            let scaler = wic.CreateBitmapScaler().map_err(not_a_picture)?;
            scaler
                .Initialize(&frame, tw, th, WICBitmapInterpolationModeFant)
                .map_err(not_a_picture)?;
            let rgba = convert(
                &wic,
                &scaler.into(),
                &GUID_WICPixelFormat32bppRGBA,
                None,
                (tw, th),
            )
            .map_err(not_a_picture)?;
            done(Done::Thumbnail {
                path: job.path,
                width: tw,
                height: th,
                rgba,
                original: (w, h),
            });
        }
    }
    Ok(())
}

/// The picture scaled to fit in [`THUMBNAIL`], never larger than it is.
fn thumbnail_size((w, h): (u32, u32)) -> (u32, u32) {
    let s = (f64::from(THUMBNAIL.0) / f64::from(w))
        .min(f64::from(THUMBNAIL.1) / f64::from(h))
        .min(1.0);
    (
        ((f64::from(w) * s).round() as u32).max(1),
        ((f64::from(h) * s).round() as u32).max(1),
    )
}

/// One monitor's picture, at `(w, h)`: `fill` (or black) where the picture doesn't reach.
unsafe fn render(
    wic: &IWICImagingFactory,
    frame: &IWICBitmapSource,
    piece: &Piece,
    (w, h): (u32, u32),
    image: (u32, u32),
    fill: Option<Rgb>,
) -> windows::core::Result<Vec<u8>> {
    let mut out = match fill {
        Some(Rgb(r, g, b)) => {
            let mut buf = vec![0u8; w as usize * h as usize * 4];
            for px in buf.as_chunks_mut::<4>().0 {
                *px = [b, g, r, 0xff];
            }
            buf
        }
        None => vec![0u8; w as usize * h as usize * 4],
    };
    let Some(draw) = wallpaper::draw_scaled(piece, image, (w, h)) else {
        return Ok(out);
    };
    unsafe {
        let source: IWICBitmapSource = if draw.scaled == image {
            frame.clone()
        } else {
            let scaler = wic.CreateBitmapScaler()?;
            scaler.Initialize(
                frame,
                draw.scaled.0,
                draw.scaled.1,
                WICBitmapInterpolationModeHighQualityCubic,
            )?;
            scaler.into()
        };
        let from = WICRect {
            X: draw.from.left,
            Y: draw.from.top,
            Width: draw.from.width() as i32,
            Height: draw.from.height() as i32,
        };
        let part = convert(
            wic,
            &source,
            &GUID_WICPixelFormat32bppPBGRA,
            Some(&from),
            (from.Width as u32, from.Height as u32),
        )?;
        // Into its place in the monitor's picture.
        let row = from.Width as usize * 4;
        let stride = w as usize * 4;
        for y in 0..from.Height as usize {
            let at = (draw.to.top as usize + y) * stride + draw.to.left as usize * 4;
            out[at..at + row].copy_from_slice(&part[y * row..(y + 1) * row]);
        }
        debug_assert!(draw.to.bottom as u32 <= h);
    }
    Ok(out)
}

unsafe fn convert(
    wic: &IWICImagingFactory,
    source: &IWICBitmapSource,
    format: &windows::core::GUID,
    rect: Option<&WICRect>,
    (w, h): (u32, u32),
) -> windows::core::Result<Vec<u8>> {
    unsafe {
        let converter = wic.CreateFormatConverter()?;
        converter.Initialize(
            source,
            format,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let mut pixels = vec![0u8; w as usize * h as usize * 4];
        converter.CopyPixels(
            rect.map(|r| r as *const _).unwrap_or(std::ptr::null()),
            w * 4,
            &mut pixels,
        )?;
        Ok(pixels)
    }
}
