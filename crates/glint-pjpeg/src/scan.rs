//! Reads the scans of a progressive JPEG, one MCU row at a time so that several scans can be under way at once.

use crate::bits::{peek, unstuff, Stuffing, PADDING};
use crate::huffman::{Codes, DcTable};

const LOOKUP_BITS: u32 = 10;

/// The quantised coefficients of one component in one MCU row.
#[derive(Clone)]
pub struct Plane {
    /// In zigzag order.
    pub blocks: Vec<[i16; 64]>,
    /// For each block, which AC coefficients are not zero.
    pub nonzero: Vec<u64>,
    /// Blocks from one row of blocks to the next.
    pub stride: usize,
}

impl Plane {
    pub fn new(stride: usize, rows: usize) -> Self {
        Self { blocks: vec![[0; 64]; stride * rows], nonzero: vec![0; stride * rows], stride }
    }

    pub fn clear(&mut self) {
        for (block, nonzero) in self.blocks.iter_mut().zip(&mut self.nonzero) {
            if *nonzero == 0 {
                block[0] = 0;
            } else {
                *block = [0; 64];
                *nonzero = 0;
            }
        }
    }
}

/// How a component is sampled.
#[derive(Clone, Copy)]
pub struct Shape {
    /// Blocks in an MCU, across and down.
    pub h: usize,
    pub v: usize,
    /// Size in blocks without the ones that only fill up MCUs.
    pub width: usize,
    pub height: usize,
}

/// A Huffman code with a table for the short ones.
pub struct Symbols {
    codes: Codes,
    /// Code length in the low 5 bits and symbol above, 0 for longer codes.
    fast: Box<[u16; 1 << LOOKUP_BITS]>,
}

impl Symbols {
    pub fn new(codes: Codes) -> Self {
        let mut fast = Box::new([0; 1 << LOOKUP_BITS]);
        for (prefix, entry) in fast.iter_mut().enumerate() {
            if let Some((len, symbol)) = codes.decode((prefix as u32) << (16 - LOOKUP_BITS)) {
                if len <= LOOKUP_BITS {
                    *entry = len as u16 | u16::from(symbol) << 5;
                }
            }
        }
        Self { codes, fast }
    }

    /// Length and symbol of the code at the top of `bits`.
    #[inline(always)]
    fn decode(&self, bits: u64) -> Option<(u32, u32)> {
        let entry = u32::from(self.fast[(bits >> (64 - LOOKUP_BITS)) as usize]);
        if entry != 0 {
            return Some((entry & 31, entry >> 5));
        }
        self.codes.decode((bits >> 48) as u32).map(|(len, symbol)| (len, u32::from(symbol)))
    }
}

/// What a scan contains. `low` is the position of the least significant bit it codes.
pub enum Pass {
    DcFirst { tables: Vec<DcTable>, low: u32 },
    DcRefine { low: u32 },
    AcFirst { table: Symbols, band: (u32, u32), low: u32 },
    AcRefine { table: Symbols, band: (u32, u32), low: u32 },
}

/// The bits of a scan from some position on.
struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    word: u64,
    /// How many bits of `word` are valid.
    left: u32,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8], pos: usize) -> Self {
        Self { data, pos, word: 0, left: 0 }
    }

    /// Makes 57 bits available.
    #[inline(always)]
    fn fill(&mut self) -> Option<()> {
        self.word = peek(self.data, self.pos)?;
        self.left = 57;
        Some(())
    }

    /// Makes at least `n` bits available, up to 57. Only worth it over [`fill`](Self::fill) where it is
    /// predictable whether there are enough.
    #[inline(always)]
    fn need(&mut self, n: u32) -> Option<()> {
        if self.left < n { self.fill() } else { Some(()) }
    }

    /// Drops bits made available before.
    #[inline(always)]
    fn skip(&mut self, n: u32) {
        self.word <<= n;
        self.left -= n;
        self.pos += n as usize;
    }

    /// Takes up to 32 bits made available before.
    #[inline(always)]
    fn take(&mut self, n: u32) -> u32 {
        let value = (self.word >> 1 >> (63 - n)) as u32;
        self.skip(n);
        value
    }

    /// Takes `n` bits and appends them to `to`, which has room for them.
    #[inline(always)]
    fn append(&mut self, mut n: u32, to: &mut u64) -> Option<()> {
        if n > 32 {
            self.need(32)?;
            *to = *to << 32 | u64::from(self.take(32));
            n -= 32;
        }
        self.need(n)?;
        *to = *to << n | u64::from(self.take(n));
        Some(())
    }
}

/// A scan and how far it has been read.
pub struct Scan {
    /// Indices of the components, in frame order.
    pub components: Vec<usize>,
    pass: Pass,
    /// Entropy-coded data without stuffing and restart markers, followed by padding.
    data: Vec<u8>,
    /// Where each stretch between restart markers ends, in bytes.
    ends: Vec<usize>,
    /// MCUs between restart markers, 0 for none.
    interval: usize,
    /// The next MCU row to read.
    pub row: usize,
    pos: usize,
    stretch: usize,
    /// MCUs until the next restart marker.
    until_restart: usize,
    predictors: Vec<i32>,
    /// Blocks still to come without new coefficients.
    end_of_band_run: u32,
}

impl Scan {
    /// Takes the entropy-coded data at the start of `bytes`; also returns its length.
    pub fn new(components: Vec<usize>, pass: Pass, interval: usize, bytes: &[u8]) -> Option<(Self, usize)> {
        let mut data = Vec::new();
        let mut ends = Vec::new();
        let mut at = 0;
        loop {
            let stuffing = Stuffing::scan(&bytes[at..])?;
            let (raw, from) = (stuffing.data, data.len());
            data.resize(from + stuffing.unstuffed(raw.len()), 0);
            unstuff(raw, &mut data[from..]);
            ends.push(data.len());
            at += raw.len();
            let marker = bytes[at + 1];
            if !(0xd0..=0xd7).contains(&marker) {
                break;
            }
            if interval == 0 || usize::from(marker - 0xd0) != (ends.len() - 1) % 8 {
                return None;
            }
            at += 2;
        }
        data.resize(data.len() + PADDING, 0);
        let predictors = vec![0; components.len()];
        let until_restart = if interval == 0 { usize::MAX } else { interval };
        let scan = Self {
            components,
            pass,
            data,
            ends,
            interval,
            row: 0,
            pos: 0,
            stretch: 0,
            until_restart,
            predictors,
            end_of_band_run: 0,
        };
        Some((scan, at))
    }

    /// Reads the next MCU row into the planes of its components. `None` if the data is not valid.
    pub fn read_row(&mut self, shapes: &[Shape], mcus_per_row: usize, planes: &mut [Plane]) -> Option<()> {
        if let ([component], [plane]) = (&self.components[..], &mut *planes) {
            let shape = shapes[*component];
            let first = self.row * shape.v;
            for row in 0..shape.v.min(shape.height.saturating_sub(first)) {
                let from = row * plane.stride;
                self.read_blocks(plane, from..from + shape.width)?;
            }
        } else {
            let shapes: Vec<Shape> = self.components.iter().map(|&c| shapes[c]).collect();
            for mcu in 0..mcus_per_row {
                self.before_mcu()?;
                self.read_dc_mcu(&shapes, mcu, planes)?;
            }
        }
        self.row += 1;
        Some(())
    }

    /// Checks that all the data has been used, once the last row has been read.
    pub fn finish(&self) -> Option<()> {
        (self.stretch + 1 == self.ends.len() && self.at_end()).then_some(())
    }

    /// Whether only the padding of the last byte is left before the next marker.
    fn at_end(&self) -> bool {
        let end = self.ends[self.stretch] * 8;
        self.end_of_band_run == 0 && self.pos <= end && end - self.pos < 8
    }

    /// Gets past a restart marker if there is one before the next MCU.
    #[inline]
    fn before_mcu(&mut self) -> Option<()> {
        if self.until_restart == 0 {
            if !self.at_end() || self.stretch + 1 == self.ends.len() {
                return None;
            }
            self.pos = self.ends[self.stretch] * 8;
            self.stretch += 1;
            self.predictors.fill(0);
            self.until_restart = self.interval;
        }
        self.until_restart -= 1;
        Some(())
    }

    /// Reads one MCU of a scan with several components, which only has DC values.
    fn read_dc_mcu(&mut self, shapes: &[Shape], mcu: usize, planes: &mut [Plane]) -> Option<()> {
        let mut bits = Bits::new(&self.data, self.pos);
        for (i, (shape, plane)) in shapes.iter().zip(planes).enumerate() {
            for v in 0..shape.v {
                for h in 0..shape.h {
                    let block = &mut plane.blocks[v * plane.stride + mcu * shape.h + h];
                    read_dc(&self.pass, i, &mut bits, &mut self.predictors[i], block)?;
                }
            }
        }
        self.pos = bits.pos;
        Some(())
    }

    /// Reads a row of blocks of a scan with a single component.
    fn read_blocks(&mut self, plane: &mut Plane, mut range: std::ops::Range<usize>) -> Option<()> {
        while !range.is_empty() {
            self.before_mcu()?;
            let count = range.len().min(self.until_restart + 1);
            self.until_restart -= count - 1;
            let part = range.start..range.start + count;
            range.start += count;
            let blocks = plane.blocks.get_mut(part.clone())?;
            let nonzero = plane.nonzero.get_mut(part)?;
            let mut bits = Bits::new(&self.data, self.pos);
            match &self.pass {
                Pass::AcFirst { table, band, low } => {
                    read_ac_first(&mut bits, table, *band, *low, &mut self.end_of_band_run, blocks, nonzero)?;
                }
                Pass::AcRefine { table, band, low } => {
                    read_ac_refine(&mut bits, table, *band, *low, &mut self.end_of_band_run, blocks, nonzero)?;
                }
                pass => {
                    for block in blocks {
                        read_dc(pass, 0, &mut bits, &mut self.predictors[0], block)?;
                    }
                }
            }
            self.pos = bits.pos;
        }
        Some(())
    }
}

/// Reads the DC value of a block, or one more bit of it.
#[inline(always)]
fn read_dc(pass: &Pass, index: usize, bits: &mut Bits, predictor: &mut i32, block: &mut [i16; 64]) -> Option<()> {
    match pass {
        Pass::DcFirst { tables, low } => {
            bits.need(32)?;
            let (difference, len, size) = tables[index].difference(bits.word).ok()?;
            bits.skip(len + size);
            *predictor = predictor.wrapping_add(difference);
            block[0] = i16::try_from(predictor.checked_mul(1 << low)?).ok()?;
        }
        Pass::DcRefine { low } => {
            bits.need(1)?;
            block[0] |= (bits.take(1) << low) as i16;
        }
        _ => return None,
    }
    Some(())
}

/// The first bits of the AC coefficients in a band.
fn read_ac_first(
    bits: &mut Bits,
    table: &Symbols,
    (start, end): (u32, u32),
    low: u32,
    run_left: &mut u32,
    blocks: &mut [[i16; 64]],
    nonzero: &mut [u64],
) -> Option<()> {
    let mut i = 0;
    while i < blocks.len() {
        if *run_left > 0 {
            let skipped = (blocks.len() - i).min(*run_left as usize);
            *run_left -= skipped as u32;
            i += skipped;
            continue;
        }
        let (block, nonzero) = (&mut blocks[i], &mut nonzero[i]);
        i += 1;
        let mut k = start;
        while k <= end {
            bits.fill()?;
            let (len, symbol) = table.decode(bits.word)?;
            bits.skip(len);
            let (run, size) = (symbol >> 4, symbol & 15);
            if size == 0 {
                if run < 15 {
                    *run_left = (1 << run) - 1 + bits.take(run);
                    break;
                }
                k += 16;
                if k > end {
                    return None;
                }
                continue;
            }
            k += run;
            if k > end || size + low > 15 {
                return None;
            }
            let value = bits.take(size) as i32;
            let value = if value < 1 << (size - 1) { value - (1 << size) + 1 } else { value };
            block[(k & 63) as usize] = (value << low) as i16;
            *nonzero |= 1 << k;
            k += 1;
        }
    }
    Some(())
}

/// One more bit for the AC coefficients in a band that are known already, and the first bit of new ones.
fn read_ac_refine(
    bits: &mut Bits,
    table: &Symbols,
    (start, end): (u32, u32),
    low: u32,
    run_left: &mut u32,
    blocks: &mut [[i16; 64]],
    nonzero: &mut [u64],
) -> Option<()> {
    let band = (u64::MAX << start) & (u64::MAX >> (63 - end));
    for (block, nonzero) in blocks.iter_mut().zip(nonzero) {
        let known = *nonzero & band;
        // Coefficients in the rest of the band that no earlier scan has found.
        let mut unknown = !*nonzero & band;
        // The bits for the known ones are spread between the codes, but they come in the right order.
        let mut corrections = 0;
        let mut k = start;
        if *run_left == 0 {
            while k <= end {
                bits.fill()?;
                let (len, symbol) = table.decode(bits.word)?;
                bits.skip(len);
                let (run, size) = (symbol >> 4, symbol & 15);
                let value = match size {
                    0 if run < 15 => {
                        *run_left = (1 << run) + bits.take(run);
                        break;
                    }
                    0 => 0,
                    1 => ((bits.take(1) as i16) * 2 - 1) << low,
                    _ => return None,
                };
                let target = nth_bit(unknown, run)?;
                // What is not part of the run is known already.
                bits.append(target - k - run, &mut corrections)?;
                block[(target & 63) as usize] = value;
                *nonzero |= u64::from(value != 0) << target;
                unknown &= (u64::MAX << 1) << target;
                k = target + 1;
            }
        }
        if *run_left > 0 {
            *run_left -= 1;
            if k <= end {
                let rest = known >> k;
                bits.append(rest.count_ones(), &mut corrections)?;
            }
        }
        if corrections != 0 {
            refine(block, known, corrections, low);
        }
    }
    Some(())
}

/// For each byte, the positions of the bits that are set.
const BITS_SET: [[u8; 8]; 256] = {
    let mut table = [[0; 8]; 256];
    let mut byte = 0;
    while byte < 256 {
        let (mut bit, mut n) = (0, 0);
        while bit < 8 {
            if byte >> bit & 1 == 1 {
                table[byte][n] = bit;
                n += 1;
            }
            bit += 1;
        }
        byte += 1;
    }
    table
};

/// The position of the bit that is set in `bits` after `n` others. Without a loop, whose length would be
/// unpredictable: runs are short and all over the place.
#[inline(always)]
pub(crate) fn nth_bit(bits: u64, n: u32) -> Option<u32> {
    const LOW: u64 = 0x0101_0101_0101_0101;
    const HIGH: u64 = LOW << 7;
    let pairs = bits - (bits >> 1 & (LOW * 0x55));
    let nibbles = (pairs & (LOW * 0x33)) + (pairs >> 2 & (LOW * 0x33));
    // In each byte, how many bits are set up to its end.
    let counts = ((nibbles + (nibbles >> 4)) & (LOW * 0x0f)).wrapping_mul(LOW);
    let enough = ((counts | HIGH) - LOW * (u64::from(n) + 1)) & HIGH;
    if enough == 0 {
        return None;
    }
    let shift = enough.trailing_zeros() & !7;
    let before = (counts << 8 >> shift) as u32 & 0xff;
    let byte = (bits >> shift) as usize & 0xff;
    Some(shift + u32::from(BITS_SET[byte][(n - before) as usize & 7]))
}

/// Adds one more bit to each of the coefficients in `known`. The bit for the last one is the lowest.
#[inline(always)]
fn refine(block: &mut [i16; 64], mut known: u64, mut corrections: u64, low: u32) {
    while known != 0 {
        let k = 63 - known.leading_zeros();
        known ^= 1 << k;
        let value = &mut block[(k & 63) as usize];
        let sign = *value >> 15;
        let step = ((corrections & 1) << low) as i16;
        *value = value.wrapping_add((step ^ sign) - sign);
        corrections >>= 1;
    }
}
