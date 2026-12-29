use super::*;

const RGB: u32 = 0x40;
const ALPHAPIXELS: u32 = 0x1;
const LUMINANCE: u32 = 0x2_0000;
const CUBEMAP: u32 = 0xFE00;
const VOLUME: u32 = 0x20_0000;

struct File(Vec<u8>);

impl File {
    fn new(width: u32, height: u32) -> Self {
        let mut f = File(vec![0; 128]);
        f.0[..4].copy_from_slice(b"DDS ");
        f.set(4, 124).set(8, 0x1007).set(12, height).set(16, width).set(76, 32).set(108, 0x1000)
    }

    fn set(mut self, offset: usize, value: u32) -> Self {
        self.0[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        self
    }

    fn fourcc(self, code: &[u8; 4]) -> Self {
        self.number(u32::from_le_bytes(*code))
    }

    fn number(self, code: u32) -> Self {
        self.set(80, 4).set(84, code)
    }

    fn masks(self, flags: u32, bits: u32, m: [u32; 4]) -> Self {
        self.set(80, flags).set(88, bits).set(92, m[0]).set(96, m[1]).set(100, m[2]).set(104, m[3])
    }

    fn dx10(self, format: u32) -> Self {
        let mut f = self.fourcc(b"DX10");
        f.0.resize(148, 0);
        f.set(128, format).set(132, 3).set(140, 1)
    }

    fn mips(self, n: u32) -> Self {
        self.set(28, n)
    }

    fn pitch(self, bytes: u32) -> Self {
        self.set(8, 0x100F).set(20, bytes)
    }

    fn data(mut self, bytes: &[u8]) -> Vec<u8> {
        self.0.extend_from_slice(bytes);
        self.0
    }
}

fn pixels(bytes: &[u8]) -> Vec<[u8; 4]> {
    let img = decode(bytes, None).unwrap().image;
    img.pixels.chunks_exact(4).map(|p| [p[0], p[1], p[2], p[3]]).collect()
}

fn format_of(bytes: &[u8]) -> String {
    probe(bytes).unwrap().format
}

fn unsupported_message(bytes: &[u8]) -> String {
    match decode(bytes, None) {
        Err(GlintError::Unsupported(m)) => m,
        Err(e) => panic!("wrong error: {e}"),
        Ok(_) => panic!("should not decode"),
    }
}

/// BC1 block with every row using colours 0, 1, 2, 3.
fn bc1_block(c0: u16, c1: u16) -> Vec<u8> {
    [&c0.to_le_bytes()[..], &c1.to_le_bytes(), &[0b1110_0100; 4]].concat()
}

/// BC4 block whose texels walk through palette entries 0..=7 twice.
fn bc4_block(a: u8, b: u8) -> Vec<u8> {
    let bits = (0..16u64).fold(0, |bits, i| bits | (i % 8) << (i * 3));
    [&[a, b][..], &bits.to_le_bytes()[..6]].concat()
}

fn bc4_solid(v: u8) -> Vec<u8> {
    vec![v, 0, 0, 0, 0, 0, 0, 0]
}

/// Solid BC7 mode 6 block; every channel ends up as `value * 2 + 1`.
fn bc7_solid(rgba7: [u8; 4]) -> [u8; 16] {
    let mut bits = 1u128 << 6;
    for (i, v) in rgba7.into_iter().enumerate() {
        bits |= (v as u128 | (v as u128) << 7) << (7 + i * 14);
    }
    (bits | 0b11 << 63).to_le_bytes()
}

fn grey(v: u8) -> [u8; 4] {
    [v, v, v, 255]
}

#[test]
fn bc1_opaque_and_punch_through() {
    let opaque = pixels(&File::new(4, 4).fourcc(b"DXT1").data(&bc1_block(0xF800, 0x001F)));
    let row = [[255, 0, 0, 255], [0, 0, 255, 255], [170, 0, 85, 255], [85, 0, 170, 255]];
    assert_eq!(opaque, row.repeat(4));

    let cut = pixels(&File::new(4, 4).dx10(72).data(&bc1_block(0x001F, 0xF800)));
    assert_eq!(cut[..2], [[0, 0, 255, 255], [255, 0, 0, 255]]);
    assert_eq!(cut[2][3], 255);
    assert!((127..=128).contains(&cut[2][0]) && cut[2][0] == cut[2][2]);
    assert_eq!(cut[3], [0, 0, 0, 0]);
}

#[test]
fn bc2_and_bc3_alpha() {
    let alpha4: Vec<u8> = (0..8u8).map(|i| (2 * i) | (2 * i + 1) << 4).collect();
    let bc2 = pixels(&File::new(4, 4).fourcc(b"DXT3").data(&[alpha4, bc1_block(0xF800, 0xF800)].concat()));
    let alphas: Vec<u8> = bc2.iter().map(|p| p[3]).collect();
    assert_eq!(alphas, (0..16).map(|i| i * 17).collect::<Vec<u8>>());
    assert!(bc2.iter().all(|p| p[..3] == [255, 0, 0]));

    let block = [bc4_block(210, 0), bc1_block(0xF800, 0x001F)].concat();
    let file = File::new(4, 4).fourcc(b"DXT5").data(&block);
    assert_eq!(format_of(&file), "BC3 (DXT5)");
    let bc3 = pixels(&file);
    let alphas: Vec<u8> = bc3.iter().map(|p| p[3]).collect();
    assert_eq!(alphas, [210, 0, 180, 150, 120, 90, 60, 30].repeat(2));
    assert_eq!(bc3[0][..3], [255, 0, 0]);
    assert_eq!(bc3[5][..3], [0, 0, 255]);

    let rxgb = pixels(&File::new(4, 4).fourcc(b"RXGB").data(&block));
    assert_eq!(rxgb[0], [210, 0, 0, 255]);
}

#[test]
fn premultiplied_alpha_is_undone() {
    let half_red = [bc4_solid(128), bc1_block(0x8000, 0x8000)].concat();
    let straight = pixels(&File::new(4, 4).fourcc(b"DXT5").data(&half_red))[0];
    let undone = pixels(&File::new(4, 4).fourcc(b"DXT4").data(&half_red))[0];
    assert_eq!(straight, [132, 0, 0, 128]);
    assert_eq!(undone, [255, 0, 0, 128]);
}

#[test]
fn bc4u_fourcc_shows_the_interpolated_ramp() {
    let file = File::new(4, 4).fourcc(b"BC4U").data(&bc4_block(210, 0));
    assert_eq!(format_of(&file), "BC4 (unsigned)");
    assert_eq!(pixels(&file), [210, 0, 180, 150, 120, 90, 60, 30].map(grey).repeat(2));

    let six_step = File::new(4, 4).fourcc(b"ATI1").data(&bc4_block(0, 200));
    assert_eq!(pixels(&six_step), [0, 200, 40, 80, 120, 160, 0, 255].map(grey).repeat(2));
}

#[test]
fn bc4s_is_remapped() {
    let file = File::new(4, 4).fourcc(b"BC4S").data(&bc4_block(127, 0x80));
    assert_eq!(format_of(&file), "BC4 (signed)");
    assert_eq!(pixels(&file), [255, 0, 219, 182, 146, 109, 73, 36].map(grey).repeat(2));

    let six_step = File::new(4, 4).dx10(81).data(&bc4_block(0, 0));
    assert_eq!(pixels(&six_step)[..8], [128, 128, 128, 128, 128, 128, 0, 255].map(grey));
}

#[test]
fn bc5_reconstructs_the_normal() {
    let solid = |x, y| [bc4_solid(x), bc4_solid(y)].concat();
    for code in [b"ATI2", b"BC5U"] {
        let at = |x, y| pixels(&File::new(4, 4).fourcc(code).data(&solid(x, y)))[7];
        assert_eq!(at(128, 128), [128, 128, 255, 255]);
        assert_eq!(at(204, 128), [204, 128, 229, 255]);
        assert_eq!(at(255, 255), [255, 255, 128, 255]);
    }
    let signed = pixels(&File::new(4, 4).fourcc(b"BC5S").data(&solid(0, 0x81)));
    assert_eq!(signed[0], [128, 0, 128, 255]);
}

#[test]
fn bc7_dx10_solid_block() {
    let block = bc7_solid([100, 50, 25, 63]);
    let file = File::new(4, 4).dx10(99).data(&block);
    assert_eq!(format_of(&file), "BC7 sRGB");
    assert_eq!(pixels(&file), [[201, 101, 51, 127]; 16]);
    assert_eq!(pixels(&File::new(4, 4).dx10(98).set(144, 3).data(&block))[0], [201, 101, 51, 255]);
}

#[test]
fn bc6h_is_tone_mapped() {
    let bits = 0b00011u128 | (1023 << 5) | (462 << 15) | (1023 << 35) | (462 << 45);
    let file = File::new(4, 4).dx10(95).data(&bits.to_le_bytes());
    assert_eq!(pixels(&file), [[255, 188, 0, 255]; 16]);
}

#[test]
fn odd_sizes_crop_the_edge_blocks() {
    let blocks: Vec<u8> = [10, 20, 30, 40].into_iter().flat_map(bc4_solid).collect();
    let img = decode(&File::new(5, 6).fourcc(b"BC4U").data(&blocks), None).unwrap().image;
    assert_eq!(img.size(), (5, 6));
    assert_eq!(img.pixel(3, 3), grey(10));
    assert_eq!(img.pixel(4, 0), grey(20));
    assert_eq!(img.pixel(0, 5), grey(30));
    assert_eq!(img.pixel(4, 5), grey(40));
}

#[test]
fn uncompressed_with_row_padding() {
    let bgra = [0xFF_0000, 0xFF00, 0xFF, 0xFF00_0000];
    let mut rows = vec![0xEE; 32];
    rows[..8].copy_from_slice(&[3, 2, 1, 4, 30, 20, 10, 40]);
    rows[16..24].copy_from_slice(&[7, 6, 5, 8, 70, 60, 50, 80]);
    let file = File::new(2, 2).masks(RGB | ALPHAPIXELS, 32, bgra).pitch(16).data(&rows);
    assert_eq!(format_of(&file), "BGRA8");
    assert_eq!(pixels(&file), [[1, 2, 3, 4], [10, 20, 30, 40], [5, 6, 7, 8], [50, 60, 70, 80]]);

    let opaque = File::new(1, 1).masks(RGB, 32, [0xFF_0000, 0xFF00, 0xFF, 0]).data(&[3, 2, 1, 0]);
    assert_eq!(format_of(&opaque), "BGRX8");
    assert_eq!(pixels(&opaque), [[1, 2, 3, 255]]);

    let padded = [1, 2, 3, 0xEE, 4, 5, 6, 0xEE];
    let packed = [1, 2, 3, 4, 5, 6];
    let want = [[1, 2, 3, 255], [4, 5, 6, 255]];
    let rgb = || File::new(1, 2).masks(RGB, 24, [0xFF, 0xFF00, 0xFF_0000, 0]);
    assert_eq!(format_of(&rgb().data(&packed)), "RGB8");
    assert_eq!(pixels(&rgb().pitch(4).data(&padded)), want);
    assert_eq!(pixels(&rgb().data(&padded)), want, "padding not announced");
    assert_eq!(pixels(&rgb().pitch(4).data(&packed)), want, "padding announced but absent");
    assert_eq!(pixels(&rgb().pitch(3).data(&packed)), want);
    assert_eq!(pixels(&rgb().pitch(5).data(&[1, 2, 3, 0, 0, 4, 5, 6, 0, 0])), want, "odd pitch");
}

#[test]
fn packed_16_bit_and_10_bit() {
    let two = |flags, m, v: u16| {
        let file = File::new(1, 1).masks(flags, 16, m).data(&v.to_le_bytes());
        (format_of(&file), pixels(&file)[0])
    };
    let named = |name: &str, px| (name.to_string(), px);
    assert_eq!(two(RGB, [0xF800, 0x7E0, 0x1F, 0], 0xF81F), named("R5G6B5", [255, 0, 255, 255]));
    assert_eq!(two(RGB | 1, [0x7C00, 0x3E0, 0x1F, 0x8000], 0x7C10), named("A1R5G5B5", [255, 0, 132, 0]));
    assert_eq!(two(RGB | 1, [0xF00, 0xF0, 0xF, 0xF000], 0x8F01), named("A4R4G4B4", [255, 0, 17, 136]));
    assert_eq!(two(RGB, [0x7C00, 0x3E0, 0x1F, 0], 0x7C00), named("X1R5G5B5", [255, 0, 0, 255]));

    let ten = 1023u32 | 512 << 10 | 2 << 30;
    let file = File::new(1, 1).dx10(24).data(&ten.to_le_bytes());
    assert_eq!(pixels(&file), [[255, 128, 0, 170]]);
}

#[test]
fn single_and_double_channel_formats() {
    let l8 = File::new(2, 1).masks(LUMINANCE, 8, [0xFF, 0, 0, 0]).data(&[7, 200]);
    assert_eq!((format_of(&l8).as_str(), pixels(&l8)), ("L8", vec![grey(7), grey(200)]));
    let la = File::new(1, 1).masks(LUMINANCE | ALPHAPIXELS, 16, [0xFF, 0, 0, 0xFF00]).data(&[9, 60]);
    assert_eq!((format_of(&la).as_str(), pixels(&la)), ("L8A8", vec![[9, 9, 9, 60]]));
    let a8 = File::new(1, 1).masks(2, 8, [0, 0, 0, 0xFF]).data(&[77]);
    assert_eq!(pixels(&a8), [grey(77)]);
    assert_eq!(pixels(&File::new(1, 1).dx10(61).data(&[5])), [grey(5)]);
    assert_eq!(pixels(&File::new(1, 1).dx10(56).data(&0x8080u16.to_le_bytes())), [grey(128)]);
    assert_eq!(pixels(&File::new(1, 1).dx10(49).data(&[204, 128])), [[204, 128, 229, 255]]);
    assert_eq!(pixels(&File::new(1, 1).dx10(51).data(&[0, 0])), [[128, 128, 255, 255]]);
    let rg16 = [0xFFFFu16, 0x8000].map(u16::to_le_bytes).concat();
    assert_eq!(pixels(&File::new(1, 1).dx10(35).data(&rg16)), [[255, 128, 128, 255]]);
    let rgba16 = [0u16, 0xFFFF, 0x8080, 0x4040].map(u16::to_le_bytes).concat();
    assert_eq!(pixels(&File::new(1, 1).number(36).data(&rgba16)), [[0, 255, 128, 64]]);
}

#[test]
fn float_formats_are_clamped_and_gamma_encoded() {
    let halves = [0x0000u16, 0x3800, 0x3C00, 0x4400, 0xBC00, 0x7E00, 0x7C00].map(u16::to_le_bytes).concat();
    let r16f = File::new(7, 1).number(111).data(&halves);
    assert_eq!(format_of(&r16f), "R16F");
    assert_eq!(pixels(&r16f), [0, 188, 255, 255, 0, 0, 255].map(grey));

    let rgba16f = [0x3800u16, 0, 0x3C00, 0x3800].map(u16::to_le_bytes).concat();
    assert_eq!(pixels(&File::new(1, 1).number(113).data(&rgba16f)), [[188, 0, 255, 128]]);

    let floats = [0.5f32, f32::NAN, 9.0, 0.5].map(f32::to_le_bytes).concat();
    assert_eq!(pixels(&File::new(1, 1).number(116).data(&floats)), [[188, 0, 255, 128]]);
    assert_eq!(pixels(&File::new(1, 1).dx10(41).data(&0.2f32.to_le_bytes())), [grey(124)]);
    let rg = [0.5f32, 1.0].map(f32::to_le_bytes).concat();
    assert_eq!(pixels(&File::new(1, 1).number(115).data(&rg)), [[188, 255, 0, 255]]);

    let r11g11b10 = (0x3C00u32 >> 4) | (0x3800 >> 4) << 11;
    assert_eq!(pixels(&File::new(1, 1).dx10(26).data(&r11g11b10.to_le_bytes())), [[255, 188, 0, 255]]);
    let rgb9e5 = 256u32 | 128 << 9 | 16 << 27;
    assert_eq!(pixels(&File::new(1, 1).dx10(67).data(&rgb9e5.to_le_bytes())), [[255, 188, 0, 255]]);
}

/// 16x8 BC4 texture with five levels, each a flat grey of 10 * (level + 1).
fn mip_chain() -> Vec<u8> {
    let blocks = [8, 2, 1, 1, 1];
    let data: Vec<u8> = (0..5).flat_map(|l| bc4_solid(10 * (l as u8 + 1)).repeat(blocks[l])).collect();
    File::new(16, 8).fourcc(b"BC4U").mips(5).data(&data)
}

#[test]
fn mip_selection() {
    let file = mip_chain();
    let cases = [
        (None, 0, (16, 8)),
        (Some(4000), 0, (16, 8)),
        (Some(16), 0, (16, 8)),
        (Some(9), 0, (16, 8)),
        (Some(8), 1, (8, 4)),
        (Some(5), 1, (8, 4)),
        (Some(4), 2, (4, 2)),
        (Some(2), 3, (2, 1)),
        (Some(1), 4, (1, 1)),
        (Some(0), 4, (1, 1)),
    ];
    for (max, level, size) in cases {
        let got = decode(&file, max).unwrap();
        assert_eq!((got.mip_used, got.image.size()), (level, size), "max {max:?}");
        assert_eq!(got.image.pixel(0, 0), grey(10 * (level as u8 + 1)));
        assert_eq!((got.info.width, got.info.height, got.info.mip_levels), (16, 8, 5));
    }

    let without_tail = &file[..128 + 80];
    assert_eq!(decode(without_tail, Some(1)).unwrap().mip_used, 1, "falls back to a level that is present");
}

#[test]
fn padded_rows_apply_to_every_level() {
    let mut bytes = Vec::new();
    for _ in 0..3 {
        bytes.extend_from_slice(&[10; 9]);
        bytes.extend_from_slice(&[0xEE; 3]);
    }
    bytes.extend_from_slice(&[20, 20, 20, 0xEE]);
    let file = File::new(3, 3).masks(RGB, 24, [0xFF, 0xFF00, 0xFF_0000, 0]).pitch(12).mips(2).data(&bytes);
    assert_eq!(pixels(&file), [grey(10); 9]);
    assert_eq!(decode(&file, Some(1)).unwrap().image.pixel(0, 0), grey(20));
}

#[test]
fn cubemaps_arrays_and_volumes() {
    let six: Vec<u8> = (1..=6).flat_map(|f| bc4_solid(f * 10)).collect();
    let cube = decode(&File::new(4, 4).fourcc(b"BC4U").set(112, CUBEMAP).data(&six), None).unwrap();
    assert!(cube.info.is_cubemap && !cube.info.is_volume);
    assert_eq!((cube.info.layers, cube.image.pixel(0, 0)), (6, grey(10)));

    let cube10 = probe(&File::new(4, 4).dx10(80).set(136, 4).set(140, 2).0).unwrap();
    assert_eq!((cube10.is_cubemap, cube10.layers), (true, 12));

    let array = decode(&File::new(4, 4).dx10(80).set(140, 6).data(&six), None).unwrap();
    assert_eq!((array.info.layers, array.info.is_cubemap), (6, false));
    assert_eq!(array.image.pixel(3, 3), grey(10));

    let volume = File::new(2, 2).masks(LUMINANCE, 8, [0xFF, 0, 0, 0]).set(112, VOLUME).set(24, 4).mips(2);
    let slices = [[1; 4], [2; 4], [3; 4], [4; 4]].concat();
    let volume = decode(&volume.data(&[slices, vec![50, 60]].concat()), Some(1)).unwrap();
    assert_eq!((volume.info.is_volume, volume.info.layers, volume.mip_used), (true, 4, 1));
    assert_eq!(volume.image.pixel(0, 0), grey(50), "second level starts after all four slices");
}

#[test]
fn every_truncation_is_an_error() {
    let rgba = [0xFF, 0xFF00, 0xFF_0000, 0xFF00_0000];
    let files = [
        File::new(8, 8).fourcc(b"BC4U").data(&bc4_block(210, 0).repeat(4)),
        File::new(8, 5).fourcc(b"DXT1").data(&bc1_block(0xF800, 0x1F).repeat(4)),
        File::new(8, 8).dx10(98).data(&bc7_solid([1, 2, 3, 4]).repeat(4)),
        File::new(8, 4).dx10(95).data(&[3; 32]),
        File::new(3, 3).masks(RGB | ALPHAPIXELS, 32, rgba).data(&[9; 36]),
        File::new(5, 2).number(113).data(&[9; 80]),
    ];
    for file in &files {
        assert!(decode(file, None).is_ok());
        for cut in 0..file.len() {
            assert!(matches!(decode(&file[..cut], None), Err(GlintError::Decode(_))), "cut at {cut}");
            assert!(decode(&file[..cut], Some(1)).is_err());
        }
    }

    let chain = mip_chain();
    for cut in 0..chain.len() {
        assert_eq!(decode(&chain[..cut], None).is_ok(), cut >= 128 + 64, "cut at {cut}");
        let _ = decode(&chain[..cut], Some(1));
    }
    for cut in 0..128 {
        assert!(probe(&chain[..cut]).is_err());
    }
}

#[test]
fn bad_headers() {
    assert!(is_dds(b"DDS |") && !is_dds(b"DDS") && !is_dds(b"\x89PNG"));
    assert!(matches!(decode(&[b"DDS ".to_vec(), vec![0xA5; 4000]].concat(), None), Err(GlintError::Decode(_))));
    assert!(decode(b"DDS ", None).is_err());
    assert!(matches!(probe(&File::new(0, 4).fourcc(b"DXT1").0), Err(GlintError::Decode(_))));
    assert!(matches!(probe(&File::new(32769, 4).fourcc(b"DXT1").0), Err(GlintError::Unsupported(_))));
    assert!(matches!(decode(&File::new(32768, 32768).fourcc(b"DXT1").0, None), Err(GlintError::Decode(_))));
    assert_eq!(probe(&File::new(8, 8).fourcc(b"DXT1").mips(u32::MAX).0).unwrap().mip_levels, 4);
}

#[test]
fn unsupported_formats_are_named() {
    assert_eq!(unsupported_message(&File::new(4, 4).dx10(134).0), "DDS format ASTC 4x4 is not supported");
    assert_eq!(unsupported_message(&File::new(4, 4).dx10(187).0), "DDS format ASTC 12x12 is not supported");
    assert_eq!(unsupported_message(&File::new(4, 4).dx10(30).0), "DDS format RGBA8 (integer) is not supported");
    assert_eq!(unsupported_message(&File::new(4, 4).fourcc(b"ETC2").0), "DDS format \"ETC2\" is not supported");
    assert_eq!(unsupported_message(&File::new(4, 4).number(60).0), "DDS format number 60 (Direct3D 9) is not supported");
    assert!(unsupported_message(&File::new(4, 4).masks(0x20, 8, [0; 4]).0).contains("palette"));
}

fn noise(len: usize, mut seed: u64) -> Vec<u8> {
    let next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 32) as u8
    };
    std::iter::repeat_with(next).take(len).collect()
}

#[test]
fn random_input_never_panics() {
    let texels = noise(64 * 64 * 16, 0x9E37_79B9_7F4A_7C15);
    for format in 0..=200 {
        let _ = decode(&File::new(64, 64).dx10(format).data(&texels), None);
    }
    for seed in 1..3000u64 {
        let header = noise(148, seed.wrapping_mul(0x2545_F491_4F6C_DD1D));
        let mut file = File::new(1 + seed as u32 % 70, 1 + seed as u32 % 33).data(&texels[..2000]);
        for at in 0..3 {
            let offset = 8 + header[at] as usize % 140;
            file[offset] = header[at + 8];
        }
        file[80] = [4, 0x40, 0x41, 2, 0][seed as usize % 5];
        file[88] = [8, 16, 24, 32][seed as usize % 4];
        file[92..108].copy_from_slice(&header[92..108]);
        let _ = decode(&file, Some(header[20] as u32));
        let _ = decode(&file, None);
    }
}

#[test]
fn threaded_decode_matches_block_order() {
    let (w, h) = (512u32, 516u32);
    let blocks: Vec<u8> = (0..(w / 4) * (h / 4)).flat_map(|i| bc4_solid((i % 251) as u8)).collect();
    let img = decode(&File::new(w, h).fourcc(b"BC4U").data(&blocks), None).unwrap().image;
    for (x, y) in [(0, 0), (511, 0), (3, 257), (260, 259), (0, 515), (511, 515)] {
        assert_eq!(img.pixel(x, y), grey(((y / 4 * (w / 4) + x / 4) % 251) as u8), "{x},{y}");
    }
}

/// `cargo test -p glint-dds --release -- --ignored --nocapture`
#[test]
#[ignore = "timing only"]
fn timing_4k() {
    for (name, format, bytes) in [("BC4", 80, 8), ("BC5", 83, 16), ("BC7", 98, 16), ("BC6H", 95, 16), ("RGBA16F", 10, 128)] {
        let file = File::new(4096, 4096).dx10(format).data(&noise(1024 * 1024 * bytes, 88_172_645_463_325_252));
        let best = (0..5)
            .map(|_| {
                let start = std::time::Instant::now();
                assert!(decode(&file, None).is_ok());
                start.elapsed()
            })
            .min();
        println!("{name}: {best:?}");
    }
}
