use crate::threads_for;
use glint_core::{GlintError, ImageData, Orientation, Result, Rotation};

const TILE: usize = 32;

/// Rotate by clockwise quarter turns.
pub fn rotate(img: &ImageData, r: Rotation) -> ImageData {
    match r {
        Rotation::R0 => img.clone(),
        Rotation::R90 => swap_axes(img, false, true),
        Rotation::R180 => mirror(img, true, true),
        Rotation::R270 => swap_axes(img, true, false),
    }
}

/// Mirror left to right.
pub fn flip_h(img: &ImageData) -> ImageData {
    mirror(img, true, false)
}

/// Mirror top to bottom.
pub fn flip_v(img: &ImageData) -> ImageData {
    mirror(img, false, true)
}

/// Turn pixels stored with EXIF orientation `o` upright. `Normal` returns `img` untouched.
pub fn apply_orientation(img: ImageData, o: Orientation) -> ImageData {
    match o {
        Orientation::Normal => img,
        Orientation::FlipH => flip_h(&img),
        Orientation::Rotate180 => rotate(&img, Rotation::R180),
        Orientation::FlipV => flip_v(&img),
        Orientation::Transpose => swap_axes(&img, false, false),
        Orientation::Rotate90 => rotate(&img, Rotation::R90),
        Orientation::Transverse => swap_axes(&img, true, true),
        Orientation::Rotate270 => rotate(&img, Rotation::R270),
    }
}

/// Copy out a rectangle. Fails if it is empty or not fully inside the image.
pub fn crop(img: &ImageData, x: u32, y: u32, width: u32, height: u32) -> Result<ImageData> {
    let inside = |start: u32, len: u32, max: u32| len > 0 && start.checked_add(len).is_some_and(|end| end <= max);
    if !inside(x, width, img.width) || !inside(y, height, img.height) {
        return Err(GlintError::invalid(format!(
            "crop {width}x{height} at {x},{y} does not fit in a {}x{} image",
            img.width, img.height
        )));
    }
    let (left, len) = (x as usize * 4, width as usize * 4);
    let mut pixels = Vec::with_capacity(len * height as usize);
    for row in img.pixels.chunks_exact(img.width as usize * 4).skip(y as usize).take(height as usize) {
        pixels.extend_from_slice(&row[left..left + len]);
    }
    ImageData::from_rgba(width, height, pixels)
}

fn mirror(img: &ImageData, flip_x: bool, flip_y: bool) -> ImageData {
    let (w, h) = (img.width as usize, img.height as usize);
    let src = img.pixels.as_chunks::<4>().0;
    build(img.width, img.height, |y0, band| {
        for (i, out) in band.chunks_exact_mut(w).enumerate() {
            let y = if flip_y { h - 1 - (y0 + i) } else { y0 + i };
            let row = &src[y * w..(y + 1) * w];
            if flip_x {
                for (d, s) in out.iter_mut().zip(row.iter().rev()) {
                    *d = *s;
                }
            } else {
                out.copy_from_slice(row);
            }
        }
    })
}

/// Transpose, reading the source columns (`flip_x`) and/or rows (`flip_y`) backwards.
/// Works in square tiles so the strided source reads stay in cache.
fn swap_axes(img: &ImageData, flip_x: bool, flip_y: bool) -> ImageData {
    let (sw, sh) = (img.width as usize, img.height as usize);
    let src = img.pixels.as_chunks::<4>().0;
    build(img.height, img.width, |y0, band| {
        for (t, tile_rows) in band.chunks_mut(sh * TILE).enumerate() {
            for x0 in (0..sh).step_by(TILE) {
                let x1 = (x0 + TILE).min(sh);
                for (i, out) in tile_rows.chunks_exact_mut(sh).enumerate() {
                    let y = y0 + t * TILE + i;
                    let col = if flip_x { sw - 1 - y } else { y };
                    for (x, d) in (x0..x1).zip(&mut out[x0..x1]) {
                        let row = if flip_y { sh - 1 - x } else { x };
                        *d = src[row * sw + col];
                    }
                }
            }
        }
    })
}

/// Allocate a `width` x `height` image and fill it in bands of whole rows, one per thread.
/// `fill` gets the band's first row number and its pixels.
fn build(width: u32, height: u32, fill: impl Fn(usize, &mut [[u8; 4]]) + Sync) -> ImageData {
    let mut out = ImageData::new(width, height);
    if out.is_empty() {
        return out;
    }
    let (w, h) = (width as usize, height as usize);
    let dst = out.pixels.as_chunks_mut::<4>().0;
    let threads = threads_for(w * h);
    if threads == 1 {
        fill(0, dst);
        return out;
    }
    let rows = h.div_ceil(threads);
    std::thread::scope(|s| {
        for (i, band) in dst.chunks_mut(rows * w).enumerate() {
            let fill = &fill;
            s.spawn(move || fill(i * rows, band));
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(v: u8) -> [u8; 4] {
        [v, v.wrapping_mul(3), 255 - v, v ^ 0x55]
    }

    fn image(width: u32, values: &[u8]) -> ImageData {
        let pixels = values.iter().flat_map(|&v| px(v)).collect();
        ImageData::from_rgba(width, values.len() as u32 / width, pixels).unwrap()
    }

    /// 2 wide, 3 high: 1 2 / 3 4 / 5 6.
    fn sample() -> ImageData {
        image(2, &[1, 2, 3, 4, 5, 6])
    }

    fn noise(width: u32, height: u32) -> ImageData {
        let pixels = (0..width * height).flat_map(|i| i.wrapping_mul(0x9E37_79B1).to_le_bytes()).collect();
        ImageData::from_rgba(width, height, pixels).unwrap()
    }

    #[test]
    fn rotate_known_pattern() {
        assert_eq!(rotate(&sample(), Rotation::R0), sample());
        assert_eq!(rotate(&sample(), Rotation::R90), image(3, &[5, 3, 1, 6, 4, 2]));
        assert_eq!(rotate(&sample(), Rotation::R180), image(2, &[6, 5, 4, 3, 2, 1]));
        assert_eq!(rotate(&sample(), Rotation::R270), image(3, &[2, 4, 6, 1, 3, 5]));
    }

    #[test]
    fn flips() {
        assert_eq!(flip_h(&sample()), image(2, &[2, 1, 4, 3, 6, 5]));
        assert_eq!(flip_v(&sample()), image(2, &[5, 6, 3, 4, 1, 2]));
    }

    #[test]
    fn four_rotations_are_identity_across_tile_edges() {
        for (w, h) in [(1, 1), (1, 70), (70, 1), (32, 64), (33, 65), (100, 31)] {
            let img = noise(w, h);
            let once = rotate(&img, Rotation::R90);
            assert_eq!(once.size(), (h, w));
            assert_eq!(rotate(&once, Rotation::R90), rotate(&img, Rotation::R180));
            assert_eq!(rotate(&once, Rotation::R270), img);
            assert_eq!((0..4).fold(img.clone(), |i, _| rotate(&i, Rotation::R90)), img);
        }
    }

    #[test]
    fn every_orientation() {
        let cases: [(u32, u32, &[u8]); 8] = [
            (1, 2, &[1, 2, 3, 4, 5, 6]),
            (2, 2, &[2, 1, 4, 3, 6, 5]),
            (3, 2, &[6, 5, 4, 3, 2, 1]),
            (4, 2, &[5, 6, 3, 4, 1, 2]),
            (5, 3, &[1, 3, 5, 2, 4, 6]),
            (6, 3, &[5, 3, 1, 6, 4, 2]),
            (7, 3, &[6, 4, 2, 5, 3, 1]),
            (8, 3, &[2, 4, 6, 1, 3, 5]),
        ];
        for (exif, width, expected) in cases {
            let got = apply_orientation(sample(), Orientation::from_exif(exif));
            assert_eq!(got.pixels, image(width, expected).pixels, "exif {exif}");
            assert_eq!(got.width, width, "exif {exif}");
        }
    }

    #[test]
    fn threaded_path_matches_pixel_formula() {
        let (w, h) = (2311, 1801);
        assert!((w * h) as usize >= crate::PARALLEL_PIXELS);
        let img = noise(w, h);
        let (r90, r270) = (rotate(&img, Rotation::R90), rotate(&img, Rotation::R270));
        let (fh, r180) = (flip_h(&img), rotate(&img, Rotation::R180));
        for y in (0..h).step_by(7).chain([h - 1]) {
            for x in (0..w).step_by(11).chain([w - 1]) {
                let p = img.pixel(x, y);
                assert_eq!(r90.pixel(h - 1 - y, x), p);
                assert_eq!(r270.pixel(y, w - 1 - x), p);
                assert_eq!(fh.pixel(w - 1 - x, y), p);
                assert_eq!(r180.pixel(w - 1 - x, h - 1 - y), p);
            }
        }
    }

    #[test]
    fn empty_images_do_not_panic() {
        let img = ImageData::new(0, 5);
        assert_eq!(rotate(&img, Rotation::R90).size(), (5, 0));
        assert_eq!(flip_h(&img).size(), (0, 5));
        assert!(crop(&img, 0, 0, 1, 1).is_err());
    }

    #[test]
    fn crop_bounds() {
        assert_eq!(crop(&sample(), 1, 1, 1, 2).unwrap(), image(1, &[4, 6]));
        assert_eq!(crop(&sample(), 0, 0, 2, 3).unwrap(), sample());
        for (x, y, w, h) in [(0, 0, 0, 1), (0, 0, 1, 0), (1, 0, 2, 1), (0, 3, 1, 1), (u32::MAX, 0, 2, 1)] {
            assert!(matches!(crop(&sample(), x, y, w, h), Err(GlintError::Invalid(_))));
        }
    }
}
