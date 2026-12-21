//! When to leave the taskbar alone: Explorer crashed repeatedly with our DLL in it, or loading the
//! DLL keeps failing.

use std::time::{Duration, Instant};

/// This many crashes within [`WINDOW`] switch the minimap off.
const LIMIT: usize = 3;
/// In seconds.
const WINDOW: u64 = 60 * 60;

/// Crashes of Explorer with our DLL in it. Saved as text, so that restarting deskgrid doesn't start
/// the count again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrashGuard {
    /// What the crashes were seen with: the DLL and the Windows version. Another combination may
    /// well work, so it starts afresh.
    setup: String,
    /// Seconds since 1970.
    crashes: Vec<u64>,
    off: Option<String>,
}

impl CrashGuard {
    pub fn new(setup: &str) -> Self {
        Self {
            setup: setup.trim().replace('\n', " "),
            crashes: Vec::new(),
            off: None,
        }
    }

    /// Anything unreadable counts as nothing.
    pub fn load(text: &str, setup: &str) -> Self {
        let mut guard = Self::new(setup);
        let mut same = false;
        for line in text.lines() {
            match line.trim_end().split_once(' ') {
                Some(("setup", s)) => same = s == guard.setup,
                Some(("crash", t)) if same => guard.crashes.extend(t.parse::<u64>().ok()),
                Some(("off", why)) if same => guard.off = Some(why.into()),
                _ => {}
            }
        }
        guard
    }

    pub fn save(&self) -> String {
        let mut text = format!("setup {}\n", self.setup);
        for time in &self.crashes {
            text += &format!("crash {time}\n");
        }
        if let Some(why) = &self.off {
            text += &format!("off {why}\n");
        }
        text
    }

    /// Records a crash. Returns how long to wait before trying again, or `None` if the minimap is
    /// off from now on.
    pub fn crashed(&mut self, now: u64) -> Option<Duration> {
        self.crashes
            .retain(|t| (now.saturating_sub(WINDOW)..=now).contains(t));
        self.crashes.push(now);
        if self.crashes.len() >= LIMIT {
            self.switch_off(&format!(
                "Explorer crashed {} times with the minimap in it",
                self.crashes.len()
            ));
        }
        let seconds = if self.crashes.len() == 1 { 5 } else { 60 };
        self.off.is_none().then_some(Duration::from_secs(seconds))
    }

    pub fn switch_off(&mut self, why: &str) {
        self.off = Some(why.replace(['\r', '\n'], " "));
    }

    /// Why the minimap is off, if it is.
    pub fn off(&self) -> Option<&str> {
        self.off.as_deref()
    }

    /// The user wants it back.
    pub fn reset(&mut self) {
        self.crashes.clear();
        self.off = None;
    }
}

/// How long after our DLL should have gone a crash still counts as its work. Windows may need a
/// while to write the crash report, and the process ends only after that.
const BLAME: Duration = Duration::from_secs(120);

/// One Explorer process that the DLL was loaded into, or should have been.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Attempt {
    ended: Option<Instant>,
}

impl Attempt {
    /// From right before the DLL is loaded, as that can already crash Explorer.
    pub fn begin(&mut self) {
        self.ended = None;
    }

    /// It failed, or the DLL has left. The first word on it counts.
    pub fn end(&mut self, now: Instant) {
        self.ended.get_or_insert(now);
    }

    /// Whether a crash of this Explorer is to be put down to the DLL.
    pub fn is_to_blame(&self, now: Instant) -> bool {
        self.ended
            .is_none_or(|ended| now.saturating_duration_since(ended) < BLAME)
    }
}

/// Waits between failed attempts, longer each time.
#[derive(Debug, Clone, Default)]
pub struct Backoff {
    failures: usize,
}

impl Backoff {
    /// How long to wait after another failure, or `None` to give up.
    pub fn failed(&mut self) -> Option<Duration> {
        let seconds = [2, 10, 60, 300].get(self.failures).copied()?;
        self.failures += 1;
        Some(Duration::from_secs(seconds))
    }

    pub fn reset(&mut self) {
        self.failures = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_crashes_in_an_hour() {
        let mut g = CrashGuard::new("a");
        assert_eq!(g.crashed(1000), Some(Duration::from_secs(5)));
        assert_eq!(g.crashed(1010), Some(Duration::from_secs(60)));
        assert_eq!(g.crashed(1010 + WINDOW + 1), Some(Duration::from_secs(5)));
        assert_eq!(g.off(), None);
        g.crashed(1010 + WINDOW + 2);
        assert_eq!(g.crashed(1010 + WINDOW + 3), None);
        assert!(g.off().unwrap().contains("3 times"));
        g.reset();
        assert_eq!(g, CrashGuard::new("a"));
    }

    #[test]
    fn clock_set_back() {
        let mut g = CrashGuard::new("a");
        g.crashed(5000);
        g.crashed(5001);
        assert!(g.crashed(10).is_some(), "crashes in the future don't count");
    }

    #[test]
    fn survives_a_restart_but_not_an_update() {
        let mut g = CrashGuard::new("abc 26100");
        g.crashed(1000);
        assert_eq!(CrashGuard::load(&g.save(), "abc 26100"), g);
        g.switch_off("it\nbroke");
        assert_eq!(CrashGuard::load(&g.save(), "abc 26100"), g);
        assert_eq!(
            CrashGuard::load(&g.save(), "abd 26100"),
            CrashGuard::new("abd 26100")
        );
        assert_eq!(
            CrashGuard::load("off x\ncrash\nsetup", "a"),
            CrashGuard::new("a")
        );
    }

    #[test]
    fn crashes_after_a_failed_load_count() {
        let t = Instant::now();
        let mut a = Attempt::default();
        assert!(a.is_to_blame(t + BLAME * 100), "while the DLL is in there");
        a.end(t);
        assert!(a.is_to_blame(t + Duration::from_secs(20)));
        a.end(t + BLAME);
        assert!(!a.is_to_blame(t + BLAME), "counted from the first end");
        a.begin();
        assert!(a.is_to_blame(t + BLAME * 2));
    }

    #[test]
    fn backoff_gives_up() {
        let mut b = Backoff::default();
        let waits: Vec<_> = std::iter::from_fn(|| b.failed()).collect();
        assert!(waits.len() == 4 && waits.is_sorted());
        b.reset();
        assert_eq!(b.failed(), Some(waits[0]));
    }
}
