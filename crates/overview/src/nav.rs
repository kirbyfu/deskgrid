//! Moving the highlight with the arrow keys.
//!
//! Everything that can be highlighted, on all monitors, is one plane: the tiles, and the cells
//! without any. An arrow goes to the nearest item in its direction, preferring those in line with
//! the current one. So Right from the rightmost tile of a cell goes on to the next cell, and from
//! the last cell of a monitor to the next monitor's grid, if it's to the right.

use deskgrid_core::{Direction, Rect};

use crate::{Hit, Layout};

/// How much being out of line counts, next to being further away.
const OUT_OF_LINE: f64 = 4.0;

/// The items, in painting order, with where they are.
fn items(layout: &Layout) -> Vec<(Hit, Rect)> {
    layout
        .items()
        .filter_map(|(hit, cell, tile)| match tile {
            Some(t) => Some((hit, t.caption.union(&t.thumbnail))),
            None if cell.tiles.is_empty() => Some((hit, cell.rect)),
            None => None,
        })
        .collect()
}

/// The item next to `from` in that direction, if there's one.
pub fn step(layout: &Layout, from: Hit, direction: Direction) -> Option<Hit> {
    let items = items(layout);
    let here = items.iter().position(|(hit, _)| *hit == from)?;
    let r = items[here].1;
    // Along the direction and across it, forward being positive.
    let axes = |r: &Rect| {
        let (x, y) = (
            (f64::from(r.left) + f64::from(r.right)) / 2.0,
            (f64::from(r.top) + f64::from(r.bottom)) / 2.0,
        );
        let (across_x, across_y) = ((r.left, r.right), (r.top, r.bottom));
        match direction {
            Direction::Left => (-x, y, across_y),
            Direction::Right => (x, y, across_y),
            Direction::Up => (-y, x, across_x),
            Direction::Down => (y, x, across_x),
        }
    };
    let (along, across, span) = axes(&r);
    let forward = matches!(direction, Direction::Right | Direction::Down);
    items
        .iter()
        .enumerate()
        .filter(|&(i, _)| i != here)
        .filter_map(|(i, (hit, other))| {
            let (a, c, s) = axes(other);
            let ahead = a - along;
            // Tiles exactly on top of each other go in painting order.
            let level = ahead == 0.0 && c == across && (i > here) == forward;
            if ahead <= 0.0 && !level {
                return None;
            }
            let apart = f64::from((s.0.max(span.0) - s.1.min(span.1)).max(0));
            let score = ahead + OUT_OF_LINE * apart + (c - across).abs() / 8.0;
            Some((score, i.abs_diff(here), i, *hit))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)))
        .map(|(_, _, _, hit)| hit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Mode,
        layout::tests::{input, window},
    };
    use Direction::*;
    use deskgrid_core::{Presence, WindowId};

    fn tile(monitor: usize, desktop: u32, id: u64) -> Hit {
        Hit::Tile {
            monitor,
            desktop,
            window: WindowId(id),
        }
    }

    fn cell(monitor: usize, desktop: u32) -> Hit {
        Hit::Cell { monitor, desktop }
    }

    #[test]
    fn around_the_grids() {
        let l = Layout::new(&input(), Mode::Real);
        let go = |from, d| step(&l, from, d);
        // A is left of B, D right of B.
        assert_eq!(go(tile(0, 0, 1), Right), Some(tile(0, 0, 2)));
        assert_eq!(go(tile(0, 0, 2), Right), Some(tile(0, 0, 4)));
        assert_eq!(go(tile(0, 0, 4), Left), Some(tile(0, 0, 2)));
        assert_eq!(
            go(tile(0, 0, 4), Right),
            Some(tile(0, 1, 4)),
            "the next cell"
        );
        assert_eq!(
            go(tile(0, 0, 1), Down),
            Some(tile(0, 0, 2)),
            "lower and in line"
        );
        assert_eq!(go(tile(0, 0, 4), Down), Some(tile(0, 3, 4)));
        assert_eq!(go(tile(0, 3, 4), Up), Some(tile(0, 0, 4)));
        assert_eq!(go(tile(0, 0, 1), Left), None);
        assert_eq!(go(tile(0, 0, 1), Up), None);
        // On to the other monitor, and its empty cells.
        assert_eq!(go(tile(0, 2, 4), Right), Some(tile(1, 0, 3)));
        assert_eq!(go(tile(1, 0, 3), Right), Some(tile(1, 1, 5)));
        assert_eq!(go(tile(1, 1, 5), Right), Some(cell(1, 2)));
        assert_eq!(go(cell(1, 2), Down), Some(cell(1, 5)));
        assert_eq!(go(cell(1, 2), Left), Some(tile(1, 1, 5)));
        assert_eq!(go(tile(1, 0, 3), Left), Some(tile(0, 2, 4)));
        assert_eq!(go(cell(0, 0), Right), None, "not an item");
    }

    #[test]
    fn piled_windows_take_turns() {
        let mut i = input();
        let max = Rect::new(0, 0, 1920, 1032);
        i.windows = vec![
            window(1, max, Presence::Pinned),
            window(2, max, Presence::Pinned),
            window(3, max, Presence::Pinned),
        ];
        let l = Layout::new(&i, Mode::Real);
        // Bottom first: 3, then 2, then 1.
        assert_eq!(step(&l, tile(0, 0, 3), Right), Some(tile(0, 0, 2)));
        assert_eq!(step(&l, tile(0, 0, 2), Right), Some(tile(0, 0, 1)));
        assert_eq!(step(&l, tile(0, 0, 1), Right), Some(tile(0, 1, 3)));
        // Backward steps through the pile one by one: 1 -> 2 -> 3.
        assert_eq!(step(&l, tile(0, 0, 1), Left), Some(tile(0, 0, 2)));
        assert_eq!(step(&l, tile(0, 0, 2), Left), Some(tile(0, 0, 3)));
        assert_eq!(step(&l, tile(0, 0, 3), Left), None);
        // Vertical stepping behaves the same way.
        assert_eq!(step(&l, tile(0, 0, 3), Down), Some(tile(0, 0, 2)));
        assert_eq!(step(&l, tile(0, 0, 2), Down), Some(tile(0, 0, 1)));
        assert_eq!(step(&l, tile(0, 0, 1), Up), Some(tile(0, 0, 2)));
        assert_eq!(step(&l, tile(0, 0, 2), Up), Some(tile(0, 0, 3)));
        assert_eq!(step(&l, tile(0, 0, 3), Up), None);
    }
}
