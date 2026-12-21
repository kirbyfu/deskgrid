//! The overview: every desktop of the grid at once, on every monitor, opened with Win+Tab.
//!
//! Each monitor shows its own grid of cells, one per desktop, with that monitor's windows on that
//! desktop in it. The windows are either spread out so that none hides another ([`Mode::Spread`],
//! the default) or shown where they really are ([`Mode::Real`]). Clicking, dragging and the arrow
//! keys act on them.
//!
//! This crate is the geometry and the behaviour, without Windows: the app's overview window feeds
//! [`Overview`] what it sees ([`Input`]) and what the user does, draws its [`Layout`], and carries
//! out the [`Outcome`]s. Everything is in physical pixels, in virtual-screen coordinates.

mod input;
pub mod layout;
pub mod moves;
pub mod nav;
mod overview;
mod spread;

pub use input::{Input, Mode, Monitor, Window};
pub use layout::{CellLayout, Hit, Layout, MonitorLayout, Tile};
pub use moves::Move;
pub use overview::{Drag, Key, Outcome, Overview};
