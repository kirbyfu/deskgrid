//! The spread arrangement of one cell: every window visible, each near where it really is.
//!
//! Each window is shown as a box: its thumbnail, its caption strip above it, and half a gap all
//! around. All thumbnails are scaled alike, so windows keep their sizes relative to each other,
//! and never larger than the cell shows the real screen ([`Mode::Real`](crate::Mode::Real)).
//!
//! 1. If the boxes don't overlap at that scale, and fit, the windows stay where they really are.
//!    The whole may move a little to make room for a caption at the top.
//! 2. Otherwise they go in rows, like lines of text. The windows are taken from the top of the
//!    screen down, by their middles, and cut into rows so that the widest row is as narrow as can
//!    be. Every number of rows is tried, and the one that lets the windows be largest wins; among
//!    those within [`TOLERANCE`] of it, the one that moves the windows least.
//! 3. Within that, everything is as close as it can be to where the cell shows it on the real
//!    screen: the rows keep their order from top to bottom, the windows in a row theirs from left
//!    to right, and nothing overlaps; within that, the sum of the squares of the distances is as
//!    small as can be ([`line_up`]). In a row with room to spare a window moves up or down
//!    towards its real place as well. So a few windows stay close to where they are, while many
//!    fill the cell.
//!
//! Captions and gaps have a fixed size on the overview, and so they take more of the screen the
//! smaller the windows are shown. Rows are made again with the new scale until it settles, and
//! if it doesn't the captions shrink that last bit.
//!
//! The result depends on the windows' places and sizes only, with ids to break ties: not on the
//! stacking order, so that focusing a window changes nothing. A window that moves a little stays
//! in its row and moves a little, unless it passes another one.

use deskgrid_core::{Rect, WindowId};

use crate::layout::Projection;

/// Times to make the rows again with a smaller scale. It usually settles after two or three.
const ROUNDS: usize = 8;
/// How much smaller the windows may be in exchange for being closer to where they are.
const TOLERANCE: f64 = 0.03;

/// A rectangle, unrounded.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Frame {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl Frame {
    /// At least a pixel wide and high, so that nothing divides by zero.
    fn of(r: &Rect) -> Self {
        let (left, top) = (f64::from(r.left), f64::from(r.top));
        Self {
            left,
            top,
            right: f64::from(r.right).max(left + 1.0),
            bottom: f64::from(r.bottom).max(top + 1.0),
        }
    }

    fn at(left: f64, top: f64, width: f64, height: f64) -> Self {
        Self {
            left,
            top,
            right: left + width,
            bottom: top + height,
        }
    }

    fn width(&self) -> f64 {
        self.right - self.left
    }

    fn height(&self) -> f64 {
        self.bottom - self.top
    }

    fn centre(&self) -> (f64, f64) {
        (
            (self.left + self.right) / 2.0,
            (self.top + self.bottom) / 2.0,
        )
    }

    fn union(&self, other: &Self) -> Self {
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }

    fn overlaps(&self, other: &Self) -> bool {
        self.left < other.right
            && other.left < self.right
            && self.top < other.bottom
            && other.top < self.bottom
    }
}

/// Where the boxes go on the overview.
struct Arrangement {
    /// Overview pixels per screen pixel.
    zoom: f64,
    /// In the order of the windows.
    boxes: Vec<Frame>,
    /// How far they are from where they want to be.
    cost: f64,
}

/// Where each window's caption and thumbnail go, in the order given. `real` is how the cell shows
/// the real screen, `area` the part of the cell to use, `caption` and `gap` sizes on the overview.
pub(crate) fn spread(
    windows: &[(WindowId, Rect)],
    real: &Projection,
    area: &Rect,
    caption: f64,
    gap: f64,
) -> Vec<(Rect, Rect)> {
    if windows.is_empty() {
        return Vec::new();
    }
    let rects: Vec<Frame> = windows.iter().map(|(_, r)| Frame::of(r)).collect();
    let area = Frame::of(area);
    let full = real.scale();
    // In screen pixels, for windows shown at `scale`.
    let boxes = |scale: f64| -> Vec<Frame> {
        let (caption, half) = (caption / scale, gap / scale / 2.0);
        rects
            .iter()
            .map(|r| Frame {
                left: r.left - half,
                top: r.top - caption - half,
                right: r.right + half,
                bottom: r.bottom + half,
            })
            .collect()
    };

    let (scale, arrangement) = match as_they_are(&boxes(full), real, &area) {
        Some(arrangement) => (full, arrangement),
        None => {
            let mut order: Vec<usize> = (0..windows.len()).collect();
            order.sort_by_key(|&i| (windows[i].0, i));
            let mut scale = full;
            let mut best = in_rows(&boxes(scale), &order, real, &area);
            for _ in 0..ROUNDS {
                if best.zoom >= scale * 0.999 {
                    break;
                }
                scale = best.zoom;
                best = in_rows(&boxes(scale), &order, real, &area);
            }
            (scale, best)
        }
    };

    // Captions and gaps were made for `scale`; if the windows ended up smaller, so do they.
    let shrink = (arrangement.zoom / scale).min(1.0);
    let (strip, half) = (caption * shrink, gap * shrink / 2.0);
    // Saturates, and makes 0 of NaN.
    let round = |v: f64| v.round() as i32;
    arrangement
        .boxes
        .iter()
        .map(|b| {
            let thumbnail = Rect::new(
                round(b.left + half),
                round(b.top + half + strip),
                round(b.right - half),
                round(b.bottom - half),
            );
            let caption = Rect {
                top: thumbnail.top.saturating_sub(round(strip)),
                bottom: thumbnail.top,
                ..thumbnail
            };
            (caption, thumbnail)
        })
        .collect()
}

/// The boxes where the real screen has them, if none overlap and they fit, moved into the area if
/// need be.
fn as_they_are(boxes: &[Frame], real: &Projection, area: &Frame) -> Option<Arrangement> {
    for (i, a) in boxes.iter().enumerate() {
        if boxes[i + 1..].iter().any(|b| a.overlaps(b)) {
            return None;
        }
    }
    let zoom = real.scale();
    let shown: Vec<Frame> = boxes
        .iter()
        .map(|b| {
            let (left, top) = real.point(b.left, b.top);
            let (right, bottom) = real.point(b.right, b.bottom);
            Frame {
                left,
                top,
                right,
                bottom,
            }
        })
        .collect();
    let all = shown.iter().copied().reduce(|a, b| a.union(&b))?;
    if all.width() > area.width() || all.height() > area.height() {
        return None;
    }
    let into = |lo: f64, hi: f64, min: f64, max: f64| (min - lo).max(0.0) + (max - hi).min(0.0);
    let dx = into(all.left, all.right, area.left, area.right);
    let dy = into(all.top, all.bottom, area.top, area.bottom);
    let boxes = shown
        .iter()
        .map(|b| Frame::at(b.left + dx, b.top + dy, b.width(), b.height()))
        .collect();
    Some(Arrangement {
        zoom,
        boxes,
        cost: 0.0,
    })
}

/// The best arrangement in rows of boxes in screen pixels. `order` breaks ties.
fn in_rows(boxes: &[Frame], order: &[usize], real: &Projection, area: &Frame) -> Arrangement {
    let full = real.scale();
    let wanted: Vec<(f64, f64)> = boxes
        .iter()
        .map(|b| {
            let (x, y) = b.centre();
            real.point(x, y)
        })
        .collect();
    let mut down = order.to_vec();
    down.sort_by(|&a, &b| {
        let ((ax, ay), (bx, by)) = (wanted[a], wanted[b]);
        ay.total_cmp(&by).then(ax.total_cmp(&bx))
    });

    let mut tried: Vec<Vec<Vec<usize>>> = Vec::new();
    let mut candidates: Vec<Arrangement> = Vec::new();
    for count in 1..=boxes.len() {
        let rows = split(&down, boxes, count);
        if tried.contains(&rows) {
            continue;
        }
        let width = rows
            .iter()
            .map(|row| row.iter().map(|&i| boxes[i].width()).sum::<f64>())
            .fold(0.0, f64::max);
        let height: f64 = rows.iter().map(|row| tallest(row, boxes)).sum();
        let zoom = full.min(area.width() / width).min(area.height() / height);
        candidates.push(place(&rows, boxes, &wanted, area, zoom));
        tried.push(rows);
    }
    let largest = candidates.iter().map(|a| a.zoom).fold(0.0, f64::max);
    candidates
        .into_iter()
        .filter(|a| a.zoom >= largest * (1.0 - TOLERANCE))
        .reduce(|best, a| if a.cost < best.cost { a } else { best })
        .expect("at least one row")
}

/// `down` cut into at most `count` rows, the widest as narrow as can be.
fn split(down: &[usize], boxes: &[Frame], count: usize) -> Vec<Vec<usize>> {
    // Rows no wider than `width`, each filled before starting the next.
    let fill = |width: f64| {
        let mut rows: Vec<Vec<usize>> = vec![Vec::new()];
        let mut filled = 0.0;
        for &i in down {
            let w = boxes[i].width();
            if filled + w > width && !rows.last().is_some_and(Vec::is_empty) {
                rows.push(Vec::new());
                filled = 0.0;
            }
            rows.last_mut().expect("never empty").push(i);
            filled += w;
        }
        rows
    };
    let total: f64 = down.iter().map(|&i| boxes[i].width()).sum();
    let widest = down.iter().map(|&i| boxes[i].width()).fold(0.0, f64::max);
    let (mut lo, mut hi) = (widest.max(total / count as f64), total);
    for _ in 0..40 {
        let middle = (lo + hi) / 2.0;
        if fill(middle).len() <= count {
            hi = middle;
        } else {
            lo = middle;
        }
    }
    fill(hi)
}

fn tallest(row: &[usize], boxes: &[Frame]) -> f64 {
    row.iter().map(|&i| boxes[i].height()).fold(0.0, f64::max)
}

/// Puts the rows into the area at `zoom`, each box as near to where it's `wanted` as they let it.
fn place(
    rows: &[Vec<usize>],
    boxes: &[Frame],
    wanted: &[(f64, f64)],
    area: &Frame,
    zoom: f64,
) -> Arrangement {
    let size = |i: usize| (boxes[i].width() * zoom, boxes[i].height() * zoom);
    let heights: Vec<f64> = rows.iter().map(|row| tallest(row, boxes) * zoom).collect();
    let tops: Vec<f64> = rows
        .iter()
        .zip(&heights)
        .map(|(row, h)| {
            let middle = row.iter().map(|&i| wanted[i].1).sum::<f64>() / row.len() as f64;
            middle - h / 2.0
        })
        .collect();
    let tops = line_up(&tops, &heights, area.top, area.bottom);

    let mut placed = vec![Frame::at(0.0, 0.0, 0.0, 0.0); boxes.len()];
    for ((row, top), height) in rows.iter().zip(tops).zip(heights) {
        let mut row = row.clone();
        row.sort_by(|&a, &b| wanted[a].0.total_cmp(&wanted[b].0));
        let widths: Vec<f64> = row.iter().map(|&i| size(i).0).collect();
        let lefts: Vec<f64> = row.iter().map(|&i| wanted[i].0 - size(i).0 / 2.0).collect();
        let lefts = line_up(&lefts, &widths, area.left, area.right);
        for (&i, left) in row.iter().zip(lefts) {
            let (w, h) = size(i);
            let y = (wanted[i].1 - h / 2.0).clamp(top, (top + height - h).max(top));
            placed[i] = Frame::at(left, y, w, h);
        }
    }
    let cost = placed
        .iter()
        .zip(wanted)
        .map(|(b, &(x, y))| {
            let (bx, by) = b.centre();
            (bx - x).powi(2) + (by - y).powi(2)
        })
        .sum();
    Arrangement {
        zoom,
        boxes: placed,
        cost,
    }
}

/// Where spans of these lengths start, in this order without overlapping, within `lo..hi` (or
/// centred on it if they don't fit), and otherwise as near to where they `want` to start as can
/// be, by least squares.
///
/// Less the lengths of those before it, each start must be at least the one before: isotonic
/// regression, which pooling adjacent violators solves. As the bounds are then the same for all,
/// clamping to them keeps it optimal.
fn line_up(want: &[f64], lengths: &[f64], lo: f64, hi: f64) -> Vec<f64> {
    let mut before = Vec::with_capacity(want.len());
    let mut total = 0.0;
    for length in lengths {
        before.push(total);
        total += length;
    }
    // Sum and count of each pool.
    let mut pools: Vec<(f64, usize)> = Vec::new();
    for (w, b) in want.iter().zip(&before) {
        pools.push((w - b, 1));
        while let [.., (s1, n1), (s2, n2)] = pools[..] {
            if s1 / n1 as f64 <= s2 / n2 as f64 {
                break;
            }
            pools.truncate(pools.len() - 2);
            pools.push((s1 + s2, n1 + n2));
        }
    }
    let (lo, hi) = match hi - total {
        hi if hi >= lo => (lo, hi),
        hi => ((lo + hi) / 2.0, (lo + hi) / 2.0),
    };
    pools
        .iter()
        .flat_map(|&(sum, n)| std::iter::repeat_n((sum / n as f64).clamp(lo, hi), n))
        .zip(before)
        .map(|(start, b)| start + b)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect::new(0, 0, 1920, 1080);
    /// A third of the screen, as in a 2x3 grid.
    const CELL: Rect = Rect::new(0, 0, 640, 360);
    const CAPTION: f64 = 24.0;
    const GAP: f64 = 12.0;

    fn area() -> Rect {
        Rect::new(8, 8, 632, 320)
    }

    fn run(windows: &[(u64, Rect)]) -> Vec<(Rect, Rect)> {
        run_in(windows, &SCREEN, &CELL, &area())
    }

    fn run_in(
        windows: &[(u64, Rect)],
        screen: &Rect,
        cell: &Rect,
        area: &Rect,
    ) -> Vec<(Rect, Rect)> {
        let windows: Vec<(WindowId, Rect)> =
            windows.iter().map(|&(id, r)| (WindowId(id), r)).collect();
        let real = Projection::new(*screen, *cell);
        spread(&windows, &real, area, CAPTION, GAP)
    }

    /// Some made-up windows, the same every time.
    pub(crate) fn random(n: usize, seed: u64) -> Vec<(u64, Rect)> {
        let mut state = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let mut next = |below: i32| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((state >> 33) % below as u64) as i32
        };
        (0..n)
            .map(|i| {
                let (w, h) = (300 + next(1400), 200 + next(800));
                let (x, y) = (next(1920 - w / 2) - w / 4, next(1080 - h / 2));
                (100 + i as u64 * 7, Rect::new(x, y, x + w, y + h))
            })
            .collect()
    }

    fn whole(tile: &(Rect, Rect)) -> Rect {
        tile.0.union(&tile.1)
    }

    fn check(windows: &[(u64, Rect)], tiles: &[(Rect, Rect)], area: &Rect) {
        assert_eq!(tiles.len(), windows.len());
        for (i, t) in tiles.iter().enumerate() {
            let r = whole(t);
            assert!(
                r.intersect(area) == Some(r),
                "{} windows: tile {i} at {r:?} is outside {area:?}",
                windows.len()
            );
            assert_eq!(t.0.bottom, t.1.top, "the caption is right above");
            assert_eq!((t.0.left, t.0.right), (t.1.left, t.1.right));
            for (j, u) in tiles.iter().enumerate().skip(i + 1) {
                assert_eq!(
                    r.intersect(&whole(u)),
                    None,
                    "{} windows: tiles {i} and {j} overlap",
                    windows.len()
                );
            }
        }
    }

    fn aspect(r: &Rect) -> f64 {
        r.width() as f64 / r.height() as f64
    }

    #[test]
    fn nothing_overlaps_and_everything_fits() {
        for n in [1, 2, 3, 5, 8, 15, 30] {
            for seed in 0..20 {
                let windows = random(n, seed);
                check(&windows, &run(&windows), &area());
            }
        }
    }

    #[test]
    fn windows_keep_their_shape_and_relative_size() {
        let windows = random(8, 3);
        let tiles = run(&windows);
        let zoom = tiles[0].1.width() as f64 / windows[0].1.width() as f64;
        for ((_, r), (_, thumbnail)) in windows.iter().zip(&tiles) {
            assert!((aspect(r) - aspect(thumbnail)).abs() < 0.05 * aspect(r));
            let z = thumbnail.width() as f64 / r.width() as f64;
            assert!((z - zoom).abs() < 0.02, "{z} vs {zoom}");
        }
    }

    #[test]
    fn apart_windows_stay_where_they_are() {
        let windows = [
            (1, Rect::new(90, 150, 690, 500)),
            (2, Rect::new(900, 150, 1500, 500)),
            (3, Rect::new(300, 620, 1200, 900)),
        ];
        let real = Projection::new(SCREEN, CELL);
        for ((_, r), (_, thumbnail)) in windows.iter().zip(run(&windows)) {
            assert_eq!(thumbnail, real.rect(r));
        }
    }

    #[test]
    fn a_caption_pushes_into_the_cell() {
        // The caption has no room above it, so the window moves down a little.
        let windows = [(1, Rect::new(600, 0, 1200, 400))];
        let [(caption, thumbnail)] = run(&windows)[..] else {
            panic!()
        };
        // Half a gap is around every tile.
        assert_eq!(caption.top, area().top + 6);
        assert_eq!(thumbnail.top, caption.top + CAPTION as i32);
        assert_eq!(thumbnail.width(), 200, "same size");
        assert_eq!(thumbnail.left, 200, "same place across");
    }

    #[test]
    fn a_maximized_window_fills_the_cell() {
        let windows = [(1, Rect::new(0, 0, 1920, 1032))];
        let [(caption, thumbnail)] = run(&windows)[..] else {
            panic!()
        };
        assert_eq!(caption.top, area().top + 6);
        assert_eq!(thumbnail.bottom, area().bottom - 6);
        assert!(thumbnail.width() > 500, "{thumbnail:?}");
        let middle = (thumbnail.left + thumbnail.right) / 2;
        assert!((middle - 320).abs() <= 1, "centred: {thumbnail:?}");
    }

    #[test]
    fn a_pile_of_maximized_windows_becomes_a_grid() {
        let max = Rect::new(0, 0, 1920, 1032);
        for n in [2, 3, 4, 6, 9] {
            let windows: Vec<(u64, Rect)> = (0..n).map(|i| (i, max)).collect();
            let tiles = run(&windows);
            check(&windows, &tiles, &area());
            let used = tiles.iter().map(whole).reduce(|a, b| a.union(&b)).unwrap();
            let a = area();
            let filled = (used.width() * used.height()) as f64 / (a.width() * a.height()) as f64;
            // Two side by side can't do much better in a wide cell.
            assert!(filled > 0.55, "{n} windows fill {filled:.2} of the cell");
        }
    }

    #[test]
    fn a_dialog_moves_off_the_big_window() {
        let windows = [
            (1, Rect::new(0, 0, 1920, 1032)),
            (2, Rect::new(760, 340, 1160, 640)),
        ];
        let tiles = run(&windows);
        check(&windows, &tiles, &area());
        let (big, small) = (tiles[0].1, tiles[1].1);
        assert!(big.width() > 3 * small.width());
    }

    #[test]
    fn same_result_whatever_the_order() {
        let windows = random(12, 7);
        let tiles = run(&windows);
        assert_eq!(run(&windows), tiles);
        let mut reversed = windows.clone();
        reversed.reverse();
        let mut again = run(&reversed);
        again.reverse();
        assert_eq!(again, tiles, "the stacking order doesn't matter");
    }

    #[test]
    fn a_small_move_makes_a_small_difference() {
        let windows = random(6, 11);
        let before = run(&windows);
        let mut moved = windows.clone();
        let r = &mut moved[2].1;
        *r = Rect::new(r.left + 20, r.top + 10, r.right + 20, r.bottom + 10);
        let after = run(&moved);
        for (i, (a, b)) in before.iter().zip(&after).enumerate() {
            let d = (a.1.left - b.1.left).abs() + (a.1.top - b.1.top).abs();
            assert!(d < 40, "tile {i} moved by {d}");
        }
    }

    #[test]
    fn portrait_screens_make_tall_arrangements() {
        let screen = Rect::new(0, 0, 1080, 1920);
        let cell = Rect::new(0, 0, 300, 533);
        let area = Rect::new(8, 8, 292, 490);
        let max = Rect::new(0, 0, 1080, 1872);
        let windows: Vec<(u64, Rect)> = (0..4).map(|i| (i, max)).collect();
        let tiles = run_in(&windows, &screen, &cell, &area);
        check(&windows, &tiles, &area);
        let used = tiles.iter().map(whole).reduce(|a, b| a.union(&b)).unwrap();
        assert!(used.height() > 400, "{used:?}");
    }

    #[test]
    fn lining_up() {
        let starts = |want: &[f64], lo, hi| line_up(want, &[10.0, 10.0, 10.0], lo, hi);
        assert_eq!(
            starts(&[0.0, 30.0, 60.0], -100.0, 100.0),
            [0.0, 30.0, 60.0],
            "as wanted"
        );
        assert_eq!(
            starts(&[0.0, 0.0, 0.0], -100.0, 100.0),
            [-10.0, 0.0, 10.0],
            "around"
        );
        assert_eq!(starts(&[0.0, 5.0, 60.0], -100.0, 100.0), [-2.5, 7.5, 60.0]);
        assert_eq!(
            starts(&[0.0, 0.0, 0.0], 0.0, 100.0),
            [0.0, 10.0, 20.0],
            "within"
        );
        assert_eq!(
            starts(&[0.0, 0.0, 0.0], 0.0, 20.0),
            [-5.0, 5.0, 15.0],
            "centred"
        );
        assert!(line_up(&[], &[], 0.0, 1.0).is_empty());
    }

    #[test]
    fn extremes_do_not_panic() {
        let huge = Rect::new(i32::MIN, i32::MIN, i32::MAX, i32::MAX);
        let windows = [
            (1, huge),
            (2, Rect::default()),
            (3, Rect::new(9, 9, 0, 0)),
            (4, Rect::new(i32::MAX - 5, 0, i32::MAX, 5)),
        ];
        run(&windows);
        run_in(
            &windows,
            &Rect::default(),
            &Rect::default(),
            &Rect::default(),
        );
        assert!(run(&[]).is_empty());
    }
}
