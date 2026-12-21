//! Puts a minimap into each tray that should have one. Everything here runs on the taskbar's UI
//! thread.
//!
//! The tray is `SystemTrayFrameGrid`: a Grid with a column for each part, or since 26200.9457
//! (KB5129195) a horizontal StackPanel. Either way the taskbar gives it the width it asks for and
//! the task buttons the rest, so an element inside it gets its space reserved by the taskbar.

use std::{
    cell::RefCell,
    mem::ManuallyDrop,
    rc::Rc,
    sync::atomic::{AtomicU32, Ordering::SeqCst},
};

use deskgrid_core::minimap::Taskbars;
use deskgrid_ipc::{Status, ToApp};
use deskgrid_minimap::trays::{Size, is_primary, on_primary};
use windows::{
    Win32::{
        Foundation::{E_NOTIMPL, HWND, RECT},
        System::Threading::GetCurrentProcessId,
        UI::{
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{
                FindWindowExW, GA_ROOT, GetAncestor, GetClassNameW, GetWindowRect,
                GetWindowThreadProcessId,
            },
        },
    },
    core::{Error, HSTRING, IInspectable, Interface, PCWSTR, Result, h, w},
};

use crate::{
    diag::IDesktopWindowXamlSourceNative,
    guard::{cleanup, guard},
    link::{self, note},
    minimap::Minimap,
    session::with_mirror,
    watcher::sources,
    xaml::*,
};

pub const NAME: &HSTRING = h!("DeskgridMinimap");

/// A tray that refuses a minimap this often is left alone.
const TRIES: u32 = 3;

const PRIMARY: PCWSTR = w!("Shell_TrayWnd");
const SECONDARY: PCWSTR = w!("Shell_SecondaryTrayWnd");

struct Tray {
    panel: Panel,
    /// Whether it's on the primary taskbar, once that's known.
    primary: Option<bool>,
    /// Trays are found before they are loaded. Once loaded, not being loaded means being gone.
    loaded: bool,
    tries_left: u32,
    minimap: Option<Inserted>,
}

struct Inserted {
    minimap: Rc<Minimap>,
    /// Ours, when the tray is a Grid.
    column: Option<ColumnDefinition>,
}

// Never call XAML while this is borrowed: it can call straight back. Emptied before the thread ends
// or the DLL goes; if that fails it's better left behind than dropped while the thread is torn down.
thread_local! {
    static TRAYS: RefCell<ManuallyDrop<Vec<Tray>>> =
        const { RefCell::new(ManuallyDrop::new(Vec::new())) };
}

/// On how many taskbars the minimap is, over all threads.
static SHOWN: AtomicU32 = AtomicU32::new(0);

pub fn found(panel: Panel) -> Result<()> {
    if TRAYS.with_borrow(|t| t.iter().any(|t| t.panel == panel)) {
        return refresh();
    }
    let mut tray = Tray {
        panel,
        primary: None,
        loaded: false,
        tries_left: TRIES,
        minimap: None,
    };
    note(format!("found a tray, a {}", class(&tray.panel)));
    tray.locate();
    TRAYS.with_borrow_mut(|t| t.push(tray));
    refresh()
}

/// Brings everything in line with the settings and the state.
pub fn refresh() -> Result<()> {
    let wanted = with_mirror(|m| {
        m.is_ready()
            .then_some(m.state().settings.minimap.taskbars == Taskbars::All)
    });
    let Some(Some(all)) = wanted else {
        return Ok(());
    };
    let before = SHOWN.load(SeqCst);
    // Taken out meanwhile, as none of this may happen with `TRAYS` borrowed.
    let mut trays = ManuallyDrop::into_inner(TRAYS.take());
    trays.retain_mut(|tray| {
        let live = tray.is_live();
        if live {
            tray.locate();
        } else {
            guard("removing from an old tray", || tray.remove());
        }
        live
    });
    let primary: Vec<_> = trays.iter().map(|t| t.primary).collect();
    for (tray, primary) in trays.iter_mut().zip(on_primary(&primary)) {
        if primary || all {
            guard("minimap", || tray.show());
        } else {
            guard("removing the minimap", || tray.remove());
        }
    }
    TRAYS.with_borrow_mut(|t| drop(t.splice(..0, trays)));
    let shown = SHOWN.load(SeqCst);
    if shown != before {
        link::send(ToApp::Status(Status::Attached { taskbars: shown }));
    }
    Ok(())
}

/// At the end of a session, or of this thread.
pub fn remove_all() -> Result<()> {
    for mut tray in ManuallyDrop::into_inner(TRAYS.take()) {
        // Each, even if another fails, and also after too many panics.
        cleanup("removing the minimap", || tray.remove());
    }
    Ok(())
}

pub fn panels() -> Vec<Panel> {
    TRAYS.with_borrow(|t| t.iter().map(|t| t.panel.clone()).collect())
}

impl Tray {
    fn is_live(&mut self) -> bool {
        let loaded = self.panel.IsLoaded().unwrap_or(false);
        self.loaded |= loaded;
        loaded || !self.loaded
    }

    /// Finds out whether it's on the primary taskbar, if that isn't known yet. It can't be while the
    /// tray isn't loaded, and may come out differently than first guessed.
    fn locate(&mut self) {
        if self.primary.is_some() {
            return;
        }
        let by_window = || match window_class(&self.panel)?.as_str() {
            "Shell_TrayWnd" => Some(true),
            "Shell_SecondaryTrayWnd" => Some(false),
            _ => None,
        };
        let (primary, how) = match by_window() {
            Some(primary) => (Some(primary), "window"),
            None => (by_size(&self.panel), "size"),
        };
        self.primary = primary;
        if let Some(primary) = primary {
            let which = if primary { "primary" } else { "secondary" };
            note(format!("the tray is on a {which} taskbar, by its {how}"));
        }
    }

    fn show(&mut self) -> Result<()> {
        if self.minimap.is_none() {
            if self.tries_left == 0 {
                return Ok(());
            }
            // It has none before it's loaded.
            let Ok(root) = self.panel.XamlRoot() else {
                return Ok(());
            };
            self.tries_left -= 1;
            self.insert(&root)?;
        }
        match &self.minimap {
            Some(inserted) => inserted.minimap.paint(),
            None => Ok(()),
        }
    }

    fn insert(&mut self, root: &XamlRoot) -> Result<()> {
        let siblings = self.panel.Children()?;
        for (i, child) in children(&siblings)?.iter().enumerate().rev() {
            if name(child).as_ref() == Some(NAME) {
                note("removing a minimap left behind by another version".into());
                siblings.RemoveAt(i as u32)?;
            }
        }
        let grid = self.panel.cast::<Grid>().ok();
        if grid.is_none() && self.panel.cast::<StackPanel>().is_err() {
            self.tries_left = 0;
            let what = format!("unknown kind of tray: {}", class(&self.panel));
            return Err(Error::new(E_NOTIMPL, what));
        }
        let minimap = Minimap::new(root)?;
        let column = match grid.map(|grid| add_column(&grid)).transpose() {
            Ok(column) => column,
            Err(e) => {
                minimap.close();
                return Err(e);
            }
        };
        // Column 0 and position 0 are both the left end.
        let inserted = siblings.InsertAt(0, minimap.element());
        SHOWN.fetch_add(1, SeqCst);
        self.minimap = Some(Inserted { minimap, column });
        if inserted.is_err() {
            guard("undoing", || self.remove());
        }
        inserted
    }

    /// Puts everything back as it was. Does nothing if there's no minimap.
    fn remove(&mut self) -> Result<()> {
        let Some(Inserted { minimap, column }) = self.minimap.take() else {
            return Ok(());
        };
        SHOWN.fetch_sub(1, SeqCst);
        minimap.close();
        let mut index = 0;
        let siblings = self.panel.Children()?;
        if siblings.IndexOf(minimap.element(), &mut index)? {
            siblings.RemoveAt(index)?;
        }
        let Some(column) = column else {
            return Ok(());
        };
        // Someone else may have added columns before ours in the meantime.
        let columns = self.panel.cast::<Grid>()?.ColumnDefinitions()?;
        if columns.IndexOf(&column, &mut index)? {
            columns.RemoveAt(index)?;
            for child in children(&siblings)? {
                let child: FrameworkElement = child.cast()?;
                let at = Grid::GetColumn(&child)?;
                if at > index as i32 {
                    Grid::SetColumn(&child, at - 1)?;
                }
            }
        }
        Ok(())
    }
}

/// Inserts an automatic column at the left end and moves everything else over. Leaves everything as
/// it was if that fails.
fn add_column(grid: &Grid) -> Result<ColumnDefinition> {
    let column = ColumnDefinition::new()?;
    column.SetWidth(GridLength {
        Value: 1.0,
        GridUnitType: GridUnitType::Auto,
    })?;
    let mut before = Vec::new();
    for child in children(&grid.cast::<Panel>()?.Children()?)? {
        let child: FrameworkElement = child.cast()?;
        let at = Grid::GetColumn(&child)?;
        before.push((child, at));
    }
    let columns = grid.ColumnDefinitions()?;
    columns.InsertAt(0, &column)?;
    let moved = before
        .iter()
        .try_for_each(|(child, at)| Grid::SetColumn(child, at + 1));
    if let Err(e) = moved {
        for (child, at) in &before {
            let _ = Grid::SetColumn(child, *at);
        }
        let mut index = 0;
        if columns.IndexOf(&column, &mut index)? {
            columns.RemoveAt(index)?;
        }
        return Err(e);
    }
    Ok(column)
}

/// The class of the window this tray lives in, which tells the primary taskbar from the others.
fn window_class(panel: &Panel) -> Option<String> {
    let content = panel.XamlRoot().ok()?.Content().ok()?;
    let source = sources()
        .into_iter()
        .find(|s| s.Content().ok().as_ref() == Some(&content))?;
    let native: IDesktopWindowXamlSourceNative = source.cast().ok()?;
    let mut window = HWND::default();
    let mut class = [0; 64];
    let len = unsafe {
        native.WindowHandle(&mut window).ok().ok()?;
        GetClassNameW(GetAncestor(window, GA_ROOT), &mut class)
    };
    Some(String::from_utf16_lossy(class.get(..len as usize)?))
}

/// Compares what the tray is in with the taskbars' windows, in case its own can't be found.
fn by_size(panel: &Panel) -> Option<bool> {
    let root = panel.XamlRoot().ok()?;
    let (size, scale) = (root.Size().ok()?, root.RasterizationScale().ok()?);
    let tray = Size {
        width: f64::from(size.Width) * scale,
        height: f64::from(size.Height) * scale,
        scale,
    };
    let primary = *taskbars(PRIMARY).first()?;
    is_primary(tray, primary, &taskbars(SECONDARY))
}

/// This Explorer's windows of that class.
fn taskbars(class: PCWSTR) -> Vec<Size> {
    let mut sizes = Vec::new();
    let mut last = None;
    // Any program can have windows of the same class. Never endless, whatever they do.
    for _ in 0..100 {
        let Ok(window) = (unsafe { FindWindowExW(None, last, class, None) }) else {
            break;
        };
        last = Some(window);
        let (mut process, mut rect) = (0, RECT::default());
        unsafe {
            GetWindowThreadProcessId(window, Some(&mut process));
            if process != GetCurrentProcessId() || GetWindowRect(window, &mut rect).is_err() {
                continue;
            }
        }
        sizes.push(Size {
            width: f64::from(rect.right) - f64::from(rect.left),
            height: f64::from(rect.bottom) - f64::from(rect.top),
            scale: f64::from(unsafe { GetDpiForWindow(window) }) / 96.0,
        });
    }
    sizes
}

fn children(collection: &UIElementCollection) -> Result<Vec<UIElement>> {
    (0..collection.Size()?)
        .map(|i| collection.GetAt(i))
        .collect()
}

fn name(element: &UIElement) -> Option<HSTRING> {
    element.cast::<FrameworkElement>().ok()?.Name().ok()
}

pub fn class(object: &impl Interface) -> String {
    object
        .cast::<IInspectable>()
        .and_then(|o| o.GetRuntimeClassName())
        .map_or_else(|e| e.to_string(), |s| s.to_string())
}
