//! The minimap as a whole: the window tracker feeds it, the taskbar module shows it, and what the
//! user does with it goes to the engine.

use std::io;

use deskgrid_core::{Point, config::Config};
use deskgrid_ipc::Settings;

use crate::{
    engine,
    taskbar::{self, Status, Taskbar},
    tracker::{self, Tracker},
};

/// Takes it out of the taskbar when dropped. The tracker goes first.
pub struct Minimap {
    tracker: Tracker,
    taskbar: Option<Taskbar>,
}

impl Minimap {
    /// `on_status` is called from other threads and must not block.
    pub fn start(
        config: &Config,
        engine: engine::Handle,
        on_status: impl Fn(Status) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let to_engine = engine.clone();
        let taskbar = Taskbar::start(move |event| match event {
            taskbar::Event::SwitchTo(desktop) => to_engine.jump(desktop),
            taskbar::Event::Activate { window, desktop } => to_engine.activate(window, desktop),
            taskbar::Event::MoveToDesktop { window, desktop } => {
                to_engine.send_window(window, desktop);
            }
            taskbar::Event::MoveOnScreen { window, x, y } => {
                tracker::move_window(window, Point { x, y });
                to_engine.refocus();
            }
            taskbar::Event::Released => to_engine.refocus(),
            taskbar::Event::Status(status) => on_status(status),
        })
        .inspect_err(|e| log::error!("no minimap in the taskbar: {e}"))
        .ok();
        let feed = taskbar.as_ref().map(|t| t.feed().clone());
        let tell = move |message| {
            if let Some(feed) = &feed {
                feed.send(message);
            }
        };
        let tracker = Tracker::start(settings(config), engine.clone(), tell)?;
        engine.set_tracker(tracker.handle().clone());
        Ok(Self { tracker, taskbar })
    }

    /// The window tracker, which others can listen to as well.
    pub fn tracker(&self) -> &tracker::Handle {
        self.tracker.handle()
    }

    pub fn set_config(&self, config: &Config) {
        self.tracker.handle().settings(settings(config));
    }

    /// For the `TaskbarCreated` message.
    pub fn taskbar_created(&self) {
        if let Some(taskbar) = &self.taskbar {
            taskbar.taskbar_created();
        }
    }

    /// Whether the engine has access to the desktops. Without, there's nothing to show.
    pub fn set_available(&self, available: bool) {
        if let Some(taskbar) = &self.taskbar {
            taskbar.set_available(available);
        }
    }

    /// Shows it again after the crash guard switched it off.
    pub fn enable(&self) {
        if let Some(taskbar) = &self.taskbar {
            taskbar.enable();
        }
    }
}

fn settings(config: &Config) -> Settings {
    Settings {
        grid: config.grid.size,
        minimap: config.minimap,
    }
}
