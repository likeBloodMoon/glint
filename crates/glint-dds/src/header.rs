use crate::format::{self, Codec};
use crate::{DdsInfo, MAX_DIMENSION};
use glint_core::{GlintError, Result};

const HEADER_END: usize = 128;
const DX10_HEADER_END: usize = 148;

const DDSD_PITCH: u32 = 0x8;
const DDPF_FOURCC: u32 = 0x4;
const CAPS2_CUBEMAP: u32 = 0x200;
const CAPS2_CUBEMAP_FACES: u32 = 0xFC00;
const CAPS2_VOLUME: u32 = 0x20_0000;
const DX10_DIMENSION_1D: u32 = 2;
const DX10_DIMENSION_3D: u32 = 4;
const DX10_MISC_CUBEMAP: u32 = 0x4;

/// How stored alpha maps to the straight alpha Glint displays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AlphaMode {
    Straight,
    Premultiplied,
    Opaque,
}

impl AlphaMode {
    pub fn apply(self, rgba: &mut [u8]) {
        match self {
            Self::Straight => {}
            Self::Opaque => rgba.chunks_exact_mut(4).for_each(|p| p[3] = 255),
            Self::Premultiplied => {
                for p in rgba.chunks_exact_mut(4) {
                    let a = p[3] as u32;
                    if a != 0 && a != 255 {
                        for c in &mut p[..3] {
                            *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
                        }
                    }
                }
            }
        }
    }
}

pub struct Header {
    pub info: DdsInfo,
    pub codec: Codec,
    pub alpha: AlphaMode,
    pub data_offset: usize,
    /// Row pitch of the top level as stated by the file, for uncompressed formats.
    stated_pitch: Option<u64>,
}

/// One mip level's bytes inside the file.
pub struct Level<'a> {
    pub index: u32,
    pub width: u32,
    pub height: u32,
    pub row_pitch: usize,
    pub bytes: &'a [u8],
}

#[derive(Clone, Copy)]
enum Pitch {
    Aligned(u64),
    /// An arbitrary stated pitch, only usable for single-level textures.
    Exact(u64),
}

fn truncated() -> GlintError {
    GlintError::decode("DDS file is truncated")
}

pub fn parse(bytes: &[u8]) -> Result<Header> {
    if !crate::is_dds(bytes) {
        return Err(GlintError::decode("not a DDS file"));
    }
    let word = |offset: usize| -> Result<u32> {
        let raw = bytes.get(offset..offset + 4).ok_or_else(truncated)?;
        Ok(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
    };
    if bytes.len() < HEADER_END {
        return Err(truncated());
    }
    if word(4)? != 124 {
        return Err(GlintError::decode("DDS header is damaged"));
    }

    let (flags, mut height, width) = (word(8)?, word(12)?, word(16)?);
    let (pitch, depth, mips) = (word(20)?, word(24)?, word(28)?);
    let (pf_flags, fourcc) = (word(80)?, word(84)?);
    let caps2 = word(112)?;

    let (name, codec, alpha, data_offset, layers, is_cubemap, is_volume);
    if pf_flags & DDPF_FOURCC != 0 && fourcc.to_le_bytes() == *b"DX10" {
        if bytes.len() < DX10_HEADER_END {
            return Err(truncated());
        }
        let (dxgi, dimension, misc, array) = (word(128)?, word(132)?, word(136)?, word(140)?.max(1));
        (name, codec) = format::from_dxgi(dxgi)?;
        alpha = match word(144)? & 7 {
            2 => AlphaMode::Premultiplied,
            3 => AlphaMode::Opaque,
            _ => AlphaMode::Straight,
        };
        data_offset = DX10_HEADER_END;
        is_volume = dimension == DX10_DIMENSION_3D;
        is_cubemap = !is_volume && misc & DX10_MISC_CUBEMAP != 0;
        layers = match (is_volume, is_cubemap) {
            (true, _) => depth.max(1),
            (_, true) => array.saturating_mul(6),
            _ => array,
        };
        if dimension == DX10_DIMENSION_1D {
            height = 1;
        }
    } else {
        let masks = [word(92)?, word(96)?, word(100)?, word(104)?];
        (name, codec) = if pf_flags & DDPF_FOURCC != 0 {
            format::from_fourcc(fourcc)?
        } else {
            format::from_masks(pf_flags, word(88)?, masks)?
        };
        let premultiplied = pf_flags & DDPF_FOURCC != 0 && matches!(&fourcc.to_le_bytes(), b"DXT2" | b"DXT4");
        alpha = if premultiplied { AlphaMode::Premultiplied } else { AlphaMode::Straight };
        data_offset = HEADER_END;
        is_cubemap = caps2 & CAPS2_CUBEMAP != 0;
        is_volume = !is_cubemap && caps2 & CAPS2_VOLUME != 0;
        layers = if is_volume {
            depth.max(1)
        } else if is_cubemap {
            match (caps2 & CAPS2_CUBEMAP_FACES).count_ones() {
                0 => 6,
                n => n,
            }
        } else {
            1
        };
    }

    if width == 0 || height == 0 {
        return Err(GlintError::decode("DDS texture has no size"));
    }
    if width > MAX_DIMENSION || height > MAX_DIMENSION {
        return Err(GlintError::unsupported(format!(
            "DDS texture of {width}x{height} is too large (limit is {MAX_DIMENSION} per side)"
        )));
    }

    let longest = width.max(height).max(if is_volume { layers } else { 1 });
    let mip_levels = mips.clamp(1, longest.ilog2() + 1);
    Ok(Header {
        info: DdsInfo { width, height, format: name, mip_levels, layers, is_cubemap, is_volume },
        codec,
        alpha,
        data_offset,
        stated_pitch: (flags & DDSD_PITCH != 0).then_some(pitch as u64),
    })
}

impl Header {
    fn level_size(&self, index: u32) -> (u32, u32) {
        let side = |v: u32| v.checked_shr(index).unwrap_or(0).max(1);
        (side(self.info.width), side(self.info.height))
    }

    fn row_and_slice(&self, index: u32, pitch: Pitch) -> Option<(u64, u64)> {
        let (w, h) = self.level_size(index);
        let (w, h) = (w as u64, h as u64);
        let (row, rows) = match &self.codec {
            Codec::Pixels(px) => {
                let packed = w * px.bytes_per_pixel() as u64;
                let row = match pitch {
                    Pitch::Aligned(a) => packed.next_multiple_of(a),
                    Pitch::Exact(p) => p,
                };
                (row, h)
            }
            codec => (w.div_ceil(4) * codec.block_bytes()? as u64, h.div_ceil(4)),
        };
        Some((row, row.checked_mul(rows)?))
    }

    /// Bytes of a whole mip level, all depth slices included.
    fn level_bytes(&self, index: u32, pitch: Pitch) -> Option<u64> {
        let slices = if self.info.is_volume {
            self.info.layers.checked_shr(index).unwrap_or(0).max(1)
        } else {
            1
        };
        self.row_and_slice(index, pitch)?.1.checked_mul(slices as u64)
    }

    fn total_bytes(&self, pitch: Pitch) -> Option<u64> {
        let chain = (0..self.info.mip_levels).try_fold(0u64, |sum, i| sum.checked_add(self.level_bytes(i, pitch)?))?;
        chain.checked_mul(if self.info.is_volume { 1 } else { self.info.layers as u64 })
    }

    /// Rows are tightly packed by default, but some writers pad them, and not all of those say so (or say so
    /// truthfully). A stated padding that fits the file wins, then a layout that matches its size exactly.
    fn pitch_rule(&self, available: u64) -> Pitch {
        let packed = Pitch::Aligned(1);
        let Codec::Pixels(px) = &self.codec else { return packed };
        let row = self.info.width as u64 * px.bytes_per_pixel() as u64;
        let stated = self.stated_pitch.filter(|&p| p > row).and_then(|p| {
            let aligned = (2..=8).map(|n| 1u64 << n).find(|&a| row.next_multiple_of(a) == p).map(Pitch::Aligned);
            aligned.or((self.info.mip_levels == 1).then_some(Pitch::Exact(p)))
        });
        let total = |pitch| self.total_bytes(pitch);

        if let Some(pitch) = stated.filter(|&p| total(p).is_some_and(|t| t <= available)) {
            return pitch;
        }
        if total(packed) == Some(available) {
            return packed;
        }
        match stated {
            Some(pitch @ Pitch::Aligned(_)) => pitch,
            _ if total(Pitch::Aligned(4)) == Some(available) => Pitch::Aligned(4),
            _ => packed,
        }
    }

    fn wanted_level(&self, max_dimension: Option<u32>) -> u32 {
        let Some(max) = max_dimension else { return 0 };
        let big_enough = |&i: &u32| {
            let (w, h) = self.level_size(i);
            w.max(h) >= max
        };
        (0..self.info.mip_levels).rev().find(big_enough).unwrap_or(0)
    }

    /// Finds the first slice of the level to decode. If the file ends before the wanted level, the nearest
    /// larger level that is complete is used.
    pub fn locate<'a>(&self, data: &'a [u8], max_dimension: Option<u32>) -> Result<Level<'a>> {
        let pitch = self.pitch_rule(data.len() as u64);
        let mut found = None;
        let mut offset = 0u64;
        for index in 0..=self.wanted_level(max_dimension) {
            let Some((row, slice)) = self.row_and_slice(index, pitch) else { break };
            let Some(end) = offset.checked_add(slice) else { break };
            let range = (usize::try_from(offset), usize::try_from(end), usize::try_from(row));
            let (Ok(from), Ok(to), Ok(row_pitch)) = range else { break };
            let Some(bytes) = data.get(from..to) else { break };
            let (width, height) = self.level_size(index);
            found = Some(Level { index, width, height, row_pitch, bytes });

            let next = self.level_bytes(index, pitch).and_then(|n| offset.checked_add(n));
            let Some(next) = next else { break };
            offset = next;
        }
        found.ok_or_else(truncated)
    }
}
