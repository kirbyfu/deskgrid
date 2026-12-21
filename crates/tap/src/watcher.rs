//! Follows the XAML trees of every UI thread in Explorer, looking for the tray.

use std::{
    cell::{Cell, RefCell},
    mem::ManuallyDrop,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};

use windows::{
    Foundation::TypedEventHandler,
    System::{
        DispatcherQueue, DispatcherQueueHandler, DispatcherQueuePriority,
        DispatcherQueueShutdownStartingEventArgs, DispatcherQueueTimer,
    },
    Win32::{
        Foundation::{E_ABORT, S_OK},
        System::Threading::GetCurrentThreadId,
    },
    core::{Error, HRESULT, Interface, Result, Weak, implement},
};

use crate::{
    diag::*,
    guard::{Alive, Pinned, cleanup, guard},
    link, tray,
    xaml::{DesktopWindowXamlSource, Panel},
};

/// Long enough to sit out a tree being built: dropping the last reference to an element that XAML
/// is still inserting or removing would destroy it under XAML's feet.
const RELEASE_DELAY: Duration = Duration::from_millis(200);

/// For the UI threads to do something, all of them together.
const PATIENCE: Duration = Duration::from_secs(5);

const SOURCE: &str = "Windows.UI.Xaml.Hosting.DesktopWindowXamlSource";

pub static CALLS: AtomicUsize = AtomicUsize::new(0);
pub static RELEASED: AtomicUsize = AtomicUsize::new(0);

/// A thread with XAML on it.
#[derive(Clone)]
struct UiThread {
    id: u32,
    queue: DispatcherQueue,
    has_trays: bool,
    /// A refresh of its trays is in the queue already.
    refreshing: Arc<AtomicBool>,
}

static THREADS: Mutex<Vec<UiThread>> = Mutex::new(Vec::new());

fn threads() -> MutexGuard<'static, Vec<UiThread>> {
    THREADS.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
struct Pending {
    handles: Vec<InstanceHandle>,
    timer: Option<(DispatcherQueueTimer, i64)>,
    armed: bool,
}

/// What we know about a thread, on the thread itself.
#[derive(Default)]
enum Known {
    #[default]
    No,
    /// With the handler for its end, unless that failed.
    Yes(Option<(DispatcherQueue, i64)>),
    /// It's ending. XAML may still report elements, but nothing may be kept any more.
    Ending,
}

#[derive(Default)]
struct Sources {
    weak: Vec<Weak<DesktopWindowXamlSource>>,
}

// Per UI thread. Never call XAML while one of these is borrowed: it can call straight back.
// They are emptied by `reset_thread`, also when the thread ends. Without that nothing is dropped:
// thread-locals go under the loader lock, where releasing XAML objects can hang Explorer.
thread_local! {
    static KNOWN: RefCell<ManuallyDrop<Known>> = RefCell::default();
    static PENDING: RefCell<ManuallyDrop<Pending>> = RefCell::default();
    static SOURCES: RefCell<ManuallyDrop<Sources>> = RefCell::default();
}

/// Looks up what releasing elements takes. Windows has no promise to keep it, and without it the
/// diagnostics would hold on to every element there ever was.
pub fn hooks(diagnostics: &IXamlDiagnostics) -> Result<IXamlDiagnosticsTestHooks> {
    diagnostics.cast()
}

#[implement(IVisualTreeServiceCallback2)]
pub struct Watcher {
    diagnostics: Pinned<IXamlDiagnostics>,
    hooks: Pinned<IXamlDiagnosticsTestHooks>,
    _alive: Alive,
}

impl Watcher {
    pub fn new(diagnostics: IXamlDiagnostics, hooks: IXamlDiagnosticsTestHooks) -> Self {
        Self {
            diagnostics: Pinned(diagnostics),
            hooks: Pinned(hooks),
            _alive: Alive::new(),
        }
    }

    fn added(&self, element: &Element) -> Result<()> {
        let diagnostics = &self.diagnostics.0;
        if element.class == SOURCE {
            let source: DesktopWindowXamlSource = diagnostics.element(element.handle)?;
            let weak = source.downgrade()?;
            SOURCES.with_borrow_mut(|s| s.weak.push(weak));
        } else if element.name == "SystemTrayFrameGrid" {
            let panel: Panel = diagnostics.element(element.handle)?;
            // Not from in here: XAML is walking the tree.
            later("new tray", move || {
                let id = unsafe { GetCurrentThreadId() };
                for thread in threads().iter_mut().filter(|t| t.id == id) {
                    thread.has_trays = true;
                }
                tray::found(panel)
            })?;
        }
        Ok(())
    }

    /// Queues the element for release from the diagnostics.
    fn release(&self, handles: [InstanceHandle; 2]) -> Result<()> {
        // Window sources too: one the diagnostics still hold when its window closes, say Task View's,
        // leaves its island behind without an owner, and the next attach then crashes Explorer in
        // XAML's own walk over the roots (`GiveRootsToCallback`). A later attach finds them anyway.
        let handles = handles.into_iter().filter(|h| *h != 0);
        let arm = PENDING.with_borrow_mut(|p| {
            p.handles.extend(handles);
            !p.handles.is_empty() && !std::mem::replace(&mut p.armed, true)
        });
        if !arm {
            return Ok(());
        }
        let armed = self.arm();
        if armed.is_err() {
            // The next one tries again. What's waiting stays with the diagnostics, not with us.
            PENDING.with_borrow_mut(|p| {
                p.armed = false;
                p.handles.clear();
            });
        }
        armed
    }

    fn arm(&self) -> Result<()> {
        if let Some(timer) = PENDING.with_borrow(|p| p.timer.as_ref().map(|t| t.0.clone())) {
            return timer.Start();
        }
        let timer = DispatcherQueue::GetForCurrentThread()?.CreateTimer()?;
        timer.SetInterval(RELEASE_DELAY.into())?;
        timer.SetIsRepeating(false)?;
        let hooks = Pinned(self.hooks.0.clone());
        let alive = Alive::new();
        let token = timer.Tick(&TypedEventHandler::new(move |_, _| {
            let _alive = &alive;
            let hooks = &hooks;
            guard("release", || {
                drain(&hooks.0);
                Ok(())
            });
            Ok(())
        }))?;
        PENDING.with_borrow_mut(|p| p.timer = Some((timer.clone(), token)));
        timer.Start()
    }

    /// Returns whether the thread is one to work with.
    fn register_thread(&self) -> Result<bool> {
        match KNOWN.with_borrow(|k| match **k {
            Known::No => None,
            Known::Yes(_) => Some(true),
            Known::Ending => Some(false),
        }) {
            Some(known) => return Ok(known),
            None => KNOWN.set(ManuallyDrop::new(Known::Yes(None))),
        }
        let queue = DispatcherQueue::GetForCurrentThread()?;
        threads().push(UiThread {
            id: unsafe { GetCurrentThreadId() },
            queue: queue.clone(),
            has_trays: false,
            refreshing: Arc::default(),
        });
        let hooks = Pinned(self.hooks.0.clone());
        let alive = Alive::new();
        let ending =
            TypedEventHandler::<_, DispatcherQueueShutdownStartingEventArgs>::new(move |_, _| {
                let _alive = &alive;
                let hooks = &hooks;
                cleanup("thread ending", || {
                    drain(&hooks.0);
                    thread_ending()
                });
                Ok(())
            });
        // Works without, except that its state stays behind when it ends.
        match queue.ShutdownStarting(&ending) {
            Ok(token) => KNOWN.set(ManuallyDrop::new(Known::Yes(Some((queue, token))))),
            Err(e) => link::note(format!("won't notice the end of a thread: {e}")),
        }
        Ok(true)
    }
}

/// A closed File Explorer window, for example.
fn thread_ending() -> Result<()> {
    let id = unsafe { GetCurrentThreadId() };
    threads().retain(|t| t.id != id);
    cleanup("removing the minimap", tray::remove_all);
    let result = reset_thread();
    KNOWN.set(ManuallyDrop::new(Known::Ending));
    result
}

fn drain(hooks: &IXamlDiagnosticsTestHooks) {
    let mut handles = PENDING.with_borrow_mut(|p| {
        p.armed = false;
        std::mem::take(&mut p.handles)
    });
    handles.sort_unstable();
    handles.dedup();
    for handle in handles {
        // Fails for elements that are gone already.
        if unsafe { hooks.UnregisterInstance(handle) }.is_ok() {
            RELEASED.fetch_add(1, SeqCst);
        }
    }
}

impl IVisualTreeServiceCallback_Impl for Watcher_Impl {
    unsafe fn OnVisualTreeChange(
        &self,
        relation: ParentChildRelation,
        element: VisualElement,
        mutation: i32,
    ) -> HRESULT {
        guard("OnVisualTreeChange", || {
            CALLS.fetch_add(1, SeqCst);
            let element = unsafe { Element::take(element) };
            if !self.register_thread()? {
                return Ok(());
            }
            if mutation == ADD {
                // The release below has to happen either way.
                guard("added", || self.added(&element));
            }
            self.release([element.handle, relation.parent])
        });
        // An error would stop further calls.
        S_OK
    }
}

impl IVisualTreeServiceCallback2_Impl for Watcher_Impl {
    unsafe fn OnElementStateChanged(&self, _: InstanceHandle, _: i32, _: *const u16) -> HRESULT {
        S_OK
    }
}

/// Has all minimaps brought in line with the state. Can be called from any thread, any number of
/// times: what isn't done yet is done once.
pub fn refresh_trays() {
    let trays: Vec<_> = threads().iter().filter(|t| t.has_trays).cloned().collect();
    for thread in trays {
        let refreshing = thread.refreshing;
        if refreshing.swap(true, SeqCst) {
            continue;
        }
        let flag = refreshing.clone();
        let queued = enqueue(
            &thread.queue,
            "refresh",
            Pinned(move || {
                // Before reading the state, so that a change after that leads to another refresh.
                flag.store(false, SeqCst);
                tray::refresh()
            }),
        );
        if queued.is_err() {
            refreshing.store(false, SeqCst);
            threads().retain(|t| t.id != thread.id);
        }
    }
}

/// Runs `f` on this UI thread once it is done with what it is doing.
pub fn later(what: &'static str, f: impl FnOnce() -> Result<()> + 'static) -> Result<()> {
    let queue = DispatcherQueue::GetForCurrentThread()?;
    enqueue(&queue, what, Pinned(f))
}

fn enqueue<F>(queue: &DispatcherQueue, what: &'static str, f: Pinned<F>) -> Result<()>
where
    F: FnOnce() -> Result<()> + 'static,
{
    let f = Cell::new(Some(f));
    let alive = Alive::new();
    let handler = DispatcherQueueHandler::new(move || {
        let _alive = &alive;
        // Taken out, so that it is dropped here and not wherever XAML lets go of the handler.
        if let Some(f) = f.take() {
            cleanup(what, f.0);
        }
        Ok(())
    });
    if queue.TryEnqueueWithPriority(DispatcherQueuePriority::Low, &handler)? {
        Ok(())
    } else {
        Err(Error::new(E_ABORT, "the thread is ending"))
    }
}

/// Runs `f` on every UI thread seen so far, from our own thread, and waits for them.
pub fn on_ui_threads(what: &'static str, f: impl Fn() -> Result<()> + Clone + Send + 'static) {
    let all = threads().clone();
    let started: Vec<_> = all
        .into_iter()
        .map(|thread| {
            let (tx, rx) = std::sync::mpsc::channel();
            let f = f.clone();
            let queued = enqueue(
                &thread.queue,
                what,
                Pinned(move || {
                    let result = f();
                    let _ = tx.send(());
                    result
                }),
            );
            (thread.id, queued.ok().map(|()| rx))
        })
        .collect();
    let deadline = Instant::now() + PATIENCE;
    for (id, rx) in started {
        let answered = rx.is_some_and(|rx| {
            let left = deadline.saturating_duration_since(Instant::now());
            rx.recv_timeout(left).is_ok()
        });
        if !answered {
            link::note(format!("{what}: no answer from thread {id}"));
            threads().retain(|t| t.id != id);
        }
    }
}

/// The window sources of this thread that still exist.
pub fn sources() -> Vec<DesktopWindowXamlSource> {
    let weak = SOURCES.with_borrow_mut(|s| std::mem::take(&mut s.weak));
    let mut strong = Vec::new();
    let mut live = Vec::new();
    for source in weak {
        if let Some(s) = source.upgrade() {
            strong.push(s);
            live.push(source);
        }
    }
    SOURCES.with_borrow_mut(|s| s.weak.extend(live));
    strong
}

/// Gives the diagnostics back what this thread still has waiting, ahead of the delay: nothing may
/// stay with them once we're gone, for the reason in `Watcher::release`.
pub fn release_now(hooks: &IXamlDiagnosticsTestHooks) {
    drain(hooks);
}

/// Empties this thread's state.
pub fn reset_thread() -> Result<()> {
    drop(ManuallyDrop::into_inner(SOURCES.take()));
    if let Known::Yes(Some((queue, token))) = ManuallyDrop::into_inner(KNOWN.take()) {
        queue.RemoveShutdownStarting(token)?;
    }
    if let Some((timer, token)) = ManuallyDrop::into_inner(PENDING.take()).timer {
        timer.Stop()?;
        timer.RemoveTick(token)?;
    }
    Ok(())
}

pub fn forget_threads() {
    threads().clear();
}
