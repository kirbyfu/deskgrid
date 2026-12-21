//! The minimap's elements in one taskbar: a picture we paint ourselves, the "+N" text, and an
//! invisible element for the tooltip. Everything here runs on the taskbar's UI thread.
//!
//! The height is never ours to choose: the element stretches, and `SizeChanged` tells what it got.
//! Mods such as Windhawk's "Taskbar height and icon size" change it at any time.

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    time::Duration,
};

use deskgrid_core::{
    Point, WindowId,
    colour::palette,
    minimap::{ExtraMarker, Hit, Layout},
};
use deskgrid_ipc::ToApp;
use deskgrid_minimap::{
    paint::{Look, Painter, Picture},
    pointer::Pointer,
};
use windows::{
    Foundation::{PropertyValue, TypedEventHandler},
    System::{DispatcherQueue, DispatcherQueueTimer},
    Win32::{
        Foundation::E_FAIL,
        System::WinRT::IBufferByteAccess,
        UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE},
    },
    core::{Error, HSTRING, IInspectable, Interface, Result},
};

use crate::{
    guard::{Alive, Pinned, guard},
    link,
    look::accent,
    session::with_mirror,
    tray::NAME,
    xaml::*,
};

/// While a button is held or a drop is on its way, and only then.
const TICK: Duration = Duration::from_millis(50);
/// Until the tooltip opens.
const HOVER: Duration = Duration::from_millis(500);
/// After this many ticks the app evidently won't move the window.
const SETTLE_TICKS: u32 = 20;
/// The clock is 12, but there's less room here.
const EXTRA_FONT_SIZE: f64 = 11.0;
/// The line along the top of the taskbar, which the minimap leaves visible.
const BORDER: &str = "BackgroundStroke";
/// The taskbar's own background. Mods and TranslucentTB make it see-through.
const FILL: &str = "BackgroundFill";
/// How much of the tree to look through for it. It's near the top.
const BORDER_SEARCH: usize = 400;

pub struct Minimap {
    host: Grid,
    image: Image,
    extra: TextBlock,
    /// Lies over the window under the pointer, as high as the taskbar, for the tooltip to be placed
    /// above it.
    hotspot: Border,
    /// Opened and closed by us. XAML would do so for the element under the pointer, but doesn't
    /// notice that the hotspot comes to the pointer rather than the other way round.
    tooltip: ToolTip,
    tip_timer: DispatcherQueueTimer,
    timer: DispatcherQueueTimer,
    ticks: Cell<u32>,
    root: XamlRoot,
    /// The taskbar's top border and background, once found.
    border: RefCell<Option<FrameworkElement>>,
    fill: RefCell<Option<FrameworkElement>>,
    /// Noted once.
    border_missing: Cell<bool>,
    /// As last painted.
    see_through: Cell<bool>,
    tokens: Cell<Tokens>,
    // Never call XAML while this is borrowed: it can call straight back.
    view: RefCell<View>,
}

#[derive(Default)]
struct View {
    painter: Painter,
    pointer: Pointer,
    /// The pointer's last position, while it's over the minimap and no button is held.
    hover: Option<Point>,
    /// What's on screen.
    place: Option<Place>,
    layout: Option<Layout>,
    picture: Picture,
    bitmap: Option<WriteableBitmap>,
    tip: Option<Tip>,
}

/// The height the taskbar gives us in device pixels, without the rows at the top that its border
/// needs, and the scale.
#[derive(Clone, Copy, PartialEq)]
struct Place {
    height: i32,
    border: i32,
    scale: f64,
}

#[derive(Clone, PartialEq)]
struct Tip {
    window: WindowId,
    title: String,
    left: i32,
    width: i32,
}

#[derive(Default)]
struct Tokens {
    pressed: Option<i64>,
    moved: Option<i64>,
    released: Option<i64>,
    lost: Option<i64>,
    cancelled: Option<i64>,
    exited: Option<i64>,
    size: Option<i64>,
    theme: Option<i64>,
    root: Option<i64>,
    tick: Option<i64>,
    tip_tick: Option<i64>,
}

impl Minimap {
    pub fn new(root: &XamlRoot) -> Result<Rc<Self>> {
        let image = Image::new()?;
        image.SetStretch(Stretch::Fill)?;

        let extra = TextBlock::new()?;
        extra.SetFontSize(EXTRA_FONT_SIZE)?;
        extra.SetTextAlignment(TextAlignment::Center)?;
        extra.SetHorizontalAlignment(HorizontalAlignment::Left)?;
        extra.SetVerticalAlignment(VerticalAlignment::Center)?;
        extra.SetIsHitTestVisible(false)?;

        let tooltip = ToolTip::new()?;
        tooltip.SetPlacement(PlacementMode::Top)?;
        let hotspot = Border::new()?;
        hotspot.SetIsHitTestVisible(false)?;
        hotspot.SetHorizontalAlignment(HorizontalAlignment::Left)?;
        hotspot.SetVisibility(Visibility::Collapsed)?;
        ToolTipService::SetToolTip(&hotspot, &tooltip)?;

        let host = Grid::new()?;
        host.SetName(NAME)?;
        host.SetVerticalAlignment(VerticalAlignment::Stretch)?;
        let children = host.Children()?;
        children.Append(&image)?;
        children.Append(&extra)?;
        children.Append(&hotspot)?;

        let timer = DispatcherQueue::GetForCurrentThread()?.CreateTimer()?;
        timer.SetInterval(TICK.into())?;
        let tip_timer = DispatcherQueue::GetForCurrentThread()?.CreateTimer()?;
        tip_timer.SetInterval(HOVER.into())?;
        tip_timer.SetIsRepeating(false)?;
        let minimap = Rc::new(Self {
            host,
            image,
            extra,
            hotspot,
            tooltip,
            tip_timer,
            timer,
            ticks: Cell::new(0),
            root: root.clone(),
            border: RefCell::default(),
            fill: RefCell::default(),
            border_missing: Cell::default(),
            see_through: Cell::default(),
            tokens: Cell::default(),
            view: RefCell::default(),
        });
        if let Err(e) = minimap.listen() {
            minimap.close();
            return Err(e);
        }
        Ok(minimap)
    }

    pub fn element(&self) -> &Grid {
        &self.host
    }

    fn listen(self: &Rc<Self>) -> Result<()> {
        let host = &self.host;
        let weak = || Pinned(Rc::downgrade(self));
        // These hold the minimap weakly: it holds the elements, and they hold their handlers.
        let pointer = |what, f: PointerFn| {
            let (alive, weak) = (Alive::new(), weak());
            PointerEventHandler::new(move |_, args| {
                let _alive = &alive;
                with(&weak, what, |minimap| f(minimap, args.ok()?));
                Ok(())
            })
        };
        let resized = {
            let (alive, weak) = (Alive::new(), weak());
            SizeChangedEventHandler::new(move |_, _| {
                let _alive = &alive;
                with(&weak, "SizeChanged", |m| m.resized());
                Ok(())
            })
        };
        let themed = {
            let (alive, weak) = (Alive::new(), weak());
            TypedEventHandler::<FrameworkElement, IInspectable>::new(move |_, _| {
                let _alive = &alive;
                with(&weak, "ActualThemeChanged", |m| m.paint());
                Ok(())
            })
        };
        // The scale can change without the size in XAML pixels changing.
        let scaled = {
            let (alive, weak) = (Alive::new(), weak());
            TypedEventHandler::<XamlRoot, XamlRootChangedEventArgs>::new(move |_, _| {
                let _alive = &alive;
                with(&weak, "XamlRoot.Changed", |m| m.resized());
                Ok(())
            })
        };
        let tick = {
            let (alive, weak) = (Alive::new(), weak());
            TypedEventHandler::<DispatcherQueueTimer, IInspectable>::new(move |_, _| {
                let _alive = &alive;
                with(&weak, "tick", |m| m.tick());
                Ok(())
            })
        };
        let tip_tick = {
            let (alive, weak) = (Alive::new(), weak());
            TypedEventHandler::<DispatcherQueueTimer, IInspectable>::new(move |_, _| {
                let _alive = &alive;
                with(&weak, "tooltip", |m| m.tooltip.SetIsOpen(true));
                Ok(())
            })
        };
        // Each is noted at once, so that `close` finds it if a later one fails.
        let mut tokens = self.tokens.take();
        let mut listen = || {
            tokens.pressed = Some(host.PointerPressed(&pointer("press", Self::pressed))?);
            tokens.moved = Some(host.PointerMoved(&pointer("move", Self::moved))?);
            tokens.released = Some(host.PointerReleased(&pointer("release", Self::released))?);
            tokens.lost = Some(host.PointerCaptureLost(&pointer("lost pointer", Self::lost))?);
            tokens.cancelled =
                Some(host.PointerCanceled(&pointer("cancelled pointer", Self::lost))?);
            tokens.exited = Some(host.PointerExited(&pointer("exit", Self::exited))?);
            tokens.size = Some(host.SizeChanged(&resized)?);
            tokens.theme = Some(host.ActualThemeChanged(&themed)?);
            tokens.root = Some(self.root.Changed(&scaled)?);
            tokens.tick = Some(self.timer.Tick(&tick)?);
            tokens.tip_tick = Some(self.tip_timer.Tick(&tip_tick)?);
            Ok(())
        };
        let result = listen();
        self.tokens.set(tokens);
        result
    }

    /// Before removing the element.
    pub fn close(&self) {
        let host = &self.host;
        let _ = self.timer.Stop();
        let _ = self.tip_timer.Stop();
        let _ = self.tooltip.SetIsOpen(false);
        let tokens = self.tokens.take();
        if let Some(t) = tokens.pressed {
            let _ = host.RemovePointerPressed(t);
        }
        if let Some(t) = tokens.moved {
            let _ = host.RemovePointerMoved(t);
        }
        if let Some(t) = tokens.released {
            let _ = host.RemovePointerReleased(t);
        }
        if let Some(t) = tokens.lost {
            let _ = host.RemovePointerCaptureLost(t);
        }
        if let Some(t) = tokens.cancelled {
            let _ = host.RemovePointerCanceled(t);
        }
        if let Some(t) = tokens.exited {
            let _ = host.RemovePointerExited(t);
        }
        if let Some(t) = tokens.size {
            let _ = host.RemoveSizeChanged(t);
        }
        if let Some(t) = tokens.theme {
            let _ = host.RemoveActualThemeChanged(t);
        }
        if let Some(t) = tokens.root {
            let _ = self.root.RemoveChanged(t);
        }
        if let Some(t) = tokens.tick {
            let _ = self.timer.RemoveTick(t);
        }
        if let Some(t) = tokens.tip_tick {
            let _ = self.tip_timer.RemoveTick(t);
        }
    }

    // Painting

    fn place(&self) -> Result<Option<Place>> {
        let scale = self.root.RasterizationScale()?;
        let full = (self.host.ActualHeight()? * scale).round() as i32;
        let border = self.border(scale).clamp(0, full / 3);
        let height = full - border;
        // Right after inserting there's no height yet; `SizeChanged` follows.
        Ok((height > 0 && scale > 0.0).then_some(Place {
            height,
            border,
            scale,
        }))
    }

    /// How many rows of device pixels at the top the taskbar's border covers, partly or wholly.
    /// Re-measured on every paint.
    /// It's one XAML pixel, so it ends inside a device pixel at 125% and 150%. Mods can restyle or
    /// hide it.
    fn border(&self, scale: f64) -> i32 {
        let fallback = scale.ceil() as i32;
        let found = self
            .border
            .borrow()
            .clone()
            .filter(|b| b.IsLoaded().unwrap_or(false));
        let border = match found {
            Some(border) => border,
            None => {
                let Some(border) = self.find(BORDER) else {
                    if !self.border_missing.replace(true) {
                        link::note(format!("no {BORDER} found: leaving {fallback} rows for it"));
                    }
                    return fallback;
                };
                *self.border.borrow_mut() = Some(border.clone());
                border
            }
        };
        let measure = || -> Result<i32> {
            let shown = border.Visibility()? == Visibility::Visible && border.Opacity()? > 0.0;
            if !shown {
                return Ok(0);
            }
            // Not laid out yet, as right after Explorer starts. A later paint measures again.
            let height = border.ActualHeight()?;
            if height <= 0.0 {
                return Ok(fallback);
            }
            // Only its height: it's along the top of the taskbar, as the minimap is, but where the
            // two are relative to each other isn't settled while the taskbar slides in.
            Ok((height * scale - 0.01).ceil().max(0.0) as i32)
        };
        measure().unwrap_or(fallback)
    }

    /// Whether the wallpaper shows through the taskbar: its background is hidden or mostly clear.
    /// Acrylic and Mica count as solid.
    fn is_see_through(&self) -> bool {
        let found = self
            .fill
            .borrow()
            .clone()
            .filter(|f| f.IsLoaded().unwrap_or(false));
        let fill = match found.or_else(|| self.find(FILL)) {
            Some(fill) => fill,
            None => return false,
        };
        *self.fill.borrow_mut() = Some(fill.clone());
        let measure = || -> Result<bool> {
            if fill.Visibility()? != Visibility::Visible {
                return Ok(true);
            }
            let Ok(brush) = fill.cast::<Shape>()?.Fill() else {
                return Ok(true);
            };
            let alpha = match brush.cast::<SolidColorBrush>() {
                Ok(solid) => f64::from(solid.Color()?.A) / 255.0,
                Err(_) => 1.0,
            };
            Ok(alpha * brush.Opacity()? * fill.Opacity()? < 0.5)
        };
        measure().unwrap_or(false)
    }

    /// Breadth first from the top: there are many of everything further down.
    fn find(&self, name: &str) -> Option<FrameworkElement> {
        let mut queue = std::collections::VecDeque::new();
        queue.push_back(self.root.Content().ok()?.cast::<DependencyObject>().ok()?);
        let mut seen = 0;
        while let Some(element) = queue.pop_front() {
            seen += 1;
            if seen > BORDER_SEARCH {
                return None;
            }
            if let Ok(e) = element.cast::<FrameworkElement>()
                && e.Name().is_ok_and(|n| n == name)
            {
                return Some(e);
            }
            let count = VisualTreeHelper::GetChildrenCount(&element).unwrap_or(0);
            for i in 0..count {
                if let Ok(child) = VisualTreeHelper::GetChild(&element, i) {
                    queue.push_back(child);
                }
            }
        }
        None
    }

    /// Our own change of width and unrelated changes end up here as well.
    fn resized(&self) -> Result<()> {
        let place = self.place()?;
        let before = self.view.borrow().place;
        if place == before {
            return Ok(());
        }
        self.paint()
    }

    /// Puts the current state on screen. Does little if it's there already.
    pub fn paint(&self) -> Result<()> {
        let Some(place) = self.place()? else {
            return Ok(());
        };
        let before = self.view.borrow().place.map(|p| p.border);
        if before != Some(place.border) {
            let how = if self.border.borrow().is_some() {
                BORDER
            } else {
                "a guess"
            };
            let percent = (place.scale * 100.0).round();
            link::note(format!(
                "border: {} rows at {percent}%, by {how}",
                place.border
            ));
        }
        let light = self.host.ActualTheme()? == ElementTheme::Light;
        let see_through = self.is_see_through();
        if self.see_through.replace(see_through) != see_through {
            link::note(format!("the taskbar is see-through: {see_through}"));
        }

        let next = {
            let view = &mut *self.view.borrow_mut();
            let painted = with_mirror(|mirror| {
                view.pointer.sync(mirror);
                let moved = view.pointer.preview();
                let layout = mirror.layout(place.height, place.scale as f32, moved.as_ref());
                let settings = &mirror.state().settings.minimap;
                let look = Look {
                    palette: palette(
                        settings.background,
                        settings.opacity.percent(),
                        light,
                        see_through,
                    ),
                    accent: accent(light),
                    dragged: moved.map(|m| m.window),
                };
                let picture = view.painter.paint(mirror, &layout, &look);
                (layout, picture)
            });
            let Some((layout, picture)) = painted else {
                return Ok(());
            };
            let fits = (picture.width, picture.height) == (view.picture.width, view.picture.height);
            let next = Next {
                width: f64::from(layout.width) / place.scale,
                extra: layout.extra,
                extra_changed: view.place != Some(place)
                    || view.layout.as_ref().is_none_or(|l| l.extra != layout.extra),
                bitmap: view.bitmap.clone().filter(|_| fits),
                picture: (view.picture != picture).then_some(picture),
            };
            view.layout = Some(layout);
            view.place = Some(place);
            next
        };

        self.host.SetWidth(next.width)?;
        if next.extra_changed {
            self.image.SetMargin(Thickness {
                Top: f64::from(place.border) / place.scale,
                ..Default::default()
            })?;
        }
        if next.extra_changed {
            self.show_extra(next.extra, place.scale)?;
        }
        if let Some(picture) = next.picture {
            let bitmap = match next.bitmap {
                Some(bitmap) => {
                    fill(&bitmap, &picture)?;
                    bitmap
                }
                None => {
                    let (width, height) = (picture.width as i32, picture.height as i32);
                    let bitmap = WriteableBitmap::CreateInstanceWithDimensions(width, height)?;
                    fill(&bitmap, &picture)?;
                    self.image.SetSource(&bitmap)?;
                    bitmap
                }
            };
            let mut view = self.view.borrow_mut();
            view.bitmap = Some(bitmap);
            view.picture = picture;
        }
        self.update_tip()
    }

    fn show_extra(&self, extra: Option<ExtraMarker>, scale: f64) -> Result<()> {
        let Some(ExtraMarker { rect, count }) = extra else {
            return self.extra.SetText(&HSTRING::new());
        };
        self.extra.SetMargin(Thickness {
            Left: f64::from(rect.left) / scale,
            ..Default::default()
        })?;
        self.extra.SetWidth(rect.width() as f64 / scale)?;
        self.extra.SetText(&HSTRING::from(format!("+{count}")))
    }

    // Input

    /// In the picture's pixels. The border above it counts as its top row.
    fn at(&self, args: &PointerRoutedEventArgs) -> Result<(Point, bool)> {
        let scale = self.root.RasterizationScale()?;
        let border = self.view.borrow().place.map_or(0, |p| p.border);
        let point = args.GetCurrentPoint(&self.host)?;
        let position = point.Position()?;
        let pixel = |v: f32| (f64::from(v) * scale).floor() as i32;
        let y = pixel(position.Y) - border;
        let at = Point {
            x: pixel(position.X),
            y: if (-border..0).contains(&y) { 0 } else { y },
        };
        Ok((at, point.Properties()?.IsLeftButtonPressed()?))
    }

    /// Other buttons are swallowed, so that they do nothing.
    fn pressed(&self, args: &PointerRoutedEventArgs) -> Result<()> {
        args.SetHandled(true)?;
        let (at, left) = self.at(args)?;
        if !left {
            return Ok(());
        }
        {
            let view = &mut *self.view.borrow_mut();
            view.hover = None;
            let Some(layout) = &view.layout else {
                return Ok(());
            };
            view.pointer.press(layout, at);
        }
        was_escape_pressed(); // Earlier ones don't count.
        // Keeps the events coming while the pointer is outside.
        self.host.CapturePointer(&args.Pointer()?)?;
        self.ticks.set(0);
        self.timer.Start()?;
        self.update_tip()
    }

    fn moved(&self, args: &PointerRoutedEventArgs) -> Result<()> {
        let (at, left) = self.at(args)?;
        let scale = self.root.RasterizationScale()? as f32;
        let (held, changed) = {
            let view = &mut *self.view.borrow_mut();
            let held = view.pointer.is_held();
            let changed = if held && left {
                let layout = view.layout.as_ref();
                let moved = |m: &_| layout.is_some_and(|l| view.pointer.moved(m, l, at, scale));
                with_mirror(moved).unwrap_or(false)
            } else if held {
                // The release got lost.
                view.pointer.cancel();
                true
            } else {
                view.hover = Some(at);
                false
            };
            (held, changed)
        };
        if held {
            args.SetHandled(true)?;
        }
        if changed {
            self.paint()
        } else if held {
            Ok(())
        } else {
            self.update_tip()
        }
    }

    fn released(&self, args: &PointerRoutedEventArgs) -> Result<()> {
        args.SetHandled(true)?;
        let (at, _) = self.at(args)?;
        let scale = self.root.RasterizationScale()? as f32;
        let messages = {
            let view = &mut *self.view.borrow_mut();
            let layout = view.layout.as_ref();
            let release = |m: &_| Some(view.pointer.release(m, layout?, at, scale));
            with_mirror(release).flatten().unwrap_or_default()
        };
        self.ticks.set(0);
        if messages.is_empty() {
            link::send(ToApp::Released);
        }
        for message in messages {
            link::send(message);
        }
        self.paint()
    }

    /// Also comes after every release, when nothing is held any more.
    fn lost(&self, _: &PointerRoutedEventArgs) -> Result<()> {
        if !self.view.borrow().pointer.is_held() {
            return Ok(());
        }
        self.cancel()
    }

    fn exited(&self, _: &PointerRoutedEventArgs) -> Result<()> {
        self.view.borrow_mut().hover = None;
        self.update_tip()
    }

    fn cancel(&self) -> Result<()> {
        self.view.borrow_mut().pointer.cancel();
        self.paint()
    }

    fn tick(&self) -> Result<()> {
        let (held, settling) = {
            let pointer = &self.view.borrow().pointer;
            (pointer.is_held(), pointer.is_settling())
        };
        if held {
            // The taskbar doesn't get key presses here.
            if was_escape_pressed() {
                return self.cancel();
            }
        } else if settling {
            self.ticks.set(self.ticks.get() + 1);
            if self.ticks.get() > SETTLE_TICKS {
                return self.cancel();
            }
        } else {
            self.timer.Stop()?;
        }
        Ok(())
    }

    /// Moves the tooltip to the window under the pointer.
    fn update_tip(&self) -> Result<()> {
        let (tip, before, scale) = {
            let view = &mut *self.view.borrow_mut();
            let tip = view.find_tip();
            if tip == view.tip {
                return Ok(());
            }
            let before = std::mem::replace(&mut view.tip, tip.clone());
            (tip, before, view.place.map_or(1.0, |p| p.scale))
        };
        let Some(tip) = tip else {
            self.tip_timer.Stop()?;
            self.tooltip.SetIsOpen(false)?;
            return self.hotspot.SetVisibility(Visibility::Collapsed);
        };
        self.tooltip
            .SetContent(&PropertyValue::CreateString(&HSTRING::from(&tip.title))?)?;
        self.hotspot.SetMargin(Thickness {
            Left: f64::from(tip.left) / scale,
            ..Default::default()
        })?;
        self.hotspot.SetWidth(f64::from(tip.width) / scale)?;
        self.hotspot.SetVisibility(Visibility::Visible)?;
        if before.is_some_and(|before| before.window == tip.window) {
            return Ok(());
        }
        if self.tooltip.IsOpen()? {
            // It's only placed when it opens.
            self.tooltip.SetIsOpen(false)?;
            self.tooltip.SetIsOpen(true)
        } else {
            self.tip_timer.Start()
        }
    }
}

impl View {
    fn find_tip(&self) -> Option<Tip> {
        let layout = self.layout.as_ref()?;
        let Hit::Cell {
            desktop,
            window: Some(window),
        } = layout.hit(self.hover?)?
        else {
            return None;
        };
        let cell = layout.cells.get(desktop as usize)?;
        let rect = cell.windows.iter().find(|w| w.id == window)?.rect;
        let title = with_mirror(|m| m.window(window).map(|w| w.title.clone()))??;
        (!title.is_empty()).then_some(Tip {
            window,
            title,
            left: rect.left,
            width: rect.right - rect.left,
        })
    }
}

/// Or still is. Also true for a press since the last call.
fn was_escape_pressed() -> bool {
    unsafe { GetAsyncKeyState(i32::from(VK_ESCAPE.0)) != 0 }
}

/// What [`Minimap::paint`] puts on screen.
struct Next {
    width: f64,
    extra: Option<ExtraMarker>,
    extra_changed: bool,
    /// If the old one can be used again.
    bitmap: Option<WriteableBitmap>,
    /// `None` if it's on screen already.
    picture: Option<Picture>,
}

type PointerFn = fn(&Minimap, &PointerRoutedEventArgs) -> Result<()>;

/// For event handlers.
fn with(weak: &Pinned<Weak<Minimap>>, what: &str, f: impl FnOnce(&Minimap) -> Result<()>) {
    guard(what, || match weak.0.upgrade() {
        Some(minimap) => f(&minimap),
        None => Ok(()),
    });
}

fn fill(bitmap: &WriteableBitmap, picture: &Picture) -> Result<()> {
    let buffer = bitmap.PixelBuffer()?;
    let len = picture.pixels.len();
    if (buffer.Length()? as usize) < len {
        return Err(Error::new(E_FAIL, "the bitmap is too small"));
    }
    let pixels = unsafe {
        let data = buffer.cast::<IBufferByteAccess>()?.Buffer()?;
        std::slice::from_raw_parts_mut(data, len)
    };
    pixels.copy_from_slice(&picture.pixels);
    bitmap.Invalidate()
}
