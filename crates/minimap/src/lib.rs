//! The minimap without the taskbar: how it looks ([`paint`]) and what the mouse does to it
//! ([`pointer`]). Platform-independent, so that both can be tested without Explorer.
//!
//! Runs inside Explorer on data that came over a pipe: nothing here may panic, whatever the input.

pub mod paint;
pub mod pointer;
pub mod trays;
