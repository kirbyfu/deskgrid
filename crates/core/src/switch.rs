//! Tracks the desktop we are heading for while Windows catches up.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

/// Quick successive key presses are computed from [`target`](Self::target), never from the last
/// desktop Windows confirmed.
///
/// On a key press: [`set_target`](Self::set_target), then ask Windows to switch to whatever
/// [`next_switch`](Self::next_switch) returns. Several presses handled together therefore
/// collapse into one switch. Pass every change event from Windows to
/// [`confirmed`](Self::confirmed).
#[derive(Debug, Clone)]
pub struct SwitchTracker {
    current: u32,
    target: u32,
    /// Switches asked of Windows whose change event hasn't arrived, oldest first.
    in_flight: VecDeque<u32>,
}

impl SwitchTracker {
    pub fn new(current: u32) -> Self {
        Self {
            current,
            target: current,
            in_flight: VecDeque::new(),
        }
    }

    /// The last desktop Windows told us about.
    pub fn current(&self) -> u32 {
        self.current
    }

    /// Where we'll be once everything asked for has happened.
    pub fn target(&self) -> u32 {
        self.target
    }

    pub fn set_target(&mut self, desktop: u32) {
        self.target = desktop;
    }

    /// The switch to ask Windows for now, if any. It is recorded as in flight, so call
    /// [`resync`](Self::resync) if Windows refuses it.
    pub fn next_switch(&mut self) -> Option<u32> {
        if self.target == self.heading() {
            return None;
        }
        self.in_flight.push_back(self.target);
        Some(self.target)
    }

    /// Windows reports that `desktop` is now current.
    ///
    /// The event for one of our own earlier switches leaves a newer target alone. Anything we
    /// didn't ask for is an external switch (Task View, activating a window elsewhere) and
    /// becomes the target, unless a key press is still waiting in `next_switch`.
    ///
    /// Returns true for an external switch, so copied windows need to follow it.
    pub fn confirmed(&mut self, desktop: u32) -> bool {
        if self.in_flight.is_empty() && desktop == self.current {
            return false; // already known
        }
        let press_waiting = self.press_waiting();
        self.current = desktop;
        if let Some(at) = self.in_flight.iter().position(|&d| d == desktop) {
            self.in_flight.drain(..=at);
            return false;
        }
        self.in_flight.clear();
        if !press_waiting {
            self.target = desktop;
        }
        true
    }

    /// Drops all assumptions and starts from the actual current desktop. For failed switches, and
    /// whenever desktops are created, closed or reordered (indices changed their meaning).
    pub fn resync(&mut self, current: u32) {
        *self = Self::new(current);
    }

    /// Windows went to `desktop` although nobody asked for it: keeps the target, so that
    /// [`next_switch`](Self::next_switch) asks for it again.
    fn strayed(&mut self, desktop: u32) {
        self.current = desktop;
        self.in_flight.clear();
    }

    fn press_waiting(&self) -> bool {
        self.target != self.heading()
    }

    /// Where Windows ends up with the switches asked for so far.
    fn heading(&self) -> u32 {
        self.in_flight.back().copied().unwrap_or(self.current)
    }
}

/// What to do now, from [`Switcher::step`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Ask Windows for this desktop, then call [`Switcher::switched`] or [`Switcher::resync`].
    Switch(u32),
    /// Nothing until then, unless something happens first.
    Wait(Instant),
    /// The last switch is over and no other is needed.
    Rest,
}

/// Explorer's reaction to an activation comes a little later than the activation itself.
const LEAST: Duration = Duration::from_millis(15);
/// How long to wait for an activation that doesn't come.
const MOST: Duration = Duration::from_millis(100);
/// A shell that was slow to activate is slow to react, too.
const SLOWNESS: u32 = 4;
/// How long to be on the wrong desktop before correcting it. At once would only feed the to and fro.
const PATIENCE: Duration = Duration::from_millis(60);
/// For this long after our own switch, another one that the user did nothing for is a bounce.
const BOUNCE: Duration = Duration::from_millis(1000);
/// The same after a window was brought here, to which Explorer reacts within some 10 ms.
const HOLD: Duration = Duration::from_millis(250);
/// Corrections per key press. After that, whoever keeps switching gets their way.
const MAX_REPAIRS: u32 = 5;

/// Holds the next switch back after one of ours.
#[derive(Debug, Clone)]
struct Gate {
    switched: Instant,
    activated: Option<Instant>,
}

impl Gate {
    /// When to look again, or `None` once the gate is open.
    fn wait(&self, now: Instant) -> Option<Instant> {
        let least = self.switched + LEAST;
        let most = self.switched + MOST;
        let opens = match self.activated {
            Some(at) => {
                let took = at.saturating_duration_since(self.switched);
                (self.switched + took * SLOWNESS).clamp(least, most)
            }
            None if now < least => least,
            None => most,
        };
        (now < opens).then_some(opens)
    }
}

/// Decides when to ask Windows for which desktop: a [`SwitchTracker`] that also keeps Windows from
/// bouncing back (see `docs/spikes/switching.md` in the git history).
///
/// After a switch the shell activates a window on the new desktop, and Explorer handles that a
/// little later. If we have moved on by then it goes back to that desktop. So the next switch is
/// held back until the activation is over; key presses meanwhile only change the target. If
/// Windows bounces anyway, the switch is repeated.
///
/// After every call, act on [`step`](Self::step) until it says to wait or rest.
#[derive(Debug, Clone)]
pub struct Switcher {
    tracker: SwitchTracker,
    gate: Option<Gate>,
    /// Until then, a switch that nobody asked for is a bounce.
    guarded: Option<Instant>,
    /// Windows bounced to another desktop at this time.
    wrong_since: Option<Instant>,
    repairs: u32,
}

impl Switcher {
    pub fn new(current: u32) -> Self {
        Self {
            tracker: SwitchTracker::new(current),
            gate: None,
            guarded: None,
            wrong_since: None,
            repairs: 0,
        }
    }

    /// The last desktop Windows told us about.
    pub fn current(&self) -> u32 {
        self.tracker.current()
    }

    /// The desktop to compute the next one from.
    pub fn target(&self) -> u32 {
        self.tracker.target()
    }

    /// The shell may still be busy with our last switch.
    pub fn is_under_way(&self) -> bool {
        self.gate.is_some()
    }

    /// The user wants this desktop.
    pub fn press(&mut self, desktop: u32) {
        self.tracker.set_target(desktop);
        self.wrong_since = None;
        self.repairs = 0;
    }

    pub fn step(&mut self, now: Instant) -> Step {
        if let Some(gate) = &self.gate {
            if let Some(until) = gate.wait(now) {
                return Step::Wait(until);
            }
            self.gate = None;
        }
        if let Some(since) = self.wrong_since {
            if now < since + PATIENCE {
                return Step::Wait(since + PATIENCE);
            }
            self.wrong_since = None;
            self.repairs += 1;
        }
        match self.tracker.next_switch() {
            Some(desktop) => {
                self.guarded = Some(now + BOUNCE);
                Step::Switch(desktop)
            }
            None => Step::Rest,
        }
    }

    /// A window was brought to the current desktop. Should Explorer still go to where it was, that
    /// is a bounce.
    pub fn hold(&mut self, now: Instant) {
        self.guarded = self.guarded.max(Some(now + HOLD));
        self.repairs = 0;
    }

    /// Windows carried out the switch from the last [`Step::Switch`], at `now`.
    pub fn switched(&mut self, now: Instant) {
        self.gate = Some(Gate {
            switched: now,
            activated: None,
        });
    }

    /// A window that is visible on the new desktop became active.
    pub fn activated(&mut self, now: Instant) {
        if let Some(gate) = &mut self.gate {
            gate.activated = Some(now);
        }
    }

    /// True if the shell has had time to activate a window and hasn't. If there is none it could
    /// activate, call [`nothing_to_activate`](Self::nothing_to_activate).
    pub fn lacks_activation(&self, now: Instant) -> bool {
        self.gate
            .as_ref()
            .is_some_and(|g| g.activated.is_none() && now >= g.switched + LEAST)
    }

    /// Opens the gate without an activation.
    pub fn nothing_to_activate(&mut self) {
        self.gate = None;
    }

    /// Windows reports that `desktop` is now current, or was found to be on it. Returns true if
    /// something else than us switched there.
    ///
    /// `by_user`: since the last press, the user clicked something or pressed other keys, so they
    /// may have switched by other means.
    pub fn confirmed(&mut self, now: Instant, desktop: u32, by_user: bool) -> bool {
        let bounced = desktop != self.target()
            && !self.tracker.in_flight.contains(&desktop)
            && self.repairs < MAX_REPAIRS
            && !by_user
            && self.guarded.is_some_and(|until| now < until);
        if bounced {
            if !self.tracker.press_waiting() {
                self.wrong_since = Some(now);
            }
            self.tracker.strayed(desktop);
            return false;
        }
        self.wrong_since = None;
        // Arriving where we wanted to be is never external, even if it took Windows a detour.
        let wanted = desktop == self.target();
        self.tracker.confirmed(desktop) && !wanted
    }

    /// See [`SwitchTracker::resync`].
    pub fn resync(&mut self, current: u32) {
        *self = Self::new(current);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::{Direction, Grid};

    fn press_right(t: &mut SwitchTracker) -> Option<u32> {
        t.set_target(Grid::default().step(t.target(), Direction::Right, true));
        t.next_switch()
    }

    #[test]
    fn stale_confirmation_does_not_undo_a_newer_target() {
        let mut t = SwitchTracker::new(0);
        assert_eq!(press_right(&mut t), Some(1));
        assert_eq!(press_right(&mut t), Some(2));
        assert!(!t.confirmed(1));
        assert_eq!((t.current(), t.target()), (1, 2));
        assert_eq!(
            t.next_switch(),
            None,
            "the switch to 2 is already under way"
        );
        assert_eq!(press_right(&mut t), Some(0), "computed from 2, wrapping");
        assert!(!t.confirmed(2));
        assert!(!t.confirmed(0));
        assert_eq!((t.current(), t.target()), (0, 0));
    }

    #[test]
    fn skipped_intermediate_confirmation() {
        let mut t = SwitchTracker::new(0);
        press_right(&mut t);
        press_right(&mut t);
        assert!(!t.confirmed(2));
        // The event for 1 never came; going there later is an external switch.
        assert!(t.confirmed(1));
        assert_eq!(t.target(), 1);
    }

    #[test]
    fn returning_to_a_desktop_that_is_still_in_flight() {
        let mut t = SwitchTracker::new(0);
        for d in [1, 0, 1] {
            t.set_target(d);
            assert_eq!(t.next_switch(), Some(d));
        }
        assert!(!t.confirmed(1));
        assert!(!t.confirmed(0));
        assert_eq!(t.target(), 1, "the last press still counts");
        assert!(!t.confirmed(1));
        assert!(t.confirmed(0));
    }

    #[test]
    fn presses_that_cancel_out_ask_for_nothing() {
        let mut t = SwitchTracker::new(0);
        t.set_target(1);
        t.set_target(0);
        assert_eq!(t.next_switch(), None);
        // and leave nothing behind that would swallow a real external switch
        assert!(t.confirmed(1));
        assert_eq!(t.target(), 1);
    }

    #[test]
    fn external_switch_takes_over_the_target() {
        let mut t = SwitchTracker::new(0);
        press_right(&mut t);
        assert!(t.confirmed(4));
        assert_eq!((t.current(), t.target()), (4, 4));
        assert_eq!(press_right(&mut t), Some(5));
    }

    #[test]
    fn external_switch_does_not_swallow_a_waiting_press() {
        let mut t = SwitchTracker::new(0);
        t.set_target(1);
        t.confirmed(4);
        assert_eq!(t.next_switch(), Some(1));
    }

    const fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_press_goes_out_at_once_and_the_next_waits_for_the_shell() {
        let t = Instant::now();
        let mut s = Switcher::new(0);
        s.press(1);
        assert_eq!(s.step(t), Step::Switch(1));
        s.switched(t);
        s.press(2);
        s.press(3);
        assert_eq!(s.step(t), Step::Wait(t + ms(15)));
        assert!(!s.confirmed(t + ms(1), 1, false));
        s.activated(t + ms(3));
        assert_eq!(s.step(t + ms(14)), Step::Wait(t + ms(15)));
        assert_eq!(
            s.step(t + ms(15)),
            Step::Switch(3),
            "straight to the latest"
        );
        s.switched(t + ms(16));
        assert!(!s.confirmed(t + ms(17), 3, false));
        s.activated(t + ms(18));
        assert_eq!(s.step(t + ms(31)), Step::Rest);
    }

    #[test]
    fn holding_undoes_a_late_reaction_but_not_later_switches() {
        let t = Instant::now();
        let mut s = Switcher::new(0);
        s.hold(t);
        assert_eq!(s.step(t), Step::Rest);
        assert!(!s.confirmed(t + ms(12), 1, false));
        assert_eq!(s.step(t + ms(12)), Step::Wait(t + ms(72)));
        assert_eq!(s.step(t + ms(72)), Step::Switch(0));

        let mut s = Switcher::new(0);
        s.hold(t);
        assert!(s.confirmed(t + ms(12), 1, true), "the user did it");
        assert_eq!(s.target(), 1);

        let mut s = Switcher::new(0);
        s.hold(t);
        assert!(s.confirmed(t + ms(250), 1, false));
        assert_eq!(s.target(), 1);
    }

    #[test]
    fn a_slow_shell_gets_more_time_but_not_forever() {
        let t = Instant::now();
        let mut s = Switcher::new(0);
        s.press(1);
        s.step(t);
        s.switched(t);
        assert!(!s.lacks_activation(t + ms(14)));
        assert!(s.lacks_activation(t + ms(15)));
        assert_eq!(s.step(t + ms(15)), Step::Wait(t + ms(100)));
        s.activated(t + ms(20));
        assert_eq!(s.step(t + ms(20)), Step::Wait(t + ms(80)));
        s.activated(t + ms(40));
        assert_eq!(s.step(t + ms(80)), Step::Wait(t + ms(100)));
        assert_eq!(s.step(t + ms(100)), Step::Rest);
    }

    #[test]
    fn empty_desktops_need_no_activation() {
        let t = Instant::now();
        let mut s = Switcher::new(0);
        s.press(1);
        s.step(t);
        s.switched(t);
        s.press(2);
        assert!(s.lacks_activation(t + ms(15)));
        s.nothing_to_activate();
        assert_eq!(s.step(t + ms(15)), Step::Switch(2));
    }

    /// On desktop 2 after two switches, the gate open.
    fn arrived(t: Instant) -> Switcher {
        let mut s = Switcher::new(0);
        for (d, at) in [(1, t), (2, t + ms(20))] {
            s.press(d);
            assert_eq!(s.step(at), Step::Switch(d));
            s.switched(at);
            s.confirmed(at, d, false);
            s.activated(at);
        }
        assert_eq!(s.step(t + ms(40)), Step::Rest);
        s
    }

    #[test]
    fn a_bounce_is_corrected_after_a_while() {
        let t = Instant::now();
        let mut s = arrived(t);
        assert!(!s.confirmed(t + ms(50), 1, false), "not an external switch");
        assert_eq!((s.current(), s.target()), (1, 2));
        assert_eq!(s.step(t + ms(50)), Step::Wait(t + ms(110)));
        assert_eq!(s.step(t + ms(110)), Step::Switch(2));

        // It went back by itself.
        let mut s = arrived(t);
        s.confirmed(t + ms(50), 1, false);
        assert!(!s.confirmed(t + ms(60), 2, false));
        assert_eq!(s.step(t + ms(60)), Step::Rest);

        // A new press doesn't wait.
        let mut s = arrived(t);
        s.confirmed(t + ms(50), 1, false);
        s.press(4);
        assert_eq!(s.step(t + ms(51)), Step::Switch(4));
    }

    #[test]
    fn a_switch_that_windows_ignored_is_repeated() {
        let t = Instant::now();
        let mut s = Switcher::new(0);
        s.press(1);
        s.step(t);
        s.switched(t);
        assert_eq!(s.step(t + ms(100)), Step::Rest);
        assert!(
            !s.confirmed(t + ms(100), 0, false),
            "found by asking Windows"
        );
        assert_eq!(s.step(t + ms(160)), Step::Switch(1));
    }

    #[test]
    fn external_switches_are_respected() {
        let t = Instant::now();
        let mut s = arrived(t);
        assert!(s.confirmed(t + ms(50), 1, true), "clicked");
        assert_eq!((s.step(t + ms(50)), s.target()), (Step::Rest, 1));
        assert!(!s.confirmed(t + ms(51), 1, true), "reported twice");

        let mut s = arrived(t);
        assert!(s.confirmed(t + ms(1100), 1, false), "too late for a bounce");
        assert_eq!((s.step(t + ms(1100)), s.target()), (Step::Rest, 1));
    }

    #[test]
    fn gives_up_against_a_persistent_opponent() {
        let mut t = Instant::now();
        let mut s = arrived(t);
        t += ms(40);
        let mut corrections = 0;
        while !s.confirmed(t, 1, false) {
            t += PATIENCE;
            assert_eq!(s.step(t), Step::Switch(2));
            s.switched(t);
            s.confirmed(t, 2, false);
            s.activated(t);
            t += ms(20);
            assert_eq!(s.step(t), Step::Rest);
            corrections += 1;
        }
        assert_eq!(corrections, MAX_REPAIRS);
        assert_eq!(s.target(), 1);
    }
}
