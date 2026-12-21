//! Platform-independent logic for deskgrid.
//!
//! Desktops are identified by their **0-based** position in Windows' desktop list everywhere in
//! code. Only text people read or write (config keys, labels) counts from 1.

pub mod colour;
#[cfg(feature = "config")]
pub mod config;
pub mod crashguard;
pub mod desktops;
pub mod focus;
pub mod geom;
pub mod grid;
pub mod hotkey;
pub mod icon;
pub mod keys;
pub mod label;
pub mod membership;
pub mod minimap;
pub mod switch;
#[cfg(feature = "config")]
pub mod wallpaper;

pub use desktops::{DesktopMap, DesktopSet, Presence};
pub use geom::{Point, Rect};
pub use grid::{Direction, Grid};

/// A top-level window: its `HWND` widened to 64 bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WindowId(pub u64);
