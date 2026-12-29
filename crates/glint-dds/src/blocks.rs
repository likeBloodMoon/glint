use crate::format::Codec;
use crate::pixels::{normal, signed_to_u8, Tone};

const TEXELS: usize = 16;

/// Decodes one row of 4x4 blocks into up to four pixel rows; the right and bottom edges may be cut off.
pub fn decode_block_row(codec: &Codec, src: &[u8], out: &mut [u8], row_bytes: usize) {
    match codec {
        Codec::Bc1 => each_block::<8>(src, out, row_bytes, bcdec_rs::bc1),
        Codec::Bc2 => each_block::<16>(src, out, row_bytes, bcdec_rs::bc2),
        Codec::Bc3 => each_block::<16>(src, out, row_bytes, bcdec_rs::bc3),
        Codec::Bc7 => each_block::<16>(src, out, row_bytes, bcdec_rs::bc7),
        Codec::Rxgb => each_block::<16>(src, out, row_bytes, |block, out, pitch| {
            bcdec_rs::bc3(block, out, pitch);
            for y in 0..4 {
                for p in out[y * pitch..][..16].chunks_exact_mut(4) {
                    p[0] = p[3];
                    p[3] = 255;
                }
            }
        }),
        Codec::Bc4 { signed } => each_block::<8>(src, out, row_bytes, |block, out, pitch| {
            let grey = channel_block(block, *signed);
            write_texels(out, pitch, |i| [grey[i], grey[i], grey[i], 255]);
        }),
        Codec::Bc5 { signed } => each_block::<16>(src, out, row_bytes, |block, out, pitch| {
            let x = channel_block(&block[..8], *signed);
            let y = channel_block(&block[8..], *signed);
            write_texels(out, pitch, |i| normal(x[i], y[i]));
        }),
        Codec::Bc6h { signed } => {
            let tone = Tone::get();
            each_block::<16>(src, out, row_bytes, |block, out, pitch| {
                let mut half = [0u16; TEXELS * 3];
                bcdec_rs::bc6h_half(block, &mut half, 12, *signed);
                write_texels(out, pitch, |i| {
                    [tone.half(half[i * 3]), tone.half(half[i * 3 + 1]), tone.half(half[i * 3 + 2]), 255]
                });
            });
        }
        Codec::Pixels(_) => {}
    }
}

fn each_block<const N: usize>(
    src: &[u8],
    out: &mut [u8],
    row_bytes: usize,
    decode: impl Fn(&[u8], &mut [u8], usize),
) {
    let full_height = out.len() == row_bytes * 4;
    for (i, block) in src.chunks_exact(N).enumerate() {
        let x = i * 16;
        if full_height && x + 16 <= row_bytes {
            decode(block, &mut out[x..], row_bytes);
        } else {
            let mut texels = [0u8; TEXELS * 4];
            decode(block, &mut texels, 16);
            for (row, texels) in out.chunks_exact_mut(row_bytes).zip(texels.chunks_exact(16)) {
                let visible = &mut row[x..row_bytes.min(x + 16)];
                visible.copy_from_slice(&texels[..visible.len()]);
            }
        }
    }
}

fn write_texels(out: &mut [u8], pitch: usize, texel: impl Fn(usize) -> [u8; 4]) {
    for y in 0..4 {
        for (x, p) in out[y * pitch..][..16].chunks_exact_mut(4).enumerate() {
            p.copy_from_slice(&texel(y * 4 + x));
        }
    }
}

/// One BC4 channel, mapped to 0..=255.
fn channel_block(block: &[u8], signed: bool) -> [u8; TEXELS] {
    let ramp = if signed {
        let end = |v: u8| (v as i8).max(-127) as i32;
        ramp(end(block[0]), end(block[1]), -127, 127).map(|(sum, div)| signed_to_u8(sum as f32 / (div * 127) as f32))
    } else {
        ramp(block[0] as i32, block[1] as i32, 0, 255).map(|(sum, div)| ((sum + div / 2) / div) as u8)
    };
    let bits = block[2..8].iter().rev().fold(0u64, |bits, &b| bits << 8 | b as u64);
    std::array::from_fn(|i| ramp[(bits >> (i * 3) & 7) as usize])
}

/// The eight palette entries as (sum, divisor).
fn ramp(a: i32, b: i32, min: i32, max: i32) -> [(i32, i32); 8] {
    std::array::from_fn(|i| {
        let i = i as i32;
        match i {
            0 => (a, 1),
            1 => (b, 1),
            _ if a > b => ((8 - i) * a + (i - 1) * b, 7),
            6 => (min, 1),
            7 => (max, 1),
            _ => ((6 - i) * a + (i - 1) * b, 5),
        }
    })
}
