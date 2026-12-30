//! Byte stuffing and bit-level copying.

/// Readable bytes after the end of unstuffed data, so that the last bits can be read as whole words.
pub const PADDING: usize = 16;
const PIECE: usize = 1024;

/// The extent of entropy-coded data and where its 0xFF bytes are.
pub struct Stuffing<'a> {
    pub data: &'a [u8],
    /// The number of 0xFF bytes before each multiple of `PIECE`.
    counts: Vec<u32>,
}

impl<'a> Stuffing<'a> {
    /// Measures the entropy-coded data at the start of `bytes`, which ends at the first marker.
    pub fn scan(bytes: &'a [u8]) -> Option<Self> {
        let mut counts = Vec::with_capacity(bytes.len() / PIECE + 1);
        let (mut at, mut count) = (0, 0);
        loop {
            counts.push(count);
            let Some(piece) = bytes.get(at..at + PIECE + 1) else { break };
            let mut marker = false;
            let mut escapes = 0;
            for (these, next) in piece[..PIECE].chunks_exact(128).zip(piece[1..].chunks_exact(128)) {
                let (mut found, mut n) = (0, 0u8);
                for (&a, &b) in these.iter().zip(next) {
                    let ff = u8::from(a == 0xff);
                    n += ff;
                    found |= ff & u8::from(b != 0);
                }
                escapes += u32::from(n);
                marker |= found != 0;
            }
            if marker {
                break;
            }
            count += escapes;
            at += PIECE;
        }
        let end = at + bytes[at..].windows(2).position(|w| w[0] == 0xff && w[1] != 0)?;
        Some(Self { data: &bytes[..end], counts })
    }

    /// The nearest position from `at` on that does not separate a 0xFF from the zero after it.
    pub fn boundary(&self, at: usize) -> usize {
        let at = at.min(self.data.len());
        at + usize::from(at > 0 && at < self.data.len() && self.data[at - 1] == 0xff)
    }

    /// Where the byte at a boundary ends up once the stuffing is removed.
    pub fn unstuffed(&self, boundary: usize) -> usize {
        let piece = boundary / PIECE;
        let rest = self.data[piece * PIECE..boundary].iter().filter(|&&b| b == 0xff).count();
        boundary - self.counts[piece] as usize - rest
    }
}

/// Copies `src` to `dst`, dropping the zero after every 0xFF. `dst` has exactly the size of the result.
pub fn unstuff(src: &[u8], dst: &mut [u8]) {
    const STEP: usize = 32;
    let (mut from, mut to) = (0, 0);
    while let (Some(s), Some(d)) = (src.get(from..from + STEP), dst.get_mut(to..to + STEP)) {
        d.copy_from_slice(s);
        if s.iter().fold(false, |any, &b| any | (b == 0xff)) {
            let clean = s.iter().position(|&b| b == 0xff).unwrap_or(STEP - 1) + 1;
            from += clean + 1;
            to += clean;
        } else {
            from += STEP;
            to += STEP;
        }
    }
    while let (Some(&s), Some(d)) = (src.get(from), dst.get_mut(to)) {
        *d = s;
        from += 1 + usize::from(s == 0xff);
        to += 1;
    }
}

/// The bits from `pos` on, at least 57 of them, first bit on top.
#[inline(always)]
pub fn peek(data: &[u8], pos: usize) -> Option<u64> {
    let bytes = data.get(pos / 8..)?.first_chunk()?;
    Some(u64::from_be_bytes(*bytes) << (pos % 8))
}

/// Writes entropy-coded data with byte stuffing.
pub struct BitWriter {
    out: Vec<u8>,
    pending: u64,
    /// How many of the low bits of `pending` are still to be written; below 32 between calls.
    count: u32,
}

impl BitWriter {
    /// Continues after the bytes in `out`.
    pub fn new(out: Vec<u8>) -> Self {
        Self { out, pending: 0, count: 0 }
    }

    /// Appends the low `len` bits of `value`, whose other bits are zero; up to 32.
    #[inline(always)]
    pub fn put(&mut self, value: u32, len: u32) {
        self.pending = self.pending << len | u64::from(value);
        self.count += len;
        if self.count >= 32 {
            self.count -= 32;
            let word = (self.pending >> self.count) as u32;
            let inverse = !word;
            if inverse.wrapping_sub(0x0101_0101) & word & 0x8080_8080 == 0 {
                self.out.extend_from_slice(&word.to_be_bytes());
            } else {
                stuffed(&mut self.out, word);
            }
        }
    }


    /// Appends the bits `from..to` of `data`. `None` if they are not all there.
    pub fn copy(&mut self, data: &[u8], mut from: usize, to: usize) -> Option<()> {
        while from + 32 <= to {
            self.put((peek(data, from)? >> 32) as u32, 32);
            from += 32;
        }
        if from < to {
            let len = (to - from) as u32;
            self.put((peek(data, from)? >> (64 - len)) as u32, len);
        }
        Some(())
    }

    /// Fills the last byte with ones and returns everything written.
    pub fn finish(mut self) -> Vec<u8> {
        let fill = (8 - self.count % 8) % 8;
        self.put((1 << fill) - 1, fill);
        while self.count > 0 {
            self.count -= 8;
            push(&mut self.out, (self.pending >> self.count) as u8);
        }
        self.out
    }
}

/// Kept apart from [`BitWriter`] so that its other fields can stay in registers.
#[cold]
#[inline(never)]
fn stuffed(out: &mut Vec<u8>, word: u32) {
    word.to_be_bytes().into_iter().for_each(|b| push(out, b));
}

fn push(out: &mut Vec<u8>, byte: u8) {
    out.push(byte);
    if byte == 0xff {
        out.push(0);
    }
}
