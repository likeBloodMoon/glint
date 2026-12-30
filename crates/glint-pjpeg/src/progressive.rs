//! Rewrites progressive JPEGs as baseline ones, which can be cut into bands and decoded on several threads.
//!
//! A progressive file sends the coefficients in several scans over the whole picture, and most scans need the
//! result of an earlier one, but only for the same blocks. So all scans run at once, each a few MCU rows behind
//! the one it builds on, and rows that have been through the last scan are written out in baseline form right
//! away. Only the rows in between are in memory.

use crate::bits::BitWriter;
use crate::huffman::{Codes, DcTable};
use crate::scan::{Pass, Plane, Scan, Shape, Symbols};
use crate::{be16, parse_codes, parse_frame, write_codes, Component};
use std::sync::{Condvar, Mutex};

/// MCU rows a thread reads or writes before it looks for the most useful thing to do next.
const STEP: usize = 4;
/// More scans than any encoder makes.
const MAX_SCANS: usize = 100;

const DC_COUNTS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
const DC_VALUES: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
/// The table for luminance from the JPEG standard, which has a code for everything an 8-bit image can contain.
const AC_COUNTS: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 125];
const AC_VALUES: [u8; 162] = [
    0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71,
    0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72,
    0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35, 0x36, 0x37,
    0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59,
    0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83,
    0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3,
    0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3,
    0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2,
    0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa,
];

/// A baseline JPEG with exactly the coefficients of the progressive one, without metadata and with a restart
/// marker after every MCU row. Works on up to `threads` threads. `None` unless the file is a sound and complete
/// 8-bit progressive Huffman JPEG with one or three components.
pub fn progressive_to_baseline(jpeg: &[u8], threads: usize) -> Option<Vec<u8>> {
    let Progressive { header, scans, layout } = Progressive::parse(jpeg)?;
    let rows = transcode(scans, &layout, threads)?;
    let size = rows.iter().map(|row| row.len() + 2).sum::<usize>();
    let mut out = header;
    out.reserve_exact(size);
    for (i, row) in rows.into_iter().enumerate() {
        if i > 0 {
            out.extend_from_slice(&[0xff, 0xd0 + ((i - 1) % 8) as u8]);
        }
        out.extend_from_slice(&row);
    }
    out.extend_from_slice(&[0xff, 0xd9]);
    Some(out)
}

struct Layout {
    shapes: Vec<Shape>,
    mcus_per_row: usize,
    mcu_rows: usize,
}

struct Progressive {
    /// Of the baseline file, up to the entropy-coded data.
    header: Vec<u8>,
    scans: Vec<Scan>,
    layout: Layout,
}

impl Progressive {
    fn parse(jpeg: &[u8]) -> Option<Self> {
        let mut header = jpeg.strip_prefix(&[0xff, 0xd8]).map(|_| vec![0xff, 0xd8])?;
        let mut frame: Option<(Vec<u8>, Layout)> = None;
        let (mut dc_codes, mut ac_codes) = ([const { None }; 4], [const { None }; 4]);
        let mut interval = 0;
        let mut scans = Vec::new();
        // For each component and coefficient, the lowest bit sent so far.
        let mut precision = Vec::new();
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
            if marker == 0xd9 {
                break;
            }
            let end = at + 2 + be16(jpeg, at + 2)?;
            let body = jpeg.get(at + 4..end)?;
            let segment = &jpeg[at..end];
            at = end;
            match marker {
                0xc2 if frame.is_none() => {
                    let (width, height, components) = parse_frame(body)?;
                    let grey = components.len() == 1;
                    header.extend_from_slice(segment);
                    let start = header.len() - segment.len();
                    // Extended sequential, because baseline does not allow every quantisation table.
                    header[start + 1] = 0xc1;
                    if grey {
                        // Sampling factors mean nothing for a single component.
                        header[start + 11] = 0x11;
                    }
                    precision = vec![[None; 64]; components.len()];
                    let ids = components.iter().map(|c| c.0.id).collect();
                    frame = Some((ids, Layout::new(width, height, &components)?));
                }
                0xc4 => parse_codes(body, &mut dc_codes, &mut ac_codes)?,
                // Tables that change between scans would need care that no real file is worth.
                0xdb if scans.is_empty() => header.extend_from_slice(segment),
                0xe0 | 0xee if scans.is_empty() => header.extend_from_slice(segment),
                0xdd => interval = be16(body, 0)?,
                0xda => {
                    let (ids, _) = frame.as_ref()?;
                    let (components, pass) = parse_scan(body, ids, &mut precision, &dc_codes, &ac_codes)?;
                    let (scan, len) = Scan::new(components, pass, interval, jpeg.get(end..)?)?;
                    if scans.len() == MAX_SCANS {
                        return None;
                    }
                    scans.push(scan);
                    at += len;
                }
                0xe0..=0xef | 0xfe => {}
                _ => return None,
            }
        }
        // Decoders smooth pictures whose first coefficients are not complete.
        if precision.is_empty() || precision.iter().any(|p| p[..10].iter().any(|&low| low != Some(0))) {
            return None;
        }
        let (ids, layout) = frame?;
        write_codes(&mut header, 0, &Codes::new(DC_COUNTS, DC_VALUES.to_vec())?);
        write_codes(&mut header, 0x10, &Codes::new(AC_COUNTS, AC_VALUES.to_vec())?);
        let interval = u16::try_from(layout.mcus_per_row).ok()?.to_be_bytes();
        header.extend_from_slice(&[0xff, 0xdd, 0, 4, interval[0], interval[1]]);
        header.extend_from_slice(&[0xff, 0xda, 0, 6 + 2 * ids.len() as u8, ids.len() as u8]);
        header.extend(ids.iter().flat_map(|&id| [id, 0]));
        header.extend_from_slice(&[0, 63, 0]);
        Some(Self { header, scans, layout })
    }
}

impl Layout {
    fn new(width: usize, height: usize, components: &[(Component, usize, usize)]) -> Option<Self> {
        let grey = components.len() == 1;
        let sampling: Vec<_> = components.iter().map(|c| if grey { (1, 1) } else { (c.1, c.2) }).collect();
        let (max_h, max_v) = (sampling.iter().map(|s| s.0).max()?, sampling.iter().map(|s| s.1).max()?);
        let shapes = sampling.iter().map(|&(h, v)| Shape {
            h,
            v,
            width: (width * h).div_ceil(max_h * 8),
            height: (height * v).div_ceil(max_v * 8),
        });
        Some(Self {
            shapes: shapes.collect(),
            mcus_per_row: width.div_ceil(max_h * 8),
            mcu_rows: height.div_ceil(max_v * 8),
        })
    }
}

/// Reads a scan header and checks that the scan continues the ones before it.
fn parse_scan(
    body: &[u8],
    ids: &[u8],
    precision: &mut [[Option<u8>; 64]],
    dc_codes: &[Option<Codes>; 4],
    ac_codes: &[Option<Codes>; 4],
) -> Option<(Vec<usize>, Pass)> {
    let (&count, rest) = body.split_first()?;
    let (selectors, spectrum) = rest.split_at_checked(usize::from(count) * 2)?;
    let &[start, end, approximation] = spectrum else { return None };
    let (high, low) = (approximation >> 4, approximation & 15);
    let mut components: Vec<usize> = Vec::with_capacity(ids.len());
    let mut dc_tables = Vec::new();
    let mut ac_table = None;
    for selector in selectors.chunks_exact(2) {
        let component = ids.iter().position(|&id| id == selector[0])?;
        if components.last().is_some_and(|&last| last >= component) {
            return None;
        }
        components.push(component);
        let (dc, ac) = (usize::from(selector[1] >> 4), usize::from(selector[1] & 15));
        if start > 0 {
            ac_table = Some(ac_codes.get(ac)?.clone()?);
        } else if high == 0 {
            dc_tables.push(DcTable::new(dc_codes.get(dc)?.clone()?)?);
        } else if count > 1 {
            // Not needed, but other decoders give up on a file that names a table it does not have.
            dc_codes.get(dc)?.as_ref()?;
        }
    }
    let band_ok = if start == 0 { end == 0 } else { start <= end && end < 64 && count == 1 };
    if components.is_empty() || !band_ok || low > 13 || (high != 0 && high != low + 1) {
        return None;
    }
    for &component in &components {
        let precision = &mut precision[component];
        if start > 0 && precision[0].is_none() {
            return None;
        }
        for sent in &mut precision[usize::from(start)..=usize::from(end)] {
            if *sent != (high != 0).then_some(high) {
                return None;
            }
            *sent = Some(low);
        }
    }
    let (band, low) = ((u32::from(start), u32::from(end)), u32::from(low));
    let pass = match (ac_table, high) {
        (None, 0) => Pass::DcFirst { tables: dc_tables, low },
        (None, _) => Pass::DcRefine { low },
        (Some(codes), 0) => Pass::AcFirst { table: Symbols::new(codes), band, low },
        (Some(codes), _) => Pass::AcRefine { table: Symbols::new(codes), band, low },
    };
    Some((components, pass))
}

/// A scan between two turns of a thread on it.
struct Stage {
    /// `None` while a thread is reading it, and once it is finished.
    scan: Option<Scan>,
    /// The scans it builds on: the last earlier one for each of its components.
    after: Vec<usize>,
    /// MCU rows that later scans may use.
    done: usize,
}

/// What the threads share.
struct Progress {
    stages: Vec<Stage>,
    /// MCU rows that a thread has begun to write out.
    written: usize,
    rows: Vec<Vec<u8>>,
    failed: bool,
}

enum Job {
    /// Read some rows of a scan, given by its index.
    Read(usize, Scan),
    /// Write rows that have been through all scans.
    Write(std::ops::Range<usize>),
    Wait,
    Stop,
}

impl Progress {
    /// Picks what brings rows closest to being finished, so that few of them are in memory.
    fn next_job(&mut self, mcu_rows: usize, window: usize) -> Job {
        if self.failed || self.written == mcu_rows {
            return Job::Stop;
        }
        let complete = self.stages.iter().map(|s| s.done).min().unwrap_or(0);
        let end = (self.written + STEP).min(mcu_rows);
        if end <= complete {
            let rows = self.written..end;
            self.written = end;
            return Job::Write(rows);
        }
        for i in (0..self.stages.len()).rev() {
            let stage = &self.stages[i];
            let ready = stage.after.iter().map(|&j| self.stages[j].done).min().unwrap_or(mcu_rows);
            let end = (stage.done + STEP).min(mcu_rows);
            if stage.done < end && end <= ready.min(self.written + window) {
                if let Some(scan) = self.stages[i].scan.take() {
                    return Job::Read(i, scan);
                }
            }
        }
        Job::Wait
    }
}

/// Runs all scans and returns the entropy-coded data of each MCU row in baseline form.
fn transcode(scans: Vec<Scan>, layout: &Layout, threads: usize) -> Option<Vec<Vec<u8>>> {
    let mut last = vec![None; layout.shapes.len()];
    let mut stages: Vec<Stage> = Vec::with_capacity(scans.len());
    for (i, scan) in scans.into_iter().enumerate() {
        let after = scan.components.iter().filter_map(|&c| last[c].replace(i)).collect();
        stages.push(Stage { scan: Some(scan), after, done: 0 });
    }
    // Every scan can have a step in progress and another one ready, and every thread a step to write.
    let window = STEP * (stages.len() * 2 + threads + 1);
    let store = Store::new(layout);
    let progress = Progress { stages, written: 0, rows: vec![Vec::new(); layout.mcu_rows], failed: false };
    let progress = Mutex::new(progress);
    let changed = Condvar::new();
    let encoder = Encoder::new()?;
    let work = || -> Option<()> {
        loop {
            let mut shared = progress.lock().ok()?;
            let job = loop {
                match shared.next_job(layout.mcu_rows, window) {
                    Job::Wait => shared = changed.wait(shared).ok()?,
                    job => break job,
                }
            };
            drop(shared);
            match job {
                Job::Stop | Job::Wait => return Some(()),
                Job::Read(index, mut scan) => {
                    let result = store.read(&mut scan, layout);
                    let mut shared = progress.lock().ok()?;
                    shared.failed |= result.is_none();
                    let stage = &mut shared.stages[index];
                    stage.done = scan.row;
                    if scan.row < layout.mcu_rows {
                        stage.scan = Some(scan);
                    }
                }
                Job::Write(rows) => {
                    for row in rows {
                        let data = store.write(row, layout, &encoder);
                        let mut shared = progress.lock().ok()?;
                        shared.failed |= data.is_none();
                        shared.rows[row] = data.unwrap_or_default();
                    }
                }
            }
            changed.notify_all();
        }
    };
    std::thread::scope(|s| {
        for _ in 1..threads {
            s.spawn(work);
        }
        work()
    })?;
    let progress = progress.into_inner().ok()?;
    (!progress.failed).then_some(progress.rows)
}

/// The coefficients that are in memory.
struct Store {
    /// By MCU row, then component. Empty while a thread works on them.
    planes: Vec<Vec<Mutex<Option<Plane>>>>,
    /// Zeroed planes for reuse, by component.
    spare: Vec<Mutex<Vec<Plane>>>,
}

impl Store {
    fn new(layout: &Layout) -> Self {
        let count = layout.shapes.len();
        let row = || (0..count).map(|_| Mutex::new(None)).collect();
        Self {
            planes: (0..layout.mcu_rows).map(|_| row()).collect(),
            spare: (0..count).map(|_| Mutex::new(Vec::new())).collect(),
        }
    }

    fn take(&self, row: usize, component: usize, layout: &Layout) -> Option<Plane> {
        if let Some(plane) = self.planes[row][component].lock().ok()?.take() {
            return Some(plane);
        }
        let spare = self.spare[component].lock().ok()?.pop();
        let shape = layout.shapes[component];
        Some(spare.unwrap_or_else(|| Plane::new(layout.mcus_per_row * shape.h, shape.v)))
    }

    /// Reads the next few rows of a scan.
    fn read(&self, scan: &mut Scan, layout: &Layout) -> Option<()> {
        for row in scan.row..(scan.row + STEP).min(layout.mcu_rows) {
            let planes = scan.components.iter().map(|&c| self.take(row, c, layout));
            let mut planes = planes.collect::<Option<Vec<_>>>()?;
            scan.read_row(&layout.shapes, layout.mcus_per_row, &mut planes)?;
            for (plane, &component) in planes.into_iter().zip(&scan.components) {
                *self.planes[row][component].lock().ok()? = Some(plane);
            }
        }
        if scan.row == layout.mcu_rows { scan.finish() } else { Some(()) }
    }

    /// Encodes a finished row and frees its coefficients.
    fn write(&self, row: usize, layout: &Layout, encoder: &Encoder) -> Option<Vec<u8>> {
        let planes = (0..layout.shapes.len()).map(|c| self.take(row, c, layout)).collect::<Option<Vec<_>>>()?;
        let data = encoder.encode(&planes, layout)?;
        for (mut plane, spare) in planes.into_iter().zip(&self.spare) {
            plane.clear();
            spare.lock().ok()?.push(plane);
        }
        Some(data)
    }
}

/// Writes baseline entropy-coded data.
struct Encoder {
    /// Code and its length for each DC category.
    dc: [(u32, u32); 12],
    /// The same for each AC symbol; length 0 for those without a code.
    ac: [(u32, u32); 256],
}

impl Encoder {
    fn new() -> Option<Self> {
        let dc = Codes::new(DC_COUNTS, DC_VALUES.to_vec())?;
        let ac = Codes::new(AC_COUNTS, AC_VALUES.to_vec())?;
        Some(Self {
            dc: std::array::from_fn(|i| dc.encode(i as u8).unwrap_or_default()),
            ac: std::array::from_fn(|i| ac.encode(i as u8).unwrap_or_default()),
        })
    }

    /// Encodes an MCU row. `None` if it has values that 8-bit images do not.
    fn encode(&self, planes: &[Plane], layout: &Layout) -> Option<Vec<u8>> {
        let mut writer = BitWriter::new(Vec::with_capacity(layout.mcus_per_row * 64));
        let mut predictors = vec![0; planes.len()];
        for mcu in 0..layout.mcus_per_row {
            for ((plane, shape), predictor) in planes.iter().zip(&layout.shapes).zip(&mut predictors) {
                for v in 0..shape.v {
                    for h in 0..shape.h {
                        let index = v * plane.stride + mcu * shape.h + h;
                        self.block(&mut writer, &plane.blocks[index], plane.nonzero[index], predictor)?;
                    }
                }
            }
        }
        Some(writer.finish())
    }

    #[inline(always)]
    fn block(
        &self,
        writer: &mut BitWriter,
        block: &[i16; 64],
        mut nonzero: u64,
        predictor: &mut i32,
    ) -> Option<()> {
        let dc = i32::from(block[0]);
        let (bits, size) = magnitude(dc - *predictor);
        *predictor = dc;
        let &(code, len) = self.dc.get(size as usize)?;
        writer.put(code << size | bits, len + size);
        let mut next = 1;
        while nonzero != 0 {
            let k = nonzero.trailing_zeros();
            nonzero &= nonzero - 1;
            let mut run = k - next;
            while run > 15 {
                let (code, len) = self.ac[0xf0];
                writer.put(code, len);
                run -= 16;
            }
            next = k + 1;
            let (bits, size) = magnitude(i32::from(block[(k & 63) as usize]));
            if size > 10 {
                return None;
            }
            let (code, len) = self.ac[(run << 4 | size) as usize & 255];
            writer.put(code << size | bits, len + size);
        }
        if next < 64 {
            let (code, len) = self.ac[0];
            writer.put(code, len);
        }
        Some(())
    }
}

/// How a value is written after its code: the bits and how many there are.
#[inline(always)]
fn magnitude(value: i32) -> (u32, u32) {
    let size = 32 - value.unsigned_abs().leading_zeros();
    ((value + (value >> 31)) as u32 & ((1 << size) - 1), size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{decode, magick, Random};

    /// Components, first and last coefficient, previous and new lowest bit.
    type Script = Vec<(&'static [usize], usize, usize, u32, u32)>;

    fn scripts(components: usize) -> Vec<(&'static str, Script)> {
        const ALL: &[usize] = &[0, 1, 2];
        const EACH: [&[usize]; 3] = [&[0], &[1], &[2]];
        if components == 1 {
            let usual =
                vec![(EACH[0], 0, 0, 0, 1), (EACH[0], 1, 5, 0, 2), (EACH[0], 6, 63, 0, 2), (EACH[0], 1, 63, 2, 1)];
            let last = [(EACH[0], 0, 0, 1, 0), (EACH[0], 1, 63, 1, 0)];
            let simple = vec![(EACH[0], 0, 0, 0, 0), (EACH[0], 1, 20, 0, 0), (EACH[0], 21, 63, 0, 0)];
            return vec![("grey", [&usual[..], &last].concat()), ("grey, bands only", simple)];
        }
        let usual = vec![
            (ALL, 0, 0, 0, 1),
            (EACH[0], 1, 5, 0, 2),
            (EACH[2], 1, 63, 0, 1),
            (EACH[1], 1, 63, 0, 1),
            (EACH[0], 6, 63, 0, 2),
            (EACH[0], 1, 63, 2, 1),
            (ALL, 0, 0, 1, 0),
            (EACH[2], 1, 63, 1, 0),
            (EACH[1], 1, 63, 1, 0),
            (EACH[0], 1, 63, 1, 0),
        ];
        let mut bands = vec![(ALL, 0, 0, 0, 0)];
        let mut apart = Vec::new();
        let mut deep: Script = vec![(&[1, 2], 0, 0, 0, 3), (&[0], 0, 0, 0, 3)];
        for c in EACH {
            bands.extend([(c, 1, 5, 0, 0), (c, 6, 63, 0, 0)]);
            apart.extend([(c, 0, 0, 0, 1), (c, 1, 63, 0, 0), (c, 0, 0, 1, 0)]);
            deep.push((c, 1, 63, 0, 3));
        }
        for low in [2, 1, 0] {
            deep.push((ALL, 0, 0, low + 1, low));
            deep.extend(EACH.map(|c| (c, 1, 63, low + 1, low)));
        }
        vec![("usual", usual), ("bands only", bands), ("DC apart", apart), ("bit by bit", deep)]
    }

    /// Made-up coefficients for a whole picture, by component.
    fn coefficients(layout: &Layout, random: &mut Random) -> Vec<Plane> {
        let mut planes = Vec::new();
        for shape in &layout.shapes {
            let mut plane = Plane::new(layout.mcus_per_row * shape.h, layout.mcu_rows * shape.v);
            for y in 0..shape.height {
                for x in 0..shape.width {
                    let index = y * plane.stride + x;
                    let block = &mut plane.blocks[index];
                    block[0] = random.below(400) as i16 - 200;
                    // Busy, sparse and empty areas; the last ones make for long runs.
                    let count = [40, 3, 0, 0][(x / 9 + y / 5) % 4];
                    for _ in 0..count {
                        let k = 1 + random.below(63) * random.below(64) / 63;
                        let limit = [2, 5, 30, 1000][random.below(16).saturating_sub(12)];
                        block[k] = random.below(2 * limit + 1) as i16 - limit as i16;
                    }
                    let nonzero = (1..64).filter(|&k| block[k] != 0).fold(0, |bits, k| bits | 1 << k);
                    plane.nonzero[index] = nonzero;
                }
            }
            planes.push(plane);
        }
        planes
    }

    /// A code for every byte, with some short and some very long ones.
    fn any_byte() -> Codes {
        let mut counts = [0; 16];
        (counts[6], counts[8], counts[15]) = (100, 80, 76);
        Codes::new(counts, (0..=255).map(|v: u8| v.reverse_bits()).collect()).unwrap()
    }

    /// Writes one scan the way encoders do.
    struct ScanWriter {
        bits: BitWriter,
        dc: Codes,
        ac: Codes,
        run: u32,
        /// Bits for known coefficients that follow the next end-of-band code.
        corrections: Vec<u32>,
        predictors: [i32; 3],
    }

    impl ScanWriter {
        fn symbol(&mut self, symbol: u32) {
            let (code, len) = self.ac.encode(symbol as u8).unwrap();
            self.bits.put(code, len);
        }

        fn end_run(&mut self) {
            if self.run > 0 {
                let size = self.run.ilog2();
                self.symbol(size << 4);
                self.bits.put(self.run - (1 << size), size);
                self.run = 0;
            }
            std::mem::take(&mut self.corrections).into_iter().for_each(|bit| self.bits.put(bit, 1));
        }

        fn dc(&mut self, component: usize, value: i16, high: u32, low: u32) {
            let value = i32::from(value >> low);
            if high > 0 {
                return self.bits.put(value as u32 & 1, 1);
            }
            let (bits, size) = magnitude(value - self.predictors[component]);
            self.predictors[component] = value;
            let (code, len) = self.dc.encode(size as u8).unwrap();
            self.bits.put(code, len);
            self.bits.put(bits, size);
        }

        fn ac_first(&mut self, band: &[i16], low: u32) {
            let mut zeros = 0;
            for &value in band {
                let value = i32::from(value.signum()) * (i32::from(value).abs() >> low);
                if value == 0 {
                    zeros += 1;
                    continue;
                }
                self.end_run();
                while zeros > 15 {
                    self.symbol(0xf0);
                    zeros -= 16;
                }
                let (bits, size) = magnitude(value);
                self.symbol(zeros << 4 | size);
                self.bits.put(bits, size);
                zeros = 0;
            }
            self.end_block(zeros > 0, Vec::new());
        }

        fn ac_refine(&mut self, band: &[i16], low: u32) {
            let value = |v: i16| u32::from(v.unsigned_abs()) >> low;
            let last_new = band.iter().rposition(|&v| value(v) == 1).unwrap_or(0);
            let (mut zeros, mut pending) = (0, Vec::new());
            for (k, &v) in band.iter().enumerate() {
                if value(v) == 0 {
                    zeros += 1;
                    continue;
                }
                while zeros > 15 && k <= last_new {
                    self.end_run();
                    self.symbol(0xf0);
                    zeros -= 16;
                    self.corrections.append(&mut pending);
                    self.end_run();
                }
                if value(v) > 1 {
                    pending.push(value(v) & 1);
                    continue;
                }
                self.end_run();
                self.symbol(zeros << 4 | 1);
                self.bits.put(u32::from(v > 0), 1);
                self.corrections.append(&mut pending);
                self.end_run();
                zeros = 0;
            }
            self.end_block(zeros > 0 || !pending.is_empty(), pending);
        }

        fn end_block(&mut self, open: bool, mut pending: Vec<u32>) {
            if open {
                self.run += 1;
                self.corrections.append(&mut pending);
                if self.run == 0x7fff || self.corrections.len() > 900 {
                    self.end_run();
                }
            }
        }
    }

    /// A progressive JPEG with the given coefficients.
    fn encode(
        (width, height): (usize, usize),
        sampling: &[(usize, usize)],
        layout: &Layout,
        planes: &[Plane],
        script: &Script,
        interval: usize,
    ) -> Vec<u8> {
        let mut out = vec![0xff, 0xd8, 0xff, 0xdb, 0, 67, 0];
        out.extend((0..64).map(|i| 1 + i / 4));
        out.extend_from_slice(&[0xff, 0xc2, 0, 8 + 3 * sampling.len() as u8, 8]);
        out.extend_from_slice(&(height as u16).to_be_bytes());
        out.extend_from_slice(&(width as u16).to_be_bytes());
        out.push(sampling.len() as u8);
        for (i, (h, v)) in sampling.iter().enumerate() {
            out.extend_from_slice(&[i as u8 + 1, (h << 4 | v) as u8, 0]);
        }
        let dc = Codes::new(DC_COUNTS, DC_VALUES.to_vec()).unwrap();
        write_codes(&mut out, 1, &dc);
        write_codes(&mut out, 0x12, &any_byte());
        out.extend_from_slice(&[0xff, 0xdd, 0, 4, (interval >> 8) as u8, interval as u8]);
        for &(components, start, end, high, low) in script {
            out.extend_from_slice(&[0xff, 0xda, 0, 6 + 2 * components.len() as u8, components.len() as u8]);
            out.extend(components.iter().flat_map(|&c| [c as u8 + 1, 0x12]));
            out.extend_from_slice(&[start as u8, end as u8, (high << 4 | low) as u8]);
            // The blocks of each MCU of this scan, as component and index.
            let mut mcus: Vec<Vec<(usize, usize)>> = Vec::new();
            if let [c] = *components {
                let shape = layout.shapes[c];
                let blocks = (0..shape.height).flat_map(|y| (0..shape.width).map(move |x| (y, x)));
                mcus.extend(blocks.map(|(y, x)| vec![(c, y * planes[c].stride + x)]));
            } else {
                for mcu in 0..layout.mcu_rows * layout.mcus_per_row {
                    let (y, x) = (mcu / layout.mcus_per_row, mcu % layout.mcus_per_row);
                    let mut blocks = Vec::new();
                    for &c in components {
                        let Shape { h, v, .. } = layout.shapes[c];
                        let index = |j| ((y * v + j / h) * planes[c].stride) + x * h + j % h;
                        blocks.extend((0..h * v).map(|j| (c, index(j))));
                    }
                    mcus.push(blocks);
                }
            }
            for (i, mcus) in mcus.chunks(if interval == 0 { usize::MAX } else { interval }).enumerate() {
                if i > 0 {
                    out.extend_from_slice(&[0xff, 0xd0 + ((i - 1) % 8) as u8]);
                }
                let mut writer = ScanWriter {
                    bits: BitWriter::new(std::mem::take(&mut out)),
                    dc: dc.clone(),
                    ac: any_byte(),
                    run: 0,
                    corrections: Vec::new(),
                    predictors: [0; 3],
                };
                for &(c, index) in mcus.iter().flatten() {
                    let block = &planes[c].blocks[index];
                    if start == 0 {
                        writer.dc(c, block[0], high, low);
                        continue;
                    }
                    let band = &block[start..=end];
                    if high == 0 { writer.ac_first(band, low) } else { writer.ac_refine(band, low) }
                }
                writer.end_run();
                out = writer.bits.finish();
            }
        }
        out.extend_from_slice(&[0xff, 0xd9]);
        out
    }

    fn components(sampling: &[(usize, usize)]) -> Vec<(Component, usize, usize)> {
        sampling.iter().map(|&(h, v)| (Component { id: 0, blocks: h * v, dc: 0, ac: 0 }, h, v)).collect()
    }

    /// Files with every kind of scan, and the coefficients in them.
    fn samples(sizes: &[(usize, usize)]) -> Vec<(String, Vec<u8>, Layout, Vec<Plane>)> {
        let mut random = Random(99);
        let mut files = Vec::new();
        let chroma = [(1, 1), (2, 1), (2, 2), (1, 2), (4, 1)].map(|luma| vec![luma, (1, 1), (1, 1)]);
        for &size in sizes {
            for (i, sampling) in chroma.iter().cloned().chain([vec![(1, 1)]]).enumerate() {
                for (j, (name, script)) in scripts(sampling.len()).into_iter().enumerate() {
                    let layout = Layout::new(size.0, size.1, &components(&sampling)).unwrap();
                    let planes = coefficients(&layout, &mut random);
                    let interval = [0, 1, 7, 0, 100][(i + j) % 5];
                    let jpeg = encode(size, &sampling, &layout, &planes, &script, interval);
                    let name = format!("{size:?} {sampling:?} {name}, restarts {interval}");
                    files.push((name, jpeg, layout, planes));
                }
            }
        }
        files
    }

    #[test]
    fn every_kind_of_scan_gives_the_right_coefficients() {
        let encoder = Encoder::new().unwrap();
        for (name, jpeg, layout, planes) in samples(&[(1, 1), (17, 9), (203, 131), (250, 307)]) {
            let parsed = Progressive::parse(&jpeg).unwrap_or_else(|| panic!("{name} refused"));
            let rows = transcode(parsed.scans, &layout, 1).unwrap_or_else(|| panic!("{name} failed"));
            for (y, row) in rows.iter().enumerate() {
                let part = planes.iter().zip(&layout.shapes).map(|(plane, shape)| {
                    let range = y * shape.v * plane.stride..(y + 1) * shape.v * plane.stride;
                    let (blocks, nonzero) = (plane.blocks[range.clone()].to_vec(), plane.nonzero[range].to_vec());
                    Plane { blocks, nonzero, stride: plane.stride }
                });
                assert!(*row == encoder.encode(&part.collect::<Vec<_>>(), &layout).unwrap(), "{name} row {y}");
            }
            let baseline = progressive_to_baseline(&jpeg, 2).unwrap();
            assert!(decode(&baseline, true).unwrap() == decode(&jpeg, false).unwrap(), "{name}");
            for threads in [3, 4, 8, 16] {
                assert!(progressive_to_baseline(&jpeg, threads).as_ref() == Some(&baseline), "{name} x{threads}");
            }
        }
    }

    const REAL: &[u8] = include_bytes!("../tests/data/progressive.jpg");

    #[test]
    fn files_of_real_encoders_decode_the_same() {
        let mut files = vec![("embedded".to_owned(), REAL.to_vec())];
        for (w, h) in [(1, 1), (7, 5), (203, 307), (640, 401)] {
            for sampling in ["1x1", "2x1", "2x2", "1x2", "4x1"] {
                for rest in ["-quality 90", "-quality 100", "-quality 40 -colorspace Gray"] {
                    let args = format!("-interlace JPEG -sampling-factor {sampling} {rest}");
                    files.extend(magick(w, h, &args).map(|jpeg| (format!("{w}x{h} {args}"), jpeg)));
                }
            }
        }
        for (name, jpeg) in files {
            assert!(jpeg.windows(2).any(|w| w == [0xff, 0xc2]), "{name} is not progressive");
            let baseline = progressive_to_baseline(&jpeg, 3).unwrap_or_else(|| panic!("{name} refused"));
            assert!(decode(&baseline, true).unwrap() == decode(&jpeg, false).unwrap(), "{name}");
        }
    }

    #[test]
    fn unusual_progressive_files_are_refused() {
        let refused = |jpeg: &[u8]| [1, 4].iter().all(|&threads| progressive_to_baseline(jpeg, threads).is_none());
        let frame = REAL.windows(2).position(|w| w == [0xff, 0xc2]).unwrap();
        assert!(!refused(REAL));
        for marker in [0xc0, 0xc1, 0xc3, 0xc5, 0xc6, 0xc9, 0xca, 0xce] {
            let mut other = REAL.to_vec();
            other[frame + 1] = marker;
            assert!(refused(&other), "{marker:x}");
        }
        for (offset, value) in [(4, 12), (9, 4), (11, 0x02), (11, 0x52)] {
            let mut other = REAL.to_vec();
            other[frame + offset] = value;
            assert!(refused(&other), "{value} at {offset}");
        }
        let scan = REAL.windows(2).position(|w| w == [0xff, 0xda]).unwrap();
        for (marker, at) in [([0xff, 0xcc, 0, 4, 0, 0], scan), ([0xff, 0xdc, 0, 4, 0, 9], REAL.len() - 2)] {
            assert!(refused(&[&REAL[..at], &marker, &REAL[at..]].concat()));
        }
        for cut in (0..REAL.len()).step_by(11).chain(REAL.len() - 20..REAL.len()) {
            assert!(refused(&REAL[..cut]), "cut to {cut}");
            assert!(refused(&[&REAL[..cut], &[0xff, 0xd9]].concat()) || cut >= REAL.len() - 2, "ended at {cut}");
        }
        if let Some(cmyk) = magick(90, 70, "-colorspace CMYK -interlace JPEG") {
            assert!(refused(&cmyk));
        }
        // Every scan is sound, but the last bits of some coefficients never come.
        let sampling = [(1, 1)];
        let layout = Layout::new(90, 70, &components(&sampling)).unwrap();
        let planes = coefficients(&layout, &mut Random(3));
        let mut script = scripts(1).remove(0).1;
        assert!(!refused(&encode((90, 70), &sampling, &layout, &planes, &script, 0)));
        let last = script.pop().unwrap();
        assert!(refused(&encode((90, 70), &sampling, &layout, &planes, &script, 0)));
        script.extend([last, last]);
        assert!(refused(&encode((90, 70), &sampling, &layout, &planes, &script, 0)));
    }

    #[test]
    fn damage_is_never_fatal() {
        let mut random = Random(815);
        let mut files = vec![("embedded".to_owned(), REAL.to_vec())];
        files.extend(samples(&[(70, 50)]).into_iter().step_by(3).map(|(name, jpeg, ..)| (name, jpeg)));
        let mut accepted = 0;
        for (name, jpeg) in files {
            let frame = jpeg.windows(2).position(|w| w == [0xff, 0xc2]).unwrap();
            for round in 0..500 {
                let mut bad = jpeg.clone();
                for _ in 0..=random.below(3) {
                    let from = if round % 4 == 0 { 0 } else { frame };
                    let at = from + random.below(jpeg.len() - from);
                    match random.below(4) {
                        0 => bad[at] = 0xff,
                        1 => bad[at] = random.below(256) as u8,
                        _ => bad[at] ^= 1 << random.below(8),
                    }
                }
                let one = progressive_to_baseline(&bad, 1);
                if round % 10 == 0 {
                    assert!(progressive_to_baseline(&bad, 3) == one, "{name} round {round}");
                }
                if let Some(pixels) = one.and_then(|baseline| decode(&baseline, true)) {
                    accepted += 1;
                    assert!(decode(&bad, false).unwrap() == pixels, "{name} round {round}");
                }
            }
        }
        assert!(accepted > 0);
    }

    #[test]
    fn the_right_bit_is_found() {
        let mut random = Random(6);
        for _ in 0..2000 {
            let bits = (0..64).filter(|_| random.below(3) > 0).fold(0u64, |bits, i| bits | 1 << i);
            let set: Vec<u32> = (0..64).filter(|i| bits >> i & 1 == 1).collect();
            for n in 0..64 {
                assert_eq!(crate::scan::nth_bit(bits, n), set.get(n as usize).copied());
            }
        }
        assert_eq!(crate::scan::nth_bit(0, 0), None);
        assert_eq!(crate::scan::nth_bit(u64::MAX, 63), Some(63));
    }
}
