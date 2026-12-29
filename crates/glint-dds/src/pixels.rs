use std::sync::OnceLock;

/// Swizzle index meaning "no such channel, use 255".
pub const OPAQUE: u8 = u8::MAX;

const HALF_ONE: u16 = 0x3C00;
const HALF_INFINITY: u16 = 0x7C00;

/// Storage type of one channel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sample {
    U8,
    S8,
    U16,
    S16,
    F16,
    F32,
}

/// Uncompressed texel layout.
#[derive(Clone, Debug)]
pub enum Pixels {
    /// 1 to 4 equal channels in R, G, B, A order.
    Channels { sample: Sample, count: usize },
    /// Byte-sized channels in any order; `order[i]` is the byte holding output channel `i`.
    Swizzle { bytes: usize, order: [u8; 4] },
    /// Bit fields in a little-endian word.
    Masked { bytes: usize, channels: [Channel; 4] },
    Rg11B10F,
    Rgb9E5,
}

impl Pixels {
    pub fn bytes_per_pixel(&self) -> usize {
        match self {
            Self::Channels { sample, count } => sample.bytes() * count,
            Self::Swizzle { bytes, .. } | Self::Masked { bytes, .. } => *bytes,
            Self::Rg11B10F | Self::Rgb9E5 => 4,
        }
    }
}

impl Sample {
    fn bytes(self) -> usize {
        match self {
            Self::U8 | Self::S8 => 1,
            Self::U16 | Self::S16 | Self::F16 => 2,
            Self::F32 => 4,
        }
    }
}

/// One bit field, with a table from its (at most 16-bit) value to 0..=255.
#[derive(Clone, Debug)]
pub struct Channel {
    mask: u32,
    shift: u32,
    table: Vec<u8>,
}

impl Channel {
    pub fn new(mask: u32) -> Self {
        if mask == 0 {
            return Self { mask, shift: 0, table: Vec::new() };
        }
        let low = mask.trailing_zeros();
        let bits = 32 - mask.leading_zeros() - low;
        let kept = bits.min(16);
        let max = (1u32 << kept) - 1;
        let table = (0..=max).map(|v| ((v * 255 + max / 2) / max) as u8).collect();
        Self { mask, shift: low + bits - kept, table }
    }

    fn get(&self, word: u32, missing: u8) -> u8 {
        self.table.get(((word & self.mask) >> self.shift) as usize).copied().unwrap_or(missing)
    }
}

pub fn decode_row(px: &Pixels, src: &[u8], out: &mut [u8]) {
    let texels = src.chunks_exact(px.bytes_per_pixel()).zip(out.chunks_exact_mut(4));
    match px {
        Pixels::Channels { sample, count } => {
            let count = *count;
            match sample {
                Sample::U8 if count == 4 => texels.for_each(|(s, o)| o.copy_from_slice(s)),
                Sample::U8 => channel_row(src, out, count, |[v]: [u8; 1]| v, |[v]| v),
                Sample::S8 => channel_row(src, out, count, |[v]| signed8(v as i8), |[v]| signed_alpha(v as i8 as f32 / 127.0)),
                Sample::U16 => channel_row(src, out, count, unorm16, unorm16),
                Sample::S16 => channel_row(
                    src,
                    out,
                    count,
                    |b| signed_to_u8(i16::from_le_bytes(b) as f32 / 32767.0),
                    |b| signed_alpha(i16::from_le_bytes(b) as f32 / 32767.0),
                ),
                Sample::F16 => {
                    let tone = Tone::get();
                    let colour = |b| tone.half(u16::from_le_bytes(b));
                    float_row(src, out, count, colour, |b| tone.half_alpha(u16::from_le_bytes(b)));
                }
                Sample::F32 => {
                    let tone = Tone::get();
                    let colour = |b| tone.float(f32::from_le_bytes(b));
                    float_row(src, out, count, colour, |b| signed_alpha(f32::from_le_bytes(b)));
                }
            }
        }
        Pixels::Swizzle { order, .. } => {
            let pick = |s: &[u8], i: u8| s.get(i as usize).copied().unwrap_or(255);
            texels.for_each(|(s, o)| o.copy_from_slice(&order.map(|i| pick(s, i))));
        }
        Pixels::Masked { channels: [r, g, b, a], .. } => texels.for_each(|(s, o)| {
            let word = s.iter().rev().fold(0u32, |word, &byte| word << 8 | byte as u32);
            o.copy_from_slice(&[r.get(word, 0), g.get(word, 0), b.get(word, 0), a.get(word, 255)]);
        }),
        Pixels::Rg11B10F => {
            let tone = Tone::get();
            texels.for_each(|(s, o)| {
                let word = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
                let r = (word & 0x7FF) << 4;
                let g = (word >> 11 & 0x7FF) << 4;
                let b = (word >> 22) << 5;
                o.copy_from_slice(&[tone.half(r as u16), tone.half(g as u16), tone.half(b as u16), 255]);
            });
        }
        Pixels::Rgb9E5 => {
            let tone = Tone::get();
            texels.for_each(|(s, o)| {
                let word = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
                let scale = 2f32.powi((word >> 27) as i32 - 24);
                let get = |shift: u32| tone.float((word >> shift & 0x1FF) as f32 * scale);
                o.copy_from_slice(&[get(0), get(9), get(18), 255]);
            });
        }
    }
}

/// Normalised data: one channel shows as grey, two as a normal map, three and four as colour.
fn channel_row<const N: usize>(
    src: &[u8],
    out: &mut [u8],
    count: usize,
    colour: impl Fn([u8; N]) -> u8,
    alpha: impl Fn([u8; N]) -> u8,
) {
    if count == 2 {
        for (s, o) in src.chunks_exact(2 * N).zip(out.chunks_exact_mut(4)) {
            o.copy_from_slice(&normal(colour(sample_at(s, 0)), colour(sample_at(s, 1))));
        }
    } else {
        float_row(src, out, count, colour, alpha);
    }
}

fn float_row<const N: usize>(
    src: &[u8],
    out: &mut [u8],
    count: usize,
    colour: impl Fn([u8; N]) -> u8,
    alpha: impl Fn([u8; N]) -> u8,
) {
    for (s, o) in src.chunks_exact(count * N).zip(out.chunks_exact_mut(4)) {
        let r = colour(sample_at(s, 0));
        let texel = match count {
            1 => [r, r, r, 255],
            2 => [r, colour(sample_at(s, 1)), 0, 255],
            3 => [r, colour(sample_at(s, 1)), colour(sample_at(s, 2)), 255],
            _ => [r, colour(sample_at(s, 1)), colour(sample_at(s, 2)), alpha(sample_at(s, 3))],
        };
        o.copy_from_slice(&texel);
    }
}

fn sample_at<const N: usize>(texel: &[u8], index: usize) -> [u8; N] {
    std::array::from_fn(|i| texel[index * N + i])
}

fn unorm16(bytes: [u8; 2]) -> u8 {
    ((u16::from_le_bytes(bytes) as u32 * 255 + 32767) / 65535) as u8
}

fn signed8(v: i8) -> u8 {
    signed_to_u8(v as f32 / 127.0)
}

/// Maps -1..1 to 0..255.
pub fn signed_to_u8(v: f32) -> u8 {
    ((v.clamp(-1.0, 1.0) + 1.0) * 127.5).round() as u8
}

/// Alpha of signed and float formats: 0..1 to 0..255, NaN to 0.
fn signed_alpha(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// A normal-map texel from its X and Y channels, with Z reconstructed into blue.
pub fn normal(x: u8, y: u8) -> [u8; 4] {
    let fx = x as f32 / 127.5 - 1.0;
    let fy = y as f32 / 127.5 - 1.0;
    let z = (1.0 - fx * fx - fy * fy).max(0.0).sqrt();
    [x, y, (z * 127.5 + 128.0) as u8, 255]
}

/// Clamp-and-gamma tone mapping, tabulated over the half floats in 0..=1.
pub struct Tone {
    colour: Vec<u8>,
    alpha: Vec<u8>,
}

impl Tone {
    pub fn get() -> &'static Self {
        static TONE: OnceLock<Tone> = OnceLock::new();
        TONE.get_or_init(|| {
            let values = || (0..=HALF_ONE).map(small_half);
            let encode = |v: f32| {
                let s = if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
                (s * 255.0).round() as u8
            };
            Tone { colour: values().map(encode).collect(), alpha: values().map(signed_alpha).collect() }
        })
    }

    /// Negative values and NaN become black, anything above one white.
    pub fn half(&self, bits: u16) -> u8 {
        if bits > HALF_INFINITY { 0 } else { self.colour[bits.min(HALF_ONE) as usize] }
    }

    fn half_alpha(&self, bits: u16) -> u8 {
        if bits > HALF_INFINITY { 0 } else { self.alpha[bits.min(HALF_ONE) as usize] }
    }

    fn float(&self, v: f32) -> u8 {
        const SMALLEST_NORMAL_HALF: f32 = 1.0 / 16384.0;
        if v >= 1.0 {
            255
        } else if v >= SMALLEST_NORMAL_HALF {
            self.half((((v.to_bits() + 0x1000) >> 13) - (112 << 10)) as u16)
        } else {
            0
        }
    }
}

/// Value of a positive, finite half float.
fn small_half(bits: u16) -> f32 {
    let mantissa = (bits & 0x3FF) as f32;
    match bits >> 10 {
        0 => mantissa / 16_777_216.0,
        exponent => (1.0 + mantissa / 1024.0) * 2f32.powi(exponent as i32 - 15),
    }
}
