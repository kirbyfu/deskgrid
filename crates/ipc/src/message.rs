//! The messages and their encoding.

use std::{fmt, sync::Arc};

use deskgrid_core::colour::Rgb;
use deskgrid_core::minimap::{Background, MinimapSettings, Opacity, Size, Taskbars, Tint};
use deskgrid_core::{DesktopSet, Grid, Presence, Rect, WindowId};

use crate::wire::{DecodeError, Message, Reader, Wire, Writer};

/// Enough for 256x256, the largest icon Windows has.
pub const MAX_ICON_SIDE: u16 = 256;
/// Far more than anyone has; keeps garbage input from making the layout slow.
pub const MAX_MONITORS: usize = 64;

/// Chosen by the app. Windows with the same icon share an id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IconId(pub u32);

/// Square or not, at most [`MAX_ICON_SIDE`] on each side. The minimap shows it at 12 DIPs, so 32x32
/// is plenty. Cheap to clone.
#[derive(Clone, PartialEq, Eq)]
pub struct Icon {
    width: u16,
    height: u16,
    rgba: Arc<[u8]>,
}

impl Icon {
    /// `rgba` has straight (not premultiplied) alpha, rows from the top. `None` if its length
    /// doesn't match the size, or the size is zero or too large.
    pub fn new(width: u16, height: u16, rgba: Vec<u8>) -> Option<Self> {
        let side = 1..=MAX_ICON_SIDE;
        let valid = side.contains(&width)
            && side.contains(&height)
            && rgba.len() == usize::from(width) * usize::from(height) * 4;
        valid.then_some(Self {
            width,
            height,
            rgba: rgba.into(),
        })
    }

    /// Whether one is a clone of the other. Quicker than comparing the pixels.
    pub fn is_same(&self, other: &Icon) -> bool {
        Arc::ptr_eq(&self.rgba, &other.rgba)
    }

    pub fn width(&self) -> u16 {
        self.width
    }

    pub fn height(&self) -> u16 {
        self.height
    }

    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }
}

impl fmt::Debug for Icon {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Icon({}x{})", self.width, self.height)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    pub id: WindowId,
    /// In virtual-screen coordinates.
    pub rect: Rect,
    pub presence: Presence,
    pub minimized: bool,
    pub icon: Option<IconId>,
    /// Cut to [`MAX_TEXT`](crate::MAX_TEXT) bytes when sent.
    pub title: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Settings {
    pub grid: Grid,
    pub minimap: MinimapSettings,
}

/// Everything the minimap shows, apart from icon bitmaps.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct State {
    pub settings: Settings,
    pub current_desktop: u32,
    pub desktop_count: u32,
    /// In virtual-screen coordinates.
    pub monitors: Vec<Rect>,
    pub foreground: Option<WindowId>,
    /// Topmost first.
    pub windows: Vec<Window>,
}

/// From the app to the DLL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToTap {
    Hello {
        version: u32,
    },
    /// Replaces everything except the icons.
    Snapshot(State),
    /// Adds a window on top, or updates it without changing the stacking order.
    WindowUpsert(Window),
    WindowRemove(WindowId),
    /// All windows, topmost first.
    ZOrder(Vec<WindowId>),
    Foreground(Option<WindowId>),
    CurrentDesktop(u32),
    DesktopCount(u32),
    Monitors(Vec<Rect>),
    Settings(Settings),
    /// Sent once, before the first window that uses it.
    Icon(IconId, Icon),
    IconRemove(IconId),
    /// Remove the minimap from the taskbar, disconnect and unload.
    Shutdown,
    /// For testing the DLL, see its `test` module. Not used by the app.
    Test(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// The minimap is showing on this many taskbars.
    Attached { taskbars: u32 },
    /// Something worth a line in the app's log.
    Note(String),
    /// Something failed. If the DLL can't carry on without it, it disconnects.
    Error(String),
    /// Code in the DLL panicked, and the panic was caught. With `disabled` that happened too often:
    /// the DLL removes the minimap and disconnects.
    Crashed {
        count: u32,
        disabled: bool,
        details: String,
    },
}

/// From the DLL to the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToApp {
    Hello {
        version: u32,
        /// The Explorer process it runs in.
        pid: u32,
    },
    /// Clicked next to the windows. Also sent for the current desktop: the click gave the taskbar
    /// the focus.
    SwitchTo(u32),
    /// Clicked on a window: switch to the desktop of that cell, and focus the window.
    Activate {
        window: WindowId,
        desktop: u32,
    },
    /// Dropped on another cell: move it there and end its copies.
    MoveToDesktop {
        window: WindowId,
        desktop: u32,
    },
    /// Dragged within a cell: move its top-left corner here (virtual-screen coordinates).
    MoveOnScreen {
        window: WindowId,
        x: i32,
        y: i32,
    },
    /// A button went up without any of the above, as after Escape. The taskbar has got the focus
    /// nonetheless.
    Released,
    Status(Status),
}

impl Wire for WindowId {
    fn put(&self, w: &mut Writer) {
        self.0.put(w);
    }
    fn get(r: &mut Reader) -> Result<Self, DecodeError> {
        Ok(Self(Wire::get(r)?))
    }
}

impl Wire for IconId {
    fn put(&self, w: &mut Writer) {
        self.0.put(w);
    }
    fn get(r: &mut Reader) -> Result<Self, DecodeError> {
        Ok(Self(Wire::get(r)?))
    }
}

impl Wire for Rect {
    fn put(&self, w: &mut Writer) {
        for v in [self.left, self.top, self.right, self.bottom] {
            v.put(w);
        }
    }
    fn get(r: &mut Reader) -> Result<Self, DecodeError> {
        Ok(Self {
            left: Wire::get(r)?,
            top: Wire::get(r)?,
            right: Wire::get(r)?,
            bottom: Wire::get(r)?,
        })
    }
}

impl Wire for Presence {
    fn put(&self, w: &mut Writer) {
        match self {
            Self::Pinned => 0u8.put(w),
            Self::On(set) => {
                1u8.put(w);
                w.list(set.as_slice());
            }
        }
    }
    fn get(r: &mut Reader) -> Result<Self, DecodeError> {
        match u8::get(r)? {
            0 => Ok(Self::Pinned),
            1 => Ok(Self::On(
                Vec::<u32>::get(r)?.into_iter().collect::<DesktopSet>(),
            )),
            _ => Err(DecodeError::Invalid("presence")),
        }
    }
}

impl Wire for Icon {
    fn put(&self, w: &mut Writer) {
        self.width.put(w);
        self.height.put(w);
        w.bytes(&self.rgba);
    }
    fn get(r: &mut Reader) -> Result<Self, DecodeError> {
        let (width, height) = (u16::get(r)?, u16::get(r)?);
        let rgba = r.take(usize::from(width) * usize::from(height) * 4)?;
        Icon::new(width, height, rgba.to_vec()).ok_or(DecodeError::Invalid("icon size"))
    }
}

impl Wire for Window {
    fn put(&self, w: &mut Writer) {
        self.id.put(w);
        self.rect.put(w);
        self.presence.put(w);
        self.minimized.put(w);
        self.icon.put(w);
        self.title.put(w);
    }
    fn get(r: &mut Reader) -> Result<Self, DecodeError> {
        Ok(Self {
            id: Wire::get(r)?,
            rect: Wire::get(r)?,
            presence: Wire::get(r)?,
            minimized: Wire::get(r)?,
            icon: Wire::get(r)?,
            title: Wire::get(r)?,
        })
    }
}

impl Wire for Settings {
    fn put(&self, w: &mut Writer) {
        self.grid.rows().put(w);
        self.grid.cols().put(w);
        (self.minimap.taskbars == Taskbars::All).put(w);
        (self.minimap.tint == Tint::Neutral).put(w);
        self.minimap.size.percent().put(w);
        let (kind, Rgb(r, g, b)) = match self.minimap.background {
            Background::Taskbar => (0u8, Rgb(0, 0, 0)),
            Background::Classic => (1, Rgb(0, 0, 0)),
            Background::Colour(c) => (2, c),
        };
        for byte in [kind, r, g, b, self.minimap.opacity.percent()] {
            byte.put(w);
        }
    }
    fn get(r: &mut Reader) -> Result<Self, DecodeError> {
        Ok(Self {
            grid: Grid::new(Wire::get(r)?, Wire::get(r)?)
                .map_err(|_| DecodeError::Invalid("grid"))?,
            minimap: MinimapSettings {
                taskbars: match bool::get(r)? {
                    true => Taskbars::All,
                    false => Taskbars::Primary,
                },
                tint: match bool::get(r)? {
                    true => Tint::Neutral,
                    false => Tint::Soft,
                },
                size: Size::new(Wire::get(r)?).ok_or(DecodeError::Invalid("minimap size"))?,
                background: {
                    let (kind, r, g, b) = (u8::get(r)?, u8::get(r)?, u8::get(r)?, u8::get(r)?);
                    match kind {
                        0 => Background::Taskbar,
                        1 => Background::Classic,
                        2 => Background::Colour(Rgb(r, g, b)),
                        _ => return Err(DecodeError::Invalid("minimap background")),
                    }
                },
                opacity: Opacity::new(u8::get(r)?).ok_or(DecodeError::Invalid("opacity"))?,
            },
        })
    }
}

fn get_monitors(r: &mut Reader) -> Result<Vec<Rect>, DecodeError> {
    let monitors = Vec::get(r)?;
    if monitors.len() > MAX_MONITORS {
        return Err(DecodeError::Invalid("monitor count"));
    }
    Ok(monitors)
}

impl Wire for State {
    fn put(&self, w: &mut Writer) {
        self.settings.put(w);
        self.current_desktop.put(w);
        self.desktop_count.put(w);
        self.monitors.put(w);
        self.foreground.put(w);
        self.windows.put(w);
    }
    fn get(r: &mut Reader) -> Result<Self, DecodeError> {
        Ok(Self {
            settings: Wire::get(r)?,
            current_desktop: Wire::get(r)?,
            desktop_count: Wire::get(r)?,
            monitors: get_monitors(r)?,
            foreground: Wire::get(r)?,
            windows: Wire::get(r)?,
        })
    }
}

impl Wire for Status {
    fn put(&self, w: &mut Writer) {
        match self {
            Self::Attached { taskbars } => {
                0u8.put(w);
                taskbars.put(w);
            }
            Self::Error(text) => {
                1u8.put(w);
                text.put(w);
            }
            Self::Crashed {
                count,
                disabled,
                details,
            } => {
                2u8.put(w);
                count.put(w);
                disabled.put(w);
                details.put(w);
            }
            Self::Note(text) => {
                3u8.put(w);
                text.put(w);
            }
        }
    }
    fn get(r: &mut Reader) -> Result<Self, DecodeError> {
        Ok(match u8::get(r)? {
            0 => Self::Attached {
                taskbars: Wire::get(r)?,
            },
            1 => Self::Error(Wire::get(r)?),
            2 => Self::Crashed {
                count: Wire::get(r)?,
                disabled: Wire::get(r)?,
                details: Wire::get(r)?,
            },
            3 => Self::Note(Wire::get(r)?),
            _ => return Err(DecodeError::Invalid("status")),
        })
    }
}

impl Message for ToTap {}

impl Wire for ToTap {
    fn put(&self, w: &mut Writer) {
        match self {
            Self::Hello { version } => {
                0u8.put(w);
                version.put(w);
            }
            Self::Snapshot(state) => {
                1u8.put(w);
                state.put(w);
            }
            Self::WindowUpsert(window) => {
                2u8.put(w);
                window.put(w);
            }
            Self::WindowRemove(id) => {
                3u8.put(w);
                id.put(w);
            }
            Self::ZOrder(ids) => {
                4u8.put(w);
                ids.put(w);
            }
            Self::Foreground(id) => {
                5u8.put(w);
                id.put(w);
            }
            Self::CurrentDesktop(desktop) => {
                6u8.put(w);
                desktop.put(w);
            }
            Self::DesktopCount(count) => {
                7u8.put(w);
                count.put(w);
            }
            Self::Monitors(monitors) => {
                8u8.put(w);
                monitors.put(w);
            }
            Self::Settings(settings) => {
                9u8.put(w);
                settings.put(w);
            }
            Self::Icon(id, icon) => {
                10u8.put(w);
                id.put(w);
                icon.put(w);
            }
            Self::IconRemove(id) => {
                11u8.put(w);
                id.put(w);
            }
            Self::Shutdown => 12u8.put(w),
            Self::Test(text) => {
                13u8.put(w);
                text.put(w);
            }
        }
    }

    fn get(r: &mut Reader) -> Result<Self, DecodeError> {
        Ok(match u8::get(r)? {
            0 => {
                let version = Wire::get(r)?;
                r.skip_rest(); // a later version may say more
                Self::Hello { version }
            }
            1 => Self::Snapshot(Wire::get(r)?),
            2 => Self::WindowUpsert(Wire::get(r)?),
            3 => Self::WindowRemove(Wire::get(r)?),
            4 => Self::ZOrder(Wire::get(r)?),
            5 => Self::Foreground(Wire::get(r)?),
            6 => Self::CurrentDesktop(Wire::get(r)?),
            7 => Self::DesktopCount(Wire::get(r)?),
            8 => Self::Monitors(get_monitors(r)?),
            9 => Self::Settings(Wire::get(r)?),
            10 => Self::Icon(Wire::get(r)?, Wire::get(r)?),
            11 => Self::IconRemove(Wire::get(r)?),
            12 => Self::Shutdown,
            13 => Self::Test(Wire::get(r)?),
            tag => return Err(DecodeError::UnknownMessage(tag)),
        })
    }
}

impl Message for ToApp {}

impl Wire for ToApp {
    fn put(&self, w: &mut Writer) {
        match self {
            Self::Hello { version, pid } => {
                0u8.put(w);
                version.put(w);
                pid.put(w);
            }
            Self::SwitchTo(desktop) => {
                1u8.put(w);
                desktop.put(w);
            }
            Self::MoveToDesktop { window, desktop } => {
                2u8.put(w);
                window.put(w);
                desktop.put(w);
            }
            Self::MoveOnScreen { window, x, y } => {
                3u8.put(w);
                window.put(w);
                x.put(w);
                y.put(w);
            }
            Self::Status(status) => {
                4u8.put(w);
                status.put(w);
            }
            Self::Released => 5u8.put(w),
            Self::Activate { window, desktop } => {
                6u8.put(w);
                window.put(w);
                desktop.put(w);
            }
        }
    }

    fn get(r: &mut Reader) -> Result<Self, DecodeError> {
        Ok(match u8::get(r)? {
            0 => {
                let (version, pid) = (Wire::get(r)?, Wire::get(r)?);
                r.skip_rest();
                Self::Hello { version, pid }
            }
            1 => Self::SwitchTo(Wire::get(r)?),
            2 => Self::MoveToDesktop {
                window: Wire::get(r)?,
                desktop: Wire::get(r)?,
            },
            3 => Self::MoveOnScreen {
                window: Wire::get(r)?,
                x: Wire::get(r)?,
                y: Wire::get(r)?,
            },
            4 => Self::Status(Wire::get(r)?),
            5 => Self::Released,
            6 => Self::Activate {
                window: Wire::get(r)?,
                desktop: Wire::get(r)?,
            },
            tag => return Err(DecodeError::UnknownMessage(tag)),
        })
    }
}
