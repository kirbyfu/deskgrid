//! What a user would call a window: roughly what Alt+Tab lists.

use deskgrid_core::{Presence, Rect};

/// Why DWM doesn't draw a window that is visible otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Cloak {
    #[default]
    No,
    /// On another desktop, or a suspended Store app.
    Shell,
    /// The app hides it itself.
    App,
}

/// Everything about a window that can be asked without its program having to answer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Facts {
    pub class: String,
    pub title: String,
    /// The visible frame, without the invisible borders for resizing. Meaningless if minimized.
    pub rect: Rect,
    pub visible: bool,
    pub minimized: bool,
    pub cloak: Cloak,
    /// It belongs to another window that is visible, like a dialog. The shell keeps those on the
    /// same desktop, and the minimap shows only the owner.
    pub owned: bool,
    /// `WS_CAPTION`
    pub caption: bool,
    /// `WS_EX_TOOLWINDOW`
    pub tool: bool,
    /// `WS_EX_NOACTIVATE`
    pub no_activate: bool,
    /// `WS_EX_APPWINDOW`: wants to be listed in spite of the above.
    pub app: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Yes,
    /// Not now, but a new title, size or the like can make it one, so keep an eye on it.
    Maybe,
    /// Only if it's shown or activated again.
    No,
}

/// Store apps live inside a window of this class.
pub const STORE_APP: &str = "ApplicationFrameWindow";

/// Wallpaper, taskbars, Start menu, search, Task View, the tray's overflow and the like. `Ghost` is
/// what Windows puts in front of a window that hangs.
const SHELL: [&str; 11] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Windows.UI.Core.CoreWindow",
    "XamlExplorerHostIslandWindow",
    "TopLevelWindowForOverflowXamlIsland",
    "NotifyIconOverflowWindow",
    "Shell_InputSwitchTopLevelWindow",
    "ForegroundStaging",
    "Ghost",
];

pub fn is_shell(class: &str) -> bool {
    SHELL.contains(&class)
}

pub fn judge(f: &Facts) -> Verdict {
    if !f.visible || is_shell(&f.class) || ((f.tool || f.no_activate || f.owned) && !f.app) {
        return Verdict::No;
    }
    // Many programs have visible windows that nobody ever sees: empty, or without title and frame.
    let empty = f.rect.is_empty() && !f.minimized;
    let nameless = f.title.is_empty() && !f.caption && !f.app;
    if empty || nameless || f.cloak == Cloak::App {
        return Verdict::Maybe;
    }
    Verdict::Yes
}

/// A closed Store app often stays behind, cloaked as if it was on another desktop. It's one if it's
/// cloaked on the current one.
pub fn is_suspended(f: &Facts, presence: &Presence, current: u32) -> bool {
    f.cloak == Cloak::Shell && f.class == STORE_APP && presence.includes(current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskgrid_core::DesktopSet;

    fn normal() -> Facts {
        Facts {
            class: "Notepad".into(),
            title: "Untitled".into(),
            rect: Rect::new(0, 0, 800, 600),
            visible: true,
            caption: true,
            ..Facts::default()
        }
    }

    #[test]
    fn verdicts() {
        use Verdict::*;
        let case = |change: fn(&mut Facts)| {
            let mut f = normal();
            change(&mut f);
            judge(&f)
        };
        assert_eq!(case(|_| {}), Yes);
        assert_eq!(case(|f| f.visible = false), No);
        assert_eq!(case(|f| f.class = "Shell_TrayWnd".into()), No);
        assert_eq!(case(|f| f.tool = true), No);
        assert_eq!(case(|f| f.owned = true), No);
        assert_eq!(case(|f| (f.tool, f.app) = (true, true)), Yes);
        assert_eq!(case(|f| (f.owned, f.app) = (true, true)), Yes);
        assert_eq!(case(|f| f.title.clear()), Yes, "has a title bar");
        assert_eq!(case(|f| f.caption = false), Yes, "draws its own title bar");
        assert_eq!(case(|f| (f.title, f.caption) = Default::default()), Maybe);
        assert_eq!(case(|f| f.rect = Rect::default()), Maybe);
        assert_eq!(
            case(|f| (f.rect, f.minimized) = (Rect::default(), true)),
            Yes
        );
        assert_eq!(case(|f| f.cloak = Cloak::Shell), Yes, "on another desktop");
        assert_eq!(case(|f| f.cloak = Cloak::App), Maybe);
    }

    #[test]
    fn suspended_store_apps() {
        let store = Facts {
            class: STORE_APP.into(),
            cloak: Cloak::Shell,
            ..normal()
        };
        let on = |d| Presence::On(DesktopSet::one(d));
        assert!(is_suspended(&store, &on(0), 0));
        assert!(!is_suspended(&store, &on(1), 0), "just elsewhere");
        let normal = Facts {
            cloak: Cloak::Shell,
            ..normal()
        };
        assert!(
            !is_suspended(&normal, &on(0), 0),
            "a switch is under way, or a copy"
        );
    }
}
