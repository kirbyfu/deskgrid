//! What the overview shows: the monitors, the grid and the windows, as the app sees them.

use deskgrid_core::{Grid, Presence, Rect, WindowId};
use deskgrid_tracker::place;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Monitor {
    pub bounds: Rect,
    /// Without the taskbar.
    pub work: Rect,
    /// 1.0 at 96 DPI.
    pub scale: f32,
}

impl Monitor {
    /// The scale, within reason.
    pub(crate) fn factor(&self) -> f64 {
        match f64::from(self.scale) {
            s if s.is_finite() => s.clamp(0.5, 8.0),
            _ => 1.0,
        }
    }

    pub(crate) fn place(&self) -> place::Monitor {
        place::Monitor {
            bounds: self.bounds,
            work: self.work,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    pub id: WindowId,
    /// The visible frame. For a minimized window, where it is when restored.
    pub rect: Rect,
    pub presence: Presence,
    pub maximized: bool,
    pub minimized: bool,
}

/// How the windows are arranged in their cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Pushed apart until none hides another, each near its real place.
    #[default]
    Spread,
    /// Where they really are, in their real stacking order, like in the minimap.
    Real,
}

impl Mode {
    pub fn toggled(self) -> Self {
        match self {
            Self::Spread => Self::Real,
            Self::Real => Self::Spread,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Input {
    pub monitors: Vec<Monitor>,
    pub grid: Grid,
    pub current_desktop: u32,
    /// Topmost first: the ones the minimap shows, and the minimized ones too. A window shows on
    /// the monitor that shows most of it, in the cell of each desktop it's on. Only the desktops of
    /// the grid have cells.
    pub windows: Vec<Window>,
    /// The one that had the focus before the overview opened.
    pub focused: Option<WindowId>,
}

impl Input {
    pub fn window(&self, id: WindowId) -> Option<&Window> {
        self.windows.iter().find(|w| w.id == id)
    }

    /// The monitor whose grid shows the window.
    pub fn monitor_of(&self, window: &Window) -> Option<usize> {
        place::monitor_of(&window.rect, &self.place_monitors())
    }

    pub(crate) fn place_monitors(&self) -> Vec<place::Monitor> {
        self.monitors.iter().map(Monitor::place).collect()
    }
}
