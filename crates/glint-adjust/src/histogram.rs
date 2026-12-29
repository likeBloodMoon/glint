use crate::BRIGHTNESS_RANGE;
use glint_core::{Adjustments, ImageData};

const MAX_SAMPLES: usize = 1_000_000;
/// Limits auto contrast to a 5x stretch, so near-flat images do not turn into amplified noise.
const MAX_AUTO_CONTRAST: f32 = 0.8;

/// Pixel counts per 8-bit level. Large images are sampled, so counts are relative.
#[derive(Clone, Debug, PartialEq)]
pub struct Histogram {
    pub r: [u32; 256],
    pub g: [u32; 256],
    pub b: [u32; 256],
    pub luma: [u32; 256],
}

impl Histogram {
    /// Highest bin over all channels, ignoring the clipped bins 0 and 255. Zero if only those are populated.
    pub fn peak(&self) -> u32 {
        [&self.r, &self.g, &self.b, &self.luma].into_iter().flat_map(|c| &c[1..255]).copied().max().unwrap_or(0)
    }

    /// `[r, g, b, luma]`.
    pub fn as_arrays(&self) -> [[u32; 256]; 4] {
        [self.r, self.g, self.b, self.luma]
    }
}

/// Histogram of at most about a million evenly spread pixels, skipping fully transparent ones.
pub fn histogram(img: &ImageData) -> Histogram {
    let mut h = Histogram { r: [0; 256], g: [0; 256], b: [0; 256], luma: [0; 256] };
    let step = sample_step(img.pixels.len() / 4, img.width as usize);
    for p in img.pixels.chunks_exact(4).step_by(step) {
        if p[3] == 0 {
            continue;
        }
        h.r[p[0] as usize] += 1;
        h.g[p[1] as usize] += 1;
        h.b[p[2] as usize] += 1;
        h.luma[luma(p[0], p[1], p[2]) as usize] += 1;
    }
    h
}

/// Brightness and contrast that stretch the 0.5%..99.5% luma range to full scale (exposure stays 0).
pub fn auto_contrast(img: &ImageData) -> Adjustments {
    let bins = histogram(img).luma;
    let total: u32 = bins.iter().sum();
    let skip = total / 200;
    let (Some(lo), Some(hi)) = (percentile(bins.iter(), skip), percentile(bins.iter().rev(), skip)) else {
        return Adjustments::default();
    };
    let hi = 255 - hi;
    if hi < lo + 2 {
        return Adjustments::default();
    }
    let (lo, range) = (lo as f32 / 255.0, (hi - lo) as f32 / 255.0);
    let contrast = (1.0 - range).min(MAX_AUTO_CONTRAST);
    let slope = 1.0 / (1.0 - contrast);
    // When the stretch is capped, the leftover headroom is split so dark images stay dark and bright ones bright.
    let headroom = (1.0 - range * slope).max(0.0);
    let target = if headroom > 0.0 { headroom * lo / (1.0 - range) } else { 0.0 };
    let offset = (target - 0.5) / slope + 0.5 - lo;
    Adjustments { brightness: (offset / BRIGHTNESS_RANGE).clamp(-1.0, 1.0), contrast, ..Adjustments::default() }
}

/// Index of the first bin at which more than `skip` pixels have been seen.
fn percentile<'a>(bins: impl Iterator<Item = &'a u32>, skip: u32) -> Option<usize> {
    let mut seen = 0;
    bins.enumerate().find_map(|(i, &n)| {
        seen += n;
        (seen > skip).then_some(i)
    })
}

/// Stride coprime to the width, so samples drift across columns instead of reading the same few.
fn sample_step(count: usize, width: usize) -> usize {
    let mut step = count.div_ceil(MAX_SAMPLES).max(1);
    while gcd(step, width.max(1)) != 1 {
        step += 1;
    }
    step
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

/// Rec. 709 weights in 16.16 fixed point.
fn luma(r: u8, g: u8, b: u8) -> u8 {
    ((r as u32 * 13_933 + g as u32 * 46_871 + b as u32 * 4_732 + 32_768) >> 16) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apply;

    fn ramp(lo: u8, hi: u8) -> ImageData {
        let mut img = ImageData::new((hi - lo) as u32 + 1, 8);
        for y in 0..img.height {
            for x in 0..img.width {
                let v = lo + x as u8;
                img.set_pixel(x, y, [v, v, v, 255]);
            }
        }
        img
    }

    fn extent(img: &ImageData) -> (u8, u8) {
        let greys = || img.pixels.iter().copied().step_by(4);
        (greys().min().unwrap(), greys().max().unwrap())
    }

    #[test]
    fn counts_known_image() {
        let mut img = ImageData::new(4, 1);
        img.set_pixel(0, 0, [255, 0, 0, 255]);
        img.set_pixel(1, 0, [10, 20, 30, 1]);
        img.set_pixel(2, 0, [10, 10, 10, 255]);
        img.set_pixel(3, 0, [77, 77, 77, 0]);
        let h = histogram(&img);
        assert_eq!((h.r[255], h.r[10], h.r[77]), (1, 2, 0));
        assert_eq!((h.g[0], h.g[20], h.g[10]), (1, 1, 1));
        assert_eq!((h.b[0], h.b[30], h.b[10]), (1, 1, 1));
        assert_eq!((h.luma[54], h.luma[19], h.luma[10]), (1, 1, 1));
        assert!(h.as_arrays().iter().all(|c| c.iter().sum::<u32>() == 3));
        assert_eq!(h.as_arrays()[3], h.luma);
        assert_eq!(h.peak(), 2);
    }

    #[test]
    fn peak_ignores_clipped_bins() {
        let mut img = ImageData::filled(10, 10, [0, 0, 0, 255]);
        assert_eq!(histogram(&img).peak(), 0);
        img.set_pixel(0, 0, [50, 50, 50, 255]);
        assert_eq!(histogram(&img).peak(), 1);
    }

    #[test]
    fn large_images_are_sampled_across_all_columns() {
        let mut img = ImageData::filled(2000, 1000, [0, 0, 0, 255]);
        for p in img.pixels.chunks_exact_mut(8) {
            p[4..7].fill(200);
        }
        let h = histogram(&img);
        let total: u32 = h.luma.iter().sum();
        assert!((500_000..=1_000_000).contains(&total));
        assert!(h.luma[0].abs_diff(h.luma[200]) <= 1);
    }

    #[test]
    fn auto_contrast_widens_a_flat_ramp() {
        let img = ramp(90, 160);
        let a = auto_contrast(&img);
        let (lo, hi) = extent(&apply(&img, &a));
        assert!(lo <= 3 && hi >= 252, "{lo}..{hi} from {a:?}");
    }

    #[test]
    fn auto_contrast_keeps_capped_images_in_place() {
        let dark = ramp(0, 12);
        assert_eq!(extent(&apply(&dark, &auto_contrast(&dark))), (0, 60));
        let bright = ramp(243, 255);
        assert_eq!(extent(&apply(&bright, &auto_contrast(&bright))), (195, 255));
    }

    #[test]
    fn auto_contrast_leaves_hopeless_or_perfect_images_alone() {
        let mut full_range = ImageData::filled(8, 8, [0, 0, 0, 255]);
        full_range.pixels[..128].fill(255);
        for img in [
            ImageData::new(0, 0),
            ImageData::new(8, 8),
            ImageData::filled(8, 8, [40, 40, 40, 255]),
            full_range,
        ] {
            assert!(auto_contrast(&img).is_identity(), "{img:?}");
        }
    }
}
