use super::*;
use moxcms::curve_from_gamma;

type Mat = [[f64; 3]; 3];

const P3: [f64; 6] = [0.680, 0.320, 0.265, 0.690, 0.150, 0.060];
const ADOBE: [f64; 6] = [0.640, 0.330, 0.210, 0.710, 0.150, 0.060];
const REC2020: [f64; 6] = [0.708, 0.292, 0.170, 0.797, 0.131, 0.046];
const REC709: [f64; 6] = [0.640, 0.330, 0.300, 0.600, 0.150, 0.060];
const D65: [f64; 3] = [0.3127 / 0.3290, 1.0, (1.0 - 0.3127 - 0.3290) / 0.3290];

fn mul(m: Mat, v: [f64; 3]) -> [f64; 3] {
    m.map(|r| r[0] * v[0] + r[1] * v[1] + r[2] * v[2])
}

fn inverse(m: Mat) -> Mat {
    let co = |r: usize, c: usize| {
        let at = |i: usize, j: usize| m[(r + i) % 3][(c + j) % 3];
        at(1, 1) * at(2, 2) - at(1, 2) * at(2, 1)
    };
    let det = (0..3).map(|c| m[0][c] * co(0, c)).sum::<f64>();
    std::array::from_fn(|r| std::array::from_fn(|c| co(c, r) / det))
}

/// Linear RGB to XYZ from chromaticities and a D65 white.
fn rgb_to_xyz(p: [f64; 6]) -> Mat {
    let column = |i: usize| [p[i] / p[i + 1], 1.0, (1.0 - p[i] - p[i + 1]) / p[i + 1]];
    let c = [column(0), column(2), column(4)];
    let m: Mat = std::array::from_fn(|r| std::array::from_fn(|k| c[k][r]));
    let s = mul(inverse(m), D65);
    m.map(|row| std::array::from_fn(|k| row[k] * s[k]))
}

fn srgb_decode(v: f64) -> f64 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

fn srgb_encode(v: f64) -> f64 {
    if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

fn gamma22(v: f64) -> f64 {
    v.powf(563.0 / 256.0)
}

fn expected(rgb: [u8; 3], primaries: [f64; 6], decode: fn(f64) -> f64) -> [u8; 3] {
    let xyz = mul(rgb_to_xyz(primaries), rgb.map(|v| decode(f64::from(v) / 255.0)));
    mul(inverse(rgb_to_xyz(REC709)), xyz).map(|v| (srgb_encode(v.clamp(0.0, 1.0)) * 255.0).round() as u8)
}

fn icc(profile: ColorProfile) -> Vec<u8> {
    profile.encode().unwrap()
}

fn one(rgb: [u8; 3], icc: &[u8]) -> [u8; 3] {
    let mut px = [rgb[0], rgb[1], rgb[2], 77];
    assert!(to_srgb(&mut px, icc));
    assert_eq!(px[3], 77);
    [px[0], px[1], px[2]]
}

fn off(a: [u8; 3], b: [u8; 3]) -> u8 {
    a.iter().zip(b).map(|(a, b)| a.abs_diff(b)).max().unwrap()
}

fn with_curve(mut p: ColorProfile, curve: ToneReprCurve) -> ColorProfile {
    p.red_trc = Some(curve.clone());
    p.green_trc = Some(curve.clone());
    p.blue_trc = Some(curve);
    p
}

fn srgb_table(n: usize) -> ToneReprCurve {
    let at = |i: usize| (srgb_decode(i as f64 / (n - 1) as f64) * 65535.0).round() as u16;
    ToneReprCurve::Lut((0..n).map(at).collect())
}

/// Hand-written v2 matrix profile, the layout of the classic HP and "c2" sRGB profiles.
fn v2_profile(name: &str, colorants: Mat, curve: &[u16]) -> Vec<u8> {
    let mut tags: Vec<([u8; 4], Vec<u8>)> = Vec::new();
    let mut desc = b"desc\0\0\0\0".to_vec();
    desc.extend((name.len() as u32 + 1).to_be_bytes());
    desc.extend(name.as_bytes());
    desc.extend([0; 1 + 8 + 3 + 67]);
    tags.push((*b"desc", desc));
    for (sig, xyz) in [*b"rXYZ", *b"gXYZ", *b"bXYZ"].into_iter().zip(colorants) {
        let mut data = b"XYZ \0\0\0\0".to_vec();
        data.extend(xyz.iter().flat_map(|v| ((v * 65536.0).round() as i32).to_be_bytes()));
        tags.push((sig, data));
    }
    let mut curv = b"curv\0\0\0\0".to_vec();
    curv.extend((curve.len() as u32).to_be_bytes());
    curv.extend(curve.iter().flat_map(|v| v.to_be_bytes()));
    for sig in [*b"rTRC", *b"gTRC", *b"bTRC"] {
        tags.push((sig, curv.clone()));
    }

    let mut out = vec![0u8; 128];
    out[8..12].copy_from_slice(&[2, 0x10, 0, 0]);
    out[12..24].copy_from_slice(b"mntrRGB XYZ ");
    out[24..36].copy_from_slice(&[7, 0xce, 0, 2, 0, 9, 0, 6, 0, 49, 0, 0]);
    out[36..40].copy_from_slice(b"acsp");
    for (at, v) in [(68, 0.9642f64), (72, 1.0), (76, 0.8249)] {
        out[at..at + 4].copy_from_slice(&((v * 65536.0).round() as i32).to_be_bytes());
    }
    out.extend((tags.len() as u32).to_be_bytes());
    let mut at = out.len() + tags.len() * 12;
    for (sig, data) in &tags {
        out.extend(sig);
        out.extend((at as u32).to_be_bytes());
        out.extend((data.len() as u32).to_be_bytes());
        at += data.len().next_multiple_of(4);
    }
    for (_, mut data) in tags {
        data.resize(data.len().next_multiple_of(4), 0);
        out.extend(data);
    }
    let len = out.len() as u32;
    out[..4].copy_from_slice(&len.to_be_bytes());
    out
}

fn table(n: usize) -> Vec<u16> {
    match srgb_table(n) {
        ToneReprCurve::Lut(t) => t,
        ToneReprCurve::Parametric(_) => unreachable!(),
    }
}

#[test]
fn wide_gamut_profiles_are_not_srgb() {
    for (profile, name) in [
        (ColorProfile::new_display_p3(), "Display P3"),
        (ColorProfile::new_adobe_rgb(), "Adobe RGB 1998"),
        (ColorProfile::new_bt2020(), "Rec.2020"),
        (ColorProfile::new_pro_photo_rgb(), "ProPhoto RGB"),
    ] {
        let bytes = icc(profile);
        assert_eq!(classify(&bytes), ProfileKind::OtherRgb, "{name}");
        assert!(profile_name(&bytes).is_some(), "{name}");
    }
    assert_eq!(profile_name(&icc(ColorProfile::new_display_p3())).as_deref(), Some("Display P3"));
    assert_eq!(classify(adobe_rgb()), ProfileKind::OtherRgb);
    assert_eq!(profile_name(adobe_rgb()).as_deref(), Some("Adobe RGB (1998)"));
    let gamma22 = with_curve(ColorProfile::new_srgb(), curve_from_gamma(1.8));
    assert_eq!(classify(&icc(gamma22)), ProfileKind::OtherRgb, "sRGB primaries, other curve");
}

#[test]
fn srgb_variants_are_recognised() {
    let hp = [[0.4361, 0.2225, 0.0139], [0.3851, 0.7169, 0.0971], [0.1431, 0.0606, 0.7141]];
    // Coarse table as in the tiny profiles web services embed.
    let tiny = v2_profile("c2", hp, &table(26));
    let classic = v2_profile("sRGB IEC61966-2.1", hp, &table(1024));
    let unnamed = v2_profile("", hp, &table(4096));
    let unadapted = v2_profile("sRGB", SRGB_D65, &table(1024));
    let v4 = icc(ColorProfile::new_srgb());
    let v4_table = icc(with_curve(ColorProfile::new_srgb(), srgb_table(1024)));
    let mut no_cicp = ColorProfile::new_srgb();
    no_cicp.cicp = None;
    no_cicp.description = None;
    // Seven parameters, as Skia and lcms write it.
    let long = ToneReprCurve::Parametric(vec![2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.04045, 0.0, 0.0]);
    let skia = icc(with_curve(no_cicp.clone(), long));
    for (i, bytes) in [tiny, classic, unnamed, unadapted, v4, v4_table, icc(no_cicp), skia].iter().enumerate() {
        assert_eq!(classify(bytes), ProfileKind::Srgb, "variant {i}");
        let mut px = [1, 100, 200, 9];
        assert!(!to_srgb(&mut px, bytes));
        assert_eq!(px, [1, 100, 200, 9]);
    }
    let p3 = v2_profile("sRGB, honest", [[0.5151, 0.2412, -0.0011], [0.292, 0.6922, 0.0419], [0.1571, 0.0666, 0.7841]], &table(1024));
    assert_eq!(classify(&p3), ProfileKind::OtherRgb, "the name proves nothing");
    assert_eq!(profile_name(&p3).as_deref(), Some("sRGB, honest"));
}

#[test]
fn colours_match_the_textbook() {
    let p3 = icc(ColorProfile::new_display_p3());
    let p3_v2 = v2_profile(
        "Display P3",
        [[0.51512, 0.2412, -0.00105], [0.29198, 0.69225, 0.04189], [0.1571, 0.06657, 0.78407]],
        &table(1024),
    );
    let adobe = icc(ColorProfile::new_adobe_rgb());
    let mut rec2020 = ColorProfile::new_bt2020();
    rec2020.cicp = None;
    let rec2020 = icc(with_curve(rec2020, srgb_table(4096)));
    for (name, icc, primaries, decode) in [
        ("p3", &p3[..], P3, srgb_decode as fn(f64) -> f64),
        ("p3 v2", &p3_v2, P3, srgb_decode),
        ("adobe", &adobe, ADOBE, gamma22),
        ("adobe built in", adobe_rgb(), ADOBE, gamma22),
        ("rec2020", &rec2020, REC2020, srgb_decode),
    ] {
        for rgb in [
            [0, 0, 0], [255, 255, 255], [128, 128, 128], [200, 120, 90], [90, 140, 200], [60, 110, 70],
            [180, 170, 40], [30, 25, 40], [230, 200, 190], [12, 14, 10], [255, 0, 0], [0, 255, 0], [0, 0, 255],
        ] {
            let (got, want) = (one(rgb, icc), expected(rgb, primaries, decode));
            assert!(off(got, want) <= 2, "{name} {rgb:?}: {got:?}, expected {want:?}");
        }
    }
    assert_eq!(one([255, 0, 0], &p3), [255, 0, 0]);
    assert_eq!(one([0, 255, 0], &adobe), [0, 255, 0]);
}

#[test]
fn greys_stay_grey() {
    for profile in [
        ColorProfile::new_display_p3(),
        ColorProfile::new_adobe_rgb(),
        ColorProfile::new_bt2020(),
        ColorProfile::new_pro_photo_rgb(),
    ] {
        let bytes = icc(profile);
        for v in 0..=255 {
            let [r, g, b] = one([v; 3], &bytes);
            assert!(r.abs_diff(g) <= 1 && b.abs_diff(g) <= 1, "{v}: {r} {g} {b}");
        }
    }
    let p3 = icc(ColorProfile::new_display_p3());
    for v in 0..=255 {
        assert!(off(one([v; 3], &p3), [v; 3]) <= 1, "{v}: {:?}", one([v; 3], &p3));
    }
}

#[test]
fn threads_and_blocks_leave_no_seams() {
    let bytes = icc(ColorProfile::new_display_p3());
    let source: Vec<u8> = (0..700_003u32 * 4).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    let transform = cached_transform(&bytes).unwrap();
    let mut whole = vec![0; source.len()];
    transform.transform(&source, &mut whole).unwrap();
    let mut single = source.clone();
    convert(&mut single, &*transform, 1).unwrap();
    let mut bands = source.clone();
    convert(&mut bands, &*transform, 7).unwrap();
    let mut public = source.clone();
    assert!(to_srgb(&mut public, &bytes));
    assert!(whole == single && whole == bands && whole == public);
    assert!(source.chunks(4).zip(whole.chunks(4)).all(|(a, b)| a[3] == b[3]));
}

/// P3 as an input profile whose colours come from a table: curves, then a 2x2x2 grid of XYZ.
fn table_profile(colorimetric: bool) -> ColorProfile {
    let p3 = ColorProfile::new_display_p3();
    let columns = colorants(&p3);
    let mut clut = Vec::new();
    for i in 0..8usize {
        for axis in 0..3 {
            let on = |bit: usize, c: usize| if i & bit != 0 { columns[c][axis] } else { 0.0 };
            clut.push(((on(4, 0) + on(2, 1) + on(1, 2)).max(0.0) * 32768.0).round() as u16);
        }
    }
    let lut = moxcms::LutWarehouse::Lut(moxcms::LutDataType {
        num_input_channels: 3,
        num_output_channels: 3,
        num_clut_grid_points: 2,
        matrix: moxcms::Matrix3d::IDENTITY,
        num_input_table_entries: 1024,
        num_output_table_entries: 2,
        input_table: moxcms::LutStore::Store16(table(1024).repeat(3)),
        clut_table: moxcms::LutStore::Store16(clut),
        output_table: moxcms::LutStore::Store16([0, 65535].repeat(3)),
        lut_type: moxcms::LutType::Lut16,
    });
    let mut p = p3;
    (p.description, p.cicp) = (None, None);
    (p.red_trc, p.green_trc, p.blue_trc) = (None, None, None);
    set_colorants(&mut p, [[0.0; 3]; 3]);
    if colorimetric {
        p.lut_a_to_b_colorimetric = Some(lut);
    } else {
        p.lut_a_to_b_perceptual = Some(lut);
    }
    p
}

#[test]
fn table_profiles_convert_too() {
    for colorimetric in [true, false] {
        let bytes = icc(table_profile(colorimetric));
        assert_eq!(classify(&bytes), ProfileKind::OtherRgb);
        for rgb in [[128, 128, 128], [200, 120, 90], [90, 140, 200], [255, 255, 255]] {
            let (got, want) = (one(rgb, &bytes), expected(rgb, P3, srgb_decode));
            assert!(off(got, want) <= 4, "{rgb:?}: {got:?}, expected {want:?}");
        }
    }
}

#[test]
fn unusable_input_is_left_alone() {
    let p3 = icc(ColorProfile::new_display_p3());
    assert!(!to_srgb(&mut [], &p3));
    let mut odd = [9, 200, 30, 255, 1];
    assert!(!to_srgb(&mut odd, &p3));
    assert_eq!(odd, [9, 200, 30, 255, 1]);

    let mut cmyk = p3.clone();
    cmyk[16..20].copy_from_slice(b"CMYK");
    let mut link = p3.clone();
    link[12..16].copy_from_slice(b"link");
    let mut huge = p3.clone();
    huge.resize(MAX_PROFILE_BYTES + 1, 0);
    let grey = icc(ColorProfile::new_gray_with_gamma(2.2));
    let flat = v2_profile("flat", [[0.3, 0.3, 0.3]; 3], &table(16));
    let dark = v2_profile("dark", SRGB_D50.map(|c| c.map(|v| v / 10.0)), &table(16));
    for bad in [&grey[..], &cmyk, &link, &huge, &flat, &dark, b"", b"not a profile", &[0; 4096], &[0xff; 4096]] {
        assert_eq!(classify(bad), ProfileKind::Unusable);
        let mut px = [9, 200, 30, 255];
        assert!(!to_srgb(&mut px, bad));
        assert_eq!(px, [9, 200, 30, 255]);
    }
}

#[test]
fn damaged_profiles_never_panic() {
    let table = icc(table_profile(true));
    for (good, samples) in [(icc(ColorProfile::new_display_p3()), 300), (adobe_rgb().to_vec(), 300), (table, 60)] {
        let step = good.len() / samples + 1;
        for cut in (0..good.len()).step_by(step) {
            let (kind, _) = (classify(&good[..cut]), profile_name(&good[..cut]));
            assert!(cut >= 132 || kind == ProfileKind::Unusable);
            to_srgb(&mut [9, 200, 30, 255], &good[..cut]);
        }
        for at in (0..good.len()).step_by(if samples < 300 { 41 } else { 1 }) {
            for value in [0, 0x7f, 0xff] {
                let mut bad = good.clone();
                bad[at] = value;
                classify(&bad);
                profile_name(&bad);
                let mut px = [9, 200, 30, 255];
                if !to_srgb(&mut px, &bad) {
                    assert_eq!(px, [9, 200, 30, 255]);
                }
                assert_eq!(px[3], 255);
            }
        }
    }
}

#[test]
fn damage_outside_the_colours_does_not_matter() {
    let good = icc(ColorProfile::new_display_p3());
    let mut bad = good.clone();
    let tag = |sig: &[u8]| 132 + good[132..].chunks(12).position(|t| t.starts_with(sig)).unwrap() * 12;
    bad[tag(b"cprt") + 4..][..8].fill(0xff);
    assert_eq!(one([200, 120, 90], &bad), one([200, 120, 90], &good));
    assert_eq!(profile_name(&bad).as_deref(), Some("Display P3"));

    // A name with 80 000 translations, each of them a megabyte of the same text.
    let mut names = b"mluc\0\0\0\0".to_vec();
    names.extend(80_000u32.to_be_bytes());
    names.extend(12u32.to_be_bytes());
    for _ in 0..80_000 {
        names.extend(b"enUS");
        names.extend(900_000u32.to_be_bytes());
        names.extend(16u32.to_be_bytes());
    }
    let at = tag(b"desc") + 4;
    bad[at..at + 4].copy_from_slice(&(good.len() as u32).to_be_bytes());
    bad[at + 4..at + 8].copy_from_slice(&(names.len() as u32).to_be_bytes());
    bad.extend(names);
    assert_eq!(profile_name(&bad), None);
    assert_eq!(classify(&bad), ProfileKind::OtherRgb);
}

/// `cargo test --release -p glint-color -- --ignored --nocapture`
#[test]
#[ignore = "timing"]
fn speed() {
    let icc = icc(ColorProfile::new_display_p3());
    let mut px: Vec<u8> = (0..24_000_000u32 * 4).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    let time = |f: &mut dyn FnMut()| {
        let runs = (0..7).map(|_| {
            let start = std::time::Instant::now();
            f();
            start.elapsed().as_secs_f64()
        });
        runs.fold(f64::MAX, f64::min)
    };
    let transform = cached_transform(&icc).unwrap();
    for threads in [1, 2] {
        let t = time(&mut || convert(&mut px, &*transform, threads).unwrap());
        println!("{threads} thread(s): {:.0} MP/s", 24.0 / t);
    }
    println!("classify: {:.1} us", time(&mut || assert!(classify(&icc) == ProfileKind::OtherRgb)) * 1e6);
    let table = self::icc(table_profile(true));
    println!("build: {:.0} us", time(&mut || drop(build_transform(&icc))) * 1e6);
    println!("build from table: {:.0} us", time(&mut || drop(build_transform(&table))) * 1e6);
}
