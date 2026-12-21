//! Which taskbars get a minimap.

/// For each tray whether it gets one when only the primary taskbar should. `primary` says whether
/// it's on that one, as far as that's known. Of those that aren't known the first gets one while
/// there is no better candidate: not a minimap on every taskbar, but not none either.
pub fn on_primary(primary: &[Option<bool>]) -> Vec<bool> {
    let known = primary.contains(&Some(true));
    let guess = primary.iter().position(Option::is_none).filter(|_| !known);
    let shows = |(i, p): (usize, &Option<bool>)| *p == Some(true) || Some(i) == guess;
    primary.iter().enumerate().map(shows).collect()
}

/// A taskbar window, or the XAML in one: width and height in device pixels, and the scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Size {
    pub width: f64,
    pub height: f64,
    pub scale: f64,
}

/// Whether a tray is on the primary taskbar, told by the size of what it's in, if that's enough to
/// tell. `others` are the secondary taskbars.
pub fn is_primary(tray: Size, primary: Size, others: &[Size]) -> Option<bool> {
    if others.is_empty() {
        return Some(true);
    }
    let like = |other: &Size| {
        let near = |a: f64, b: f64, by: f64| (a - b).abs() <= by;
        near(tray.width, other.width, 2.0)
            && near(tray.height, other.height, 2.0)
            && near(tray.scale, other.scale, 0.01)
    };
    match (like(&primary), others.iter().any(like)) {
        (true, false) => Some(true),
        (false, true) => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_most_one_guess_and_never_none() {
        let (yes, no) = (Some(true), Some(false));
        assert_eq!(on_primary(&[no, yes, None]), [false, true, false]);
        assert_eq!(on_primary(&[no, None, None]), [false, true, false]);
        assert_eq!(on_primary(&[None]), [true]);
        assert_eq!(
            on_primary(&[yes, yes]),
            [true, true],
            "one is on its way out"
        );
        assert_eq!(on_primary(&[no]), [false]);
        assert!(on_primary(&[]).is_empty());
    }

    #[test]
    fn told_by_size() {
        let size = |width, height, scale| Size {
            width,
            height,
            scale,
        };
        let (full, uhd) = (size(1920.0, 48.0, 1.0), size(3840.0, 72.0, 1.5));
        assert_eq!(is_primary(full, full, &[]), Some(true));
        assert_eq!(is_primary(uhd, full, &[uhd]), Some(false));
        assert_eq!(is_primary(uhd, uhd, &[full]), Some(true));
        assert_eq!(is_primary(full, full, &[full]), None, "same monitors");
        assert_eq!(is_primary(full, uhd, &[uhd]), None, "like none of them");
    }
}
