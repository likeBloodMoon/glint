//! Set of selected cells, stored as ranges so that "select all" is one entry however many files there are.

use std::ops::Range;

/// Sorted, non-empty ranges that neither overlap nor touch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    ranges: Vec<Range<usize>>,
}

impl Selection {
    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    pub fn contains(&self, index: usize) -> bool {
        let at = self.ranges.partition_point(|r| r.end <= index);
        self.ranges.get(at).is_some_and(|r| r.start <= index)
    }

    pub fn to_vec(&self) -> Vec<usize> {
        self.ranges.iter().cloned().flatten().collect()
    }

    /// Deselect everything; true if anything was selected.
    pub fn clear(&mut self) -> bool {
        let changed = !self.is_empty();
        self.ranges.clear();
        changed
    }

    /// Select exactly `range`; true if that is a change.
    pub fn set(&mut self, range: Range<usize>) -> bool {
        if range.is_empty() {
            return self.clear();
        }
        if self.ranges.len() == 1 && self.ranges[0] == range {
            return false;
        }
        self.ranges.clear();
        self.ranges.push(range);
        true
    }

    /// Add `range` to what is selected; true if that is a change.
    pub fn add(&mut self, range: Range<usize>) -> bool {
        if range.is_empty() {
            return false;
        }
        let first = self.ranges.partition_point(|r| r.end < range.start);
        let end = self.ranges.partition_point(|r| r.start <= range.end);
        let mut merged = range;
        let touched = &self.ranges[first..end];
        if let (Some(head), Some(tail)) = (touched.first(), touched.last()) {
            if head.start <= merged.start && head.end >= merged.end {
                return false;
            }
            merged = merged.start.min(head.start)..merged.end.max(tail.end);
        }
        self.ranges.splice(first..end, [merged]);
        true
    }

    /// Flip one cell.
    pub fn toggle(&mut self, index: usize) {
        if !self.contains(index) {
            self.add(index..index + 1);
            return;
        }
        let at = self.ranges.partition_point(|r| r.end <= index);
        let old = self.ranges[at].clone();
        let rest = [old.start..index, index + 1..old.end];
        self.ranges.splice(at..=at, rest.into_iter().filter(|r| !r.is_empty()));
    }

    /// Drop everything from `count` on; true if that is a change.
    pub fn truncate(&mut self, count: usize) -> bool {
        let mut changed = false;
        while let Some(last) = self.ranges.last_mut().filter(|r| r.end > count) {
            changed = true;
            if last.start < count {
                last.end = count;
            } else {
                self.ranges.pop();
            }
        }
        changed
    }

    /// Move every selected index through `map`; `None` drops it.
    pub fn remap(&mut self, map: impl Fn(usize) -> Option<usize>) {
        let mut moved: Vec<usize> = self.ranges.iter().cloned().flatten().filter_map(map).collect();
        moved.sort_unstable();
        self.ranges.clear();
        for i in moved {
            match self.ranges.last_mut() {
                Some(last) if i < last.end => {}
                Some(last) if i == last.end => last.end += 1,
                _ => self.ranges.push(i..i + 1),
            }
        }
    }
}

/// The cells between two cells, both included, in either order.
pub fn span(a: usize, b: usize) -> Range<usize> {
    a.min(b)..a.max(b) + 1
}
