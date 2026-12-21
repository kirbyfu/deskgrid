//! Messages between `deskgrid.exe` and `deskgrid_tap.dll` (inside Explorer) over one named pipe.
//!
//! Each frame is a little-endian `u32` payload length, then the payload: a tag byte and the
//! message's fields. Encode with [`encode`], decode with [`Decoder`].
//!
//! Both sides say hello first. If the versions differ the DLL should stay idle until it's
//! replaced, so the hello messages must keep their encoding forever; everything else can change
//! along with [`PROTOCOL_VERSION`].
//!
//! The app then sends [`Mirror::replay`], followed by small diffs. Both sides keep a [`Mirror`]
//! that applies the same messages.
//!
//! Nothing here panics on bad input, since a panic would take Explorer down.

mod message;
mod mirror;
#[cfg(windows)]
pub mod pipe;
mod wire;

pub use message::{
    Icon, IconId, MAX_ICON_SIDE, MAX_MONITORS, Settings, State, Status, ToApp, ToTap, Window,
};
pub use mirror::{Mirror, Moved};
pub use wire::{DecodeError, Decoder, FrameTooLarge, MAX_FRAME, MAX_TEXT, Message, encode};

pub const PROTOCOL_VERSION: u32 = 3;
pub const PIPE_NAME: &str = r"\\.\pipe\deskgrid";
