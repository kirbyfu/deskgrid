//! deskgrid's main app. Threads:
//!
//! - **main** ([`app`]): tray, config, messages from Windows, settings window, [`overview`].
//! - **engine** ([`engine`]): owns the desktops and carries out the hotkeys.
//! - **listener** ([`listener`]): passes window events on to the engine.
//! - **label** ([`label`]): hides Windows' "Desktop N" popup after a switch.
//! - **hook** ([`hook`]): the keyboard hook, which must never wait for anything.
//! - **config** ([`config`]): sleeps until the config folder changes.
//! - **taskbar** ([`taskbar`]): keeps the minimap in Explorer. Part of [`minimap`].
//! - **window tracker** ([`tracker`]): follows other programs' windows for it.
//! - **overlay** ([`overlay`]): only while the latency overlay is on.
//! - **wallpaper** ([`wallpaper`]): our own wallpapers, swapped after each switch; only while they
//!   are on. Pictures are decoded on a thread of their own, which ends when done.
//!
//! [`install`] decides what to do with the command line, before any of that starts.
//!
//! They talk through [`mailbox`]es and own their data; nothing is shared. All of them sleep until
//! something happens.
#![cfg(windows)]

pub mod app;
pub mod config;
pub mod copies;
pub mod engine;
pub mod hook;
pub mod install;
pub mod label;
pub mod listener;
pub mod logger;
pub mod mailbox;
pub mod minimap;
pub mod overlay;
pub mod overview;
pub mod status;
pub mod system;
pub mod taskbar;
pub mod tracker;
pub mod tray;
pub mod user_files;
pub mod vd;
pub mod wallpaper;
pub mod window;
