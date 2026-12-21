//! What the DLL is told. Whoever tracks the desktops calls [`Feed::send`], which never waits for
//! the DLL; the pipe's writer takes it from there.

use std::{
    collections::VecDeque,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
};

use deskgrid_ipc::{Mirror, ToTap};

/// If the DLL falls behind further than this, it gets the whole state instead.
const MAX_QUEUE: usize = 2000;

#[derive(Default)]
struct State {
    mirror: Mirror,
    queue: VecDeque<ToTap>,
    connected: bool,
    /// Send everything, not just the queue.
    resync: bool,
    closing: bool,
    when_ready: Option<Box<dyn FnOnce() + Send>>,
}

#[derive(Clone, Default)]
pub struct Feed(Arc<(Mutex<State>, Condvar)>);

impl Feed {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records a change and passes it on if the DLL is connected. Returns quickly from any thread.
    /// What makes no difference isn't sent. Start with the icons and a [`ToTap::Snapshot`].
    pub fn send(&self, message: ToTap) {
        let mut state = self.state();
        let state = &mut *state;
        let test = matches!(message, ToTap::Test(_));
        let changed = state.mirror.apply(&message);
        if state.mirror.is_ready()
            && let Some(tell) = state.when_ready.take()
        {
            tell();
        }
        if !(changed || test) || !state.connected {
            return;
        }
        if state.queue.len() >= MAX_QUEUE {
            state.resync = true;
        }
        if state.resync && !test {
            // Part of the mirror, which is still to be sent.
            state.queue.clear();
        } else {
            state.queue.push_back(message);
        }
        self.0.1.notify_all();
    }

    pub fn is_ready(&self) -> bool {
        self.state().mirror.is_ready()
    }

    /// Calls `f` once there is something to show, which may be now. It must not use the feed.
    pub(super) fn when_ready(&self, f: impl FnOnce() + Send + 'static) {
        let mut state = self.state();
        if state.mirror.is_ready() {
            f();
        } else {
            state.when_ready = Some(Box::new(f));
        }
    }

    pub(super) fn connected(&self) {
        let mut state = self.state();
        state.queue.clear();
        state.connected = true;
        state.resync = true;
    }

    pub(super) fn disconnected(&self) {
        self.state().connected = false;
        self.0.1.notify_all();
    }

    /// The DLL may stay again.
    pub(super) fn open(&self) {
        self.state().closing = false;
    }

    /// The DLL should go, now and whenever it connects before [`Feed::open`].
    pub(super) fn close(&self) {
        self.state().closing = true;
        self.0.1.notify_all();
    }

    /// Waits for something to send. `None` once disconnected.
    pub(super) fn next(&self) -> Option<Vec<ToTap>> {
        let mut state = self.state();
        loop {
            if !state.connected {
                return None;
            }
            if state.closing {
                state.connected = false;
                return Some(vec![ToTap::Shutdown]);
            }
            if std::mem::take(&mut state.resync) {
                // Before the first snapshot there may only be icons, which have to go too.
                let ready = state.mirror.is_ready();
                let all = state.mirror.replay();
                return Some(
                    all.filter(|m| ready || !matches!(m, ToTap::Snapshot(_)))
                        .collect(),
                );
            }
            if !state.queue.is_empty() {
                return Some(state.queue.drain(..).collect());
            }
            state = self.0.1.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }
}
