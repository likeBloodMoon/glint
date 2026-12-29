//! Grid geometry. Offsets are `f64` because `f32` loses whole pixels in very tall grids.

use egui::{pos2, vec2, Pos2, Rect, Vec2};
use std::ops::Range;

/// Space between cells, and around the whole block.
pub const GAP: f32 = 10.0;
/// Height of the file name line under each thumbnail.
pub const LABEL_H: f32 = 24.0;
/// Thumbnail area height as a fraction of the cell width.
pub const THUMB_ASPECT: f32 = 0.75;

/// Keyboard movement of the focused cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
}

/// A grid of `count` cells laid out in a viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub count: usize,
    pub columns: usize,
    pub cell: f32,
    pub width: f32,
    pub height: f32,
}

impl Grid {
    /// Lay out `count` cells; a viewport narrower than one cell gets a single shrunken column.
    pub fn new(count: usize, width: f32, height: f32, cell: f32) -> Self {
        let cell = cell.min(width).max(1.0);
        Self { count, columns: columns(width, cell), cell, width, height }
    }

    /// Size of one cell, file name included.
    pub fn cell_size(&self) -> Vec2 {
        vec2(self.cell, (self.cell * THUMB_ASPECT).round() + LABEL_H)
    }

    /// Distance between the tops of two rows.
    pub fn pitch(&self) -> f64 {
        f64::from(self.cell_size().y + GAP)
    }

    /// Number of rows, a partial last one included.
    pub fn rows(&self) -> usize {
        self.count.div_ceil(self.columns)
    }

    /// Row that holds cell `index`.
    pub fn row_of(&self, index: usize) -> usize {
        index / self.columns
    }

    /// Top of `row` in content coordinates.
    pub fn row_top(&self, row: usize) -> f64 {
        f64::from(GAP) + row as f64 * self.pitch()
    }

    /// Height of everything, margins included.
    pub fn content_height(&self) -> f64 {
        self.row_top(self.rows())
    }

    /// `offset` limited to what can be scrolled.
    pub fn clamp(&self, offset: f64) -> f64 {
        offset.clamp(0.0, self.max_offset())
    }

    /// Largest useful scroll offset; 0 when everything fits.
    pub fn max_offset(&self) -> f64 {
        (self.content_height() - f64::from(self.height)).max(0.0)
    }

    /// Left edge of the centred block of columns.
    pub fn left(&self) -> f32 {
        let block = self.columns as f32 * (self.cell + GAP) - GAP;
        ((self.width - block) * 0.5).max(0.0).round()
    }

    /// Cell rect relative to the viewport's top left corner.
    pub fn cell_rect(&self, index: usize, offset: f64) -> Rect {
        let x = self.left() + (index % self.columns) as f32 * (self.cell + GAP);
        let y = (self.row_top(self.row_of(index)) - offset) as f32;
        Rect::from_min_size(pos2(x, y), self.cell_size())
    }

    /// Rows at least partly on screen.
    pub fn visible_rows(&self, offset: f64) -> Range<usize> {
        if self.count == 0 || self.height <= 0.0 {
            return 0..0;
        }
        let top = offset - f64::from(GAP);
        let first = (top / self.pitch()).floor().max(0.0) as usize;
        let end = ((top + f64::from(self.height)) / self.pitch()).ceil().max(0.0) as usize;
        first.min(self.rows())..end.min(self.rows())
    }

    /// Cells of the rows on screen, plus `extra` rows above and below.
    pub fn visible(&self, offset: f64, extra: usize) -> Range<usize> {
        let rows = self.visible_rows(offset);
        if rows.is_empty() {
            return 0..0;
        }
        let end = rows.end.saturating_add(extra).saturating_mul(self.columns);
        rows.start.saturating_sub(extra) * self.columns..end.min(self.count)
    }

    /// Cell under a point relative to the viewport's top left corner; `None` in the gaps.
    pub fn index_at(&self, point: Pos2, offset: f64) -> Option<usize> {
        let x = f64::from(point.x - self.left());
        let y = f64::from(point.y) + offset - f64::from(GAP);
        if x < 0.0 || y < 0.0 {
            return None;
        }
        let pitch_x = f64::from(self.cell + GAP);
        let (column, row) = ((x / pitch_x) as usize, (y / self.pitch()) as usize);
        let inside = x % pitch_x < f64::from(self.cell) && y % self.pitch() < f64::from(self.cell_size().y);
        if !inside || column >= self.columns || row >= self.rows() {
            return None;
        }
        Some(row * self.columns + column).filter(|&i| i < self.count)
    }

    /// Smallest scroll that brings the whole of cell `index` on screen.
    pub fn reveal(&self, index: usize, offset: f64) -> f64 {
        let top = self.row_top(self.row_of(index)) - f64::from(GAP);
        let bottom = top + self.pitch() + f64::from(GAP);
        self.clamp(offset.max(bottom - f64::from(self.height)).min(top))
    }

    /// Scroll offset that puts the row of cell `index` in the middle.
    pub fn center(&self, index: usize) -> f64 {
        let middle = self.row_top(self.row_of(index)) + f64::from(self.cell_size().y) * 0.5;
        self.clamp((middle - f64::from(self.height) * 0.5).round())
    }

    /// Where the focus goes from `focus` for a key.
    pub fn next_focus(&self, focus: usize, nav: Nav) -> usize {
        let last = self.count.saturating_sub(1);
        let focus = focus.min(last);
        let page = ((f64::from(self.height) / self.pitch()) as usize).max(1);
        match nav {
            Nav::Left => focus.saturating_sub(1),
            Nav::Right => (focus + 1).min(last),
            Nav::Up => self.rows_up(focus, 1),
            Nav::Down => self.rows_down(focus, 1),
            Nav::Home => 0,
            Nav::End => last,
            Nav::PageUp => self.rows_up(focus, page),
            Nav::PageDown => self.rows_down(focus, page),
        }
    }

    fn rows_up(&self, focus: usize, rows: usize) -> usize {
        focus - rows.min(self.row_of(focus)) * self.columns
    }

    fn rows_down(&self, focus: usize, rows: usize) -> usize {
        let last = self.count.saturating_sub(1);
        let rows = rows.min(self.row_of(last) - self.row_of(focus));
        // A short last row has no cell below the right-hand columns: go to its end instead.
        (focus + rows * self.columns).min(last)
    }
}

/// How many cells of width `cell` fit next to each other; at least one.
pub fn columns(width: f32, cell: f32) -> usize {
    ((width / (cell + GAP)).floor() as usize).max(1)
}
