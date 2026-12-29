//! Colour adjustments and histograms.
//!
//! Exposure and temperature are gains in linear light (sRGB decoded); every later step works on the
//! sRGB-encoded value, so exposure +1 doubles a mid grey's linear intensity (encoded 64 becomes about 90).

mod histogram;

pub use histogram::{auto_contrast, histogram, Histogram};

use glint_core::{Adjustments, ImageData};

const LUMA: [f32; 3] = [0.2126, 0.7152, 0.0722];
const SEPIA: Matrix = [[0.393, 0.769, 0.189], [0.349, 0.686, 0.168], [0.272, 0.534, 0.131]];
const IDENTITY: Matrix = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// Encoded offset at brightness 1.0.
const BRIGHTNESS_RANGE: f32 = 0.5;
/// Keeps the contrast slope `1 / (1 - c)` finite.
const MAX_CONTRAST: f32 = 0.98;
/// Images below this many pixels are not worth spawning threads for.
const PIXELS_PER_THREAD: usize = 128 * 1024;

type Matrix = [[f32; 3]; 3];

/// Adjusted copy of `img`.
pub fn apply(img: &ImageData, a: &Adjustments) -> ImageData {
    let mut out = img.clone();
    apply_in_place(&mut out, a);
    out
}

/// Adjust `img` without reallocating. Alpha is untouched.
pub fn apply_in_place(img: &mut ImageData, a: &Adjustments) {
    let a = sanitized(a);
    if a.is_identity() {
        return;
    }
    let curves = curves(&a);
    match colour_matrix(&a) {
        None => {
            let luts = curves.map(|c| c.map(|v| to_u8(if a.invert { 255.0 - v } else { v })));
            for_each_chunk(&mut img.pixels, |px| map_channels(px, &luts));
        }
        Some(m) => {
            let flip = if a.invert { 255 } else { 0 };
            for_each_chunk(&mut img.pixels, |px| map_colours(px, &curves, &m, flip));
        }
    }
}

fn map_channels(pixels: &mut [u8], [r, g, b]: &[[u8; 256]; 3]) {
    for p in pixels.chunks_exact_mut(4) {
        p[0] = r[p[0] as usize];
        p[1] = g[p[1] as usize];
        p[2] = b[p[2] as usize];
    }
}

fn map_colours(pixels: &mut [u8], [r, g, b]: &[[f32; 256]; 3], m: &Matrix, flip: u8) {
    for p in pixels.chunks_exact_mut(4) {
        let c = [r[p[0] as usize], g[p[1] as usize], b[p[2] as usize]];
        for (out, row) in p.iter_mut().zip(m) {
            *out = to_u8(row[0] * c[0] + row[1] * c[1] + row[2] * c[2]) ^ flip;
        }
    }
}

fn for_each_chunk(pixels: &mut [u8], work: impl Fn(&mut [u8]) + Sync) {
    let count = pixels.len() / 4;
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let threads = cores.min(count / PIXELS_PER_THREAD);
    if threads < 2 {
        return work(pixels);
    }
    let work = &work;
    std::thread::scope(|s| {
        for chunk in pixels.chunks_mut(count.div_ceil(threads) * 4) {
            s.spawn(move || work(chunk));
        }
    });
}

/// Per-channel steps (exposure to gamma) as 0..=255 output for each input byte.
fn curves(a: &Adjustments) -> [[f32; 256]; 3] {
    let exposure = a.exposure.exp2();
    let warmth = (a.temperature * 0.5).exp2();
    let slope = contrast_slope(a.contrast);
    [exposure * warmth, exposure, exposure / warmth].map(|gain| {
        std::array::from_fn(|i| {
            let mut v = i as f32 / 255.0;
            if gain != 1.0 {
                v = encode(decode(v) * gain);
            }
            v += a.brightness * BRIGHTNESS_RANGE;
            v = ((v - 0.5) * slope + 0.5).clamp(0.0, 1.0);
            if a.gamma != 1.0 {
                v = v.powf(1.0 / a.gamma);
            }
            v * 255.0
        })
    })
}

/// Saturation, grayscale and sepia as one matrix, `None` when no cross-channel step is active.
fn colour_matrix(a: &Adjustments) -> Option<Matrix> {
    if a.saturation == 0.0 && !a.grayscale && !a.sepia {
        return None;
    }
    let s = if a.grayscale { 0.0 } else { 1.0 + a.saturation };
    let sat: Matrix = std::array::from_fn(|i| std::array::from_fn(|j| LUMA[j] * (1.0 - s) + IDENTITY[i][j] * s));
    if !a.sepia {
        return Some(sat);
    }
    Some(SEPIA.map(|row| std::array::from_fn(|j| (0..3).map(|k| row[k] * sat[k][j]).sum())))
}

fn contrast_slope(c: f32) -> f32 {
    if c > 0.0 {
        1.0 / (1.0 - c.min(MAX_CONTRAST))
    } else {
        1.0 + c
    }
}

fn sanitized(a: &Adjustments) -> Adjustments {
    let unit = |v: f32| if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 };
    Adjustments {
        exposure: if a.exposure.is_finite() { a.exposure.clamp(-2.0, 2.0) } else { 0.0 },
        brightness: unit(a.brightness),
        contrast: unit(a.contrast),
        saturation: unit(a.saturation),
        temperature: unit(a.temperature),
        gamma: if a.gamma.is_finite() { a.gamma.clamp(0.2, 3.0) } else { 1.0 },
        ..*a
    }
}

fn to_u8(v: f32) -> u8 {
    (v + 0.5) as u8
}

fn decode(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn encode(v: f32) -> f32 {
    if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Varied colours and alphas; every byte value appears in every channel.
    fn sample(w: u32, h: u32) -> ImageData {
        let mut img = ImageData::new(w, h);
        for (i, p) in img.pixels.chunks_exact_mut(4).enumerate() {
            p.copy_from_slice(&[i as u8, (i * 7 + 3) as u8, (i * 13 + 90) as u8, (i * 5) as u8]);
        }
        img
    }

    fn one(rgb: [u8; 3], a: Adjustments) -> [u8; 3] {
        let p = apply(&ImageData::filled(1, 1, [rgb[0], rgb[1], rgb[2], 255]), &a).pixel(0, 0);
        [p[0], p[1], p[2]]
    }

    fn neutral() -> Adjustments {
        Adjustments::default()
    }

    #[test]
    fn identity_is_exact() {
        let img = sample(64, 64);
        assert_eq!(apply(&img, &neutral()), img);
        let curves = curves(&neutral());
        assert!(curves.iter().all(|c| c.iter().enumerate().all(|(i, &v)| to_u8(v) as usize == i)));
    }

    #[test]
    fn non_finite_parameters_are_neutral() {
        let img = sample(16, 16);
        let a = Adjustments { exposure: f32::NAN, contrast: f32::INFINITY, gamma: f32::NAN, ..neutral() };
        assert_eq!(apply(&img, &a), img);
    }

    #[test]
    fn invert_twice_is_identity() {
        let img = sample(64, 64);
        let a = Adjustments { invert: true, ..neutral() };
        let once = apply(&img, &a);
        assert_eq!(once.pixel(0, 0), [255, 252, 165, 0]);
        assert_eq!(apply(&once, &a), img);
    }

    #[test]
    fn invert_runs_last() {
        let sepia = one([90, 120, 200], Adjustments { sepia: true, ..neutral() });
        let both = one([90, 120, 200], Adjustments { sepia: true, invert: true, ..neutral() });
        assert_eq!(both, sepia.map(|v| 255 - v));
    }

    #[test]
    fn grayscale_uses_rec709_and_matches_zero_saturation() {
        let img = sample(64, 64);
        let grey = apply(&img, &Adjustments { grayscale: true, ..neutral() });
        assert!(grey.pixels.chunks_exact(4).all(|p| p[0] == p[1] && p[1] == p[2]));
        assert_eq!(grey, apply(&img, &Adjustments { saturation: -1.0, ..neutral() }));
        let a = Adjustments { grayscale: true, ..neutral() };
        assert_eq!(one([255, 0, 0], a), [54; 3]);
        assert_eq!(one([0, 255, 0], a), [182; 3]);
        assert_eq!(one([0, 0, 255], a), [18; 3]);
        assert_eq!(one([255; 3], a), [255; 3]);
    }

    #[test]
    fn saturation_leaves_greys_alone() {
        for v in 0..=255 {
            assert_eq!(one([v; 3], Adjustments { saturation: 1.0, ..neutral() }), [v; 3]);
        }
    }

    #[test]
    fn one_stop_doubles_linear_light() {
        let a = Adjustments { exposure: 1.0, ..neutral() };
        for v in [64u8, 100, 128, 160] {
            let out = one([v; 3], a)[0];
            let ratio = decode(out as f32 / 255.0) / decode(v as f32 / 255.0);
            assert!((ratio - 2.0).abs() < 0.05, "{v} -> {out}: {ratio}");
        }
        assert_eq!(one([0, 128, 255], a)[0], 0);
        assert_eq!(one([0, 128, 255], a)[2], 255);
    }

    #[test]
    fn sliders_move_the_expected_way() {
        let warm = one([128; 3], Adjustments { temperature: 0.5, ..neutral() });
        assert!(warm[0] > 128 && warm[1] == 128 && warm[2] < 128);
        assert!(one([128; 3], Adjustments { brightness: 0.2, ..neutral() })[0] > 128);
        assert!(one([128; 3], Adjustments { gamma: 2.0, ..neutral() })[0] > 128);
        let c = one([64, 128, 192], Adjustments { contrast: 0.3, ..neutral() });
        assert!(c[0] < 64 && c[2] > 192);
        assert_eq!(one([0, 90, 255], Adjustments { contrast: -1.0, ..neutral() }), [128; 3]);
        assert_eq!(one([20, 90, 235], Adjustments { contrast: 1.0, ..neutral() }), [0, 0, 255]);
    }

    #[test]
    fn alpha_is_preserved() {
        let img = sample(64, 64);
        let a = Adjustments {
            exposure: 1.0,
            brightness: -0.2,
            contrast: 0.4,
            saturation: 0.5,
            temperature: -0.7,
            gamma: 1.4,
            invert: true,
            ..neutral()
        };
        for a in [a, Adjustments { saturation: 0.0, ..a }, Adjustments { sepia: true, ..a }] {
            let out = apply(&img, &a);
            assert_ne!(out, img);
            assert!(out.pixels.iter().skip(3).step_by(4).eq(img.pixels.iter().skip(3).step_by(4)));
        }
    }

    #[test]
    fn threaded_matches_single_threaded() {
        let img = sample(1031, 701);
        let a = Adjustments { exposure: 0.5, saturation: 0.3, ..neutral() };
        let mut expected = img.clone();
        map_colours(&mut expected.pixels, &curves(&a), &colour_matrix(&a).unwrap(), 0);
        assert_eq!(apply(&img, &a), expected);
    }

    #[test]
    fn empty_image_is_fine() {
        let a = Adjustments { sepia: true, ..neutral() };
        assert!(apply(&ImageData::new(0, 5), &a).is_empty());
    }
}
