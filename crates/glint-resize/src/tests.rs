use super::*;

const ALL: [Filter; 4] = [Filter::Nearest, Filter::Bilinear, Filter::Box, Filter::Lanczos3];

fn noise(w: u32, h: u32) -> ImageData {
    let mut state = 0x2545_f491u32;
    let mut img = ImageData::new(w, h);
    for b in &mut img.pixels {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        *b = state as u8;
    }
    img
}

#[test]
fn identity_is_exact() {
    let img = noise(17, 9);
    for f in ALL {
        assert_eq!(resize(&img, 17, 9, f), img);
    }
}

#[test]
fn solid_stays_solid() {
    for rgba in [[200, 100, 50, 255], [255, 255, 255, 255], [10, 250, 130, 128]] {
        let img = ImageData::filled(37, 23, rgba);
        for f in ALL {
            for (w, h) in [(10, 7), (80, 51), (1, 1), (37, 5), (100, 23), (3, 90)] {
                let out = resize(&img, w, h, f);
                assert_eq!(out, ImageData::filled(w, h, rgba), "{f:?} {w}x{h}");
            }
        }
        assert_eq!(halve(&img), ImageData::filled(18, 11, rgba));
    }
}

#[test]
fn checker_halves_to_mid_grey() {
    let (k, w) = ([0, 0, 0, 255], [255, 255, 255, 255]);
    let img = ImageData::from_rgba(2, 2, [k, w, w, k].concat()).unwrap();
    assert_eq!(halve(&img).pixels, [128, 128, 128, 255]);
    assert_eq!(resize(&img, 1, 1, Filter::Box).pixels, [128, 128, 128, 255]);
}

#[test]
fn transparent_pixels_do_not_bleed() {
    let mut img = ImageData::filled(8, 8, [0, 255, 0, 0]);
    for y in 0..8 {
        for x in 0..3 {
            img.set_pixel(x, y, [255, 0, 0, 255]);
        }
    }
    let mut outs: Vec<_> = ALL[1..].iter().flat_map(|&f| [resize(&img, 4, 4, f), resize(&img, 19, 19, f)]).collect();
    outs.push(halve(&img));
    for out in outs {
        assert!(out.pixels.chunks_exact(4).all(|p| p[3] == 0 || p[..3] == [255, 0, 0]));
        assert!(out.pixels.chunks_exact(4).any(|p| p[3] == 255));
    }
    assert_eq!(halve(&img).pixel(1, 0), [255, 0, 0, 128]);
}

#[test]
fn halve_matches_box_resize() {
    let img = noise(64, 48);
    let (a, b) = (halve(&img), resize(&img, 32, 24, Filter::Box));
    for (p, q) in a.pixels.chunks_exact(4).zip(b.pixels.chunks_exact(4)) {
        assert!(p.iter().zip(q).all(|(x, y)| x.abs_diff(*y) <= 1), "{p:?} {q:?}");
    }
}

#[test]
fn halve_odd_sizes_keeps_every_pixel() {
    assert_eq!(halve(&noise(5, 3)).size(), (2, 1));
    assert_eq!(halve(&noise(1, 6)).size(), (1, 3));
    let row: Vec<u8> = [0u8, 90, 255].iter().flat_map(|&v| [v, v, v, 255]).collect();
    let img = ImageData::from_rgba(3, 1, row).unwrap();
    assert_eq!(halve(&img).pixels, [115, 115, 115, 255]);
}

#[test]
fn nearest_picks_pixel_centres() {
    let row: Vec<u8> = (0..4u8).flat_map(|v| [v, v, v, 255]).collect();
    let img = ImageData::from_rgba(4, 1, row).unwrap();
    let reds = |w| resize(&img, w, 1, Filter::Nearest).pixels.chunks_exact(4).map(|p| p[0]).collect::<Vec<_>>();
    assert_eq!(reds(8), [0, 0, 1, 1, 2, 2, 3, 3]);
    assert_eq!(reds(2), [1, 3]);
}

#[test]
fn downscaling_is_band_limited() {
    let mut img = ImageData::filled(256, 16, [0, 0, 0, 255]);
    for y in 0..16 {
        for x in (0..256).step_by(2) {
            img.set_pixel(x, y, [255, 255, 255, 255]);
        }
    }
    for f in [Filter::Bilinear, Filter::Box, Filter::Lanczos3] {
        let out = resize(&img, 60, 4, f);
        for x in 4..56 {
            let v = out.pixel(x, 2)[0];
            assert!(v.abs_diff(128) <= 16, "{f:?} at {x}: {v}");
        }
    }
}

#[test]
fn result_does_not_depend_on_banding() {
    let img = noise(900, 700);
    let whole = resize(&img, 333, 217, Filter::Lanczos3);
    let (h, v) = (Axis::new(900, 333, Filter::Lanczos3), Axis::new(700, 217, Filter::Lanczos3));
    let mut line = vec![[0.0; 4]; 900];
    let mut row = vec![[0.0; 4]; 333];
    for y in [0, 100, 108, 109, 216] {
        let mut sum = vec![[0.0f32; 4]; 333];
        let (start, weights) = v.taps(y);
        for (sy, w) in (start..).zip(weights) {
            premultiply(img.row(sy as u32), &mut line);
            filter_row(&line, &h, &mut row);
            for (s, p) in sum.iter_mut().zip(&row) {
                for c in 0..4 {
                    s[c] += p[c] * w;
                }
            }
        }
        let mut expected = vec![0; 333 * 4];
        unpremultiply(&sum, &mut expected);
        assert_eq!(whole.row(y as u32), expected);
    }
}

#[test]
fn fit_within_keeps_aspect() {
    assert_eq!(fit_within(4000, 3000, 800, 800), (800, 600));
    assert_eq!(fit_within(3000, 4000, 800, 800), (600, 800));
    assert_eq!(fit_within(100, 50, 800, 600), (100, 50));
    assert_eq!(fit_within(10_000, 1, 100, 100), (100, 1));
    assert_eq!(fit_within(1000, 100, 2000, 50), (500, 50));
    assert_eq!(fit_within(0, 0, 0, 0), (1, 1));
    assert_eq!(fit_within(u32::MAX, u32::MAX, 7, 9), (7, 7));
}

#[test]
fn downscale_to_fit_only_shrinks() {
    let img = noise(40, 20);
    assert!(downscale_to_fit(&img, 40, Filter::Box).is_none());
    assert_eq!(downscale_to_fit(&img, 10, Filter::Lanczos3).unwrap().size(), (10, 5));
    assert_eq!(downscale_to_fit(&img, 0, Filter::Box).unwrap().size(), (1, 1));
    assert!(downscale_to_fit(&ImageData::new(0, 0), 10, Filter::Box).is_none());
}

#[test]
fn mip_chain_stops_at_min_side() {
    let sizes = |w, h, min| mip_chain(&noise(w, h), min).iter().map(ImageData::size).collect::<Vec<_>>();
    assert_eq!(sizes(64, 32, 8), [(32, 16), (16, 8)]);
    assert_eq!(sizes(9, 5, 0), [(4, 2), (2, 1)]);
    assert!(sizes(64, 32, 17).is_empty());
    assert!(sizes(1, 1, 0).is_empty());
    assert!(mip_chain(&ImageData::new(0, 0), 0).is_empty());
}

#[test]
fn degenerate_sizes_never_panic() {
    let empty = ImageData::new(0, 0);
    let dot = ImageData::filled(1, 1, [9, 8, 7, 255]);
    let malformed = ImageData { width: 4, height: 4, pixels: vec![1; 5] };
    for f in ALL {
        assert_eq!(resize(&empty, 3, 2, f), ImageData::new(3, 2));
        assert!(resize(&dot, 0, 5, f).is_empty());
        assert_eq!(resize(&dot, 3, 2, f), ImageData::filled(3, 2, [9, 8, 7, 255]));
        assert_eq!(resize(&malformed, 2, 2, f), ImageData::new(2, 2));
    }
    assert_eq!(halve(&dot), dot);
    assert!(halve(&empty).is_empty());
    assert_eq!(halve(&malformed).size(), (2, 2));
}

#[test]
fn large_lanczos_downscale() {
    let img = ImageData::filled(4000, 3000, [12, 200, 99, 255]);
    let out = resize(&img, 800, 600, Filter::Lanczos3);
    assert_eq!(out, ImageData::filled(800, 600, [12, 200, 99, 255]));
}
