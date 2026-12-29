//! Huffman tables laid out for skipping over coefficients rather than decoding them.

use crate::walk::Stop;

/// Bits looked at in one go when skipping AC coefficients.
pub const AC_BITS: u32 = 12;
const DC_BITS: u32 = 9;
/// DC categories that 8-bit images can have.
pub const CATEGORIES: std::ops::Range<u8> = 0..12;

/// Set in an [`AcTable`] entry, once shifted down, when the symbols end with an end-of-block code.
pub const END_OF_BLOCK: usize = 128;
/// An [`AcTable`] entry that resolves nothing. It moves past the last coefficient, which no real entry does
/// without [`END_OF_BLOCK`].
const UNRESOLVED: u16 = 64 << 6;

/// A canonical Huffman code as stored in a DHT segment.
#[derive(Clone)]
pub struct Codes {
    counts: [u8; 16],
    values: Vec<u8>,
    /// For each length, the first 16-bit prefix that needs a longer code.
    limits: [u32; 17],
    /// Added to a code of each length to get its position in `values`.
    offsets: [i32; 17],
}

impl Codes {
    /// `None` when the counts do not describe a valid code.
    pub fn new(counts: [u8; 16], values: Vec<u8>) -> Option<Self> {
        let (mut limits, mut offsets) = ([0; 17], [0; 17]);
        let (mut code, mut index) = (0u32, 0i32);
        for len in 1..=16 {
            let count = u32::from(counts[len - 1]);
            code <<= 1;
            offsets[len] = index - code as i32;
            code += count;
            index += count as i32;
            // The code made of ones only is reserved.
            if count > 0 && code >= 1 << len {
                return None;
            }
            limits[len] = code << (16 - len);
        }
        (index as usize == values.len() && index <= 256).then_some(Self { counts, values, limits, offsets })
    }

    /// Length and symbol of the code at the top of a 16-bit window.
    pub fn decode(&self, window: u32) -> Option<(u32, u8)> {
        let len = (1..=16).find(|&len| window < self.limits[len])?;
        let index = (window >> (16 - len)) as i32 + self.offsets[len];
        Some((len as u32, *self.values.get(index as usize)?))
    }

    /// Code and length for a symbol.
    pub fn encode(&self, symbol: u8) -> Option<(u32, u32)> {
        let index = self.values.iter().position(|&v| v == symbol)?;
        let mut before = 0;
        let len = (1..=16).find(|&len| {
            before += usize::from(self.counts[len - 1]);
            index < before
        })?;
        Some(((index as i32 - self.offsets[len]) as u32, len as u32))
    }

    /// Adds codes for the `symbols` that have none. The existing codes keep their meaning, because the new ones
    /// come after them in the unused end of the code space. Returns the table unchanged if there is no room.
    pub fn with_symbols(self, symbols: std::ops::Range<u8>) -> Self {
        let missing: Vec<u8> = symbols.filter(|s| !self.values.contains(s)).collect();
        let last = (1..=16).rev().find(|&len| self.counts[len - 1] > 0).unwrap_or(1);
        let room = |len: usize| (1usize << len) - 1 - (self.limits[len] >> (16 - len)) as usize;
        let Some(len) = (last..=16).find(|&len| room(len) >= missing.len()) else { return self };
        let mut counts = self.counts;
        let Some(count) = counts[len - 1].checked_add(missing.len() as u8) else { return self };
        counts[len - 1] = count;
        Self::new(counts, [&self.values[..], &missing].concat()).unwrap_or(self)
    }

    /// Appends the table in DHT form, without class and slot.
    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.counts);
        out.extend_from_slice(&self.values);
    }
}

pub struct DcTable {
    codes: Codes,
    /// The same code with room for every category of an 8-bit image. Only for writing: damaged data must not
    /// become valid.
    pub wide: Codes,
    /// Code length in the low 5 bits and category above, 0 for longer codes.
    fast: [u16; 1 << DC_BITS],
}

impl DcTable {
    pub fn new(codes: Codes) -> Option<Self> {
        if codes.values.iter().any(|&category| category > 15) {
            return None;
        }
        let mut fast = [0; 1 << DC_BITS];
        for (prefix, entry) in fast.iter_mut().enumerate() {
            if let Some((len, category)) = codes.decode((prefix as u32) << (16 - DC_BITS)) {
                if len <= DC_BITS {
                    *entry = len as u16 | u16::from(category) << 5;
                }
            }
        }
        let wide = codes.clone().with_symbols(CATEGORIES);
        Some(Self { codes, wide, fast })
    }

    /// Decodes the DC difference at the top of `bits`; also returns the length of the code and of the
    /// difference after it.
    #[inline(always)]
    pub fn difference(&self, bits: u64) -> Result<(i32, u32, u32), Stop> {
        let entry = u32::from(self.fast[(bits >> (64 - DC_BITS)) as usize]);
        let (len, size) = if entry != 0 { (entry & 31, entry >> 5) } else { self.long(bits)? };
        let value = ((bits << len) >> 1 >> (63 - size)) as i32;
        let negative = value < (1 << size) >> 1;
        Ok((value - if negative { (1 << size) - 1 } else { 0 }, len, size))
    }

    #[cold]
    fn long(&self, bits: u64) -> Result<(u32, u32), Stop> {
        let (len, category) = self.codes.decode((bits >> 48) as u32).ok_or(Stop::Invalid)?;
        Ok((len, u32::from(category)))
    }
}

pub struct AcTable {
    pub codes: Codes,
    /// What the symbols whose codes fit the prefix amount to: in the low 6 bits, how many bits they take
    /// including the coefficient values after them; above, how many coefficients they cover.
    fast: Box<[u16; 1 << AC_BITS]>,
}

impl AcTable {
    pub fn new(codes: Codes) -> Self {
        let mut fast = Box::new([UNRESOLVED; 1 << AC_BITS]);
        for (prefix, entry) in fast.iter_mut().enumerate() {
            let window = (prefix as u32) << (16 - AC_BITS);
            let (mut bits, mut covered) = (0, 0);
            while bits < AC_BITS {
                let Some((len, symbol)) = codes.decode(window << bits & 0xffff) else { break };
                let (run, size) = (usize::from(symbol >> 4), u32::from(symbol & 15));
                if bits + len > AC_BITS || covered + run > 62 || (size == 0 && run != 0 && run != 15) {
                    break;
                }
                bits += len + size;
                if symbol == 0 {
                    covered += END_OF_BLOCK;
                    break;
                }
                covered += run + 1;
            }
            if bits > 0 {
                *entry = bits as u16 | (covered as u16) << 6;
            }
        }
        Self { codes, fast }
    }

    /// Bits and coefficients covered by the symbols at the top of `bits`. At most 27 bits.
    #[inline(always)]
    pub fn skip(&self, bits: u64) -> (u32, usize) {
        let entry = self.fast[(bits >> (64 - AC_BITS)) as usize];
        (u32::from(entry & 63), usize::from(entry >> 6))
    }
}
