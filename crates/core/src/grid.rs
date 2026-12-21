//! The desktop grid: row-major numbering and movement.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    pub const ALL: [Direction; 4] = [Self::Left, Self::Right, Self::Up, Self::Down];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub row: u32,
    pub col: u32,
}

/// Grid dimensions, always within the limits below.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grid {
    rows: u32,
    cols: u32,
}

impl Default for Grid {
    fn default() -> Self {
        Self { rows: 2, cols: 3 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidGrid {
    pub rows: u32,
    pub cols: u32,
}

impl fmt::Display for InvalidGrid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "a grid of {} rows x {} columns isn't supported: use 1 to {} of each, and at most {} desktops in total",
            self.rows,
            self.cols,
            Grid::MAX_SIDE,
            Grid::MAX_DESKTOPS
        )
    }
}

impl std::error::Error for InvalidGrid {}

impl Grid {
    pub const MAX_SIDE: u32 = 10;
    pub const MAX_DESKTOPS: u32 = 32;

    pub fn new(rows: u32, cols: u32) -> Result<Self, InvalidGrid> {
        let side = 1..=Self::MAX_SIDE;
        if side.contains(&rows) && side.contains(&cols) && rows * cols <= Self::MAX_DESKTOPS {
            Ok(Self { rows, cols })
        } else {
            Err(InvalidGrid { rows, cols })
        }
    }

    pub fn rows(&self) -> u32 {
        self.rows
    }

    pub fn cols(&self) -> u32 {
        self.cols
    }

    /// Number of desktops in the grid.
    pub fn desktops(&self) -> u32 {
        self.rows * self.cols
    }

    /// The cell of a desktop, or `None` for an extra desktop outside the grid.
    pub fn cell_of(&self, desktop: u32) -> Option<Cell> {
        (desktop < self.desktops()).then(|| Cell {
            row: desktop / self.cols,
            col: desktop % self.cols,
        })
    }

    pub fn desktop_at(&self, cell: Cell) -> Option<u32> {
        (cell.row < self.rows && cell.col < self.cols).then(|| cell.row * self.cols + cell.col)
    }

    /// How many of `desktop_count` desktops don't fit in the grid: the N of the "+N" marker.
    pub fn extra(&self, desktop_count: u32) -> u32 {
        desktop_count.saturating_sub(self.desktops())
    }

    /// The desktop one step away. At an edge this wraps within the same row or column, or stays
    /// put when `wrap` is off.
    ///
    /// Extra desktops count as lying after the last cell, and every arrow leads back into the
    /// grid: Left and Up to its last desktop, Right and Down to its first. This ignores `wrap`,
    /// so that the arrows never get stuck.
    pub fn step(&self, from: u32, direction: Direction, wrap: bool) -> u32 {
        let Some(Cell { row, col }) = self.cell_of(from) else {
            return match direction {
                Direction::Left | Direction::Up => self.desktops() - 1,
                Direction::Right | Direction::Down => 0,
            };
        };
        let back = |at: u32, len: u32| match at {
            0 if wrap => len - 1,
            _ => at.saturating_sub(1),
        };
        let forward = |at: u32, len: u32| match at + 1 {
            next if next < len => next,
            _ if wrap => 0,
            _ => at,
        };
        let (row, col) = match direction {
            Direction::Left => (row, back(col, self.cols)),
            Direction::Right => (row, forward(col, self.cols)),
            Direction::Up => (back(row, self.rows), col),
            Direction::Down => (forward(row, self.rows), col),
        };
        row * self.cols + col
    }
}

#[cfg(test)]
mod tests {
    use super::Direction::*;
    use super::*;

    #[test]
    fn wraps_within_row_and_column() {
        let g = Grid::default();
        assert_eq!(g.step(0, Right, true), 1);
        assert_eq!(g.step(2, Right, true), 0); // 3 -> 1, not 4
        assert_eq!(g.step(3, Left, true), 5); // 4 -> 6, not 3
        assert_eq!(g.step(3, Down, true), 0); // 4 -> 1
        assert_eq!(g.step(1, Up, true), 4);
    }

    #[test]
    fn stays_at_edges_without_wrap() {
        let g = Grid::default();
        assert_eq!(g.step(2, Right, false), 2);
        assert_eq!(g.step(3, Left, false), 3);
        assert_eq!(g.step(1, Up, false), 1);
        assert_eq!(g.step(4, Down, false), 4);
        assert_eq!(g.step(1, Down, false), 4);
    }

    #[test]
    fn single_row_and_single_cell() {
        let row = Grid::new(1, 4).unwrap();
        assert_eq!(row.step(3, Right, true), 0);
        assert_eq!(row.step(2, Down, true), 2);
        let one = Grid::new(1, 1).unwrap();
        for d in Direction::ALL {
            assert_eq!(one.step(0, d, true), 0);
        }
    }

    #[test]
    fn extra_desktops_lead_back_into_the_grid() {
        let g = Grid::default();
        assert_eq!(g.extra(8), 2);
        assert_eq!(g.extra(4), 0);
        assert_eq!(g.cell_of(6), None);
        for wrap in [true, false] {
            assert_eq!(g.step(7, Left, wrap), 5);
            assert_eq!(g.step(7, Right, wrap), 0);
        }
    }

    #[test]
    fn rejects_unusable_sizes() {
        assert!(Grid::new(0, 3).is_err());
        assert!(Grid::new(11, 1).is_err());
        assert!(Grid::new(6, 6).is_err());
        assert!(Grid::new(u32::MAX, u32::MAX).is_err());
        assert!(Grid::new(4, 8).is_ok());
    }
}
