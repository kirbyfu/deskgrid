//! Our layer: a window inside Explorer's desktop (Progman), just below the icons, with one
//! DirectComposition visual per monitor. A switch only changes what the visuals show, in one
//! commit, so all monitors change in the same frame. See `docs/spikes/wallpaper.md` in the git history.
//!
//! The [`Device`] and the pictures on it outlive the [`Window`], which goes with Explorer.

use std::sync::Once;

use deskgrid_core::wallpaper::Monitor;
use windows::{
    Win32::{
        Foundation::{HMODULE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP},
            Direct3D11::{
                D3D11_BOX, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice,
                ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
            },
            DirectComposition::{
                DCompositionCreateDevice, IDCompositionDevice, IDCompositionSurface,
                IDCompositionTarget, IDCompositionVisual,
            },
            Dxgi::{
                Common::{DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM},
                IDXGIDevice,
            },
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, FindWindowExW, FindWindowW, GWL_STYLE,
            GetWindowRect, HTTRANSPARENT, HWND_BOTTOM, IsWindow, RegisterClassW, SMTO_NORMAL,
            SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SendMessageTimeoutW, SetParent, SetWindowLongW,
            SetWindowPos, WM_NCHITTEST, WNDCLASSW, WS_CHILD, WS_CLIPSIBLINGS, WS_EX_NOACTIVATE,
            WS_EX_NOREDIRECTIONBITMAP, WS_EX_TRANSPARENT, WS_POPUP,
        },
    },
    core::{Error, IUnknown, Interface, Result, w},
};

/// The graphics card's side: kept across Explorer restarts and display changes.
pub struct Device {
    d3d: ID3D11Device,
    context: ID3D11DeviceContext,
    pub dcomp: IDCompositionDevice,
}

impl Device {
    pub fn new() -> Result<Self> {
        // Without a usable graphics driver, Windows' software one.
        Self::with(D3D_DRIVER_TYPE_HARDWARE).or_else(|e| {
            log::warn!("no hardware Direct3D for wallpapers ({e}), using WARP");
            Self::with(D3D_DRIVER_TYPE_WARP)
        })
    }

    fn with(driver: D3D_DRIVER_TYPE) -> Result<Self> {
        unsafe {
            let (mut d3d, mut context) = (None, None);
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d),
                None,
                Some(&mut context),
            )?;
            let missing = || Error::from(windows::Win32::Foundation::E_FAIL);
            let (d3d, context) = (d3d.ok_or_else(missing)?, context.ok_or_else(missing)?);
            let dxgi: IDXGIDevice = d3d.cast()?;
            let dcomp: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
            Ok(Self {
                d3d,
                context,
                dcomp,
            })
        }
    }

    /// After sleep, a driver update or a graphics card reset, everything has to be made anew.
    pub fn is_lost(&self) -> bool {
        unsafe {
            self.d3d.GetDeviceRemovedReason().is_err()
                || !self.dcomp.CheckDeviceState().is_ok_and(|ok| ok.as_bool())
        }
    }

    /// Opaque BGRA, `w` x `h`.
    pub fn surface(&self, (w, h): (u32, u32), pixels: &[u8]) -> Result<IDCompositionSurface> {
        unsafe {
            let surface = self.dcomp.CreateSurface(
                w,
                h,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_ALPHA_MODE_IGNORE,
            )?;
            let mut offset = POINT::default();
            let texture: ID3D11Texture2D = surface.BeginDraw(None, &mut offset)?;
            // Part of a larger texture, possibly.
            let area = D3D11_BOX {
                left: offset.x as u32,
                top: offset.y as u32,
                front: 0,
                right: offset.x as u32 + w,
                bottom: offset.y as u32 + h,
                back: 1,
            };
            self.context.UpdateSubresource(
                &texture,
                0,
                Some(&area),
                pixels.as_ptr().cast(),
                w * 4,
                0,
            );
            surface.EndDraw()?;
            Ok(surface)
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // DirectComposition and Direct3D free memory only once told; else it stays until the
        // process ends.
        unsafe {
            let _ = self.dcomp.Commit();
            let _ = self.dcomp.WaitForCommitCompletion();
            self.context.ClearState();
            self.context.Flush();
        }
    }
}

/// Explorer's side.
pub struct Window {
    hwnd: HWND,
    dcomp: IDCompositionDevice,
    target: IDCompositionTarget,
    /// One per monitor, in the order they were given.
    visuals: Vec<IDCompositionVisual>,
}

const CLASS: windows::core::PCWSTR = w!("deskgrid wallpaper");

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        // Clicks go to the desktop, as if we weren't there.
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

impl Window {
    /// To be created on a thread that keeps handling messages: Explorer sends some and waits.
    pub fn new(device: &Device, monitors: &[Monitor]) -> Result<Self> {
        unsafe {
            let instance = GetModuleHandleW(None)?.into();
            static REGISTER: Once = Once::new();
            REGISTER.call_once(|| {
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(wndproc),
                    hInstance: instance,
                    lpszClassName: CLASS,
                    ..Default::default()
                });
            });
            let progman = FindWindowW(w!("Progman"), None)?;
            // What wallpaper programs send. Explorer then draws its own wallpaper in a window of
            // its own, a WorkerW, which can go below ours. Without it ours doesn't show.
            let mut answer = 0;
            SendMessageTimeoutW(
                progman,
                0x052C,
                WPARAM(0xD),
                LPARAM(1),
                SMTO_NORMAL,
                1000,
                Some(&mut answer),
            );
            let mut area = RECT::default();
            GetWindowRect(progman, &mut area)?;
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                CLASS,
                w!(""),
                WS_POPUP,
                0,
                0,
                area.right - area.left,
                area.bottom - area.top,
                None,
                None,
                Some(instance),
                None,
            )?;
            let target = device
                .dcomp
                .CreateTargetForHwnd(hwnd, false)
                .inspect_err(|_| {
                    let _ = DestroyWindow(hwnd);
                })?;
            // From here on `window` destroys it on failure.
            let mut window = Self {
                hwnd,
                dcomp: device.dcomp.clone(),
                target,
                visuals: Vec::new(),
            };
            // Creating it with Progman as the parent fails across processes; moving it in works.
            SetWindowLongW(hwnd, GWL_STYLE, (WS_CHILD | WS_CLIPSIBLINGS).0 as i32);
            SetParent(hwnd, Some(progman))?;
            if let Ok(worker) = FindWindowExW(Some(progman), None, w!("WorkerW"), None) {
                let below = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
                let _ = SetWindowPos(worker, Some(HWND_BOTTOM), 0, 0, 0, 0, below);
            }
            // Just below the icons.
            let icons = FindWindowExW(Some(progman), None, w!("SHELLDLL_DefView"), None)?;
            SetWindowPos(
                hwnd,
                Some(icons),
                0,
                0,
                area.right - area.left,
                area.bottom - area.top,
                SWP_NOACTIVATE,
            )?;
            let root = device.dcomp.CreateVisual()?;
            window.target.SetRoot(&root)?;
            for m in monitors {
                let visual = device.dcomp.CreateVisual()?;
                visual.SetOffsetX2((m.rect.left - area.left) as f32)?;
                visual.SetOffsetY2((m.rect.top - area.top) as f32)?;
                root.AddVisual(&visual, true, None)?;
                window.visuals.push(visual);
            }
            let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::SW_SHOWNA,
            );
            Ok(window)
        }
    }

    /// Gone with Explorer.
    pub fn is_alive(&self) -> bool {
        unsafe { IsWindow(Some(self.hwnd)).as_bool() }
    }

    /// What each monitor shows; `None` lets Windows' own wallpaper through. Then committed.
    pub fn show(&self, device: &Device, shown: &[Option<&IDCompositionSurface>]) -> Result<()> {
        unsafe {
            for (i, visual) in self.visuals.iter().enumerate() {
                match shown.get(i).copied().flatten() {
                    Some(surface) => visual.SetContent(surface)?,
                    None => visual.SetContent(None::<&IUnknown>)?,
                }
            }
            device.dcomp.Commit()
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            // Lets go of the pictures; DirectComposition only does that on a commit.
            for visual in &self.visuals {
                let _ = visual.SetContent(None::<&IUnknown>);
            }
            let _ = self.target.SetRoot(None::<&IDCompositionVisual>);
            let _ = self.dcomp.Commit();
            // Fails harmlessly if Explorer took it along.
            let _ = DestroyWindow(self.hwnd);
        }
    }
}
