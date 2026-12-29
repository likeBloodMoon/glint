use crate::pixels::{Channel, Pixels, Sample, OPAQUE};
use glint_core::{GlintError, Result};

const DDPF_ALPHAPIXELS: u32 = 0x1;
const DDPF_ALPHA: u32 = 0x2;
const DDPF_PALETTE8: u32 = 0x20;
const DDPF_RGB: u32 = 0x40;
const DDPF_YUV: u32 = 0x200;
const DDPF_LUMINANCE: u32 = 0x2_0000;
const DDPF_BUMPDUDV: u32 = 0x8_0000;

/// How the texels are stored.
#[derive(Clone, Debug)]
pub enum Codec {
    Bc1,
    Bc2,
    Bc3,
    /// BC3 with red kept in the alpha block (Doom 3 normal maps).
    Rxgb,
    Bc4 { signed: bool },
    Bc5 { signed: bool },
    Bc6h { signed: bool },
    Bc7,
    Pixels(Pixels),
}

impl Codec {
    /// Bytes per 4x4 block, or `None` for uncompressed data.
    pub fn block_bytes(&self) -> Option<usize> {
        match self {
            Self::Bc1 | Self::Bc4 { .. } => Some(8),
            Self::Pixels(_) => None,
            _ => Some(16),
        }
    }
}

fn channels(sample: Sample, count: usize) -> Codec {
    Codec::Pixels(Pixels::Channels { sample, count })
}

fn swizzle(bytes: usize, order: [u8; 4]) -> Codec {
    Codec::Pixels(Pixels::Swizzle { bytes, order })
}

fn masked(bytes: usize, masks: [u32; 4]) -> Codec {
    Codec::Pixels(Pixels::Masked { bytes, channels: masks.map(Channel::new) })
}

fn unsupported(name: &str) -> GlintError {
    GlintError::unsupported(format!("DDS format {name} is not supported"))
}

pub fn from_fourcc(fourcc: u32) -> Result<(String, Codec)> {
    let bytes = fourcc.to_le_bytes();
    let (name, codec) = match &bytes {
        b"DXT1" => ("BC1 (DXT1)", Codec::Bc1),
        b"DXT2" => ("BC2 (DXT2)", Codec::Bc2),
        b"DXT3" => ("BC2 (DXT3)", Codec::Bc2),
        b"DXT4" => ("BC3 (DXT4)", Codec::Bc3),
        b"DXT5" => ("BC3 (DXT5)", Codec::Bc3),
        b"RXGB" => ("BC3 (RXGB)", Codec::Rxgb),
        b"ATI1" | b"BC4U" => ("BC4 (unsigned)", Codec::Bc4 { signed: false }),
        b"BC4S" => ("BC4 (signed)", Codec::Bc4 { signed: true }),
        b"ATI2" | b"BC5U" => ("BC5 (unsigned)", Codec::Bc5 { signed: false }),
        b"BC5S" => ("BC5 (signed)", Codec::Bc5 { signed: true }),
        b"UYVY" | b"YUY2" | b"RGBG" | b"GRGB" => {
            return Err(unsupported(&format!("{} (packed 4:2:2)", String::from_utf8_lossy(&bytes))));
        }
        _ => match fourcc {
            36 => ("RGBA16", channels(Sample::U16, 4)),
            110 => ("RGBA16 (signed)", channels(Sample::S16, 4)),
            111 => ("R16F", channels(Sample::F16, 1)),
            112 => ("RG16F", channels(Sample::F16, 2)),
            113 => ("RGBA16F", channels(Sample::F16, 4)),
            114 => ("R32F", channels(Sample::F32, 1)),
            115 => ("RG32F", channels(Sample::F32, 2)),
            116 => ("RGBA32F", channels(Sample::F32, 4)),
            _ if bytes.iter().all(|b| b.is_ascii_graphic() || *b == b' ') => {
                return Err(unsupported(&format!("\"{}\"", String::from_utf8_lossy(&bytes).trim_end())));
            }
            _ => return Err(unsupported(&format!("number {fourcc} (Direct3D 9)"))),
        },
    };
    Ok((name.to_string(), codec))
}

pub fn from_masks(flags: u32, bits: u32, masks: [u32; 4]) -> Result<(String, Codec)> {
    if flags & DDPF_PALETTE8 != 0 {
        return Err(unsupported("with an 8-bit colour palette"));
    }
    if flags & DDPF_YUV != 0 {
        return Err(unsupported("YUV"));
    }
    if !matches!(bits, 8 | 16 | 24 | 32) {
        return Err(unsupported(&format!("with {bits} bits per pixel")));
    }
    let bytes = bits as usize / 8;
    let [r, g, b, a] = masks;
    let a = if flags & (DDPF_ALPHAPIXELS | DDPF_ALPHA) != 0 { a } else { 0 };
    let named = |name: &str, codec| Ok((name.to_string(), codec));

    if flags & DDPF_BUMPDUDV != 0 {
        return match (bits, r, g, b) {
            (16, 0xFF, 0xFF00, 0) => named("RG8 (signed)", channels(Sample::S8, 2)),
            (32, 0xFFFF, 0xFFFF_0000, 0) => named("RG16 (signed)", channels(Sample::S16, 2)),
            (32, 0xFF, 0xFF00, 0xFF_0000) => named("RGBA8 (signed)", channels(Sample::S8, 4)),
            _ => Err(unsupported("with a mixed bump-map layout")),
        };
    }
    if flags & DDPF_LUMINANCE != 0 {
        return match (bits, r, a) {
            (8, 0xFF, 0) => named("L8", channels(Sample::U8, 1)),
            (16, 0xFFFF, 0) => named("L16", channels(Sample::U16, 1)),
            (16, 0xFF, 0xFF00) => named("L8A8", swizzle(2, [0, 0, 0, 1])),
            (_, 0, _) => Err(unsupported("greyscale without a channel mask")),
            _ => named("greyscale (custom layout)", masked(bytes, [r, r, r, a])),
        };
    }
    if flags & DDPF_RGB == 0 {
        return match (flags & DDPF_ALPHA != 0, bits, a) {
            (true, 8, _) => named("A8", channels(Sample::U8, 1)),
            (true, _, 1..) => named("alpha only", masked(bytes, [a, a, a, 0])),
            _ => Err(unsupported("without a pixel layout")),
        };
    }

    match (bits, r, g, b, a) {
        (_, 0, 0, 0, _) => return Err(unsupported("without channel masks")),
        (8, 0xFF, 0, 0, 0) => return named("R8", channels(Sample::U8, 1)),
        (16, 0xFFFF, 0, 0, 0) => return named("R16", channels(Sample::U16, 1)),
        (16, 0xFF, 0xFF00, 0, 0) => return named("RG8", channels(Sample::U8, 2)),
        (32, 0xFFFF, 0xFFFF_0000, 0, 0) => return named("RG16", channels(Sample::U16, 2)),
        _ => {}
    }

    let name = mask_name(bits, [r, g, b, a]);
    let byte_index = |mask: u32| match mask {
        0xFF => Some(0),
        0xFF00 => Some(1),
        0xFF_0000 => Some(2),
        0xFF00_0000 => Some(3),
        _ => None,
    };
    let codec = match (byte_index(r), byte_index(g), byte_index(b), byte_index(a)) {
        (Some(r), Some(g), Some(b), Some(a)) if bytes == 4 => swizzle(4, [r, g, b, a]),
        (Some(r), Some(g), Some(b), None) if a == 0 && bytes >= 3 && r.max(g).max(b) < bytes as u8 => {
            swizzle(bytes, [r, g, b, OPAQUE])
        }
        _ => masked(bytes, [r, g, b, a]),
    };
    Ok((name, codec))
}

/// "BGRA8" (memory order) for byte-sized channels, "A1R5G5B5" (high bit first) for everything else.
fn mask_name(bits: u32, masks: [u32; 4]) -> String {
    let mut parts: Vec<(u32, char, u32)> = masks
        .iter()
        .zip("RGBA".chars())
        .filter(|(m, _)| **m != 0)
        .map(|(m, c)| (m.trailing_zeros(), c, m.count_ones()))
        .collect();
    let used: u32 = parts.iter().map(|p| p.2).sum();
    if used < bits {
        let unused = !masks.iter().fold(0, |all, m| all | m);
        parts.push((unused.trailing_zeros(), 'X', bits - used));
    }
    parts.sort_unstable();
    if parts.iter().all(|p| p.2 == 8) {
        return parts.iter().map(|p| p.1).chain(['8']).collect();
    }
    parts.iter().rev().map(|p| format!("{}{}", p.1, p.2)).collect()
}

pub fn from_dxgi(format: u32) -> Result<(String, Codec)> {
    const BGRA: [u8; 4] = [2, 1, 0, 3];
    const BGRX: [u8; 4] = [2, 1, 0, OPAQUE];
    let (name, codec) = match format {
        2 => ("RGBA32F", channels(Sample::F32, 4)),
        6 => ("RGB32F", channels(Sample::F32, 3)),
        10 => ("RGBA16F", channels(Sample::F16, 4)),
        11 => ("RGBA16", channels(Sample::U16, 4)),
        13 => ("RGBA16 (signed)", channels(Sample::S16, 4)),
        16 => ("RG32F", channels(Sample::F32, 2)),
        24 => ("R10G10B10A2", masked(4, [0x3FF, 0xF_FC00, 0x3FF0_0000, 0xC000_0000])),
        26 => ("R11G11B10F", Codec::Pixels(Pixels::Rg11B10F)),
        27 | 28 => ("RGBA8", channels(Sample::U8, 4)),
        29 => ("RGBA8 sRGB", channels(Sample::U8, 4)),
        31 => ("RGBA8 (signed)", channels(Sample::S8, 4)),
        34 => ("RG16F", channels(Sample::F16, 2)),
        35 => ("RG16", channels(Sample::U16, 2)),
        37 => ("RG16 (signed)", channels(Sample::S16, 2)),
        40 => ("D32F", channels(Sample::F32, 1)),
        41 => ("R32F", channels(Sample::F32, 1)),
        48 | 49 => ("RG8", channels(Sample::U8, 2)),
        51 => ("RG8 (signed)", channels(Sample::S8, 2)),
        54 => ("R16F", channels(Sample::F16, 1)),
        55 => ("D16", channels(Sample::U16, 1)),
        56 => ("R16", channels(Sample::U16, 1)),
        58 => ("R16 (signed)", channels(Sample::S16, 1)),
        60 | 61 => ("R8", channels(Sample::U8, 1)),
        63 => ("R8 (signed)", channels(Sample::S8, 1)),
        65 => ("A8", channels(Sample::U8, 1)),
        67 => ("R9G9B9E5", Codec::Pixels(Pixels::Rgb9E5)),
        70 | 71 => ("BC1", Codec::Bc1),
        72 => ("BC1 sRGB", Codec::Bc1),
        73 | 74 => ("BC2", Codec::Bc2),
        75 => ("BC2 sRGB", Codec::Bc2),
        76 | 77 => ("BC3", Codec::Bc3),
        78 => ("BC3 sRGB", Codec::Bc3),
        79 | 80 => ("BC4 (unsigned)", Codec::Bc4 { signed: false }),
        81 => ("BC4 (signed)", Codec::Bc4 { signed: true }),
        82 | 83 => ("BC5 (unsigned)", Codec::Bc5 { signed: false }),
        84 => ("BC5 (signed)", Codec::Bc5 { signed: true }),
        85 => ("R5G6B5", masked(2, [0xF800, 0x07E0, 0x001F, 0])),
        86 => ("A1R5G5B5", masked(2, [0x7C00, 0x03E0, 0x001F, 0x8000])),
        87 | 90 => ("BGRA8", swizzle(4, BGRA)),
        91 => ("BGRA8 sRGB", swizzle(4, BGRA)),
        88 | 92 => ("BGRX8", swizzle(4, BGRX)),
        93 => ("BGRX8 sRGB", swizzle(4, BGRX)),
        94 | 95 => ("BC6H (unsigned)", Codec::Bc6h { signed: false }),
        96 => ("BC6H (signed)", Codec::Bc6h { signed: true }),
        97 | 98 => ("BC7", Codec::Bc7),
        99 => ("BC7 sRGB", Codec::Bc7),
        115 => ("A4R4G4B4", masked(2, [0x0F00, 0x00F0, 0x000F, 0xF000])),
        191 => ("R4G4B4A4", masked(2, [0xF000, 0x0F00, 0x00F0, 0x000F])),
        _ => return Err(unsupported(&unsupported_dxgi_name(format))),
    };
    Ok((name.to_string(), codec))
}

fn unsupported_dxgi_name(format: u32) -> String {
    const ASTC: [&str; 14] = [
        "4x4", "5x4", "5x5", "6x5", "6x6", "8x5", "8x6", "8x8", "10x5", "10x6", "10x8", "10x10", "12x10", "12x12",
    ];
    if let Some(size) = format.checked_sub(133).filter(|n| n % 4 != 3).and_then(|n| ASTC.get(n as usize / 4)) {
        return format!("ASTC {size}");
    }
    let name = match format {
        1 => "RGBA32 (typeless)",
        3 | 4 => "RGBA32 (integer)",
        5 => "RGB32 (typeless)",
        7 | 8 => "RGB32 (integer)",
        9 => "RGBA16 (typeless)",
        12 | 14 => "RGBA16 (integer)",
        15 => "RG32 (typeless)",
        17 | 18 => "RG32 (integer)",
        19..=22 => "R32G8X24 (depth and stencil)",
        23 => "R10G10B10A2 (typeless)",
        25 => "R10G10B10A2 (integer)",
        30 | 32 => "RGBA8 (integer)",
        33 => "RG16 (typeless)",
        36 | 38 => "RG16 (integer)",
        39 => "R32 (typeless)",
        42 | 43 => "R32 (integer)",
        44..=47 => "R24G8 (depth and stencil)",
        50 | 52 => "RG8 (integer)",
        53 => "R16 (typeless)",
        57 | 59 => "R16 (integer)",
        62 | 64 => "R8 (integer)",
        66 => "R1 (1 bit per pixel)",
        68 | 69 => "RGBG8 (packed 4:2:2)",
        89 => "R10G10B10 XR (extended range)",
        100..=110 => "YUV video",
        111..=114 => "with an 8-bit colour palette",
        _ => return format!("number {format} (DXGI)"),
    };
    name.to_string()
}
