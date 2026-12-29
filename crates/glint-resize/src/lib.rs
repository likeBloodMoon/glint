//! High-quality, multi-threaded image resampling in pure Rust.

mod kernel;
#[cfg(test)]
mod tests;

use glint_core::ImageData;
use kernel::Axis;

/// Resampling filter. All but `Nearest` widen with the shrink ratio, so downscaling does not alias.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Nearest,
    Bilinear,
    /// Area average.
    Box,
    Lanczos3,
}

/// Pixels touched (source + target) below which spawning threads costs more than it saves.
const PARALLEL_MIN_PIXELS: usize = 256 * 1024;

type Px = [f32; 4];

/// Resample to exactly `width` x `height`. An empty source yields a transparent image of that size.
pub fn resize(src: &ImageData, width: u32, height: u32, filter: Filter) -> ImageData {
    if !is_valid(src) || width == 0 || height == 0 {
        return ImageData::new(width, height);
    }
    if src.size() == (width, height) {
        return src.clone();
    }
    match filter {
        Filter::Nearest => nearest(src, width, height),
        _ => convolve(src, width, height, filter),
    }
}

/// Largest size with the source's aspect ratio inside `max_w` x `max_h`. Never enlarges, at least 1x1.
pub fn fit_within(src_w: u32, src_h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let (sw, sh) = (src_w.max(1), src_h.max(1));
    let (mw, mh) = (max_w.max(1), max_h.max(1));
    if sw <= mw && sh <= mh {
        return (sw, sh);
    }
    let scaled = |side: u32, num: u32, den: u32, max: u32| {
        let v = (u64::from(side) * u64::from(num) + u64::from(den) / 2) / u64::from(den);
        v.clamp(1, u64::from(max)) as u32
    };
    if u64::from(sw) * u64::from(mh) >= u64::from(sh) * u64::from(mw) {
        (mw, scaled(sh, mw, sw, mh))
    } else {
        (scaled(sw, mh, sh, mw), mh)
    }
}

/// Shrink so the longer side is at most `max_side`. `None` if the image already fits.
pub fn downscale_to_fit(src: &ImageData, max_side: u32, filter: Filter) -> Option<ImageData> {
    if src.is_empty() || src.width.max(src.height) <= max_side.max(1) {
        return None;
    }
    let (w, h) = fit_within(src.width, src.height, max_side, max_side);
    Some(resize(src, w, h, filter))
}

/// Half size with a box filter. Odd sides round down (min 1) and are area-averaged, so no edge pixels are lost.
pub fn halve(src: &ImageData) -> ImageData {
    if !is_valid(src) {
        return ImageData::new(src.width / 2, src.height / 2);
    }
    let (w, h) = ((src.width / 2).max(1), (src.height / 2).max(1));
    if src.width % 2 != 0 || src.height % 2 != 0 {
        return resize(src, w, h, Filter::Box);
    }
    let mut out = ImageData::new(w, h);
    let src_stride = src.width as usize * 4;
    for_bands(&mut out, pixel_count(src), |first, band| {
        let src_rows = src.pixels.chunks_exact(src_stride * 2).skip(first);
        for (dst, pair) in band.chunks_exact_mut(w as usize * 4).zip(src_rows) {
            let (top, bottom) = pair.split_at(src_stride);
            for ((d, t), b) in dst.chunks_exact_mut(4).zip(top.chunks_exact(8)).zip(bottom.chunks_exact(8)) {
                d.copy_from_slice(&average_block(t, b));
            }
        }
    });
    out
}

/// Successive halves of `src` (not included), largest first, while both sides stay at least `min_side`.
pub fn mip_chain(src: &ImageData, min_side: u32) -> Vec<ImageData> {
    let min_side = min_side.max(1);
    let mut chain: Vec<ImageData> = Vec::new();
    if !is_valid(src) {
        return chain;
    }
    loop {
        let last = chain.last().unwrap_or(src);
        if (last.width / 2).min(last.height / 2) < min_side {
            return chain;
        }
        let next = halve(last);
        chain.push(next);
    }
}

fn pixel_count(img: &ImageData) -> usize {
    img.width as usize * img.height as usize
}

fn is_valid(img: &ImageData) -> bool {
    !img.is_empty() && img.pixels.len() == pixel_count(img) * 4
}

/// Alpha-weighted mean of a 2x2 block given as two 8-byte half rows.
#[inline]
fn average_block(t: &[u8], b: &[u8]) -> [u8; 4] {
    let (Ok(t), Ok(b)) = (<&[u8; 8]>::try_from(t), <&[u8; 8]>::try_from(b)) else {
        return [0; 4];
    };
    let px = [[t[0], t[1], t[2], t[3]], [t[4], t[5], t[6], t[7]], [b[0], b[1], b[2], b[3]], [b[4], b[5], b[6], b[7]]]
        .map(|p| p.map(u32::from));
    let alpha = px[0][3] + px[1][3] + px[2][3] + px[3][3];
    if alpha == 4 * 255 {
        let mean = |c: usize| ((px[0][c] + px[1][c] + px[2][c] + px[3][c] + 2) / 4) as u8;
        return [mean(0), mean(1), mean(2), 255];
    }
    if alpha < 2 {
        return [0; 4];
    }
    let mean = |c: usize| ((px.iter().map(|p| p[c] * p[3]).sum::<u32>() + alpha / 2) / alpha) as u8;
    [mean(0), mean(1), mean(2), ((alpha + 2) / 4) as u8]
}

/// Run `f(first_row, rows)` over horizontal bands of `out`, one per thread when `work` pixels justify it.
fn for_bands(out: &mut ImageData, work: usize, f: impl Fn(usize, &mut [u8]) + Sync) {
    let rows = out.height as usize;
    let stride = out.width as usize * 4;
    let threads = if work < PARALLEL_MIN_PIXELS {
        1
    } else {
        std::thread::available_parallelism().map_or(1, |n| n.get()).min(rows)
    };
    if threads <= 1 {
        return f(0, &mut out.pixels);
    }
    let band_rows = rows.div_ceil(threads);
    std::thread::scope(|scope| {
        let mut bands = out.pixels.chunks_mut(band_rows * stride).enumerate();
        let own = bands.next();
        for (i, band) in bands {
            let f = &f;
            scope.spawn(move || f(i * band_rows, band));
        }
        if let Some((_, band)) = own {
            f(0, band);
        }
    });
}

fn nearest(src: &ImageData, width: u32, height: u32) -> ImageData {
    let map = |i: usize, from: u32, to: u32| ((2 * i as u64 + 1) * u64::from(from) / (2 * u64::from(to))) as usize;
    let columns: Vec<usize> = (0..width as usize).map(|x| map(x, src.width, width) * 4).collect();
    let mut out = ImageData::new(width, height);
    let work = pixel_count(&out);
    for_bands(&mut out, work, |first, band| {
        for (i, dst) in band.chunks_exact_mut(width as usize * 4).enumerate() {
            let row = src.row(map(first + i, src.height, height) as u32);
            for (d, &x) in dst.chunks_exact_mut(4).zip(&columns) {
                d.copy_from_slice(&row[x..x + 4]);
            }
        }
    });
    out
}

/// Separable convolution. Each thread streams source rows through the horizontal pass into a small ring
/// that the vertical pass reads, so no full-size intermediate image is needed.
fn convolve(src: &ImageData, width: u32, height: u32, filter: Filter) -> ImageData {
    let horizontal = Axis::new(src.width, width, filter);
    let vertical = Axis::new(src.height, height, filter);
    let w = width as usize;
    let ring_rows = vertical.max_taps();
    let mut out = ImageData::new(width, height);
    let work = pixel_count(src) + pixel_count(&out);
    for_bands(&mut out, work, |first, band| {
        let mut line: Vec<Px> = vec![[0.0; 4]; src.width as usize];
        let mut ring: Vec<Px> = vec![[0.0; 4]; w * ring_rows];
        let mut held = vec![usize::MAX; ring_rows];
        let mut sum: Vec<Px> = vec![[0.0; 4]; w];
        for (i, dst) in band.chunks_exact_mut(w * 4).enumerate() {
            let (start, weights) = vertical.taps(first + i);
            sum.fill([0.0; 4]);
            for (y, &weight) in (start..).zip(weights) {
                let slot = y % ring_rows;
                let row = &mut ring[slot * w..(slot + 1) * w];
                if held[slot] != y {
                    premultiply(src.row(y as u32), &mut line);
                    filter_row(&line, &horizontal, row);
                    held[slot] = y;
                }
                for (s, p) in sum.iter_mut().zip(row.iter()) {
                    for c in 0..4 {
                        s[c] += p[c] * weight;
                    }
                }
            }
            unpremultiply(&sum, dst);
        }
    });
    out
}

fn premultiply(src: &[u8], out: &mut [Px]) {
    for (o, p) in out.iter_mut().zip(src.chunks_exact(4)) {
        let a = f32::from(p[3]);
        let k = a / 255.0;
        *o = [f32::from(p[0]) * k, f32::from(p[1]) * k, f32::from(p[2]) * k, a];
    }
}

fn unpremultiply(src: &[Px], out: &mut [u8]) {
    for (o, p) in out.chunks_exact_mut(4).zip(src) {
        let a = p[3];
        let rgba = if a < 0.5 {
            [0; 4]
        } else {
            let k = 255.0 / a;
            // Float-to-int casts saturate, which clips Lanczos overshoot.
            [(p[0] * k + 0.5) as u8, (p[1] * k + 0.5) as u8, (p[2] * k + 0.5) as u8, (a + 0.5) as u8]
        };
        o.copy_from_slice(&rgba);
    }
}

fn filter_row(src: &[Px], axis: &Axis, out: &mut [Px]) {
    for (i, o) in out.iter_mut().enumerate() {
        let (start, weights) = axis.taps(i);
        let taps = &src[start..start + weights.len()];
        // Two accumulators break the add-latency chain on wide kernels.
        let (mut even, mut odd) = ([0.0f32; 4], [0.0f32; 4]);
        let (mut px, mut ws) = (taps.chunks_exact(2), weights.chunks_exact(2));
        for (p, w) in px.by_ref().zip(ws.by_ref()) {
            for c in 0..4 {
                even[c] += p[0][c] * w[0];
                odd[c] += p[1][c] * w[1];
            }
        }
        for (p, w) in px.remainder().iter().zip(ws.remainder()) {
            for c in 0..4 {
                even[c] += p[c] * w;
            }
        }
        for c in 0..4 {
            o[c] = even[c] + odd[c];
        }
    }
}
