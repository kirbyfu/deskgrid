//! Framing and primitive encoding.

use std::fmt;
use std::marker::PhantomData;

/// Largest payload. A snapshot of 3000 windows with long titles still fits.
pub const MAX_FRAME: usize = 4 * 1024 * 1024;
/// Longer strings are cut to this many bytes when sent.
pub const MAX_TEXT: usize = 1024;

const HEADER: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    /// The message ended early.
    Truncated,
    /// Bytes left over after the message.
    TrailingBytes,
    UnknownMessage(u8),
    /// The named field has an impossible value.
    Invalid(&'static str),
    /// The stream can't be followed beyond this point.
    FrameTooLarge(u32),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => write!(f, "message ended early"),
            Self::TrailingBytes => write!(f, "unexpected bytes after the message"),
            Self::UnknownMessage(tag) => write!(f, "unknown message type {tag}"),
            Self::Invalid(what) => write!(f, "invalid {what}"),
            Self::FrameTooLarge(len) => write!(f, "message of {len} bytes is too large"),
        }
    }
}

impl std::error::Error for DecodeError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameTooLarge(pub usize);

impl fmt::Display for FrameTooLarge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "message of {} bytes is too large to send", self.0)
    }
}

impl std::error::Error for FrameTooLarge {}

pub struct Writer(Vec<u8>);

impl Writer {
    pub fn bytes(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }

    pub fn list<T: Wire>(&mut self, items: &[T]) {
        (items.len() as u32).put(self);
        for item in items {
            item.put(self);
        }
    }
}

pub struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    pub fn take(&mut self, len: usize) -> Result<&'a [u8], DecodeError> {
        let (taken, rest) = self.0.split_at_checked(len).ok_or(DecodeError::Truncated)?;
        self.0 = rest;
        Ok(taken)
    }

    pub fn skip_rest(&mut self) {
        self.0 = &[];
    }
}

pub trait Wire: Sized {
    fn put(&self, w: &mut Writer);
    fn get(r: &mut Reader) -> Result<Self, DecodeError>;
}

/// A complete message, as opposed to a part of one: [`ToTap`](crate::ToTap) or
/// [`ToApp`](crate::ToApp).
#[allow(private_bounds)]
pub trait Message: Wire {}

macro_rules! wire_int {
    ($($t:ty),*) => {$(
        impl Wire for $t {
            fn put(&self, w: &mut Writer) {
                w.bytes(&self.to_le_bytes());
            }
            fn get(r: &mut Reader) -> Result<Self, DecodeError> {
                let bytes = r.take(size_of::<$t>())?;
                Ok(Self::from_le_bytes(
                    bytes.try_into().map_err(|_| DecodeError::Truncated)?,
                ))
            }
        }
    )*};
}
wire_int!(u8, u16, u32, u64, i32);

impl Wire for bool {
    fn put(&self, w: &mut Writer) {
        u8::from(*self).put(w);
    }
    fn get(r: &mut Reader) -> Result<Self, DecodeError> {
        match u8::get(r)? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(DecodeError::Invalid("flag")),
        }
    }
}

impl<T: Wire> Wire for Option<T> {
    fn put(&self, w: &mut Writer) {
        self.is_some().put(w);
        if let Some(v) = self {
            v.put(w);
        }
    }
    fn get(r: &mut Reader) -> Result<Self, DecodeError> {
        bool::get(r)?.then(|| T::get(r)).transpose()
    }
}

impl Wire for String {
    fn put(&self, w: &mut Writer) {
        let text = &self[..self.floor_char_boundary(MAX_TEXT)];
        (text.len() as u16).put(w);
        w.bytes(text.as_bytes());
    }
    fn get(r: &mut Reader) -> Result<Self, DecodeError> {
        let len = u16::get(r)?;
        let bytes = r.take(len.into())?;
        String::from_utf8(bytes.to_vec()).map_err(|_| DecodeError::Invalid("text"))
    }
}

impl<T: Wire> Wire for Vec<T> {
    fn put(&self, w: &mut Writer) {
        w.list(self);
    }
    fn get(r: &mut Reader) -> Result<Self, DecodeError> {
        // Not preallocated: the count can't be trusted, the bytes run out soon enough.
        (0..u32::get(r)?).map(|_| T::get(r)).collect()
    }
}

/// The message as one frame, ready to write to the pipe.
pub fn encode<M: Message>(message: &M) -> Result<Vec<u8>, FrameTooLarge> {
    let mut w = Writer(vec![0; HEADER]);
    message.put(&mut w);
    let mut frame = w.0;
    let len = frame.len() - HEADER;
    if len > MAX_FRAME {
        return Err(FrameTooLarge(len));
    }
    frame[..HEADER].copy_from_slice(&(len as u32).to_le_bytes());
    Ok(frame)
}

/// Turns chunks of bytes, split anywhere, back into messages.
///
/// [`push`](Self::push) whatever was read, then call [`next`](Self::next) until it returns `None`.
/// After most errors decoding can go on with the next message. After
/// [`FrameTooLarge`](DecodeError::FrameTooLarge) the rest of the stream is ignored: reconnect with
/// a new decoder.
pub struct Decoder<M> {
    buffer: Vec<u8>,
    /// How much of `buffer` is already decoded.
    consumed: usize,
    broken: bool,
    message: PhantomData<M>,
}

impl<M: Message> Default for Decoder<M> {
    fn default() -> Self {
        Self::new()
    }
}

impl<M: Message> Decoder<M> {
    pub fn new() -> Self {
        Self {
            buffer: Vec::new(),
            consumed: 0,
            broken: false,
            message: PhantomData,
        }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        if self.broken {
            return;
        }
        self.buffer.drain(..self.consumed);
        self.consumed = 0;
        self.buffer.extend_from_slice(bytes);
    }

    /// The next complete message, or `None` if more bytes are needed.
    #[allow(clippy::should_implement_trait)] // `None` isn't the end
    pub fn next(&mut self) -> Option<Result<M, DecodeError>> {
        let pending = self.buffer.get(self.consumed..)?;
        let (header, rest) = pending.split_first_chunk::<HEADER>()?;
        let len = u32::from_le_bytes(*header);
        if len as usize > MAX_FRAME {
            self.broken = true;
            self.buffer = Vec::new();
            self.consumed = 0;
            return Some(Err(DecodeError::FrameTooLarge(len)));
        }
        let mut reader = Reader(rest.get(..len as usize)?);
        self.consumed += HEADER + len as usize;
        let message = M::get(&mut reader);
        Some(match message {
            Ok(_) if !reader.0.is_empty() => Err(DecodeError::TrailingBytes),
            other => other,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Icon, IconId, Settings, State, Status, ToApp, ToTap, Window};
    use deskgrid_core::colour::Rgb;
    use deskgrid_core::minimap::{Background, MinimapSettings, Opacity, Size, Taskbars, Tint};
    use deskgrid_core::{Grid, Presence, Rect, WindowId};

    fn window(id: u64, title: &str) -> Window {
        Window {
            id: WindowId(id),
            rect: Rect::new(-1920, -8, 5, 1080),
            presence: Presence::On([4, 1].into_iter().collect()),
            minimized: true,
            icon: Some(IconId(9)),
            title: title.into(),
        }
    }

    fn to_tap() -> Vec<ToTap> {
        let settings = Settings {
            grid: Grid::new(3, 4).unwrap(),
            minimap: MinimapSettings {
                taskbars: Taskbars::All,
                tint: Tint::Neutral,
                size: Size::new(150).unwrap(),
                background: Background::Colour(Rgb(1, 2, 3)),
                opacity: Opacity::new(40).unwrap(),
            },
        };
        let pinned = Window {
            presence: Presence::Pinned,
            icon: None,
            ..window(u64::MAX, "")
        };
        vec![
            ToTap::Hello { version: 7 },
            ToTap::Icon(IconId(9), Icon::new(2, 1, (0..8).collect()).unwrap()),
            ToTap::Snapshot(State {
                settings,
                current_desktop: 3,
                desktop_count: 13,
                monitors: vec![Rect::new(-1920, 0, 0, 1080), Rect::new(0, 0, 2560, 1440)],
                foreground: Some(WindowId(1)),
                windows: vec![window(1, "Grüße – 日本"), pinned],
            }),
            ToTap::WindowUpsert(window(2, "a")),
            ToTap::WindowRemove(WindowId(2)),
            ToTap::ZOrder(vec![WindowId(3), WindowId(1)]),
            ToTap::Foreground(None),
            ToTap::CurrentDesktop(1),
            ToTap::DesktopCount(6),
            ToTap::Monitors(vec![]),
            ToTap::Settings(settings),
            ToTap::IconRemove(IconId(9)),
            ToTap::Shutdown,
            ToTap::Test("panic".into()),
        ]
    }

    fn to_app() -> Vec<ToApp> {
        let window = WindowId(5);
        vec![
            ToApp::Hello { version: 1, pid: 4 },
            ToApp::SwitchTo(2),
            ToApp::MoveToDesktop { window, desktop: 3 },
            ToApp::MoveOnScreen {
                window,
                x: -300,
                y: 20,
            },
            ToApp::Released,
            ToApp::Activate { window, desktop: 4 },
            ToApp::Status(Status::Attached { taskbars: 2 }),
            ToApp::Status(Status::Error("no tray".into())),
            ToApp::Status(Status::Note("inserted".into())),
            ToApp::Status(Status::Crashed {
                count: 3,
                disabled: true,
                details: "0xc0000005".into(),
            }),
        ]
    }

    fn drain<M: Message>(d: &mut Decoder<M>) -> Vec<Result<M, DecodeError>> {
        std::iter::from_fn(|| d.next()).collect()
    }

    fn check_round_trip<M: Message + PartialEq + fmt::Debug>(messages: Vec<M>) {
        let stream: Vec<u8> = messages.iter().flat_map(|m| encode(m).unwrap()).collect();
        for chunk in [1, 3, 64, stream.len()] {
            let mut d = Decoder::<M>::new();
            let mut got = Vec::new();
            for bytes in stream.chunks(chunk) {
                d.push(bytes);
                got.extend(drain(&mut d).into_iter().map(Result::unwrap));
            }
            assert_eq!(got, messages, "in chunks of {chunk}");
        }
    }

    #[test]
    fn round_trips_however_the_stream_is_split() {
        check_round_trip(to_tap());
        check_round_trip(to_app());
    }

    #[test]
    fn long_titles_are_cut_between_characters() {
        let frame = encode(&ToTap::WindowUpsert(window(1, &"日".repeat(50_000)))).unwrap();
        let mut d = Decoder::new();
        d.push(&frame);
        let Some(Ok(ToTap::WindowUpsert(w))) = d.next() else {
            panic!()
        };
        assert_eq!(w.title, "日".repeat(MAX_TEXT / 3));
    }

    #[test]
    fn errors_inside_a_frame_do_not_lose_the_stream() {
        let mut d = Decoder::<ToTap>::new();
        d.push(&[0, 0, 0, 0]); // empty
        d.push(&[1, 0, 0, 0, 200]); // unknown message
        d.push(&[2, 0, 0, 0, 12, 0]); // Shutdown and an extra byte
        d.push(&[5, 0, 0, 0, 4, 255, 255, 255, 255]); // ZOrder claiming 4 billion entries
        d.push(&encode(&ToTap::Shutdown).unwrap());
        assert_eq!(
            drain(&mut d),
            [
                Err(DecodeError::Truncated),
                Err(DecodeError::UnknownMessage(200)),
                Err(DecodeError::TrailingBytes),
                Err(DecodeError::Truncated),
                Ok(ToTap::Shutdown),
            ]
        );
    }

    #[test]
    fn oversized_frames_end_the_stream() {
        let mut d = Decoder::<ToApp>::new();
        d.push(&[0xff; 100]);
        assert_eq!(drain(&mut d), [Err(DecodeError::FrameTooLarge(u32::MAX))]);
        d.push(&encode(&ToApp::SwitchTo(1)).unwrap());
        assert!(d.next().is_none());

        let huge = ToTap::ZOrder(vec![WindowId(0); MAX_FRAME / 8 + 1]);
        assert!(encode(&huge).is_err());
    }

    #[test]
    fn hello_from_a_later_version_is_understood() {
        let mut frame = encode(&ToTap::Hello { version: 99 }).unwrap();
        frame.extend([1, 2, 3]);
        frame[0] += 3;
        let mut d = Decoder::new();
        d.push(&frame);
        assert_eq!(d.next(), Some(Ok(ToTap::Hello { version: 99 })));
    }

    /// Damages valid messages in every position and feeds the results all the way to the layout.
    #[test]
    fn damaged_messages_never_panic() {
        for message in to_tap() {
            let frame = encode(&message).unwrap();
            for at in HEADER..frame.len() {
                for value in [0, 1, 2, 0x7f, 0x80, 0xff] {
                    let mut bad = frame.clone();
                    bad[at] = value;
                    let mut d = Decoder::new();
                    d.push(&bad);
                    let mut mirror = crate::Mirror::default();
                    if let Some(Ok(m)) = d.next() {
                        mirror.apply(&m);
                    }
                    mirror.layout(48, 1.0, None);
                }
                // Cut short, with a matching length.
                let mut cut = frame[..at].to_vec();
                cut[..HEADER].copy_from_slice(&((at - HEADER) as u32).to_le_bytes());
                let mut d = Decoder::<ToTap>::new();
                d.push(&cut);
                let result = d.next();
                // A hello may be followed by anything, but its fields must be there.
                assert!(matches!(result, Some(Err(_))), "{message:?} cut at {at}");
            }
        }
    }
}
