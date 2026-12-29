//! Colour management: tells what an embedded ICC profile means and converts pixels from it to sRGB.

use moxcms::{
    ColorProfile, DataColorSpace, Layout, LocalizableString, ParsingOptions, ProfileClass, ProfileText,
    RenderingIntent, ToneReprCurve, Transform8BitExecutor, TransformOptions, Xyzd,
};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

const MAX_PROFILE_BYTES: usize = 16 << 20;
const MAX_NAME_CHARS: usize = 80;
const MIN_PARALLEL_BYTES: usize = 1 << 20;
/// Bytes converted at a time through a stack copy, small enough to stay in the L1 cache.
const BLOCK: usize = 8 << 10;

/// sRGB red, green and blue in the D50 profile connection space, as in the usual sRGB profiles.
const SRGB_D50: [[f64; 3]; 3] =
    [[0.43607, 0.22249, 0.01392], [0.38515, 0.71687, 0.09708], [0.14307, 0.06061, 0.71410]];
/// The same without chromatic adaptation, which some old writers forgot.
const SRGB_D65: [[f64; 3]; 3] =
    [[0.41239, 0.21264, 0.01933], [0.35758, 0.71517, 0.11919], [0.18048, 0.07219, 0.95053]];
const ADOBE_RGB_D50: [[f64; 3]; 3] =
    [[0.60974, 0.31111, 0.01947], [0.20528, 0.62567, 0.06087], [0.14919, 0.06322, 0.74457]];
const COLORANT_TOLERANCE: f64 = 0.006;
/// How far, in 8-bit levels, a tone curve may stray from the sRGB one and still count as it.
const CURVE_TOLERANCE: f32 = 2.5;

const COLOUR_TAGS: &[&[u8; 4]] =
    &[b"rXYZ", b"gXYZ", b"bXYZ", b"rTRC", b"gTRC", b"bTRC", b"A2B0", b"A2B1"];
const MAX_TRANSLATIONS: u32 = 256;

/// What an embedded profile means for display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileKind {
    /// Pixels can be shown as they are.
    Srgb,
    /// Pixels need [`to_srgb`].
    OtherRgb,
    /// Grey, CMYK, Lab, damaged, or a type Glint does not convert.
    Unusable,
}

/// Classifies a profile by its colours and tone curves, without building a transform.
pub fn classify(icc: &[u8]) -> ProfileKind {
    if !is_rgb(icc) {
        return ProfileKind::Unusable;
    }
    guarded(|| parse(icc, COLOUR_TAGS).map(|p| kind(&p, icc))).unwrap_or(ProfileKind::Unusable)
}

/// Converts tightly packed RGBA8 pixels (alpha untouched) from the profile to sRGB in place, on all cores.
/// Returns false and leaves the pixels alone when the profile is sRGB already or cannot be used.
pub fn to_srgb(rgba: &mut [u8], icc: &[u8]) -> bool {
    if rgba.is_empty() || rgba.len() % 4 != 0 || !is_rgb(icc) {
        return false;
    }
    let Some(transform) = cached_transform(icc) else { return false };
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let threads = if rgba.len() < MIN_PARALLEL_BYTES { 1 } else { cores };
    guarded(|| convert(rgba, &*transform, threads)).is_some()
}

/// Short human name of the profile for an info panel, such as "Display P3".
pub fn profile_name(icc: &[u8]) -> Option<String> {
    if icc.len() > MAX_PROFILE_BYTES || !has_sane_name(icc) {
        return None;
    }
    guarded(|| parse(icc, &[b"desc"]).and_then(|p| name(&p)))
}

/// The Adobe RGB (1998) profile, for files that only claim that colour space in their metadata.
pub fn adobe_rgb() -> &'static [u8] {
    static ICC: OnceLock<Vec<u8>> = OnceLock::new();
    ICC.get_or_init(|| {
        let mut profile = ColorProfile::new_adobe_rgb();
        set_colorants(&mut profile, ADOBE_RGB_D50);
        profile.description = Some(ProfileText::Localizable(vec![LocalizableString::new(
            "en".into(),
            "US".into(),
            "Adobe RGB (1998)".into(),
        )]));
        guarded(|| profile.encode().ok()).unwrap_or_default()
    })
}

/// Hostile profiles must not take the viewer down, whatever the parser makes of them.
fn guarded<T>(f: impl FnOnce() -> Option<T>) -> Option<T> {
    catch_unwind(AssertUnwindSafe(f)).ok().flatten()
}

fn is_rgb(icc: &[u8]) -> bool {
    icc.len() <= MAX_PROFILE_BYTES && icc.get(16..20) == Some(b"RGB ")
}

/// Reads only the wanted tags, once each. Damage elsewhere then does no harm, and neither do tags built to
/// expand into gigabytes.
fn parse(icc: &[u8], wanted: &[&[u8; 4]]) -> Option<ColorProfile> {
    let mut icc = icc.to_vec();
    let count = u32::from_be_bytes(icc.get(128..132)?.try_into().ok()?) as usize;
    let mut seen = Vec::with_capacity(wanted.len());
    for tag in icc.get_mut(132..)?.chunks_exact_mut(12).take(count) {
        match wanted.iter().find(|w| tag.starts_with(&w[..])) {
            Some(w) if !seen.contains(w) => seen.push(w),
            _ => tag[..4].fill(0),
        }
    }
    let options = ParsingOptions { max_profile_size: MAX_PROFILE_BYTES + 1, ..Default::default() };
    ColorProfile::new_from_slice_with_options(&icc, options).ok()
}

/// False for a name with so many translations that reading them all could exhaust the memory.
fn has_sane_name(icc: &[u8]) -> bool {
    let be32 = |at: usize| Some(u32::from_be_bytes(icc.get(at..at.checked_add(4)?)?.try_into().ok()?));
    let Some(count) = be32(128) else { return false };
    let mut tags = icc[132..].chunks_exact(12).take(count as usize);
    let Some(at) = tags.position(|t| t.starts_with(b"desc")).and_then(|i| be32(136 + i * 12)) else { return false };
    let at = at as usize;
    be32(at) != Some(u32::from_be_bytes(*b"mluc")) || be32(at + 8).is_some_and(|n| n <= MAX_TRANSLATIONS)
}

fn name(profile: &ColorProfile) -> Option<String> {
    let text = match profile.description.as_ref()? {
        ProfileText::PlainString(s) => s,
        ProfileText::Localizable(all) => &all.iter().find(|s| s.language == "en").or(all.first())?.value,
        ProfileText::Description(d) if d.ascii_string.trim().is_empty() => &d.unicode_string,
        ProfileText::Description(d) => &d.ascii_string,
    };
    let text: String = text.chars().take_while(|&c| c != '\0').filter(|c| !c.is_control()).collect();
    let text: String = text.trim().chars().take(MAX_NAME_CHARS).collect();
    (!text.is_empty()).then_some(text)
}

fn colorants(p: &ColorProfile) -> [[f64; 3]; 3] {
    [p.red_colorant, p.green_colorant, p.blue_colorant].map(|c| [c.x, c.y, c.z])
}

fn set_colorants(p: &mut ColorProfile, rgb: [[f64; 3]; 3]) {
    let [r, g, b] = rgb.map(|[x, y, z]| Xyzd { x, y, z });
    (p.red_colorant, p.green_colorant, p.blue_colorant) = (r, g, b);
}

fn kind(p: &ColorProfile, icc: &[u8]) -> ProfileKind {
    let class = matches!(
        p.profile_class,
        ProfileClass::InputDevice | ProfileClass::DisplayDevice | ProfileClass::OutputDevice | ProfileClass::ColorSpace
    );
    if !class || p.color_space != DataColorSpace::Rgb {
        return ProfileKind::Unusable;
    }
    if is_usable_matrix(p) {
        return if is_srgb_matrix(p) { ProfileKind::Srgb } else { ProfileKind::OtherRgb };
    }
    if intent(p).is_none() || !matches!(p.pcs, DataColorSpace::Xyz | DataColorSpace::Lab) {
        return ProfileKind::Unusable;
    }
    // The ICC's own table-based sRGB profiles re-render for print; on a screen their pixels are plain sRGB.
    if profile_name(icc).is_some_and(|n| n.starts_with("sRGB")) { ProfileKind::Srgb } else { ProfileKind::OtherRgb }
}

/// Three curves and three independent primaries that add up to a white of about full brightness.
fn is_usable_matrix(p: &ColorProfile) -> bool {
    let white: f64 = colorants(p).iter().map(|c| c[1]).sum();
    p.pcs == DataColorSpace::Xyz
        && p.is_matrix_shaper()
        && (0.5..1.5).contains(&white)
        && p.profile_volume().is_some_and(|v| v.is_finite() && v.abs() > 1e-4)
}

/// The table to convert with, relative colorimetric when there is a choice. `None` without tables.
fn intent(p: &ColorProfile) -> Option<RenderingIntent> {
    if p.lut_a_to_b_colorimetric.is_some() {
        return Some(RenderingIntent::RelativeColorimetric);
    }
    p.lut_a_to_b_perceptual.is_some().then_some(RenderingIntent::Perceptual)
}

fn is_srgb_matrix(p: &ColorProfile) -> bool {
    let ours = colorants(p);
    let near = |want: [[f64; 3]; 3]| {
        ours.iter().flatten().zip(want.iter().flatten()).all(|(a, b)| (a - b).abs() < COLORANT_TOLERANCE)
    };
    (near(SRGB_D50) || near(SRGB_D65))
        && [&p.red_trc, &p.green_trc, &p.blue_trc].into_iter().all(|c| c.as_ref().is_some_and(is_srgb_curve))
}

fn is_srgb_curve(curve: &ToneReprCurve) -> bool {
    let Ok(curve) = curve.make_linear_evaluator() else { return false };
    (0..=255u8).step_by(5).all(|level| {
        let level = f32::from(level);
        let linear = curve.evaluate_value(level / 255.0).clamp(0.0, 1.0);
        let encoded = if linear <= 0.003_130_8 { linear * 12.92 } else { 1.055 * linear.powf(1.0 / 2.4) - 0.055 };
        (encoded * 255.0 - level).abs() <= CURVE_TOLERANCE
    })
}

type Transform = Arc<Transform8BitExecutor>;

/// The transform for `icc`, or `None` if it needs none or has none. Pictures of one folder mostly share a
/// profile, so the last answer is kept.
fn cached_transform(icc: &[u8]) -> Option<Transform> {
    static LAST: Mutex<Option<(Vec<u8>, Option<Transform>)>> = Mutex::new(None);
    if let Some((key, transform)) = &*LAST.lock().unwrap_or_else(PoisonError::into_inner) {
        if key == icc {
            return transform.clone();
        }
    }
    let transform = guarded(|| build_transform(icc));
    *LAST.lock().unwrap_or_else(PoisonError::into_inner) = Some((icc.to_vec(), transform.clone()));
    transform
}

fn build_transform(icc: &[u8]) -> Option<Transform> {
    let source = parse(icc, COLOUR_TAGS)?;
    if kind(&source, icc) != ProfileKind::OtherRgb {
        return None;
    }
    let intent = intent(&source);
    let mut srgb = ColorProfile::new_srgb();
    set_colorants(&mut srgb, SRGB_D50);
    let options = TransformOptions {
        rendering_intent: intent.unwrap_or(RenderingIntent::RelativeColorimetric),
        // The curves in the profile are what other viewers follow; the CICP tag may promise HDR.
        allow_use_cicp_transfer: false,
        ..Default::default()
    };
    let transform = source.create_transform_8bit(Layout::Rgba, &srgb, Layout::Rgba, options).ok()?;
    // Fails here, before any pixel of a picture has been changed.
    transform.transform(&[128; 36], &mut [0; 36]).ok()?;
    Some(transform)
}

/// `None` if any part failed.
fn convert(rgba: &mut [u8], transform: &Transform8BitExecutor, threads: usize) -> Option<()> {
    let run = |band: &mut [u8]| {
        let mut copy = [0u8; BLOCK];
        band.chunks_mut(BLOCK).try_for_each(|block| {
            let source = &mut copy[..block.len()];
            source.copy_from_slice(block);
            transform.transform(source, block).ok()
        })
    };
    if threads < 2 {
        return run(rgba);
    }
    let band = (rgba.len() / 4).div_ceil(threads) * 4;
    std::thread::scope(|s| {
        let workers: Vec<_> = rgba.chunks_mut(band).map(|band| s.spawn(|| run(band))).collect();
        // Every worker is joined, even after a failure.
        workers.into_iter().map(|w| w.join().ok().flatten()).fold(Some(()), Option::and)
    })
}

#[cfg(test)]
mod tests;
