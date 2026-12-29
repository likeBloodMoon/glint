//! Turns raw samples into straight 8-bit RGBA.

use crate::page::{lock, run_on, zeroed};
use glint_core::Result;
use std::ops::Range;
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Samples {
    /// 1, 2, 4 or 8 bits.
    Byte,
    Word,
    Float,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Alpha {
    None,
    Straight,
    /// Colour is already multiplied by alpha.
    Associated,
}

pub(crate) enum Model {
    Grey { inverted: bool },
    Palette(Vec<[u8; 4]>),
    Rgb,
    Cmyk,
    YCbCr,
}

impl Model {
    pub fn channels(&self) -> u16 {
        match self {
            Self::Grey { .. } | Self::Palette(_) => 1,
            Self::Rgb | Self::YCbCr => 3,
            Self::Cmyk => 4,
        }
    }
}

pub(crate) struct Converter {
    model: Model,
    alpha: Alpha,
    kind: Samples,
    /// Samples per pixel, unused ones included.
    samples: usize,
    /// For one sample of up to 8 bits: the finished pixels of every possible byte.
    table: Vec<u8>,
    bits: u16,
}

impl Converter {
    pub fn new(model: Model, alpha: Alpha, kind: Samples, bits: u16, samples: usize) -> Self {
        let mut table = Vec::new();
        if samples == 1 && kind == Samples::Byte {
            let max = (1u16 << bits) - 1;
            for byte in 0..256u16 {
                for shift in (0..8 / bits).rev() {
                    let v = byte >> (shift * bits) & max;
                    let grey = (v * (255 / max)) as u8;
                    table.extend_from_slice(&match &model {
                        Model::Palette(colors) => colors.get(usize::from(v)).copied().unwrap_or([0, 0, 0, 255]),
                        Model::Grey { inverted: true } => [255 - grey, 255 - grey, 255 - grey, 255],
                        _ => [grey, grey, grey, 255],
                    });
                }
            }
        }
        Self { model, alpha, kind, samples, table, bits }
    }

    /// True when samples below 8 bits have to be widened with [`expand_to_bytes`] first.
    pub fn wants_bytes(&self) -> bool {
        self.table.is_empty()
    }

    /// Converts rows of `stride` bytes into the byte range `span` of each `out_stride` long output row.
    pub fn convert(
        &self,
        raw: &[u8],
        stride: usize,
        out: &mut [u8],
        out_stride: usize,
        span: Range<usize>,
        threads: usize,
    ) {
        let rows = |raw: &[u8], out: &mut [u8]| {
            for (src, dst) in raw.chunks_exact(stride).zip(out.chunks_exact_mut(out_stride)) {
                self.row(src, &mut dst[span.clone()]);
            }
        };
        if threads < 2 {
            return rows(raw, out);
        }
        let share = (out.len() / out_stride).div_ceil(threads).max(1);
        let queue = Mutex::new(raw.chunks(share * stride).zip(out.chunks_mut(share * out_stride)));
        run_on(threads, || loop {
            let Some((raw, out)) = lock(&queue).next() else { return };
            rows(raw, out);
        });
    }

    fn row(&self, src: &[u8], dst: &mut [u8]) {
        if !self.table.is_empty() {
            return match self.bits {
                1 => self.look_up::<32>(src, dst),
                2 => self.look_up::<16>(src, dst),
                4 => self.look_up::<8>(src, dst),
                _ => self.look_up::<4>(src, dst),
            };
        }
        match (&self.model, self.kind, self.alpha, self.samples) {
            (Model::Rgb, Samples::Byte, Alpha::None, 3) => pixels::<3>(src, dst, |&[r, g, b]| [r, g, b, 255]),
            (Model::Rgb, Samples::Byte, Alpha::Straight, 4) => dst.copy_from_slice(&src[..dst.len()]),
            (Model::YCbCr, Samples::Byte, Alpha::None, 3) => pixels::<3>(src, dst, |&p| ycbcr(p)),
            (_, Samples::Byte, ..) => self.general(src, dst, 1, |s| u16::from(s[0]) * 257),
            (_, Samples::Word, ..) => self.general(src, dst, 2, |s| u16::from_ne_bytes([s[0], s[1]])),
            (_, Samples::Float, ..) => self.float(src, dst),
        }
    }

    fn look_up<const N: usize>(&self, src: &[u8], dst: &mut [u8]) {
        let entry = |byte: u8| &self.table[usize::from(byte) * N..][..N];
        let mut out = dst.chunks_exact_mut(N);
        for (d, &byte) in out.by_ref().zip(src) {
            d.copy_from_slice(entry(byte));
        }
        let (rest, whole) = (out.into_remainder(), src.len());
        if !rest.is_empty() && whole > 0 {
            let len = rest.len();
            rest.copy_from_slice(&entry(src[whole - 1])[..len]);
        }
    }

    /// Every integer layout without a fast path, at 16-bit precision.
    fn general(&self, src: &[u8], dst: &mut [u8], size: usize, load: impl Fn(&[u8]) -> u16) {
        let channels = usize::from(self.model.channels());
        for (d, px) in dst.chunks_exact_mut(4).zip(src.chunks_exact(self.samples * size)) {
            let at = |i: usize| load(&px[i * size..][..size]);
            let a = if self.alpha == Alpha::None { u16::MAX } else { at(channels) };
            let at = |i: usize| match self.alpha {
                Alpha::Associated => unmultiply(at(i), a),
                _ => at(i),
            };
            let rgb = match &self.model {
                Model::Grey { inverted } => [to8(if *inverted { u16::MAX - at(0) } else { at(0) }); 3],
                Model::Rgb => [to8(at(0)), to8(at(1)), to8(at(2))],
                Model::Cmyk => {
                    let paper = u32::from(u16::MAX - at(3));
                    let ink = |i| to8(((u32::from(u16::MAX - at(i)) * paper + 32767) / 65535) as u16);
                    [ink(0), ink(1), ink(2)]
                }
                Model::YCbCr => {
                    let [r, g, b, _] = ycbcr([to8(at(0)), to8(at(1)), to8(at(2))]);
                    [r, g, b]
                }
                Model::Palette(colors) => {
                    let index = usize::from(at(0) / 257) * (colors.len() - 1) / 255;
                    let [r, g, b, _] = colors[index];
                    [r, g, b]
                }
            };
            d.copy_from_slice(&[rgb[0], rgb[1], rgb[2], to8(a)]);
        }
    }

    fn float(&self, src: &[u8], dst: &mut [u8]) {
        let channels = usize::from(self.model.channels());
        for (d, px) in dst.chunks_exact_mut(4).zip(src.chunks_exact(self.samples * 4)) {
            let at = |i: usize| f32::from_ne_bytes([px[i * 4], px[i * 4 + 1], px[i * 4 + 2], px[i * 4 + 3]]);
            let a = if self.alpha == Alpha::None { 1.0 } else { at(channels) };
            let scale = if self.alpha == Alpha::Associated && a > 0.0 && a < 1.0 { 1.0 / a } else { 1.0 };
            let at = |i: usize| at(i) * scale;
            let rgb = match self.model {
                Model::Grey { inverted: true } => [1.0 - at(0); 3],
                Model::Rgb => [at(0), at(1), at(2)],
                Model::Cmyk => [0, 1, 2].map(|i| (1.0 - at(i)) * (1.0 - at(3))),
                _ => [at(0); 3],
            };
            let [r, g, b] = rgb.map(linear_to_srgb8);
            d.copy_from_slice(&[r, g, b, (a * 255.0 + 0.5) as u8]);
        }
    }
}

fn pixels<const N: usize>(src: &[u8], dst: &mut [u8], f: impl Fn(&[u8; N]) -> [u8; 4]) {
    for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(N)) {
        if let Ok(s) = <&[u8; N]>::try_from(s) {
            d.copy_from_slice(&f(s));
        }
    }
}

fn to8(v: u16) -> u8 {
    ((u32::from(v) * 255 + 32767) / 65535) as u8
}

fn unmultiply(v: u16, a: u16) -> u16 {
    match a {
        0 => 0,
        _ => ((u32::from(v) * 65535 + u32::from(a) / 2) / u32::from(a)).min(65535) as u16,
    }
}

/// Full-range BT.601, as in JPEG.
fn ycbcr([y, cb, cr]: [u8; 3]) -> [u8; 4] {
    let (y, cb, cr) = ((i32::from(y) << 16) + 32768, i32::from(cb) - 128, i32::from(cr) - 128);
    let level = |v: i32| (v >> 16).clamp(0, 255) as u8;
    [level(y + 91881 * cr), level(y - 22554 * cb - 46802 * cr), level(y + 116130 * cb), 255]
}

/// Linear light to sRGB-encoded 8 bit; out-of-range values clamp, NaN becomes 0.
fn linear_to_srgb8(v: f32) -> u8 {
    static LUT: OnceLock<Vec<u8>> = OnceLock::new();
    let lut = LUT.get_or_init(|| {
        (0..=u16::MAX)
            .map(|i| {
                let v = f32::from(i) / 65535.0;
                let s = if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
                (s * 255.0 + 0.5) as u8
            })
            .collect()
    });
    lut[usize::from((v * 65535.0 + 0.5) as u16)]
}

/// Widens packed 1, 2 or 4-bit samples to the full range of a byte each and drops the row padding.
pub(crate) fn expand_to_bytes(raw: &[u8], stride: usize, samples: usize, bits: u16) -> Result<Vec<u8>> {
    let mut out = zeroed(raw.len() / stride * samples)?;
    let max = (1u16 << bits) - 1;
    let per_byte = usize::from(8 / bits);
    for (src, dst) in raw.chunks_exact(stride).zip(out.chunks_exact_mut(samples)) {
        for (i, d) in dst.iter_mut().enumerate() {
            let shift = 8 - usize::from(bits) * (i % per_byte + 1);
            *d = ((u16::from(src[i / per_byte]) >> shift & max) * (255 / max)) as u8;
        }
    }
    Ok(out)
}
