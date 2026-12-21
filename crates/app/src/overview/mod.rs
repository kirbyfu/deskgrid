//! The overview: every desktop at once, full screen, like Dexpot's. Shown and hidden by
//! [`Action::Overview`](deskgrid_core::hotkey::Action::Overview) (Win+Tab by default).
//!
//! It lives on the main thread, next to the settings window. The keyboard hook sends the hotkey
//! straight here as `Message::ToggleOverview` (see `app::run`), not through the engine, so it
//! never waits behind a desktop switch. Each press toggles: held keys don't repeat, and the hook
//! keeps Windows from opening Task View or, when Win is let go, the Start menu.
//!
//! What the main thread's `App` can reach from here:
//! - `engine` ([`crate::engine::Handle`]): switching (`jump`), activating and sending windows.
//!   The engine knows the current desktop and the windows' desktops; it tells the tracker with
//!   `tracker::Handle::desktops` and reports to the main thread through `engine::Report`, so a
//!   new report is the way to hear of them here.
//! - `minimap` ([`crate::minimap::Minimap`]), which owns the window tracker
//!   ([`crate::tracker::Tracker`]). The tracker knows every shown window, its desktop, place and
//!   icon, and today sends them only to the taskbar's feed; the overview would need its own copy.
//! - `wallpaper` ([`crate::wallpaper::Handle`]): our own wallpapers, if they're on.
//! - `config`, and `hook` for [`Hook::own_window_open`](crate::hook::Hook::own_window_open).
//!
//! The overview window takes the keyboard focus, so Esc and the like go to it directly. It has to
//! call `hook.own_window_open(true)` before it can get the focus and `(false)` once closed, as the
//! settings window does, or the hotkeys (Win+Tab to close it among them) stop while it has it.

/// For now only remembers whether it would be showing.
#[derive(Debug, Default)]
pub struct Overview {
    shown: bool,
}

impl Overview {
    /// Shows the overview if it's hidden, hides it otherwise.
    pub fn toggle(&mut self) {
        self.shown = !self.shown;
        log::info!(
            "overview toggled: {}",
            if self.shown { "shown" } else { "hidden" }
        );
    }

    pub fn is_shown(&self) -> bool {
        self.shown
    }
}
