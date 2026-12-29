//! Finds MCU boundaries by reading the Huffman codes and skipping the coefficients.
//!
//! The state of a decoder between two blocks is its bit position, which block of the MCU comes next, and the DC
//! predictors. The predictors do not influence how the bits are read, so a decoder started anywhere in the
//! data reads the same codes as a proper one from the moment both are at the same position with the same block
//! next, which with Huffman codes happens soon. [`speculate`] relies on that to start in the middle, and
//! [`Rows::adopt`] verifies it before using the result.

use crate::bits::peek;
use crate::huffman::{AcTable, DcTable, END_OF_BLOCK};

/// How far to follow several guesses at once before settling for the most promising one.
const TRIAL_BITS: usize = 8 * 32 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// The bits are not a valid block.
    Invalid,
    /// The data ended before the block did.
    End,
}

/// One block of an MCU.
#[derive(Clone, Copy)]
pub struct Block<'t> {
    pub component: usize,
    pub dc: &'t DcTable,
    pub ac: &'t AcTable,
}

/// The start of an MCU.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mark {
    /// In bits.
    pub pos: u32,
    /// DC predictors.
    pub dc: [i32; 3],
}

/// Skips the block at `pos`. Returns the position after it and its DC difference.
#[inline(always)]
fn skip_block(data: &[u8], pos: usize, block: &Block) -> Result<(usize, i32), Stop> {
    let mut bits = peek(data, pos).ok_or(Stop::End)?;
    let (difference, len, size) = block.dc.difference(bits)?;
    let mut pos = pos + (len + size) as usize;
    bits <<= len + size;
    let mut next = 1;
    // A word has at least 57 bits. The DC difference takes up to 31 and a table entry up to 27, so there is
    // always enough left for a second lookup.
    let (len, covered) = loop {
        let (len, covered) = block.ac.skip(bits);
        if next + covered > 63 {
            break (len, covered);
        }
        next += covered;
        pos += len as usize;
        bits = peek(data, pos).ok_or(Stop::End)?;
        let (len, covered) = block.ac.skip(bits);
        if next + covered > 63 {
            break (len, covered);
        }
        next += covered;
        pos += len as usize;
        bits <<= len;
    };
    if (END_OF_BLOCK..END_OF_BLOCK + 64).contains(&(next + covered)) {
        return Ok((pos + len as usize, difference));
    }
    Ok((finish_block(data, pos, next, block.ac)?, difference))
}

/// Skips the rest of a block one symbol at a time, starting at coefficient `next`.
#[inline(never)]
fn finish_block(data: &[u8], mut pos: usize, mut next: usize, ac: &AcTable) -> Result<usize, Stop> {
    while next < 64 {
        let bits = peek(data, pos).ok_or(Stop::End)?;
        let (len, symbol) = ac.codes.decode((bits >> 48) as u32).ok_or(Stop::Invalid)?;
        let (run, size) = (usize::from(symbol >> 4), usize::from(symbol & 15));
        pos += len as usize + size;
        next += run + 1;
        match (run, size) {
            (0, 0) => return Ok(pos),
            (15, 0) if next < 64 => {}
            (_, 0) => return Err(Stop::Invalid),
            _ if next > 64 => return Err(Stop::Invalid),
            _ => {}
        }
    }
    Ok(pos)
}

/// Walks from MCU to MCU. `visit` gets the start of each one, with a running number, and says whether to go on.
/// Returns the number and start of the MCU it ended at, and why if that was not because of `visit`.
fn walk(
    blocks: &[Block],
    data: &[u8],
    mut at: Mark,
    mut visit: impl FnMut(usize, &Mark) -> bool,
) -> (usize, Mark, Option<Stop>) {
    let mut n = 0;
    while visit(n, &at) {
        let mut next = at;
        let mut pos = at.pos as usize;
        for block in blocks {
            match skip_block(data, pos, block) {
                Ok((end, difference)) => {
                    pos = end;
                    let dc = &mut next.dc[block.component];
                    *dc = dc.wrapping_add(difference);
                }
                Err(stop) => return (n, at, Some(stop)),
            }
        }
        next.pos = pos as u32;
        at = next;
        n += 1;
    }
    (n, at, None)
}

/// A decoder that started without knowing its state.
struct Guess {
    at: Mark,
    /// Index of the next block in the MCU.
    phase: usize,
    marks: Vec<Mark>,
}

impl Guess {
    fn step(&mut self, blocks: &[Block], data: &[u8]) -> Result<(), Stop> {
        if self.phase == 0 {
            self.marks.push(self.at);
        }
        let block = &blocks[self.phase];
        match skip_block(data, self.at.pos as usize, block) {
            Ok((end, difference)) => {
                self.at.pos = end as u32;
                let dc = &mut self.at.dc[block.component];
                *dc = dc.wrapping_add(difference);
                self.phase = (self.phase + 1) % blocks.len();
                Ok(())
            }
            Err(Stop::Invalid) => {
                self.restart();
                Ok(())
            }
            Err(Stop::End) => Err(Stop::End),
        }
    }

    fn restart(&mut self) {
        self.marks.clear();
        self.at.pos += 1;
    }
}

/// Finds MCU starts in data that begins in the middle of a scan. The positions are likely but not certain to be
/// right, and the DC predictors are relative to an unknown start.
pub fn speculate(blocks: &[Block], data: &[u8]) -> Vec<Mark> {
    let mut guesses: Vec<Guess> =
        (0..blocks.len()).map(|phase| Guess { at: Mark::default(), phase, marks: Vec::new() }).collect();
    // The one furthest behind always moves, so two that ever share a state are in it at the same time.
    while guesses.len() > 1 {
        let Some(last) = (0..guesses.len()).min_by_key(|&i| guesses[i].at.pos) else { break };
        let longest = |guesses: &[Guess]| (0..guesses.len()).max_by_key(|&i| guesses[i].marks.len()).unwrap_or(0);
        if guesses[last].at.pos as usize > TRIAL_BITS {
            let best = longest(&guesses);
            guesses.swap(0, best);
            guesses.truncate(1);
        } else if guesses[last].step(blocks, data).is_err() {
            let best = longest(&guesses);
            return guesses.swap_remove(best).marks;
        } else {
            let state = |g: &Guess| (g.at.pos, g.phase);
            let twin = (0..guesses.len()).find(|&i| i != last && state(&guesses[i]) == state(&guesses[last]));
            if let Some(twin) = twin {
                let shorter = if guesses[twin].marks.len() < guesses[last].marks.len() { twin } else { last };
                guesses.swap_remove(shorter);
            }
        }
    }
    let Some(mut guess) = guesses.pop() else { return Vec::new() };
    loop {
        while guess.phase != 0 {
            if guess.step(blocks, data).is_err() {
                return guess.marks;
            }
        }
        let marks = &mut guess.marks;
        marks.reserve(data.len() / 48);
        let (_, at, stop) = walk(blocks, data, guess.at, |_, mark| {
            marks.push(*mark);
            true
        });
        // An error late in the data is more likely the end of the image than a wrong guess.
        if stop == Some(Stop::End) || at.pos as usize > data.len() * 4 {
            return guess.marks;
        }
        guess.at = at;
        guess.restart();
    }
}

/// The MCU rows found so far, and the MCU up to which the state is certain.
pub struct Rows {
    pub marks: Vec<Mark>,
    per_row: usize,
    total: usize,
    mcu: usize,
    at: Mark,
}

impl Rows {
    pub fn new(per_row: usize, rows: usize) -> Self {
        Self { marks: Vec::with_capacity(rows), per_row, total: per_row * rows, mcu: 0, at: Mark::default() }
    }

    /// Walks until the image or the data ends, or until reaching one of `marks`, whose positions are relative
    /// to `base`. Returns the index of that mark.
    fn advance(&mut self, blocks: &[Block], data: &[u8], marks: Option<(&[Mark], u32)>) -> Option<usize> {
        let mut candidate = 0;
        let mut found = None;
        let (start, rows) = (self.mcu, &mut self.marks);
        let (n, at, _) = walk(blocks, data, self.at, |n, at| {
            if start + n == self.total {
                return false;
            }
            if start + n == rows.len() * self.per_row {
                rows.push(*at);
            }
            let Some((marks, base)) = marks else { return true };
            while marks.get(candidate).is_some_and(|m| m.pos + base < at.pos) {
                candidate += 1;
            }
            match marks.get(candidate) {
                Some(mark) if mark.pos + base == at.pos => {
                    found = Some(candidate);
                    false
                }
                Some(_) => true,
                None => false,
            }
        });
        self.mcu += n;
        self.at = at;
        found
    }

    /// Walks until the image or the data ends.
    pub fn walk(&mut self, blocks: &[Block], data: &[u8]) {
        self.advance(blocks, data, None);
    }

    /// Continues with the result of [`speculate`] for the data from bit `base` on: walks until reaching one of
    /// its marks, from where on it is known to be right. Returns how many bits that took, or `None` if it did
    /// not happen.
    pub fn adopt(&mut self, blocks: &[Block], data: &[u8], marks: &[Mark], base: u32) -> Option<u32> {
        let index = self.advance(blocks, data, Some((marks, base)))?;
        let (first, marks) = (self.mcu, &marks[index..]);
        let origin = Mark { pos: marks[0].pos + base, dc: marks[0].dc };
        let here = self.at.dc;
        let resolve = |mark: &Mark| Mark {
            pos: mark.pos + base,
            dc: std::array::from_fn(|i| here[i].wrapping_add(mark.dc[i].wrapping_sub(origin.dc[i]))),
        };
        self.mcu = (first + marks.len() - 1).min(self.total);
        self.at = resolve(&marks[self.mcu - first]);
        while self.marks.len() * self.per_row < self.total {
            let Some(mark) = marks.get(self.marks.len() * self.per_row - first) else { break };
            self.marks.push(resolve(mark));
        }
        Some(origin.pos.saturating_sub(base))
    }

    /// The position after the last MCU, once all of them have been found.
    pub fn end(&self) -> Option<u32> {
        (self.mcu == self.total).then_some(self.at.pos)
    }
}

/// Position and DC difference of the first block of each component in the MCU at `pos`: component, position,
/// difference, and the number of bits that encode it.
pub fn first_differences(blocks: &[Block], data: &[u8], mut pos: usize) -> Option<Vec<(usize, usize, i32, usize)>> {
    let mut found: Vec<(usize, usize, i32, usize)> = Vec::with_capacity(3);
    for block in blocks {
        if found.iter().all(|f| f.0 != block.component) {
            let (difference, len, size) = block.dc.difference(peek(data, pos)?).ok()?;
            found.push((block.component, pos, difference, (len + size) as usize));
        }
        pos = skip_block(data, pos, block).ok()?.0;
    }
    Some(found)
}
