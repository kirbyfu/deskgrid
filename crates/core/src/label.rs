//! When to hide the window in which Windows shows a desktop's name after each switch.
//!
//! Explorer has one window for that and for its indicators: volume, brightness, airplane mode,
//! microphone and camera. It is reused, one can replace the other while it is visible, and their
//! sizes overlap. So it may only be transparent while it is known to show a desktop's name, or
//! while it is hidden and a switch is about to bring that up. If in doubt it stays visible: a lost
//! volume indicator is worse than a desktop's name.

use std::time::{Duration, Instant};

use crate::Rect;

/// How long after a switch the name can still turn up. Usually it takes a few milliseconds, or
/// 0.2 s if an indicator has to go first.
const EXPECTED: Duration = Duration::from_secs(2);
/// Windows tells when the window is resized, but the next content can have the same size.
const LOOK_AGAIN: Duration = Duration::from_millis(250);
/// After failing to find out what it shows.
const RETRY: Duration = Duration::from_millis(30);
/// Failures in a row until it counts as something else.
const FAILURES: u32 = 3;

/// What the window shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Content {
    /// The window is hidden.
    Nothing,
    DesktopName,
    Indicator,
    /// Couldn't find out.
    Unknown,
}

#[derive(Debug)]
pub struct Policy {
    /// Never [`Content::Unknown`].
    shows: Content,
    failures: u32,
    /// A desktop's name may turn up until then.
    expected: Option<Instant>,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            shows: Content::Nothing,
            failures: 0,
            expected: None,
        }
    }
}

impl Policy {
    /// A switch is about to be made.
    pub fn switching(&mut self, now: Instant, visible: bool) {
        self.expected = Some(now + EXPECTED);
        self.failures = 0;
        if !visible {
            self.shows = Content::Nothing;
        } else if self.shows == Content::Nothing {
            // It came up unnoticed, so not because of a switch.
            self.shows = Content::Indicator;
        }
    }

    /// Somebody has looked at the window.
    pub fn saw(&mut self, content: Content) {
        if content != Content::Unknown {
            self.failures = 0;
            self.shows = content;
            return;
        }
        self.failures += 1;
        if self.failures >= FAILURES {
            self.shows = Content::Indicator;
        }
    }

    pub fn is_transparent(&self, now: Instant) -> bool {
        match self.shows {
            Content::DesktopName => true,
            Content::Nothing => self.is_expecting(now),
            Content::Indicator | Content::Unknown => false,
        }
    }

    /// How soon to look at the window again if nothing happens. `None` if there is no more need to
    /// follow it until the next switch.
    pub fn look_again(&self, now: Instant) -> Option<Duration> {
        if !self.is_expecting(now) && self.shows != Content::DesktopName {
            None
        } else if (1..FAILURES).contains(&self.failures) {
            Some(RETRY)
        } else {
            Some(LOOK_AGAIN)
        }
    }

    fn is_expecting(&self, now: Instant) -> bool {
        self.expected.is_some_and(|until| now < until)
    }
}

/// Whether the text in the window is a desktop's name and not, say, "Airplane mode on". `names`
/// are those the user gave. Without one a desktop is called "Desktop 2" in Windows' language, so
/// the number has to do.
pub fn is_desktop_name(text: &str, names: &[String]) -> bool {
    let text = text.trim();
    !text.is_empty()
        && (text.contains(char::is_numeric) || names.iter().any(|name| name.trim() == text))
}

/// Whether a hidden window of the right class can be that window, by its size: 169x61 at 100%, but
/// the width depends on what it showed last. The user can choose its place on the screen.
pub fn can_be_label(window: Rect, dpi: u32) -> bool {
    let scaled = |n: i64| n * i64::from(dpi) / 96;
    (window.height() - scaled(61)).abs() <= scaled(4)
        && (scaled(90)..=scaled(500)).contains(&window.width())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn an_indicator_is_never_hidden_without_a_switch() {
        let now = Instant::now();
        let mut p = Policy::default();
        assert!(!p.is_transparent(now));
        assert_eq!(p.look_again(now), None, "nothing to do when idle");
        p.saw(Content::Indicator);
        assert!(!p.is_transparent(now));
    }

    #[test]
    fn the_name_is_hidden_from_before_it_shows_until_it_is_gone() {
        let now = Instant::now();
        let mut p = Policy::default();
        p.switching(now, false);
        assert!(p.is_transparent(now), "before Windows shows it");
        p.saw(Content::DesktopName);
        // However long it stays.
        assert!(p.is_transparent(now + ms(10_000)));
        assert!(p.look_again(now + ms(10_000)).is_some());
        p.saw(Content::Nothing);
        assert!(!p.is_transparent(now + EXPECTED));
        assert_eq!(p.look_again(now + EXPECTED), None);
    }

    #[test]
    fn an_indicator_right_after_a_switch_is_visible() {
        let now = Instant::now();
        let mut p = Policy::default();
        // Instead of the name.
        p.switching(now, false);
        p.saw(Content::Indicator);
        assert!(!p.is_transparent(now));
        // Replacing it.
        p.switching(now, false);
        p.saw(Content::DesktopName);
        p.saw(Content::Indicator);
        assert!(!p.is_transparent(now));
    }

    #[test]
    fn a_switch_while_an_indicator_shows() {
        let now = Instant::now();
        // Nobody was looking when it came up.
        let mut p = Policy::default();
        p.switching(now, true);
        assert!(!p.is_transparent(now), "it is still there");
        p.saw(Content::Indicator);
        assert!(!p.is_transparent(now));
        assert!(p.look_again(now).is_some(), "the name is still to come");
        p.saw(Content::DesktopName);
        assert!(p.is_transparent(now));
    }

    #[test]
    fn a_switch_while_the_name_shows() {
        let now = Instant::now();
        let mut p = Policy::default();
        p.switching(now, false);
        p.saw(Content::DesktopName);
        p.switching(now + ms(100), true);
        assert!(p.is_transparent(now + ms(100)));
    }

    #[test]
    fn gives_up_when_no_name_turns_up() {
        let now = Instant::now();
        let mut p = Policy::default();
        p.switching(now, false);
        assert!(!p.is_transparent(now + EXPECTED));
        assert_eq!(p.look_again(now + EXPECTED), None);
    }

    #[test]
    fn visible_if_in_doubt() {
        let now = Instant::now();
        let mut p = Policy::default();
        p.switching(now, false);
        p.saw(Content::DesktopName);
        p.saw(Content::Unknown);
        assert!(p.is_transparent(now), "once can be bad timing");
        assert_eq!(p.look_again(now), Some(RETRY));
        p.saw(Content::Unknown);
        p.saw(Content::Unknown);
        assert!(!p.is_transparent(now));
        p.saw(Content::DesktopName);
        assert!(p.is_transparent(now));
    }

    #[test]
    fn tells_names_from_other_texts() {
        let names = ["Work".to_string(), " Side project ".to_string()];
        for text in ["Desktop 2", "桌面 3", "Work", "Side project"] {
            assert!(is_desktop_name(text, &names), "{text}");
        }
        for text in ["", " ", "Airplane mode on", "Camera off", "work"] {
            assert!(!is_desktop_name(text, &names), "{text}");
        }
        assert!(!is_desktop_name("", &[String::new()]), "no name set");
    }

    #[test]
    fn accepts_only_the_window() {
        let at = |x, y, w, h| Rect::new(x, y, x + w, y + h);
        for (window, dpi) in [
            (at(555, 691, 169, 61), 96),
            (at(523, 690, 234, 62), 96), // last showed the volume
            (at(490, 693, 300, 59), 96), // new
            (at(20, 20, 169, 61), 96),   // moved to the corner
            (at(1153, 1250, 254, 92), 144),
        ] {
            assert!(can_be_label(window, dpi), "{window:?}");
        }
        for (window, dpi) in [
            (at(555, 691, 169, 61), 144), // too small for 150%
            (at(0, 0, 1280, 800), 96),    // Task View
            (at(340, 200, 600, 300), 96), // Alt+Tab
            (at(0, 0, 0, 0), 96),
        ] {
            assert!(!can_be_label(window, dpi), "{window:?}");
        }
    }
}
