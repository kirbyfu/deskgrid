//! Commands for testing, from `crates/app/examples/taskbar.rs`. The app itself never sends any.

use std::{fmt::Write as _, sync::atomic::Ordering::SeqCst};

use windows::{
    Foundation::Point,
    core::{Interface, Result},
};

use crate::{
    guard::{self, guard},
    link::{error, note},
    tray::{class, panels},
    watcher,
    xaml::*,
};

pub fn run(command: String) {
    let (name, argument) = command.split_once(' ').unwrap_or((&command, ""));
    match name {
        // Counts the calls into us, and what could still call.
        "stats" => note(format!(
            "stats: {} callbacks, {} released, {} alive, {} panics",
            watcher::CALLS.load(SeqCst),
            watcher::RELEASED.load(SeqCst),
            guard::alive(),
            guard::panics(),
        )),
        "panic" => on_trays("panic", |_| panic!("asked to")),
        // What's in the taskbar and where, to see what a Windows update changed.
        "tree" => on_trays("tree", |panel| {
            let root = panel.XamlRoot()?.Content()?;
            // One message for each line: they have a maximum size.
            tree(&root.cast()?, &root, 0)
        }),
        "height" => {
            let height = argument.parse().unwrap_or(48.0);
            on_trays("height", move |panel| set_taskbar_height(panel, height));
        }
        _ => error(format!("unknown test command {command}")),
    }
}

fn on_trays(what: &'static str, f: impl Fn(&Panel) -> Result<()> + Clone + Send + 'static) {
    watcher::on_ui_threads(what, move || {
        for panel in panels() {
            // Inside `guard`, so that a panic counts like any other.
            guard(what, || f(&panel));
        }
        Ok(())
    });
}

/// Does to the taskbar what Windhawk's "Taskbar height and icon size" does. 48 undoes it.
fn set_taskbar_height(panel: &Panel, height: f64) -> Result<()> {
    let mut element: DependencyObject = panel.cast()?;
    while let Ok(parent) = VisualTreeHelper::GetParent(&element) {
        let class = class(&parent);
        if class == "SystemTray.SystemTrayFrame" || class == "Taskbar.TaskbarFrame" {
            parent.cast::<FrameworkElement>()?.SetHeight(height)?;
        }
        element = parent;
    }
    Ok(())
}

fn tree(element: &DependencyObject, root: &UIElement, depth: usize) -> Result<()> {
    let mut line = format!("{:1$}{2}", "", depth * 2, class(element));
    if let Ok(e) = element.cast::<FrameworkElement>() {
        let at = e
            .TransformToVisual(root)?
            .TransformPoint(Point { X: 0.0, Y: 0.0 })?;
        let _ = write!(
            line,
            "#{} {:.1},{:.1} {:.1}x{:.1}",
            e.Name()?,
            at.X,
            at.Y,
            e.ActualWidth()?,
            e.ActualHeight()?
        );
    }
    note(line);
    for i in 0..VisualTreeHelper::GetChildrenCount(element)? {
        tree(&VisualTreeHelper::GetChild(element, i)?, root, depth + 1)?;
    }
    Ok(())
}
