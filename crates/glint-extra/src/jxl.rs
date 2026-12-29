use crate::check_size;
use glint_core::{GlintError, ImageData, Result};
use jxl_oxide::image::BitDepth;
use jxl_oxide::{AlignedGrid, AllocTracker, EnumColourEncoding, InitializeResult, JxlImage, Render, RenderingIntent};
use jxl_render::ImageBuffer;
use std::fmt::Display;

const CONTAINER: &[u8] = b"\0\0\0\x0cJXL \r\n\x87\n";
const FEED: usize = 256 << 10;
const MEMORY_LIMIT: usize = 6 << 30;

pub fn is_jxl(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xff, 0x0a]) || bytes.starts_with(CONTAINER)
}

pub fn probe(bytes: &[u8]) -> Result<(u32, u32)> {
    open(bytes).map(|(img, _)| (img.width(), img.height()))
}

pub fn decode(bytes: &[u8]) -> Result<ImageData> {
    let (mut img, mut pos) = open(bytes)?;
    let mut end = pos;
    while img.num_loaded_keyframes() == 0 {
        if end == bytes.len() {
            return Err(truncated());
        }
        end = (end + FEED).min(bytes.len());
        pos += img.feed_bytes(&bytes[pos..end]).map_err(failed)?;
    }

    let intent = RenderingIntent::Relative;
    img.request_color_encoding(if img.image_header().metadata.grayscale() {
        EnumColourEncoding::gray_srgb(intent)
    } else {
        EnumColourEncoding::srgb(intent)
    });
    let render = img.render_frame(0).map_err(failed)?;
    let mut out = match planes(&img, &render) {
        Some(planes) => interleave(&planes, img.width(), img.height()),
        None => stream(&render)?,
    };
    let alpha = img.image_header().metadata.ec_info.iter().find(|ec| ec.is_alpha());
    if alpha.and_then(|ec| ec.alpha_associated()) == Some(true) {
        unpremultiply(&mut out.pixels);
    }
    Ok(out)
}

enum Plane<'a> {
    Float(&'a AlignedGrid<f32>),
    Int16(&'a AlignedGrid<i16>, BitDepth),
    Int32(&'a AlignedGrid<i32>, BitDepth),
}

/// Red, green, blue and maybe alpha, when the frame covers the image exactly and needs no turning or spot inks.
fn planes<'a>(img: &JxlImage, render: &'a Render) -> Option<Vec<Plane<'a>>> {
    let frame = img.frame_header(0)?;
    let size = (img.width(), img.height());
    if render.orientation() != 1 || (frame.x0, frame.y0) != (0, 0) || (frame.width, frame.height) != size {
        return None;
    }
    let (extra, extra_grids) = render.extra_channels();
    if extra.iter().any(|ec| ec.is_spot_colour()) {
        return None;
    }
    let meta = &img.image_header().metadata;
    let colour = render.color_channels();
    let mut chosen = match colour {
        [v] => vec![(v, meta.bit_depth); 3],
        [r, g, b] => vec![(r, meta.bit_depth), (g, meta.bit_depth), (b, meta.bit_depth)],
        _ => return None,
    };
    if let Some(i) = extra.iter().position(|ec| ec.is_alpha()) {
        chosen.push((extra_grids.get(i)?, meta.ec_info.get(i)?.bit_depth));
    }
    chosen
        .into_iter()
        .map(|(grid, depth)| {
            let fits = (grid.width(), grid.height()) == (size.0 as usize, size.1 as usize);
            fits.then_some(match grid {
                ImageBuffer::F32(g) => Plane::Float(g),
                ImageBuffer::I16(g) => Plane::Int16(g, depth),
                ImageBuffer::I32(g) => Plane::Int32(g, depth),
            })
        })
        .collect()
}

fn interleave(planes: &[Plane], width: u32, height: u32) -> ImageData {
    let mut out = ImageData::new(width, height);
    let stride = width as usize * 4;
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let rows = (height as usize).div_ceil(threads).max(1);
    std::thread::scope(|s| {
        for (i, block) in out.pixels.chunks_mut(rows * stride).enumerate() {
            s.spawn(move || {
                for (y, line) in block.chunks_exact_mut(stride).enumerate() {
                    if planes.len() == 3 {
                        line.fill(255);
                    }
                    for (c, plane) in planes.iter().enumerate() {
                        plane.write_row(i * rows + y, &mut line[c..]);
                    }
                }
            });
        }
    });
    out
}

impl Plane<'_> {
    /// Writes row `y` to every fourth byte of `out`.
    fn write_row(&self, y: usize, out: &mut [u8]) {
        match self {
            Self::Float(g) => put(g.try_get_row(y), out, unit_to_u8),
            Self::Int16(g, depth) if is_8_bit(*depth) => put(g.try_get_row(y), out, |v| v.clamp(0, 255) as u8),
            Self::Int32(g, depth) if is_8_bit(*depth) => put(g.try_get_row(y), out, |v| v.clamp(0, 255) as u8),
            Self::Int16(g, depth) => put(g.try_get_row(y), out, |v| unit_to_u8(depth.parse_integer_sample(v.into()))),
            Self::Int32(g, depth) => put(g.try_get_row(y), out, |v| unit_to_u8(depth.parse_integer_sample(v))),
        }
    }
}

fn put<S: Copy>(row: Option<&[S]>, out: &mut [u8], to_u8: impl Fn(S) -> u8) {
    for (px, &v) in out.chunks_mut(4).zip(row.unwrap_or_default()) {
        px[0] = to_u8(v);
    }
}

fn unit_to_u8(v: f32) -> u8 {
    (v * 255.0 + 0.5) as u8
}

fn is_8_bit(depth: BitDepth) -> bool {
    matches!(depth, BitDepth::IntegerSample { bits_per_sample: 8 })
}

/// The decoder's own output path: slower, but it handles orientation, offset frames and spot inks.
fn stream(render: &Render) -> Result<ImageData> {
    let mut stream = render.stream();
    let (width, height) = check_size(stream.width(), stream.height())?;
    let mut out = ImageData::new(width, height);
    let channels = stream.channels() as usize;
    if !(1..=4).contains(&channels) {
        return Err(GlintError::unsupported(format!("JPEG XL with {channels} colour channels")));
    }
    if channels == 4 {
        stream.write_to_buffer(&mut out.pixels);
        return Ok(out);
    }
    let mut row = vec![0u8; width as usize * channels];
    for line in out.pixels.chunks_exact_mut(width as usize * 4) {
        stream.write_to_buffer(&mut row);
        for (px, s) in line.chunks_exact_mut(4).zip(row.chunks_exact(channels)) {
            let rgba = match *s {
                [v] => [v, v, v, 255],
                [v, a] => [v, v, v, a],
                [r, g, b] => [r, g, b, 255],
                _ => continue,
            };
            px.copy_from_slice(&rgba);
        }
    }
    Ok(out)
}

/// Reads as far as the header and checks the size. Also returns how many bytes were consumed.
fn open(bytes: &[u8]) -> Result<(JxlImage, usize)> {
    let mut reader = JxlImage::builder().alloc_tracker(AllocTracker::with_limit(MEMORY_LIMIT)).build_uninit();
    let (mut pos, mut end) = (0, bytes.len().min(4096));
    loop {
        pos += reader.feed_bytes(&bytes[pos..end]).map_err(failed)?;
        match reader.try_init().map_err(failed)? {
            InitializeResult::Initialized(img) => {
                check_size(img.width(), img.height())?;
                return Ok((img, pos));
            }
            InitializeResult::NeedMoreData(_) if end == bytes.len() => return Err(truncated()),
            InitializeResult::NeedMoreData(more) => reader = more,
        }
        end = (end * 2).min(bytes.len());
    }
}

fn unpremultiply(pixels: &mut [u8]) {
    for px in pixels.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a != 0 && a != 255 {
            for c in &mut px[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
}

fn truncated() -> GlintError {
    GlintError::decode("the JPEG XL file is cut short")
}

fn failed(e: impl Display) -> GlintError {
    GlintError::decode(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_and_general_output_agree() {
        for file in [
            &include_bytes!("../tests/data/cropped_traffic_light.jxl")[..],
            include_bytes!("../tests/data/pq_gradient.jxl"),
            include_bytes!("../tests/data/quad_lossy.jxl"),
            include_bytes!("../tests/data/gray_lossy.jxl"),
        ] {
            let mut img = JxlImage::builder().read(file).unwrap();
            img.request_color_encoding(EnumColourEncoding::srgb(RenderingIntent::Relative));
            let render = img.render_frame(0).unwrap();
            let general = stream(&render).unwrap();
            if let Some(planes) = planes(&img, &render) {
                assert_eq!(interleave(&planes, img.width(), img.height()), general);
            } else {
                assert_eq!(file.len(), 793, "only the cropped frame needs the general path");
            }
        }
    }
}
