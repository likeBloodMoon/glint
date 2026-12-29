use crate::sniff::{sniff, Kind};
use crate::{Animation, Frame};
use glint_core::{GlintError, ImageData, Result};
use image::codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder};
use image::metadata::LoopCount;
use image::{AnimationDecoder, Delay, Frames, ImageDecoder, ImageError};
use std::fs::File;
use std::io::{BufReader, Seek};
use std::path::Path;

/// Largest single canvas accepted whatever the caller's budget; headers can claim far more than exists.
const MAX_CANVAS_BYTES: u64 = 1 << 30;
const MIN_DELAY_MS: u32 = 20;
const DEFAULT_DELAY_MS: u32 = 100;

/// True if the file holds two or more animation frames. Reads headers only; false on any error.
pub fn is_animated(path: &Path) -> bool {
    File::open(path).and_then(|f| sniff(&mut BufReader::new(f))).is_ok_and(|kind| kind.is_some())
}

/// Decodes composited frames until `max_frames` or `max_bytes` of pixels, always keeping at least one.
/// `Ok(None)` means the file is not animated. A file damaged part-way yields the frames before the damage.
pub fn decode_animation(path: &Path, max_frames: usize, max_bytes: usize) -> Result<Option<Animation>> {
    let mut reader = BufReader::with_capacity(64 * 1024, File::open(path)?);
    let Some(kind) = sniff(&mut reader)? else { return Ok(None) };
    reader.rewind()?;

    match kind {
        Kind::Gif { plays } => {
            let decoder = GifDecoder::new(reader).map_err(image_error)?;
            let size = decoder.dimensions();
            collect(size, plays, max_frames, max_bytes, || Ok(decoder.into_frames()))
        }
        Kind::Apng => {
            let decoder = PngDecoder::new(reader).map_err(image_error)?;
            let size = decoder.dimensions();
            let decoder = decoder.apng().map_err(image_error)?;
            let plays = plays(decoder.loop_count());
            collect(size, plays, max_frames, max_bytes, || Ok(decoder.into_frames()))
        }
        Kind::WebP => {
            let mut decoder = WebPDecoder::new(reader).map_err(image_error)?;
            let size = decoder.dimensions();
            let plays = plays(decoder.loop_count());
            collect(size, plays, max_frames, max_bytes, || {
                decoder.set_background_color(image::Rgba([0; 4])).map_err(image_error)?;
                Ok(decoder.into_frames())
            })
        }
    }
}

fn collect<'a>(
    (width, height): (u32, u32),
    loop_count: Option<u32>,
    max_frames: usize,
    max_bytes: usize,
    open: impl FnOnce() -> Result<Frames<'a>>,
) -> Result<Option<Animation>> {
    let canvas = u64::from(width) * u64::from(height);
    if canvas == 0 {
        return Err(GlintError::decode("animation has an empty canvas"));
    }
    if canvas > MAX_CANVAS_BYTES / 4 {
        return Err(GlintError::unsupported(format!("animation canvas of {width}x{height} is too large")));
    }
    let affordable = max_bytes / (canvas as usize * 4);
    let limit = max_frames.min(affordable).max(1);

    let mut frames = Vec::new();
    for frame in open()?.take(limit) {
        let frame = match frame {
            Ok(frame) => frame,
            Err(e) if frames.is_empty() => return Err(image_error(e)),
            Err(_) => break,
        };
        let delay_ms = delay_ms(frame.delay());
        let (w, h) = frame.buffer().dimensions();
        frames.push(Frame { image: ImageData::from_rgba(w, h, frame.into_buffer().into_raw())?, delay_ms });
    }
    if frames.is_empty() || (frames.len() == 1 && limit > 1) {
        return Ok(None);
    }
    Ok(Some(Animation { width, height, frames, loop_count }))
}

fn delay_ms(delay: Delay) -> u32 {
    let (num, den) = delay.numer_denom_ms();
    let den = u64::from(den.max(1));
    let ms = ((u64::from(num) + den / 2) / den) as u32;
    if ms < MIN_DELAY_MS { DEFAULT_DELAY_MS } else { ms }
}

fn plays(count: LoopCount) -> Option<u32> {
    match count {
        LoopCount::Infinite => None,
        LoopCount::Finite(n) => Some(n.get()),
    }
}

fn image_error(e: ImageError) -> GlintError {
    match e {
        ImageError::IoError(e) => GlintError::Io(e),
        ImageError::Unsupported(e) => GlintError::unsupported(e.to_string()),
        e => GlintError::decode(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::{GifEncoder, Repeat};
    use image::{ExtendedColorType, ImageEncoder, RgbaImage};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    const RED: [u8; 4] = [255, 0, 0, 255];
    const GREEN: [u8; 4] = [0, 255, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];
    const ALL: usize = usize::MAX;

    struct TempFile(PathBuf);

    impl TempFile {
        fn new(bytes: &[u8]) -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("glint-anim-{}-{id}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("image"), bytes).unwrap();
            Self(dir)
        }
        fn path(&self) -> PathBuf {
            self.0.join("image")
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn decode(bytes: &[u8], max_frames: usize, max_bytes: usize) -> Result<Option<Animation>> {
        decode_animation(&TempFile::new(bytes).path(), max_frames, max_bytes)
    }

    fn animated(bytes: &[u8]) -> bool {
        is_animated(&TempFile::new(bytes).path())
    }

    fn gif(frames: &[([u8; 4], u32)], repeat: Option<Repeat>) -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = GifEncoder::new(&mut out);
        if let Some(repeat) = repeat {
            enc.set_repeat(repeat).unwrap();
        }
        for &(rgba, ms) in frames {
            let img = RgbaImage::from_pixel(4, 3, image::Rgba(rgba));
            enc.encode_frame(image::Frame::from_parts(img, 0, 0, Delay::from_numer_denom_ms(ms, 1))).unwrap();
        }
        drop(enc);
        out
    }

    fn rgb_gif(repeat: Option<Repeat>) -> Vec<u8> {
        gif(&[(RED, 50), (GREEN, 0), (BLUE, 200)], repeat)
    }

    fn png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::new();
        image::codecs::png::PngEncoder::new(&mut out)
            .write_image(&ImageData::filled(w, h, rgba).pixels, w, h, ExtendedColorType::Rgba8)
            .unwrap();
        out
    }

    fn webp(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::new();
        image::codecs::webp::WebPEncoder::new_lossless(&mut out)
            .write_image(&ImageData::filled(w, h, rgba).pixels, w, h, ExtendedColorType::Rgba8)
            .unwrap();
        out
    }

    fn png_chunk(id: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let body = [id, data].concat();
        let crc = !body.iter().fold(!0u32, |crc, &b| {
            (0..8).fold(crc ^ u32::from(b), |c, _| if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 })
        });
        [&(data.len() as u32).to_be_bytes()[..], &body, &crc.to_be_bytes()].concat()
    }

    fn idat(png: &[u8]) -> Vec<u8> {
        let (mut at, mut out) = (8, Vec::new());
        while at < png.len() {
            let len = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
            if &png[at + 4..at + 8] == b"IDAT" {
                out.extend_from_slice(&png[at + 8..at + 8 + len]);
            }
            at += len + 12;
        }
        out
    }

    /// 4x3 red, then a 2x1 blue patch at (1, 1) over it.
    fn apng(plays: u32) -> Vec<u8> {
        let base = png(4, 3, RED);
        let fctl = |seq: u32, rect: [u32; 4], num: u16, den: u16| {
            let mut d = seq.to_be_bytes().to_vec();
            rect.iter().for_each(|v| d.extend(v.to_be_bytes()));
            d.extend(num.to_be_bytes());
            d.extend(den.to_be_bytes());
            d.extend([0, 0]);
            png_chunk(b"fcTL", &d)
        };
        [
            base[..33].to_vec(),
            png_chunk(b"acTL", &[2u32.to_be_bytes(), plays.to_be_bytes()].concat()),
            fctl(0, [4, 3, 0, 0], 1, 10),
            png_chunk(b"IDAT", &idat(&base)),
            fctl(1, [2, 1, 1, 1], 1, 4),
            png_chunk(b"fdAT", &[&2u32.to_be_bytes()[..], &idat(&png(2, 1, BLUE))].concat()),
            png_chunk(b"IEND", &[]),
        ]
        .concat()
    }

    fn riff_chunk(id: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = [&id[..], &(data.len() as u32).to_le_bytes(), data].concat();
        out.resize(out.len() + (data.len() & 1), 0);
        out
    }

    /// 4x3 red, then a 2x1 blue patch at (2, 0) over it.
    fn animated_webp(plays: u16) -> Vec<u8> {
        let u24 = |v: u32| v.to_le_bytes()[..3].to_vec();
        let anmf = |x: u32, w: u32, h: u32, ms: u32, rgba| {
            let head = [u24(x / 2), u24(0), u24(w - 1), u24(h - 1), u24(ms), vec![0]].concat();
            riff_chunk(b"ANMF", &[&head[..], &webp(w, h, rgba)[12..]].concat())
        };
        let body = [
            b"WEBP".to_vec(),
            riff_chunk(b"VP8X", &[vec![0x12, 0, 0, 0], u24(3), u24(2)].concat()),
            riff_chunk(b"ANIM", &[&[0; 4][..], &plays.to_le_bytes()].concat()),
            anmf(0, 4, 3, 40, RED),
            anmf(2, 2, 1, 5, BLUE),
        ]
        .concat();
        riff_chunk(b"RIFF", &body)
    }

    #[test]
    fn gif_frames_and_delays() {
        let bytes = rgb_gif(Some(Repeat::Infinite));
        assert!(animated(&bytes));
        let anim = decode(&bytes, ALL, ALL).unwrap().unwrap();
        assert_eq!((anim.width, anim.height, anim.loop_count), (4, 3, None));
        assert_eq!(anim.frames.iter().map(|f| f.delay_ms).collect::<Vec<_>>(), [50, 100, 200]);
        for (frame, rgba) in anim.frames.iter().zip([RED, GREEN, BLUE]) {
            assert_eq!(frame.image, ImageData::filled(4, 3, rgba));
        }
    }

    #[test]
    fn gif_loop_counts_follow_browsers() {
        let count = |repeat| decode(&rgb_gif(repeat), ALL, ALL).unwrap().unwrap().loop_count;
        assert_eq!(count(None), Some(1));
        assert_eq!(count(Some(Repeat::Finite(2))), Some(3));
        assert_eq!(count(Some(Repeat::Infinite)), None);
    }

    #[test]
    fn limits_keep_a_prefix_and_at_least_one_frame() {
        let bytes = rgb_gif(None);
        let len = |frames, budget| decode(&bytes, frames, budget).unwrap().unwrap().frames.len();
        let frame_bytes = 4 * 3 * 4;
        assert_eq!(len(2, ALL), 2);
        assert_eq!(len(ALL, frame_bytes * 2), 2);
        assert_eq!(len(ALL, frame_bytes * 3 - 1), 2);
        assert_eq!(len(ALL, 0), 1);
        assert_eq!(len(0, ALL), 1);
    }

    #[test]
    fn apng_is_composited() {
        let bytes = apng(3);
        assert!(animated(&bytes));
        let anim = decode(&bytes, ALL, ALL).unwrap().unwrap();
        assert_eq!((anim.width, anim.height, anim.loop_count), (4, 3, Some(3)));
        assert_eq!(anim.frames.iter().map(|f| f.delay_ms).collect::<Vec<_>>(), [100, 250]);
        assert_eq!(anim.frames[0].image, ImageData::filled(4, 3, RED));
        let mut second = ImageData::filled(4, 3, RED);
        second.set_pixel(1, 1, BLUE);
        second.set_pixel(2, 1, BLUE);
        assert_eq!(anim.frames[1].image, second);
        assert_eq!(decode(&apng(0), ALL, ALL).unwrap().unwrap().loop_count, None);
    }

    #[test]
    fn webp_is_composited() {
        let bytes = animated_webp(2);
        assert!(animated(&bytes));
        let anim = decode(&bytes, ALL, ALL).unwrap().unwrap();
        assert_eq!((anim.width, anim.height, anim.loop_count), (4, 3, Some(2)));
        assert_eq!(anim.frames.iter().map(|f| f.delay_ms).collect::<Vec<_>>(), [40, 100]);
        let mut second = ImageData::filled(4, 3, RED);
        second.set_pixel(2, 0, BLUE);
        second.set_pixel(3, 0, BLUE);
        assert_eq!(anim.frames[1].image, second);
    }

    #[test]
    fn stills_and_junk_are_not_animated() {
        let stills =
            [png(4, 3, RED), webp(4, 3, RED), gif(&[(RED, 50)], Some(Repeat::Infinite)), b"hello".to_vec(), vec![]];
        for bytes in stills {
            assert!(!animated(&bytes));
            assert!(decode(&bytes, ALL, ALL).unwrap().is_none());
        }
    }

    #[test]
    fn missing_file() {
        let path = Path::new("/no/such/glint/file.gif");
        assert!(!is_animated(path));
        assert!(matches!(decode_animation(path, ALL, ALL), Err(GlintError::Io(_))));
    }

    #[test]
    fn truncation_never_panics() {
        for bytes in [rgb_gif(None), apng(0), animated_webp(0)] {
            for len in 0..bytes.len() {
                if let Ok(Some(anim)) = decode(&bytes[..len], ALL, ALL) {
                    assert!(anim.frames.len() >= 2);
                }
            }
        }
    }

    #[test]
    fn huge_canvas_is_refused() {
        let mut bytes = rgb_gif(None);
        bytes[6..10].fill(0xFF);
        assert!(matches!(decode(&bytes, ALL, ALL), Err(GlintError::Unsupported(_))));
    }
}
