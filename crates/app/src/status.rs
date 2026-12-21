//! What the settings window says about things that don't work as they should.

use deskgrid_ui::Status;

use crate::taskbar;

// Ids of the lines that have a button.
pub const INSTALL: &str = "install";
pub const MINIMAP: &str = "minimap";
pub const DESKTOPS: &str = "desktops";

/// The lines shown now. At most one for each id.
#[derive(Default)]
pub struct Lines(Vec<Status>);

impl Lines {
    /// Returns whether that changed anything.
    pub fn set(&mut self, id: &'static str, text: Option<String>, action: Option<&str>) -> bool {
        let before = self.0.clone();
        let line = text.map(|text| Status {
            id,
            text,
            action: action.map(Into::into),
        });
        match (self.0.iter().position(|s| s.id == id), line) {
            (Some(i), Some(line)) => self.0[i] = line,
            (Some(i), None) => drop(self.0.remove(i)),
            (None, Some(line)) => self.0.push(line),
            (None, None) => {}
        }
        self.0 != before
    }

    pub fn all(&self) -> &[Status] {
        &self.0
    }
}

/// Text and button for the minimap's line, under [`MINIMAP`]. The button is for
/// [`taskbar::Taskbar::enable`].
pub fn minimap(status: &taskbar::Status) -> (Option<String>, Option<&'static str>) {
    match status {
        taskbar::Status::Starting
        | taskbar::Status::Shown { .. }
        | taskbar::Status::Retrying(_) => (None, None),
        taskbar::Status::Failed(why) => (
            Some(format!("The minimap doesn't work: {why}")),
            Some("Try again"),
        ),
        taskbar::Status::Off(why) => (
            Some(format!("The minimap is switched off: {why}")),
            Some("Turn back on"),
        ),
    }
}
