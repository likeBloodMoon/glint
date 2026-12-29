use glint_core::ImageData;
use std::ops::Range;

/// Below this shrink ratio whole-pixel blocks would differ visibly in size, so exact pixel coverage is used.
const BLOCK_MIN_RATIO: u32 = 4;
const THREADED_MIN_PIXELS: usize = 4_000_000;
const MAX_THREADS: usize = 4;
/// Pixels summed in `u32` before widening: 4096 * 255 * 255 fits comfortably.
const RUN_BYTES: usize = 4096 * 4;

/// Shrink `img` so its longest side is at most `max_side`; aspect kept, never enlarged, area-averaged.
///
/// A `max_side` of 0 counts as 1. An image whose buffer does not match its size gives an empty image.
pub fn make_thumbnail(img: &ImageData, max_side: u32) -> ImageData {
    let (sw, sh) = img.size();
    if sw as u128 * sh as u128 * 4 != img.pixels.len() as u128 {
        return ImageData::new(0, 0);
    }
    let max_side = max_side.max(1);
    let longest = sw.max(sh);
    if longest <= max_side || img.is_empty() {
        return img.clone();
    }

    let fit = |side: u32| {
        let scaled = (side as u64 * max_side as u64 + longest as u64 / 2) / longest as u64;
        (scaled as u32).max(1)
    };
    let mut out = ImageData::new(fit(sw), fit(sh));
    let scale_rows = if longest / max_side >= BLOCK_MIN_RATIO { block_rows } else { coverage_rows };

    let threads = if sw as usize * sh as usize >= THREADED_MIN_PIXELS {
        std::thread::available_parallelism().map_or(1, |n| n.get()).min(MAX_THREADS)
    } else {
        1
    };
    let (dw, dh) = out.size();
    if threads == 1 {
        scale_rows(img, dw, dh, 0, &mut out.pixels);
        return out;
    }
    let rows_each = (dh as usize).div_ceil(threads);
    std::thread::scope(|s| {
        for (i, chunk) in out.pixels.chunks_mut(rows_each * dw as usize * 4).enumerate() {
            s.spawn(move || scale_rows(img, dw, dh, i * rows_each, chunk));
        }
    });
    out
}

/// Colour sums are weighted by alpha; `[3]` is the alpha sum.
type Sums = [u64; 4];

fn resolve(sums: Sums, weight: u64) -> [u8; 4] {
    let [r, g, b, a] = sums;
    if a == 0 || weight == 0 {
        return [0; 4];
    }
    let div = |n: u64, d: u64| ((n + d / 2) / d) as u8;
    [div(r, a), div(g, a), div(b, a), div(a, weight)]
}

fn block(i: usize, src: u32, dst: u32) -> Range<usize> {
    let edge = |i: usize| (i as u64 * src as u64 / dst as u64) as usize;
    edge(i)..edge(i + 1)
}

fn block_rows(img: &ImageData, dw: u32, dh: u32, first_row: usize, out: &mut [u8]) {
    let columns: Vec<Range<usize>> = (0..dw as usize).map(|x| block(x, img.width, dw)).collect();
    let mut sums: Vec<Sums> = vec![[0; 4]; columns.len()];

    for (y, out_row) in out.chunks_exact_mut(dw as usize * 4).enumerate() {
        let rows = block(first_row + y, img.height, dh);
        let row_count = rows.len();
        sums.fill([0; 4]);
        for sy in rows {
            let row = img.row(sy as u32);
            let opaque = row.chunks_exact(4).fold(255, |acc, p| acc & p[3]) == 255;
            for (acc, col) in sums.iter_mut().zip(&columns) {
                for run in row[col.start * 4..col.end * 4].chunks(RUN_BYTES) {
                    let part = if opaque { sum_opaque(run) } else { sum_alpha(run) };
                    for (a, p) in acc.iter_mut().zip(part) {
                        *a += p;
                    }
                }
            }
        }
        for ((px, acc), col) in out_row.chunks_exact_mut(4).zip(&sums).zip(&columns) {
            px.copy_from_slice(&resolve(*acc, (row_count * col.len()) as u64));
        }
    }
}

fn sum_opaque(run: &[u8]) -> Sums {
    let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
    for p in run.chunks_exact(4) {
        r += p[0] as u32;
        g += p[1] as u32;
        b += p[2] as u32;
    }
    [r as u64 * 255, g as u64 * 255, b as u64 * 255, (run.len() / 4) as u64 * 255]
}

fn sum_alpha(run: &[u8]) -> Sums {
    let mut sums = [0u32; 4];
    for p in run.chunks_exact(4) {
        let a = p[3] as u32;
        sums[0] += p[0] as u32 * a;
        sums[1] += p[1] as u32 * a;
        sums[2] += p[2] as u32 * a;
        sums[3] += a;
    }
    sums.map(u64::from)
}

/// Extent of one output pixel along an axis, in 1/256ths of a source pixel.
fn span(i: usize, src: u32, dst: u32) -> Range<u64> {
    let edge = |i: usize| i as u64 * src as u64 * 256 / dst as u64;
    edge(i)..edge(i + 1)
}

/// Source pixels touched by `span`, each with its covered width.
fn covered(span: &Range<u64>) -> impl Iterator<Item = (usize, u64)> {
    let (start, end) = (span.start, span.end);
    (start / 256..end.div_ceil(256)).map(move |p| (p as usize, end.min((p + 1) * 256) - start.max(p * 256)))
}

fn coverage_rows(img: &ImageData, dw: u32, dh: u32, first_row: usize, out: &mut [u8]) {
    for (y, out_row) in out.chunks_exact_mut(dw as usize * 4).enumerate() {
        let rows = span(first_row + y, img.height, dh);
        for (x, px) in out_row.chunks_exact_mut(4).enumerate() {
            let cols = span(x, img.width, dw);
            let mut sums: Sums = [0; 4];
            for (sy, wy) in covered(&rows) {
                let row = img.row(sy as u32);
                for (sx, wx) in covered(&cols) {
                    let p = &row[sx * 4..sx * 4 + 4];
                    let wa = wx * wy * p[3] as u64;
                    sums[0] += p[0] as u64 * wa;
                    sums[1] += p[1] as u64 * wa;
                    sums[2] += p[2] as u64 * wa;
                    sums[3] += wa;
                }
            }
            px.copy_from_slice(&resolve(sums, (rows.end - rows.start) * (cols.end - cols.start)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thumb_size(w: u32, h: u32, max: u32) -> (u32, u32) {
        make_thumbnail(&ImageData::new(w, h), max).size()
    }

    #[test]
    fn keeps_aspect() {
        assert_eq!(thumb_size(400, 300, 100), (100, 75));
        assert_eq!(thumb_size(300, 400, 100), (75, 100));
        assert_eq!(thumb_size(150, 100, 100), (100, 67));
        assert_eq!(thumb_size(5000, 2, 100), (100, 1));
        assert_eq!(thumb_size(2, 5000, 100), (1, 100));
        assert_eq!(thumb_size(30, 20, 0), (1, 1));
    }

    #[test]
    fn never_enlarges() {
        let img = ImageData::filled(10, 7, [1, 2, 3, 4]);
        assert_eq!(make_thumbnail(&img, 10), img);
        assert_eq!(make_thumbnail(&img, 500), img);
    }

    #[test]
    fn degenerate_images_do_not_panic() {
        assert_eq!(thumb_size(0, 0, 64), (0, 0));
        assert_eq!(thumb_size(0, 900, 64), (0, 900));
        let broken = ImageData { width: 100, height: 100, pixels: vec![0; 12] };
        assert!(make_thumbnail(&broken, 10).is_empty());
    }

    #[test]
    fn solid_colour_is_exact() {
        for rgba in [[13, 77, 201, 255], [13, 77, 201, 9], [255; 4]] {
            for (w, h, max) in [(101, 67, 100), (100, 67, 33), (640, 481, 50), (2300, 1900, 97)] {
                let t = make_thumbnail(&ImageData::filled(w, h, rgba), max);
                assert!(t.pixels.chunks_exact(4).all(|p| p == rgba), "{rgba:?} {w}x{h} -> {max}");
            }
        }
    }

    #[test]
    fn transparent_pixels_do_not_bleed_colour() {
        for max in [8, 2] {
            let mut img = ImageData::filled(16, 16, [0, 0, 0, 0]);
            for y in 0..16 {
                for x in (0..16).step_by(2) {
                    img.set_pixel(x, y, [255, 100, 50, 255]);
                }
            }
            let t = make_thumbnail(&img, max);
            assert!(t.pixels.chunks_exact(4).all(|p| p == [255, 100, 50, 128]), "max {max}");
        }
    }

    #[test]
    fn fine_checkerboard_averages_to_grey() {
        let mut img = ImageData::filled(512, 512, [0, 0, 0, 255]);
        for y in 0..512 {
            for x in (y % 2..512).step_by(2) {
                img.set_pixel(x, y, [255; 4]);
            }
        }
        for max in [256, 64] {
            let t = make_thumbnail(&img, max);
            assert!(t.pixels.chunks_exact(4).all(|p| p == [128, 128, 128, 255]), "max {max}");
        }
    }

    #[test]
    fn fractional_ratio_weights_by_coverage() {
        let mut img = ImageData::filled(3, 1, [0, 0, 0, 255]);
        img.set_pixel(1, 0, [255; 4]);
        let t = make_thumbnail(&img, 2);
        assert_eq!(t.size(), (2, 1));
        assert_eq!((t.pixel(0, 0), t.pixel(1, 0)), ([85, 85, 85, 255], [85, 85, 85, 255]));
    }

    #[test]
    fn threaded_rows_land_in_the_right_place() {
        let (w, h) = (2048, 2048);
        let mut img = ImageData::new(w, h);
        for y in 0..h {
            for x in 0..w {
                img.set_pixel(x, y, [(x / 16) as u8, (y / 16) as u8, 0, 255]);
            }
        }
        let t = make_thumbnail(&img, 128);
        for y in 0..128 {
            for x in 0..128 {
                assert_eq!(t.pixel(x, y), [x as u8, y as u8, 0, 255]);
            }
        }
    }
}
