//! The tray icon, its menu and its notifications.

use std::cell::RefCell;

use deskgrid_core::{
    colour::Rgb,
    icon::{self, IconColours},
};
use windows::{
    Win32::{
        Foundation::{HWND, POINT},
        Graphics::Gdi::{CreateBitmap, DeleteObject},
        System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
        UI::{
            HiDpi::{GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi},
            Shell::{
                NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_WARNING, NIM_ADD,
                NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
            },
            WindowsAndMessaging::{
                AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu,
                FindWindowW, GetCursorPos, HICON, ICONINFO, MF_SEPARATOR, MF_STRING, PostMessageW,
                SM_CXSMICON, SetForegroundWindow, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
                TrackPopupMenu, WM_APP, WM_NULL,
            },
        },
    },
    core::{Result, w},
};

use crate::system::{Bitmap, copy_text};

/// Sent to the owner window; the mouse message is in `lparam`.
pub const WM_TRAY: u32 = WM_APP + 1;

const ICON_ID: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Settings,
    OpenConfigFolder,
    /// Only offered if it has been switched off.
    EnableMinimap,
    Quit,
}

const MENU: [Option<(Command, windows::core::PCWSTR)>; 5] = [
    Some((Command::Settings, w!("Settings"))),
    Some((Command::OpenConfigFolder, w!("Open config folder"))),
    Some((Command::EnableMinimap, w!("Turn the minimap back on"))),
    None,
    Some((Command::Quit, w!("Quit"))),
];

/// What the icon was drawn for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Look {
    size: u32,
    light_taskbar: bool,
}

impl Look {
    fn wanted() -> Self {
        unsafe {
            // The icon is shown at the taskbar's scaling, whatever monitor that's on.
            let dpi = FindWindowW(w!("Shell_TrayWnd"), None)
                .map(|taskbar| GetDpiForWindow(taskbar))
                .ok()
                .filter(|dpi| *dpi != 0)
                .unwrap_or_else(|| GetDpiForSystem());
            Self {
                size: GetSystemMetricsForDpi(SM_CXSMICON, dpi).max(16) as u32,
                light_taskbar: light_taskbar(),
            }
        }
    }

    fn draw(self) -> Result<HICON> {
        let cell = if self.light_taskbar {
            Rgb(0x50, 0x50, 0x50)
        } else {
            Rgb(0xD0, 0xD0, 0xD0)
        };
        let current = if self.light_taskbar {
            Rgb(0x00, 0x67, 0xC0)
        } else {
            Rgb(0x4C, 0xC2, 0xFF)
        };
        let size = self.size as i32;
        let mut colours = Bitmap::new(size, size)?;
        let drawn = icon::draw(self.size, IconColours { cell, current });
        for (to, from) in colours.pixels().iter_mut().zip(drawn) {
            *to = from.map_or(0, |Rgb(r, g, b)| u32::from_be_bytes([0xFF, r, g, b]));
        }
        unsafe {
            // Required, but unused for icons with an alpha channel. Rows are padded to 16 bits.
            let zeros = vec![0u8; (self.size.div_ceil(16) * 2 * self.size) as usize];
            let mask = CreateBitmap(size, size, 1, 1, Some(zeros.as_ptr().cast()));
            let info = ICONINFO {
                fIcon: true.into(),
                hbmMask: mask,
                hbmColor: colours.handle(),
                ..Default::default()
            };
            let icon = CreateIconIndirect(&info);
            let _ = DeleteObject(mask.into());
            icon
        }
    }
}

/// The taskbar's theme, which is separate from that of the apps. Dark unless told otherwise.
fn light_taskbar() -> bool {
    let mut value = 0u32;
    let mut size = size_of_val(&value) as u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    }
    .is_ok()
        && value != 0
}

pub struct Tray {
    owner: HWND,
    icon: Option<(Look, HICON)>,
    /// A notification, title and text, for when there is an icon again.
    waiting: RefCell<Option<(String, String)>>,
}

impl Tray {
    /// Call [`show`](Self::show) next.
    pub fn new(owner: HWND) -> Self {
        Self {
            owner,
            icon: None,
            waiting: RefCell::default(),
        }
    }

    fn data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.owner,
            uID: ICON_ID,
            ..Default::default()
        }
    }

    fn current_icon(&mut self) -> Result<HICON> {
        let look = Look::wanted();
        match self.icon {
            Some((drawn, icon)) if drawn == look => Ok(icon),
            old => {
                let icon = look.draw()?;
                self.icon = Some((look, icon));
                if let Some((_, old)) = old {
                    // The shell has its own copy.
                    let _ = unsafe { DestroyIcon(old) };
                }
                Ok(icon)
            }
        }
    }

    /// Adds the icon. Fails while there is no taskbar; `TaskbarCreated` is the cue to try again.
    pub fn show(&mut self) -> Result<()> {
        let mut data = self.data();
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        data.uCallbackMessage = WM_TRAY;
        data.hIcon = self.current_icon()?;
        copy_text(&mut data.szTip, "deskgrid");
        // Adding fails if it's still there, as when only the scaling has changed.
        let added = unsafe {
            Shell_NotifyIconW(NIM_ADD, &data).as_bool()
                || Shell_NotifyIconW(NIM_MODIFY, &data).as_bool()
        };
        if added {
            if let Some((title, text)) = self.waiting.take() {
                self.notify(&title, &text);
            }
            Ok(())
        } else {
            Err(windows::core::Error::from_thread())
        }
    }

    /// The theme or the scaling may have changed.
    pub fn refresh(&mut self) {
        if self.icon.is_some_and(|(drawn, _)| drawn != Look::wanted())
            && let Err(e) = self.show()
        {
            log::warn!("tray icon: {e}");
        }
    }

    /// While there is no taskbar it waits for the next one.
    pub fn notify(&self, title: &str, text: &str) {
        let mut data = self.data();
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = NIIF_WARNING;
        copy_text(&mut data.szInfoTitle, title);
        copy_text(&mut data.szInfo, text);
        if !unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) }.as_bool() {
            log::info!("the notification \"{title}\" has to wait for the taskbar");
            self.waiting.replace(Some((title.into(), text.into())));
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.data());
            if let Some((_, icon)) = self.icon {
                let _ = DestroyIcon(icon);
            }
        }
    }
}

/// Blocks until the menu closes, but goes on dispatching messages.
pub fn show_menu(owner: HWND, minimap_off: bool) -> Result<Option<Command>> {
    unsafe {
        let menu = CreatePopupMenu()?;
        for (i, item) in MENU.iter().enumerate() {
            match item {
                Some((Command::EnableMinimap, _)) if !minimap_off => {}
                Some((_, text)) => AppendMenuW(menu, MF_STRING, i + 1, *text)?,
                None => AppendMenuW(menu, MF_SEPARATOR, 0, None)?,
            }
        }
        let mut at = POINT::default();
        GetCursorPos(&mut at)?;
        // Without this the menu stays open when the user clicks elsewhere.
        let _ = SetForegroundWindow(owner);
        let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
        let picked = TrackPopupMenu(menu, flags, at.x, at.y, None, owner, None);
        // Documented as needed for the menu to open again right away.
        let _ = PostMessageW(Some(owner), WM_NULL, Default::default(), Default::default());
        DestroyMenu(menu)?;
        Ok((picked.0 as usize)
            .checked_sub(1)
            .and_then(|i| MENU.get(i).copied().flatten())
            .map(|(command, _)| command))
    }
}
