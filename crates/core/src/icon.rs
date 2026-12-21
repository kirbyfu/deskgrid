//! The app's icon: a 2x3 grid with one cell highlighted, drawn to fit whole pixels at any size.

use crate::colour::Rgb;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IconColours {
    pub cell: Rgb,
    pub current: Rgb,
}

/// `size` x `size` pixels from the top left, `None` for transparent.
pub fn draw(size: u32, colours: IconColours) -> Vec<Option<Rgb>> {
    let gap = (size / 16).max(1);
    let w = (size.saturating_sub(2 * gap) / 3).max(1);
    let h = (w * 5 / 4).min(size.saturating_sub(gap) / 2).max(1);
    let left = size.saturating_sub(3 * w + 2 * gap) / 2;
    let top = size.saturating_sub(2 * h + gap) / 2;
    // The cell a position lies in, or `None` between cells and outside.
    let cell = |at: u32, start: u32, len: u32, n: u32| {
        let at = at.checked_sub(start)?;
        let i = at / (len + gap);
        (i < n && at % (len + gap) < len).then_some(i)
    };
    (0..size * size)
        .map(|i| {
            let col = cell(i % size, left, w, 3)?;
            let row = cell(i / size, top, h, 2)?;
            Some(if (row, col) == (0, 1) {
                colours.current
            } else {
                colours.cell
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn six_equal_cells_at_every_size() {
        let (cell, current) = (Rgb(255, 255, 255), Rgb(0, 120, 215));
        for size in [16, 20, 24, 28, 32, 40, 48, 64, 256] {
            let px = draw(size, IconColours { cell, current });
            assert_eq!(px.len() as u32, size * size);
            let count = |c| px.iter().filter(|p| **p == Some(c)).count();
            assert!(count(current) > 0, "{size}");
            assert_eq!(count(cell), 5 * count(current), "{size}: nothing cut off");
            let used = px.iter().flatten().count() as u32;
            assert!(used * 5 > size * size * 2, "{size}: fills the icon");
        }
        draw(0, IconColours { cell, current });
        draw(1, IconColours { cell, current });
    }
}
