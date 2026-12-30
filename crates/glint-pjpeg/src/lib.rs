//! Prepares JPEGs without restart markers for decoding on several threads: [`RowIndex`] cuts baseline files into
//! horizontal bands, [`progressive_to_baseline`] turns progressive files into baseline ones that can be cut.
//!
//! Nothing in a baseline file says where an MCU row starts, so every Huffman code has to be read to find out.
//! That is much less work than decoding, and it can be spread over several threads as well because
//! Huffman-coded data synchronises itself.

mod bits;
mod huffman;
mod progressive;
mod scan;
#[cfg(test)]
mod tests;
mod walk;

pub use progressive::progressive_to_baseline;

use bits::{BitWriter, Stuffing, PADDING};
use huffman::{AcTable, Codes, DcTable};
use std::ops::Range;
use walk::{Block, Mark, Rows};

/// Bit positions are stored in 32 bits.
const MAX_SCAN: usize = (1 << 29) - 1024;
/// Splitting the data further than this costs more than it gains.
const MIN_CHUNK: usize = 16 * 1024;

/// A baseline JPEG whose MCU rows have been located in the entropy-coded data, so that any range of rows can be
/// cut out as a standalone JPEG and decoded independently.
pub struct RowIndex<'a> {
    frame: Frame<'a>,
    /// The entropy-coded data without byte stuffing, followed by padding.
    data: Vec<u8>,
    rows: Vec<Mark>,
    /// The position after the last MCU.
    end: u32,
}

impl<'a> RowIndex<'a> {
    /// Locates every MCU row, on up to `threads` threads. `None` unless the file is a sound 8-bit baseline or
    /// extended-sequential Huffman JPEG with one or three components in a single scan and no restart markers.
    pub fn build(jpeg: &'a [u8], threads: usize) -> Option<Self> {
        Self::build_split(jpeg, |len| {
            let chunks = threads.min(len / MIN_CHUNK).max(1);
            (1..chunks).map(|i| len / chunks * i).collect()
        })
    }

    /// Like `build`, with one thread for each part of the entropy-coded data between the ascending positions
    /// that `cuts` returns for its length.
    fn build_split(jpeg: &'a [u8], cuts: impl FnOnce(usize) -> Vec<usize>) -> Option<Self> {
        let frame = Frame::parse(jpeg)?;
        let stuffing = Stuffing::scan(frame.scan)?;
        let len = stuffing.data.len();
        let marker = frame.scan[len..].iter().find(|&&b| b != 0xff);
        // Every block takes at least two bits, which bounds the work for a header that lies.
        let (per_row, rows) = (frame.mcus_per_row(), frame.mcu_rows());
        let blocks = frame.blocks();
        if marker != Some(&0xd9) || len > MAX_SCAN || per_row * rows * blocks.len() > len * 4 {
            return None;
        }

        let mut bounds = vec![0];
        bounds.extend(cuts(len).into_iter().map(|cut| stuffing.boundary(cut)));
        bounds.push(len);
        bounds.dedup();
        let starts: Vec<usize> = bounds.iter().map(|&b| stuffing.unstuffed(b)).collect();
        let size = *starts.last()?;
        let mut data = vec![0; size + PADDING];
        let mut found = Rows::new(per_row, rows);
        let guesses = std::thread::scope(|s| {
            let blocks = &blocks;
            let (first, mut rest) = data.split_at_mut(*starts.get(1)?);
            let mut workers = Vec::with_capacity(bounds.len());
            for (raw, clean) in bounds.windows(2).zip(starts.windows(2)).skip(1) {
                let (chunk, tail) = std::mem::take(&mut rest).split_at_mut(clean[1] - clean[0]);
                rest = tail;
                let raw = &stuffing.data[raw[0]..raw[1]];
                workers.push(s.spawn(move || {
                    bits::unstuff(raw, chunk);
                    walk::speculate(blocks, chunk)
                }));
            }
            bits::unstuff(&stuffing.data[..bounds[1]], first);
            found.walk(blocks, first);
            workers.into_iter().map(|w| w.join().ok()).collect::<Option<Vec<_>>>()
        })?;
        for (marks, start) in guesses.iter().zip(&starts[1..]) {
            found.adopt(&blocks, &data, marks, (start * 8) as u32);
        }
        found.walk(&blocks, &data);

        let end = found.end()?;
        // What is left can only be the padding of the last byte.
        let unused = (size * 8).checked_sub(end as usize)?;
        (unused < 8 && found.marks.len() == rows).then_some(Self { frame, data, rows: found.marks, end })
    }

    /// Number of MCU rows.
    pub fn mcu_rows(&self) -> usize {
        self.rows.len()
    }

    /// Pixels per MCU row.
    pub fn mcu_height(&self) -> usize {
        self.frame.mcu.1
    }

    /// Image height in pixels.
    pub fn height(&self) -> usize {
        self.frame.height
    }

    /// How many bytes of entropy-coded data come before an MCU row, for sharing out work evenly.
    pub fn offset(&self, row: usize) -> usize {
        self.rows.get(row).map_or(self.end, |m| m.pos) as usize / 8
    }

    /// A standalone JPEG with exactly the coefficients of the given MCU rows. `None` if the range is empty or
    /// out of bounds, or if the DC values at its start cannot be expressed in the file's Huffman code.
    pub fn slice(&self, rows: Range<usize>) -> Option<Vec<u8>> {
        let first = self.rows.get(rows.start)?;
        if rows.is_empty() || rows.end > self.rows.len() {
            return None;
        }
        let end = self.rows.get(rows.end).map_or(self.end, |m| m.pos) as usize;
        let row = |row: usize| (row * self.mcu_height()).min(self.height());
        let height = u16::try_from(row(rows.end) - row(rows.start)).ok()?;

        let mut pos = first.pos as usize;
        let header = &self.frame.header;
        let mut out = Vec::with_capacity(header.len() + (end - pos) / 8 * 65 / 64 + 64);
        out.extend_from_slice(header);
        out.get_mut(self.frame.height_at..self.frame.height_at + 2)?.copy_from_slice(&height.to_be_bytes());
        let mut writer = BitWriter::new(out);
        // The predictors start at zero, so the first difference of each component has to be the whole value.
        for (component, at, difference, len) in walk::first_differences(&self.frame.blocks(), &self.data, pos)? {
            writer.copy(&self.data, pos, at)?;
            let value = first.dc[component].wrapping_add(difference);
            let size = 32 - value.unsigned_abs().leading_zeros();
            let (code, code_len) = self.frame.tables(component)?.0.wide.encode(u8::try_from(size).ok()?)?;
            writer.put(code, code_len);
            let bits = if value < 0 { value - 1 } else { value };
            writer.put(bits as u32 & ((1 << size) - 1), size);
            pos = at + len;
        }
        writer.copy(&self.data, pos, end)?;
        let mut out = writer.finish();
        out.extend_from_slice(&[0xff, 0xd9]);
        Some(out)
    }
}

struct Component {
    id: u8,
    blocks: usize,
    dc: usize,
    ac: usize,
}

/// What the headers say.
struct Frame<'a> {
    /// Everything up to the entropy-coded data, without metadata.
    header: Vec<u8>,
    /// Where `header` stores the image height.
    height_at: usize,
    width: usize,
    height: usize,
    /// Size of an MCU in pixels.
    mcu: (usize, usize),
    components: Vec<Component>,
    dc: [Option<DcTable>; 4],
    ac: [Option<AcTable>; 4],
    /// The entropy-coded data and everything after it.
    scan: &'a [u8],
}

impl<'a> Frame<'a> {
    fn parse(jpeg: &'a [u8]) -> Option<Self> {
        let mut header = jpeg.strip_prefix(&[0xff, 0xd8]).map(|_| vec![0xff, 0xd8])?;
        let mut frame = None;
        let (mut dc_codes, mut ac_codes) = ([const { None }; 4], [const { None }; 4]);
        let mut at = 2;
        loop {
            if *jpeg.get(at)? != 0xff {
                return None;
            }
            let marker = *jpeg.get(at + 1)?;
            if marker == 0xff {
                at += 1;
                continue;
            }
            let end = at + 2 + be16(jpeg, at + 2)?;
            let body = jpeg.get(at + 4..end)?;
            let segment = &jpeg[at..end];
            match marker {
                0xc0 | 0xc1 if frame.is_none() => {
                    frame = Some((parse_frame(body)?, header.len() + 5));
                    header.extend_from_slice(segment);
                }
                0xc4 => parse_codes(body, &mut dc_codes, &mut ac_codes)?,
                0xdb | 0xe0 | 0xee => header.extend_from_slice(segment),
                0xdd if be16(body, 0)? == 0 => {}
                0xda => {
                    let (((width, height, mut components), height_at), scan) = (frame?, jpeg.get(end..)?);
                    parse_scan(body, &mut components)?;
                    let max = |f: fn(&(Component, usize, usize)) -> usize| components.iter().map(f).max();
                    let mut mcu = (max(|c| c.1)? * 8, max(|c| c.2)? * 8);
                    if components.len() == 1 {
                        // Sampling factors mean nothing for a single component.
                        mcu = (8, 8);
                        components[0].0.blocks = 1;
                        *header.get_mut(height_at + 6)? = 0x11;
                    }
                    let components: Vec<Component> = components.into_iter().map(|c| c.0).collect();
                    let (mut dc, mut ac) = ([const { None }; 4], [const { None }; 4]);
                    for component in &components {
                        if dc[component.dc].is_none() {
                            let table = DcTable::new(dc_codes[component.dc].take()?)?;
                            write_codes(&mut header, component.dc as u8, &table.wide);
                            dc[component.dc] = Some(table);
                        }
                        if ac[component.ac].is_none() {
                            let table = AcTable::new(ac_codes[component.ac].take()?);
                            write_codes(&mut header, 0x10 | component.ac as u8, &table.codes);
                            ac[component.ac] = Some(table);
                        }
                    }
                    header.extend_from_slice(segment);
                    return Some(Self { header, height_at, width, height, mcu, components, dc, ac, scan });
                }
                0xe1..=0xef | 0xfe => {}
                _ => return None,
            }
            at = end;
        }
    }

    fn mcus_per_row(&self) -> usize {
        self.width.div_ceil(self.mcu.0)
    }

    fn mcu_rows(&self) -> usize {
        self.height.div_ceil(self.mcu.1)
    }

    fn tables(&self, component: usize) -> Option<(&DcTable, &AcTable)> {
        let component = self.components.get(component)?;
        Some((self.dc[component.dc].as_ref()?, self.ac[component.ac].as_ref()?))
    }

    /// The blocks of an MCU in the order they are coded.
    fn blocks(&self) -> Vec<Block<'_>> {
        let mut blocks = Vec::new();
        for (index, component) in self.components.iter().enumerate() {
            if let Some((dc, ac)) = self.tables(index) {
                blocks.extend((0..component.blocks).map(|_| Block { component: index, dc, ac }));
            }
        }
        blocks
    }
}

fn be16(bytes: &[u8], at: usize) -> Option<usize> {
    Some(usize::from(u16::from_be_bytes(*bytes.get(at..)?.first_chunk()?)))
}

/// Width, height, and the components with their sampling factors.
type FrameHeader = (usize, usize, Vec<(Component, usize, usize)>);

fn parse_frame(body: &[u8]) -> Option<FrameHeader> {
    let (height, width, count) = (be16(body, 1)?, be16(body, 3)?, usize::from(*body.get(5)?));
    if body[0] != 8 || width == 0 || height == 0 || !matches!(count, 1 | 3) || body.len() != 6 + count * 3 {
        return None;
    }
    let mut components: Vec<(Component, usize, usize)> = Vec::with_capacity(count);
    for c in body[6..].chunks_exact(3) {
        let (h, v) = (usize::from(c[1] >> 4), usize::from(c[1] & 15));
        if !(1..=4).contains(&h) || !(1..=4).contains(&v) || components.iter().any(|other| other.0.id == c[0]) {
            return None;
        }
        components.push((Component { id: c[0], blocks: h * v, dc: 0, ac: 0 }, h, v));
    }
    let blocks: usize = components.iter().map(|c| c.0.blocks).sum();
    (count == 1 || blocks <= 10).then_some((width, height, components))
}

/// Reads which tables the components use. `None` unless the scan has all of them, in order and complete.
fn parse_scan(body: &[u8], components: &mut [(Component, usize, usize)]) -> Option<()> {
    let (&count, rest) = body.split_first()?;
    let (selectors, spectrum) = rest.split_at_checked(components.len() * 2)?;
    if usize::from(count) != components.len() || spectrum != [0, 63, 0] {
        return None;
    }
    for ((component, ..), selector) in components.iter_mut().zip(selectors.chunks_exact(2)) {
        (component.dc, component.ac) = (usize::from(selector[1] >> 4), usize::from(selector[1] & 15));
        if component.id != selector[0] || component.dc > 3 || component.ac > 3 {
            return None;
        }
    }
    Some(())
}

fn parse_codes(mut body: &[u8], dc: &mut [Option<Codes>; 4], ac: &mut [Option<Codes>; 4]) -> Option<()> {
    while let Some((&slot, rest)) = body.split_first() {
        let (counts, rest) = rest.split_first_chunk::<16>()?;
        let (values, rest) = rest.split_at_checked(counts.iter().map(|&n| usize::from(n)).sum())?;
        let class = match slot >> 4 {
            0 => &mut *dc,
            1 => &mut *ac,
            _ => return None,
        };
        *class.get_mut(usize::from(slot & 15))? = Some(Codes::new(*counts, values.to_vec())?);
        body = rest;
    }
    Some(())
}

fn write_codes(header: &mut Vec<u8>, slot: u8, codes: &Codes) {
    let at = header.len();
    header.extend_from_slice(&[0xff, 0xc4, 0, 0, slot]);
    codes.write(header);
    let len = (header.len() - at - 2) as u16;
    header[at + 2..at + 4].copy_from_slice(&len.to_be_bytes());
}
