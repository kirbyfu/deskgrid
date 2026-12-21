//! Decides what the minimap is told about other programs' windows: which count as windows
//! ([`filter`]), what changed and when to pass it on ([`model`]), and where a window goes when it's
//! dragged in the minimap ([`place`]). Platform-independent; `crates/app/src/tracker` has the
//! Windows side.

pub mod filter;
pub mod model;
pub mod place;
