use glint_core::ImageData;

/// Area-average downscale so the longest side is at most `max`. Never enlarges.
pub fn fit(img: ImageData, max: Option<u32>) -> ImageData {
    let longest = img.width.max(img.height);
    let Some(max) = max.filter(|&m| m < longest) else { return img };
    let side = |v: u32| ((v as f64 * max as f64 / longest as f64).round() as u32).clamp(1, max);
    downscale(&img, side(img.width), side(img.height))
}

/// Source pixels one output pixel covers: index of the first, then a weight for each.
struct Span {
    start: usize,
    weights: Vec<f32>,
}

fn spans(src: u32, dst: u32) -> Vec<Span> {
    let step = src as f64 / dst as f64;
    (0..dst)
        .map(|i| {
            let (a, b) = (i as f64 * step, ((i + 1) as f64 * step).min(src as f64));
            let start = a as usize;
            let end = (b.ceil() as usize).clamp(start + 1, src as usize);
            let weights =
                (start..end).map(|s| ((b.min(s as f64 + 1.0) - a.max(s as f64)).max(0.0) / (b - a)) as f32).collect();
            Span { start, weights }
        })
        .collect()
}

fn downscale(img: &ImageData, width: u32, height: u32) -> ImageData {
    let mut out = ImageData::new(width, height);
    let (cols, rows) = (spans(img.width, width), spans(img.height, height));
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let rows_each = rows.len().div_ceil(threads).max(1);
    let stride = width as usize * 4;

    std::thread::scope(|s| {
        for (rows, out) in rows.chunks(rows_each).zip(out.pixels.chunks_mut(rows_each * stride)) {
            let cols = &cols;
            s.spawn(move || {
                let mut acc = vec![[0f32; 4]; cols.len()];
                for (row, out) in rows.iter().zip(out.chunks_exact_mut(stride)) {
                    acc.fill([0.0; 4]);
                    for (i, &wy) in row.weights.iter().enumerate() {
                        add_row(&mut acc, cols, img.row((row.start + i) as u32), wy);
                    }
                    for (sum, px) in acc.iter().zip(out.chunks_exact_mut(4)) {
                        let alpha = sum[3];
                        if alpha > 0.0 {
                            for c in 0..3 {
                                px[c] = (sum[c] / alpha + 0.5) as u8;
                            }
                            px[3] = (alpha + 0.5) as u8;
                        }
                    }
                }
            });
        }
    });
    out
}

/// Adds one source row, its colours multiplied by alpha, to the running sums.
fn add_row(acc: &mut [[f32; 4]], cols: &[Span], row: &[u8], wy: f32) {
    for (sum, col) in acc.iter_mut().zip(cols) {
        let src = &row[col.start * 4..];
        for (px, &wx) in src.chunks_exact(4).zip(&col.weights) {
            let a = px[3] as f32 * wx * wy;
            sum[0] += px[0] as f32 * a;
            sum[1] += px[1] as f32 * a;
            sum[2] += px[2] as f32 * a;
            sum[3] += a;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn averages_blocks_and_keeps_aspect() {
        let mut img = ImageData::filled(8, 4, [100, 0, 0, 255]);
        for y in 0..4 {
            for x in (0..8).step_by(2) {
                img.set_pixel(x, y, [200, 0, 0, 255]);
            }
        }
        let small = fit(img, Some(4));
        assert_eq!(small.size(), (4, 2));
        assert!(small.pixels.chunks_exact(4).all(|p| p == [150, 0, 0, 255]));
    }

    #[test]
    fn transparent_pixels_do_not_bleed_colour() {
        let mut img = ImageData::filled(2, 1, [255, 0, 0, 255]);
        img.set_pixel(1, 0, [0, 255, 0, 0]);
        assert_eq!(fit(img, Some(1)).pixel(0, 0), [255, 0, 0, 128]);
    }

    #[test]
    fn fractional_ratios_stay_exact_on_flat_colour() {
        let small = fit(ImageData::filled(1000, 333, [10, 200, 77, 255]), Some(301));
        assert_eq!(small.size(), (301, 100));
        assert!(small.pixels.chunks_exact(4).all(|p| p == [10, 200, 77, 255]));
        assert_eq!(fit(ImageData::new(5000, 1), Some(10)).size(), (10, 1));
        assert_eq!(fit(ImageData::new(5, 3), Some(10)).size(), (5, 3));
    }
}
