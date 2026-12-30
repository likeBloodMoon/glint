use glint_core::{GlintError, Orientation, Result};
use std::sync::OnceLock;

const MIN_PARALLEL_BYTES: usize = 1 << 20;
const TILE: usize = 32;

/// Zeroed buffer that reports exhaustion as an error instead of aborting.
pub(crate) fn zeroed(len: usize) -> Result<Vec<u8>> {
    if let Some(buffer) = crate::pool::take_zeroed(len) {
        return Ok(buffer);
    }
    // Reserve-and-drop probes for memory; `vec![0; n]` then gets lazily zeroed pages from the OS.
    let mut probe: Vec<u8> = Vec::new();
    probe.try_reserve_exact(len).map_err(|_| GlintError::unsupported("image does not fit in memory"))?;
    drop(probe);
    Ok(vec![0; len])
}

/// Threads worth using for one image.
pub(crate) fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// Runs `f(first_row, rows)` over horizontal bands of `dst`, on several threads when `work` bytes justify it.
fn for_bands(dst: &mut [u8], row_len: usize, work: usize, f: impl Fn(usize, &mut [u8]) + Sync) {
    if dst.is_empty() || row_len == 0 {
        return;
    }
    let rows = dst.len() / row_len;
    let threads = if work < MIN_PARALLEL_BYTES { 1 } else { threads().min(rows) };
    if threads == 1 {
        return f(0, dst);
    }
    let band = rows.div_ceil(threads);
    std::thread::scope(|s| {
        for (i, chunk) in dst.chunks_mut(band * row_len).enumerate() {
            let f = &f;
            s.spawn(move || f(i * band, chunk));
        }
    });
}

/// Converts pixels of `N` source bytes each into RGBA8. `src` holds `width`-pixel rows.
pub(crate) fn to_rgba<const N: usize>(
    src: &[u8],
    width: usize,
    height: usize,
    convert: impl Fn(&[u8; N]) -> [u8; 4] + Sync,
) -> Result<Vec<u8>> {
    let mut dst = zeroed(width * height * 4)?;
    for_bands(&mut dst, width * 4, width * height * 4, |y, band| {
        let src = &src[y * width * N..];
        for (d, s) in band.chunks_exact_mut(4).zip(src.chunks_exact(N)) {
            if let Ok(s) = <&[u8; N]>::try_from(s) {
                d.copy_from_slice(&convert(s));
            }
        }
    });
    Ok(dst)
}

/// Linear light to sRGB-encoded 8 bit; out-of-range values clamp, NaN becomes 0.
pub(crate) fn linear_to_srgb8(v: f32) -> u8 {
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

/// Size after limiting the longest side to `max`, or `None` when it already fits.
pub(crate) fn fit_within(width: u32, height: u32, max: u32) -> Option<(u32, u32)> {
    let max = max.max(1);
    let long = width.max(height);
    if long <= max {
        return None;
    }
    let scale = |v: u32| {
        let v = (u64::from(v) * u64::from(max) + u64::from(long) / 2) / u64::from(long);
        (v as u32).max(1)
    };
    Some((scale(width), scale(height)))
}

/// How much each source sample contributes to each output sample along one axis.
struct Axis {
    spans: Vec<(usize, usize, usize)>,
    weights: Vec<f32>,
}

impl Axis {
    /// `extent` is how much of the `src` samples the image covers; the last one may be partly padding.
    fn new(src: usize, extent: f64, dst: usize) -> Self {
        let ratio = extent / dst as f64;
        let mut axis = Self { spans: Vec::with_capacity(dst), weights: Vec::with_capacity(src + dst) };
        for i in 0..dst {
            let (from, to) = (i as f64 * ratio, (i + 1) as f64 * ratio);
            let start = (from as usize).min(src - 1);
            let end = (to.ceil() as usize).clamp(start + 1, src);
            axis.spans.push((start, axis.weights.len(), end - start));
            axis.weights.extend((start..end).map(|s| {
                let covered = to.min((s + 1) as f64) - from.max(s as f64);
                (covered.max(0.0) / ratio) as f32
            }));
        }
        axis
    }

    fn get(&self, i: usize) -> (usize, &[f32]) {
        let (start, offset, len) = self.spans[i];
        (start, &self.weights[offset..offset + len])
    }
}

/// Area-averaging downscale of RGB8 (`N == 3`) or RGBA8 (`N == 4`, alpha-weighted) to RGBA8.
pub(crate) fn downscale<const N: usize>(src: &[u8], size: (usize, usize), out: (usize, usize)) -> Result<Vec<u8>> {
    downscale_extent::<N>(src, size, (size.0 as f64, size.1 as f64), out)
}

/// [`downscale`] for an image that covers only `extent` (fractional) of its `sw`x`sh` samples.
pub(crate) fn downscale_extent<const N: usize>(
    src: &[u8],
    (sw, sh): (usize, usize),
    extent: (f64, f64),
    (dw, dh): (usize, usize),
) -> Result<Vec<u8>> {
    let mut dst = zeroed(dw * dh * 4)?;
    let (xs, ys) = (Axis::new(sw, extent.0, dw), Axis::new(sh, extent.1, dh));
    for_bands(&mut dst, dw * 4, src.len(), |first, band| {
        // Rows are summed first: that loop touches every source pixel and vectorises well.
        let mut acc = vec![0f32; sw * N];
        for (i, out) in band.chunks_exact_mut(dw * 4).enumerate() {
            acc.fill(0.0);
            let (top, row_weights) = ys.get(first + i);
            for (row, &wy) in src[top * sw * N..].chunks_exact(sw * N).zip(row_weights) {
                if N == 4 {
                    for (a, p) in acc.chunks_exact_mut(4).zip(row.chunks_exact(4)) {
                        let w = wy * f32::from(p[3]);
                        let v = [f32::from(p[0]), f32::from(p[1]), f32::from(p[2]), 1.0];
                        for (a, v) in a.iter_mut().zip(v) {
                            *a += w * v;
                        }
                    }
                } else {
                    for (a, &p) in acc.iter_mut().zip(row) {
                        *a += wy * f32::from(p);
                    }
                }
            }
            for (x, o) in out.chunks_exact_mut(4).enumerate() {
                let (left, weights) = xs.get(x);
                let mut sum = [0f32; 4];
                for (p, &w) in acc[left * N..].chunks_exact(N).zip(weights) {
                    for (s, &v) in sum.iter_mut().zip(p) {
                        *s += w * v;
                    }
                }
                if N == 3 {
                    o.copy_from_slice(&[(sum[0] + 0.5) as u8, (sum[1] + 0.5) as u8, (sum[2] + 0.5) as u8, 255]);
                } else if sum[3] > 0.0 {
                    let c = |v: f32| (v / sum[3] + 0.5) as u8;
                    o.copy_from_slice(&[c(sum[0]), c(sum[1]), c(sum[2]), (sum[3] + 0.5) as u8]);
                }
            }
        }
    });
    Ok(dst)
}

/// Turns the RGB8 pixels at the start of `buf` into RGBA8 filling all of it, without a second big buffer.
pub(crate) fn expand_rgb_in_place(buf: &mut [u8], width: usize) {
    if width == 0 {
        return;
    }
    let mut rgb = vec![0u8; width * 3];
    // Bottom up, a row's RGBA only overwrites RGB that has already been moved.
    for y in (0..buf.len() / (width * 4)).rev() {
        rgb.copy_from_slice(&buf[y * width * 3..(y + 1) * width * 3]);
        for (d, s) in buf[y * width * 4..(y + 1) * width * 4].chunks_exact_mut(4).zip(rgb.chunks_exact(3)) {
            d.copy_from_slice(&[s[0], s[1], s[2], 255]);
        }
    }
}

/// Averages blocks of `k`x`k` RGBA8 pixels, fed row by row, into pixels of `N` bytes: RGB with or without an
/// opaque alpha. Blocks cut off by the edge of the picture average what there is of them.
pub(crate) struct Shrinker<const N: usize> {
    k: usize,
    width: usize,
    /// Column sums of the rows added since the last [`finish`](Self::finish).
    sums: Vec<u16>,
    rows: usize,
}

impl<const N: usize> Shrinker<N> {
    /// `k` is 2 or 4.
    pub(crate) fn new(k: usize, width: usize) -> Self {
        Self { k, width, sums: vec![0; width * 4], rows: 0 }
    }

    /// Adds a row; returns whether that completes a row of blocks.
    pub(crate) fn add(&mut self, row: &[u8]) -> bool {
        if self.rows == 0 {
            for (s, &p) in self.sums.iter_mut().zip(row) {
                *s = u16::from(p);
            }
        } else {
            for (s, &p) in self.sums.iter_mut().zip(row) {
                *s += u16::from(p);
            }
        }
        self.rows += 1;
        self.rows == self.k
    }

    /// Writes the averages of the rows added so far and starts over.
    pub(crate) fn finish(&mut self, out: &mut [u8]) {
        let whole = self.width / self.k;
        let (out, edge) = out.split_at_mut(whole * N);
        let (sums, edge_sums) = self.sums.split_at(whole * self.k * 4);
        match self.k {
            2 if self.rows == 2 => average::<2, N>(sums, 4, out),
            4 if self.rows == 4 => average::<4, N>(sums, 16, out),
            k => average_blocks::<N>(sums, k, self.rows, out),
        }
        average_blocks::<N>(edge_sums, self.width % self.k, self.rows, edge);
        self.rows = 0;
    }
}

/// Averages blocks of `K` columns whose sums cover `count` pixels each, a power of two.
fn average<const K: usize, const N: usize>(sums: &[u16], count: u16, out: &mut [u8]) {
    let shift = count.trailing_zeros();
    for (d, block) in out.chunks_exact_mut(N).zip(sums.chunks_exact(K * 4)) {
        let mut total = [count / 2; 4];
        for column in block.chunks_exact(4) {
            for (t, &s) in total.iter_mut().zip(column) {
                *t += s;
            }
        }
        for (d, t) in d.iter_mut().zip(total) {
            *d = (t >> shift) as u8;
        }
    }
}

/// [`average`] for blocks of any size.
fn average_blocks<const N: usize>(sums: &[u16], columns: usize, rows: usize, out: &mut [u8]) {
    if columns == 0 || rows == 0 {
        return;
    }
    let count = (columns * rows) as u32;
    for (d, block) in out.chunks_exact_mut(N).zip(sums.chunks_exact(columns * 4)) {
        for (c, d) in d.iter_mut().enumerate() {
            let total: u32 = block.iter().skip(c).step_by(4).map(|&s| u32::from(s)).sum();
            *d = ((total + count / 2) / count) as u8;
        }
    }
}

/// Splits the buffer of an oriented `w`x`h` picture of `N` bytes a pixel among bands of its source rows, given by their
/// ascending `bounds` from 0 to `h`. Each band gets its part of every output row it reaches, top to bottom.
pub(crate) fn split_oriented<'a, const N: usize>(
    dst: &'a mut [u8],
    (w, h): (usize, usize),
    bounds: &[usize],
    orientation: Orientation,
) -> Vec<Vec<&'a mut [u8]>> {
    let sizes: Vec<usize> = bounds.windows(2).map(|b| b[1] - b[0]).collect();
    let count = sizes.len();
    // Bands in the order they have in the output, from the top or from the left.
    let order = |i: usize| if mirrors(orientation).1 { count - 1 - i } else { i };
    let mut bands: Vec<Vec<&mut [u8]>> = Vec::with_capacity(count);
    if orientation.swaps_axes() {
        bands.resize_with(count, || Vec::with_capacity(w));
        for mut row in dst.chunks_exact_mut(h * N) {
            for band in (0..count).map(order) {
                let (part, rest) = row.split_at_mut(sizes[band] * N);
                bands[band].push(part);
                row = rest;
            }
        }
    } else {
        bands.extend(sizes.iter().map(|&rows| Vec::with_capacity(rows)));
        let mut rows = dst.chunks_exact_mut(w * N);
        for band in (0..count).map(order) {
            bands[band].extend(rows.by_ref().take(sizes[band]));
        }
    }
    bands
}

/// Whether the source is read from right to left, and from bottom to top.
fn mirrors(orientation: Orientation) -> (bool, bool) {
    use Orientation::*;
    (
        matches!(orientation, FlipH | Rotate180 | Transverse | Rotate270),
        matches!(orientation, FlipV | Rotate180 | Rotate90 | Transverse),
    )
}

/// Writes the source rows from `y0` on to where `orientation` puts them. `out` is a band of `h` source rows
/// from [`split_oriented`], and `y0` counts from its first one.
pub(crate) fn orient_rows<const N: usize>(
    rows: &[u8],
    y0: usize,
    (w, h): (usize, usize),
    orientation: Orientation,
    out: &mut [&mut [u8]],
) {
    let stride = w * N;
    let count = rows.len() / stride;
    let (mirror_x, mirror_y) = mirrors(orientation);
    if orientation.swaps_axes() {
        let left = if mirror_y { h - y0 - count } else { y0 };
        for (x, row) in out.iter_mut().enumerate() {
            let sx = if mirror_x { w - 1 - x } else { x };
            for (i, d) in row[left * N..][..count * N].chunks_exact_mut(N).enumerate() {
                let y = if mirror_y { count - 1 - i } else { i };
                let s = y * stride + sx * N;
                d.copy_from_slice(&rows[s..s + N]);
            }
        }
        return;
    }
    for (i, row) in rows.chunks_exact(stride).enumerate() {
        let y = y0 + i;
        let out = &mut *out[if mirror_y { h - 1 - y } else { y }];
        if mirror_x {
            for (d, s) in out.chunks_exact_mut(N).zip(row.chunks_exact(N).rev()) {
                d.copy_from_slice(s);
            }
        } else {
            out.copy_from_slice(row);
        }
    }
}

/// Bakes `orientation` into RGBA8 pixels, returning the new size and buffer.
pub(crate) fn orient(src: Vec<u8>, w: u32, h: u32, orientation: Orientation) -> Result<(u32, u32, Vec<u8>)> {
    if orientation == Orientation::Normal || w == 0 || h == 0 {
        return Ok((w, h, src));
    }
    let (dw, dh) = if orientation.swaps_axes() { (h, w) } else { (w, h) };
    let (sw, sh, row) = (w as usize, h as usize, dw as usize);
    let source_index = |x: usize, y: usize| {
        let (sx, sy) = match orientation {
            Orientation::Normal => (x, y),
            Orientation::FlipH => (sw - 1 - x, y),
            Orientation::Rotate180 => (sw - 1 - x, sh - 1 - y),
            Orientation::FlipV => (x, sh - 1 - y),
            Orientation::Transpose => (y, x),
            Orientation::Rotate90 => (y, sh - 1 - x),
            Orientation::Transverse => (sw - 1 - y, sh - 1 - x),
            Orientation::Rotate270 => (sw - 1 - y, x),
        };
        (sy * sw + sx) * 4
    };
    let mut dst = zeroed(src.len())?;
    for_bands(&mut dst, row * 4, src.len(), |first, band| {
        for (t, tile_rows) in band.chunks_mut(TILE * row * 4).enumerate() {
            for left in (0..row).step_by(TILE) {
                let right = (left + TILE).min(row);
                for (r, out) in tile_rows.chunks_exact_mut(row * 4).enumerate() {
                    let y = first + t * TILE + r;
                    for (x, d) in (left..right).zip(out[left * 4..right * 4].chunks_exact_mut(4)) {
                        let i = source_index(x, y);
                        d.copy_from_slice(&src[i..i + 4]);
                    }
                }
            }
        }
    });
    Ok((dw, dh, dst))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(w: u32, h: u32) -> Vec<u8> {
        (0..w * h).flat_map(|i| [i as u8, (i >> 8) as u8, 7, 255]).collect()
    }

    fn ids(px: &[u8]) -> Vec<u32> {
        px.chunks(4).map(|p| u32::from(p[0]) | u32::from(p[1]) << 8).collect()
    }

    #[test]
    fn every_orientation_maps_a_3x2_image() {
        // 0 1 2
        // 3 4 5
        let cases = [
            (1, (3, 2), [0, 1, 2, 3, 4, 5]),
            (2, (3, 2), [2, 1, 0, 5, 4, 3]),
            (3, (3, 2), [5, 4, 3, 2, 1, 0]),
            (4, (3, 2), [3, 4, 5, 0, 1, 2]),
            (5, (2, 3), [0, 3, 1, 4, 2, 5]),
            (6, (2, 3), [3, 0, 4, 1, 5, 2]),
            (7, (2, 3), [5, 2, 4, 1, 3, 0]),
            (8, (2, 3), [2, 5, 1, 4, 0, 3]),
        ];
        for (exif, size, want) in cases {
            let (w, h, px) = orient(labels(3, 2), 3, 2, Orientation::from_exif(exif)).unwrap();
            assert_eq!(((w, h), ids(&px)), (size, want.to_vec()), "exif {exif}");
        }
    }

    #[test]
    fn orienting_in_bands_and_stripes_matches_orienting_at_once() {
        let (w, h) = (37, 23);
        let (src, size) = (labels(w, h), (w as usize, h as usize));
        for exif in 1..=8 {
            let o = Orientation::from_exif(exif);
            for bounds in [&[0, 23][..], &[0, 1, 9, 23], &[0, 12, 22, 23]] {
                let mut dst = vec![0; src.len()];
                let bands = split_oriented::<4>(&mut dst, size, bounds, o);
                for (mut band, b) in bands.into_iter().zip(bounds.windows(2)) {
                    let rows = &src[b[0] * size.0 * 4..b[1] * size.0 * 4];
                    for (i, stripe) in rows.chunks(size.0 * 4 * 5).enumerate() {
                        orient_rows::<4>(stripe, i * 5, (size.0, b[1] - b[0]), o, &mut band);
                    }
                }
                assert!(dst == orient(src.clone(), w, h, o).unwrap().2, "exif {exif} {bounds:?}");
            }
        }
    }

    #[test]
    fn rgb_expands_in_place() {
        let mut buf: Vec<u8> = (0..5 * 4 * 3).collect();
        let want: Vec<u8> = buf.chunks(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect();
        buf.resize(5 * 4 * 4, 0);
        expand_rgb_in_place(&mut buf, 5);
        assert_eq!(buf, want);
    }

    #[test]
    fn rotating_a_threaded_image_there_and_back_is_lossless() {
        let src = labels(701, 503);
        let (w, h, px) = orient(src.clone(), 701, 503, Orientation::Rotate90).unwrap();
        assert_eq!((w, h), (503, 701));
        let (w, h, px) = orient(px, w, h, Orientation::Rotate270).unwrap();
        assert_eq!((w, h), (701, 503));
        assert!(px == src);
    }

    #[test]
    fn fit_keeps_aspect_and_never_reaches_zero() {
        assert_eq!(fit_within(100, 50, 100), None);
        assert_eq!(fit_within(4000, 3000, 400), Some((400, 300)));
        assert_eq!(fit_within(3000, 4000, 400), Some((300, 400)));
        assert_eq!(fit_within(10_000, 1, 100), Some((100, 1)));
        assert_eq!(fit_within(10, 10, 0), Some((1, 1)));
    }

    #[test]
    fn downscale_averages_and_keeps_flat_colour() {
        let half = downscale::<3>(&[0, 0, 0, 200, 100, 50], (2, 1), (1, 1)).unwrap();
        assert_eq!(half, [100, 50, 25, 255]);
        let flat = [13u8, 130, 255].repeat(997 * 601);
        let out = downscale::<3>(&flat, (997, 601), (100, 60)).unwrap();
        assert!(out.chunks(4).all(|p| p == [13, 130, 255, 255]));
    }

    #[test]
    fn downscale_ignores_colour_of_transparent_pixels() {
        let out = downscale::<4>(&[255, 0, 0, 255, 0, 255, 0, 0], (2, 1), (1, 1)).unwrap();
        assert_eq!(out, [255, 0, 0, 128]);
        assert_eq!(downscale::<4>(&[9, 9, 9, 0].repeat(4), (2, 2), (1, 1)).unwrap(), [0; 4]);
    }

    #[test]
    fn tone_map_clamps() {
        assert_eq!(linear_to_srgb8(-1.0), 0);
        assert_eq!(linear_to_srgb8(f32::NAN), 0);
        assert_eq!(linear_to_srgb8(f32::INFINITY), 255);
        assert_eq!(linear_to_srgb8(1.0), 255);
        assert_eq!(linear_to_srgb8(0.214), 127);
    }
}
