//! Fast path for JPEG. Every function returns `None` when it cannot handle the file, and the caller falls
//! back to the generic decoder, which alone decides how damaged or exotic files behave.

use crate::color::Profile;
use crate::pixels;
use crate::{DecodeOptions, Decoded, MAX_PIXELS};
use glint_core::{ImageData, ImageFormat, Orientation};
use glint_pjpeg::{progressive_to_baseline, RowIndex};
use std::sync::mpsc;
use zune_core::bytestream::ZCursor;
use zune_core::colorspace::ColorSpace;
use zune_core::options::{DecoderOptions, JpegScale};
use zune_jpeg::{JpegDecoder, ScanlineDecodeSession, ScanlineReadStatus, ScanlineStatus};

const MIN_PARALLEL_PIXELS: usize = 1 << 20;
/// More than the tallest stripe the decoder hands out at once.
const MAX_STRIPE_ROWS: usize = 32;
const CHUNK_ROWS: usize = 64;
/// Rows decoded before they are turned. More of them write longer runs at a time but need more cache.
const TURNED_ROWS: usize = 128;
/// Rows of a shrunk picture gathered before they go to their place.
const SHRUNK_ROWS: usize = 32;
/// Pictures that shrink by at least this much are left to the decoder's own scaling, which then skips most of
/// the work after entropy decoding.
const SCALED_BY_DECODER: usize = 8;
/// With fewer threads than this `decode_piped` is at least as fast for pictures that need turning, unless
/// restart markers save the bands the search for MCU rows.
const MIN_TURNED_THREADS: usize = 3;

type Decoder<'a> = JpegDecoder<ZCursor<&'a [u8]>>;

fn open(bytes: &[u8], out: ColorSpace, strict: bool) -> Option<Decoder<'_>> {
    let options = DecoderOptions::default()
        .jpeg_set_out_colorspace(out)
        .set_strict_mode(strict)
        .set_max_width(usize::MAX)
        .set_max_height(usize::MAX);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder.decode_headers().ok()?;
    Some(decoder)
}

pub(crate) fn decode(bytes: &[u8], opts: &DecodeOptions, threads: usize) -> Option<Decoded> {
    let mut decoder = open(bytes, ColorSpace::RGBA, false)?;
    // The decoder has no RGB to RGBA conversion, and anything rarer is left to the generic path.
    if !matches!(
        decoder.input_colorspace()?,
        ColorSpace::YCbCr | ColorSpace::Luma | ColorSpace::CMYK | ColorSpace::YCCK
    ) {
        return None;
    }
    let (width, height) = decoder.dimensions()?;
    let (w, h) = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return None;
    }
    let orientation = decoder
        .exif()
        .and_then(|exif| image::metadata::Orientation::from_exif_chunk(exif))
        .map_or(Orientation::Normal, |o| Orientation::from_exif(u32::from(o.to_exif())));
    let applied = if opts.apply_orientation { orientation } else { Orientation::Normal };
    let profile = match decoder.icc_profile() {
        Some(icc) => Profile::embedded(icc),
        None => decoder.exif().and_then(|exif| Profile::from_exif(exif)),
    };
    // Progressive files are rendered in one go at the end, so streaming their rows only adds copies.
    let buffered = decoder.buffers_all_coefficients()?;
    let threads = if width * height < MIN_PARALLEL_PIXELS { 1 } else { threads };
    // The same picture in a form that can be decoded in bands.
    let baseline = if buffered && threads > 1 { progressive_to_baseline(bytes, threads) } else { None };
    let route = |usual| if baseline.is_some() { "progressive JPEG, every core" } else { usual };
    let bytes = baseline.as_deref().unwrap_or(bytes);

    let (out_w, out_h, mut rgba) = match opts.max_dimension.and_then(|max| pixels::fit_within(w, h, max)) {
        Some((tw, th)) => {
            drop(decoder);
            let (size, target) = ((width, height), (tw as usize, th as usize));
            if let Some(rgba) = decode_shrunk(bytes, size, target, applied, threads) {
                crate::note(|n| n.route = route("every core, at screen size"));
                if applied.swaps_axes() { (th, tw, rgba) } else { (tw, th, rgba) }
            } else {
                let (rgb, reduced, scale) = decode_reduced(bytes, size, target, threads)?;
                if baseline.is_some() {
                    crate::note(|n| n.route = route(""));
                }
                let extent = (width as f64 * scale, height as f64 * scale);
                let small = pixels::downscale_extent::<3>(&rgb, reduced, extent, target).ok()?;
                pixels::orient(small, tw, th, applied).ok()?
            }
        }
        None => {
            let mut rgba = pixels::zeroed(width * height * 4).ok()?;
            let banded = if applied == Orientation::Normal {
                decode_bands(bytes, &mut rgba, width * 4, ColorSpace::RGBA, None, threads)
            } else if threads >= MIN_TURNED_THREADS || (threads > 1 && Restarts::parse(bytes).is_some()) {
                decode_turned_bands(bytes, &mut rgba, (width, height), applied, threads)
            } else {
                None
            };
            if banded.is_some() {
                crate::note(|n| n.route = route("every core"));
                if applied.swaps_axes() { (h, w, rgba) } else { (w, h, rgba) }
            } else if buffered {
                crate::note(|n| n.route = "progressive JPEG, one core");
                decoder.decode_into(&mut rgba).ok()?;
                pixels::orient(rgba, w, h, applied).ok()?
            } else if threads > 1 {
                crate::note(|n| n.route = "two cores");
                decode_piped(&mut decoder, &mut rgba, (width, height), applied)?;
                if applied.swaps_axes() { (h, w, rgba) } else { (w, h, rgba) }
            } else {
                crate::note(|n| n.route = "one core");
                decode_rows(&mut decoder, &mut rgba, width * 4, 0)?;
                pixels::orient(rgba, w, h, applied).ok()?
            }
        }
    };
    let (profile, converted) = Profile::apply(profile, &mut rgba, opts);
    Some(Decoded {
        image: ImageData::from_rgba(out_w, out_h, rgba).ok()?,
        format: ImageFormat::Jpeg,
        original_size: if applied.swaps_axes() { (h, w) } else { (w, h) },
        orientation,
        profile,
        converted,
    })
}

/// RGB8 pixels at the smallest DCT scale that still covers `target`, their size and the scale.
fn decode_reduced(
    bytes: &[u8],
    size: (usize, usize),
    target: (usize, usize),
    threads: usize,
) -> Option<(Vec<u8>, (usize, usize), f64)> {
    let mut decoder = open(bytes, ColorSpace::RGB, false)?;
    let reduced = [JpegScale::Eighth, JpegScale::Quarter, JpegScale::Half].into_iter().find_map(|scale| {
        let covers = |full: usize, target: usize| full * scale.numerator() >= target * scale.denominator();
        let reduced = decoder.scaled_dimensions(scale)?;
        (covers(size.0, target.0) && covers(size.1, target.1)).then_some((scale, reduced))
    });
    let (scale, (w, h)) = reduced.map_or((None, size), |(scale, size)| (Some(scale), size));
    let buffered = decoder.buffers_all_coefficients()?;
    // Reports a truncated file instead of padding it.
    decoder.set_incremental_mode(!buffered);
    let mut rgb = pixels::zeroed(w * h * 3).ok()?;
    if decode_bands(bytes, &mut rgb, w * 3, ColorSpace::RGB, scale, threads).is_none() {
        match scale {
            Some(scale) => decoder.decode_scaled_into(scale, &mut rgb).ok()?,
            None if buffered => decoder.decode_into(&mut rgb).ok()?,
            None => decode_rows(&mut decoder, &mut rgb, w * 3, 0)?,
        }
    }
    let factor = scale.map_or(1.0, |s| s.numerator() as f64 / s.denominator() as f64);
    Some((rgb, (w, h), factor))
}

/// Decodes to `target` size and turns the result, without ever holding the full-size picture: every thread
/// averages blocks of pixels as soon as they are decoded. `None` if the file cannot be decoded in bands or is
/// less than twice or at least eight times as big as the target.
fn decode_shrunk(
    bytes: &[u8],
    (w, h): (usize, usize),
    (tw, th): (usize, usize),
    orientation: Orientation,
    threads: usize,
) -> Option<Vec<u8>> {
    let covers = |k: &usize| w >= tw * k && h >= th * k;
    if covers(&SCALED_BY_DECODER) {
        return None;
    }
    let k = [4, 2].into_iter().find(covers)?;
    if (w, h) == (tw * k, th * k) {
        return decode_shrunk_bands::<4>(bytes, (w, h), k, orientation, threads);
    }
    let rgb = decode_shrunk_bands::<3>(bytes, (w, h), k, Orientation::Normal, threads)?;
    let extent = (w as f64 / k as f64, h as f64 / k as f64);
    let small = pixels::downscale_extent::<3>(&rgb, (w.div_ceil(k), h.div_ceil(k)), extent, (tw, th)).ok()?;
    Some(pixels::orient(small, tw as u32, th as u32, orientation).ok()?.2)
}

/// Decodes in bands and replaces each block of `k`x`k` pixels by its average, in RGB or RGBA depending on `N`.
fn decode_shrunk_bands<const N: usize>(
    bytes: &[u8],
    (w, h): (usize, usize),
    k: usize,
    orientation: Orientation,
    threads: usize,
) -> Option<Vec<u8>> {
    let (jpeg, bands) = plan_bands(bytes, w, None, threads)?;
    // Bands start at multiples of the MCU height, so no block is split between two of them.
    let mut bounds = vec![0];
    let mut end = 0;
    for band in &bands {
        if end % k != 0 {
            return None;
        }
        end += band.rows;
        bounds.push(end.div_ceil(k));
    }
    let (sw, sh) = (w.div_ceil(k), h.div_ceil(k));
    if end != h {
        return None;
    }
    let mut dst = pixels::zeroed(sw * sh * N).ok()?;
    let parts = pixels::split_oriented::<N>(&mut dst, (sw, sh), &bounds, orientation);
    std::thread::scope(|s| {
        let mut workers = Vec::with_capacity(bands.len());
        for (band, mut out) in bands.into_iter().zip(parts) {
            let jpeg = &jpeg;
            workers.push(s.spawn(move || {
                let bytes = jpeg.slice(band.units)?;
                let mut decoder = open(&bytes, ColorSpace::RGBA, true)?;
                let mut session = start_at(&mut decoder, band.skip)?;
                let size = (sw, band.rows.div_ceil(k));
                let mut chunk = pixels::zeroed(w * 4 * MAX_STRIPE_ROWS).ok()?;
                let mut shrinker = pixels::Shrinker::<N>::new(k, w);
                let mut small = vec![0; sw * N * SHRUNK_ROWS];
                let (mut y, mut written, mut waiting) = (0, 0, 0);
                while y < band.rows {
                    let rows = read_rows(&mut session, &mut chunk, w * 4)?.min(band.rows - y);
                    if rows == 0 {
                        return None;
                    }
                    for row in chunk[..rows * w * 4].chunks_exact(w * 4) {
                        y += 1;
                        if !shrinker.add(row) && y < band.rows {
                            continue;
                        }
                        shrinker.finish(&mut small[waiting * sw * N..][..sw * N]);
                        waiting += 1;
                        if waiting == SHRUNK_ROWS || y == band.rows {
                            let ready = &small[..waiting * sw * N];
                            pixels::orient_rows::<N>(ready, written, size, orientation, &mut out);
                            written += waiting;
                            waiting = 0;
                        }
                    }
                }
                Some(())
            }));
        }
        workers.into_iter().try_for_each(|w| w.join().ok()?)
    })?;
    Some(dst)
}

/// Reads scanlines until `out` cannot take another whole stripe or the image ends; returns the rows read.
fn read_rows(
    session: &mut ScanlineDecodeSession<'_, ZCursor<&[u8]>>,
    out: &mut [u8],
    stride: usize,
) -> Option<usize> {
    let capacity = out.len() / stride;
    let mut rows = 0;
    while rows == 0 || rows + MAX_STRIPE_ROWS <= capacity {
        match session.read_scanlines(&mut out[rows * stride..], stride).ok()? {
            ScanlineReadStatus::RowsProcessed { rows: n } if n > 0 => rows += n,
            ScanlineReadStatus::Complete => break,
            _ => return None,
        }
    }
    Some(rows)
}

/// Decodes on this thread while another one writes the oriented result, which keeps the decoder in cache and
/// moves the page faults of the big output buffer off the critical path.
fn decode_piped(
    decoder: &mut Decoder<'_>,
    dst: &mut [u8],
    (w, h): (usize, usize),
    orientation: Orientation,
) -> Option<()> {
    let stride = w * 4;
    let mut session = decoder.scanline_output();
    if session.start().ok()? != ScanlineStatus::Ready {
        return None;
    }
    std::thread::scope(|s| {
        let (full, chunks) = mpsc::channel::<(usize, usize, Vec<u8>)>();
        let (recycle, empty) = mpsc::channel::<Vec<u8>>();
        for _ in 0..3 {
            recycle.send(pixels::zeroed(stride * CHUNK_ROWS).ok()?).ok()?;
        }
        s.spawn(move || {
            let mut out = pixels::split_oriented::<4>(dst, (w, h), &[0, h], orientation).remove(0);
            for (y, rows, chunk) in chunks {
                pixels::orient_rows::<4>(&chunk[..rows * stride], y, (w, h), orientation, &mut out);
                // Fails once the decoder is done, while the last chunks are still being written.
                let _ = recycle.send(chunk);
            }
        });
        let mut y = 0;
        while y < h {
            let mut chunk = empty.recv().ok()?;
            let rows = read_rows(&mut session, &mut chunk, stride)?;
            if rows == 0 {
                return None;
            }
            full.send((y, rows, chunk)).ok()?;
            y += rows;
        }
        Some(())
    })
}

/// A baseline JPEG whose restart markers allow decoding from the middle.
struct Restarts<'a> {
    /// Everything up to the entropy-coded data, without metadata.
    header: Vec<u8>,
    /// Where `header` stores the image height.
    height_at: usize,
    height: usize,
    mcu_height: usize,
    /// MCU rows between two points where a restart falls on the start of a row.
    unit_rows: usize,
    unit_segments: usize,
    units: usize,
    segments: Vec<&'a [u8]>,
}

impl<'a> Restarts<'a> {
    fn parse(bytes: &'a [u8]) -> Option<Self> {
        let be16 = |b: &[u8], at: usize| Some(usize::from(u16::from_be_bytes([*b.get(at)?, *b.get(at + 1)?])));
        let mut header = bytes.get(..2)?.to_vec();
        let mut frame = None;
        let mut interval = 0;
        let mut at = 2;
        let data = loop {
            if *bytes.get(at)? != 0xff {
                return None;
            }
            let marker = *bytes.get(at + 1)?;
            if marker == 0xff {
                at += 1;
                continue;
            }
            let end = at + 2 + be16(bytes, at + 2)?;
            let body = bytes.get(at + 4..end)?;
            match marker {
                0xc0 | 0xc1 if frame.is_none() => {
                    let count = usize::from(*body.get(5)?);
                    let sampling = body.get(6..6 + count * 3)?.chunks_exact(3).map(|c| (c[1] >> 4, c[1] & 15));
                    let (sh, sv) = sampling.fold((0, 0), |m, s| (m.0.max(s.0), m.1.max(s.1)));
                    let grey_ok = count > 1 || (sh, sv) == (1, 1);
                    if body[0] != 8 || sh == 0 || sv == 0 || !grey_ok {
                        return None;
                    }
                    frame = Some((be16(body, 3)?, be16(body, 1)?, count, usize::from(sh) * 8, usize::from(sv) * 8));
                    header.extend_from_slice(&bytes[at..end]);
                }
                0xc4 | 0xdb | 0xe0 | 0xee => header.extend_from_slice(&bytes[at..end]),
                0xdd => {
                    interval = be16(body, 0)?;
                    header.extend_from_slice(&bytes[at..end]);
                }
                0xda => {
                    if usize::from(*body.first()?) != frame?.2 {
                        return None;
                    }
                    header.extend_from_slice(&bytes[at..end]);
                    break bytes.get(end..)?;
                }
                0xe1..=0xef | 0xfe => {}
                _ => return None,
            }
            at = end;
        };
        let (width, height, _, mcu_width, mcu_height) = frame?;
        if interval == 0 || width == 0 || height == 0 {
            return None;
        }
        let per_row = width.div_ceil(mcu_width);
        let rows = height.div_ceil(mcu_height);
        let common = gcd(interval, per_row);
        let unit_rows = interval / common;
        let segments = split_segments(data)?;
        if segments.len() != (per_row * rows).div_ceil(interval) {
            return None;
        }
        Some(Self {
            height_at: find_height(&header)?,
            header,
            height,
            mcu_height,
            unit_rows,
            unit_segments: per_row / common,
            units: rows.div_ceil(unit_rows),
            segments,
        })
    }

    /// A standalone JPEG of the given units.
    fn slice(&self, units: std::ops::Range<usize>) -> Option<Vec<u8>> {
        let last = (units.end * self.unit_segments).min(self.segments.len());
        let segments = self.segments.get(units.start * self.unit_segments..last)?;
        let height = u16::try_from(self.row(units.end) - self.row(units.start)).ok()?;
        let size = segments.iter().map(|s| s.len() + 2).sum::<usize>();
        let mut out = Vec::with_capacity(self.header.len() + size);
        out.extend_from_slice(&self.header);
        out.get_mut(self.height_at..self.height_at + 2)?.copy_from_slice(&height.to_be_bytes());
        for (i, segment) in segments.iter().enumerate() {
            if i > 0 {
                out.extend_from_slice(&[0xff, 0xd0 + ((i - 1) % 8) as u8]);
            }
            out.extend_from_slice(segment);
        }
        out.extend_from_slice(&[0xff, 0xd9]);
        Some(out)
    }

    /// First pixel row of a unit.
    fn row(&self, unit: usize) -> usize {
        (unit * self.unit_rows * self.mcu_height).min(self.height)
    }
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// Offset of the height field in a header made of complete segments.
fn find_height(header: &[u8]) -> Option<usize> {
    let mut at = 2;
    loop {
        if matches!(header.get(at + 1)?, 0xc0 | 0xc1) {
            return Some(at + 5);
        }
        at += 2 + usize::from(u16::from_be_bytes([*header.get(at + 2)?, *header.get(at + 3)?]));
    }
}

/// Splits entropy-coded data at its restart markers. `None` unless they are in sequence and end in EOI.
fn split_segments(data: &[u8]) -> Option<Vec<&[u8]>> {
    let mut segments = Vec::new();
    let (mut start, mut at) = (0, 0);
    loop {
        while data.get(at..at + 32).is_some_and(|c| c.iter().fold(true, |ok, &b| ok & (b != 0xff))) {
            at += 32;
        }
        at += data.get(at..)?.iter().position(|&b| b == 0xff)?;
        match *data.get(at + 1)? {
            0 => at += 2,
            0xff => at += 1,
            marker @ 0xd0..=0xd7 if usize::from(marker - 0xd0) == segments.len() % 8 => {
                segments.push(&data[start..at]);
                at += 2;
                start = at;
            }
            0xd9 => {
                segments.push(&data[start..at]);
                return Some(segments);
            }
            _ => return None,
        }
    }
}

/// A JPEG that can be cut into bands of whole units, each one or more MCU rows.
enum Sliceable<'a> {
    Restarts(Restarts<'a>),
    Rows(RowIndex<'a>),
}

impl<'a> Sliceable<'a> {
    fn open(bytes: &'a [u8], threads: usize) -> Option<Self> {
        match Restarts::parse(bytes) {
            Some(restarts) => Some(Self::Restarts(restarts)),
            None => RowIndex::build(bytes, threads).map(Self::Rows),
        }
    }

    fn units(&self) -> usize {
        match self {
            Self::Restarts(jpeg) => jpeg.units,
            Self::Rows(jpeg) => jpeg.mcu_rows(),
        }
    }

    /// A standalone JPEG of the given units.
    fn slice(&self, units: std::ops::Range<usize>) -> Option<Vec<u8>> {
        match self {
            Self::Restarts(jpeg) => jpeg.slice(units),
            Self::Rows(jpeg) => jpeg.slice(units),
        }
    }

    /// First pixel row of a unit.
    fn row(&self, unit: usize) -> usize {
        match self {
            Self::Restarts(jpeg) => jpeg.row(unit),
            Self::Rows(jpeg) => (unit * jpeg.mcu_height()).min(jpeg.height()),
        }
    }

    /// Splits the units into bands that take about equally long; returns the `bands + 1` boundaries.
    fn split(&self, bands: usize, width: usize) -> Vec<usize> {
        let units = self.units();
        let jpeg = match self {
            Self::Restarts(_) => return (0..=bands).map(|band| units * band / bands).collect(),
            Self::Rows(jpeg) => jpeg,
        };
        // Four pixels cost about as much as a byte of entropy-coded data.
        let cost = |unit: usize| jpeg.offset(unit) + self.row(unit) * width / 4;
        let total = cost(units);
        let mut bounds = vec![0];
        let mut unit = 0;
        for band in 1..bands {
            // Leaves at least one unit for each band still to come.
            let last = units - (bands - band);
            unit += 1;
            while unit < last && cost(unit) < total / bands * band {
                unit += 1;
            }
            bounds.push(unit);
        }
        bounds.push(units);
        bounds
    }
}

/// A band as one thread decodes it: together with the unit above and below, because chroma upsampling reads
/// across the seam.
struct Band {
    units: std::ops::Range<usize>,
    /// Pixel rows to drop at the top.
    skip: usize,
    /// Pixel rows to keep.
    rows: usize,
}

/// Prepares decoding in up to `threads` bands. `None` if the file or its size does not allow at least two.
fn plan_bands(
    bytes: &[u8],
    width: usize,
    scale: Option<JpegScale>,
    threads: usize,
) -> Option<(Sliceable<'_>, Vec<Band>)> {
    if threads < 2 {
        return None;
    }
    let jpeg = Sliceable::open(bytes, threads)?;
    let units = jpeg.units();
    let bands = threads.min(units / 4);
    if bands < 2 {
        return None;
    }
    let row = |unit: usize| {
        let row = jpeg.row(unit);
        scale.map_or(row, |s| (row * s.numerator()).div_ceil(s.denominator()))
    };
    let bounds = jpeg.split(bands, width);
    let bands = bounds.windows(2).map(|band| {
        let units = band[0].saturating_sub(1)..(band[1] + 1).min(units);
        Band { skip: row(band[0]) - row(units.start), rows: row(band[1]) - row(band[0]), units }
    });
    let bands = bands.collect();
    Some((jpeg, bands))
}

/// Decodes horizontal bands on separate threads.
fn decode_bands(
    bytes: &[u8],
    dst: &mut [u8],
    stride: usize,
    color: ColorSpace,
    scale: Option<JpegScale>,
    threads: usize,
) -> Option<()> {
    let (jpeg, bands) = plan_bands(bytes, stride / color.num_components(), scale, threads)?;
    std::thread::scope(|s| {
        let mut rest = dst;
        let mut workers = Vec::with_capacity(bands.len());
        for Band { units, skip, rows } in bands {
            let (out, tail) = std::mem::take(&mut rest).split_at_mut_checked(rows * stride)?;
            rest = tail;
            let jpeg = &jpeg;
            workers.push(s.spawn(move || decode_band(&jpeg.slice(units)?, out, stride, skip, color, scale)));
        }
        workers.into_iter().try_for_each(|w| w.join().ok()?)?;
        rest.is_empty().then_some(())
    })
}

/// Like [`decode_bands`] in RGBA at full size, but each thread puts its rows where `orientation` wants them.
fn decode_turned_bands(
    bytes: &[u8],
    dst: &mut [u8],
    (w, h): (usize, usize),
    orientation: Orientation,
    threads: usize,
) -> Option<()> {
    let (jpeg, bands) = plan_bands(bytes, w, None, threads)?;
    let mut bounds = vec![0];
    bounds.extend(bands.iter().scan(0, |y, band| {
        *y += band.rows;
        Some(*y)
    }));
    if bounds.last() != Some(&h) {
        return None;
    }
    let parts = pixels::split_oriented::<4>(dst, (w, h), &bounds, orientation);
    std::thread::scope(|s| {
        let mut workers = Vec::with_capacity(bands.len());
        for (band, mut out) in bands.into_iter().zip(parts) {
            let jpeg = &jpeg;
            workers.push(s.spawn(move || {
                let bytes = jpeg.slice(band.units)?;
                let mut decoder = open(&bytes, ColorSpace::RGBA, true)?;
                let mut session = start_at(&mut decoder, band.skip)?;
                let mut chunk = pixels::zeroed(w * 4 * TURNED_ROWS).ok()?;
                let mut y = 0;
                while y < band.rows {
                    let rows = read_rows(&mut session, &mut chunk, w * 4)?.min(band.rows - y);
                    if rows == 0 {
                        return None;
                    }
                    pixels::orient_rows::<4>(&chunk[..rows * w * 4], y, (w, band.rows), orientation, &mut out);
                    y += rows;
                }
                Some(())
            }));
        }
        workers.into_iter().try_for_each(|w| w.join().ok()?)
    })?;
    #[cfg(test)]
    tests::TURNED_IN_BANDS.set(tests::TURNED_IN_BANDS.get() + 1);
    Some(())
}

fn decode_band(
    bytes: &[u8],
    out: &mut [u8],
    stride: usize,
    skip: usize,
    color: ColorSpace,
    scale: Option<JpegScale>,
) -> Option<()> {
    let mut decoder = open(bytes, color, true)?;
    if let Some(scale) = scale {
        let mut all = pixels::zeroed(decoder.scaled_output_buffer_size(scale)?).ok()?;
        decoder.decode_scaled_into(scale, &mut all).ok()?;
        out.copy_from_slice(all.get(skip * stride..skip * stride + out.len())?);
        return Some(());
    }
    decode_rows(&mut decoder, out, stride, skip)
}

/// Starts reading rows at row `skip`.
fn start_at<'d, 'b>(
    decoder: &'d mut Decoder<'b>,
    skip: usize,
) -> Option<ScanlineDecodeSession<'d, ZCursor<&'b [u8]>>> {
    let mut session = decoder.scanline_output();
    if session.start().ok()? != ScanlineStatus::Ready {
        return None;
    }
    let mut skipped = 0;
    while skipped < skip {
        match session.skip_scanlines(skip - skipped).ok()? {
            ScanlineReadStatus::RowsProcessed { rows } if rows > 0 => skipped += rows,
            _ => return None,
        }
    }
    Some(session)
}

/// Fills `out` with rows after skipping `skip`. `None` when the data ends early, unlike `decode_into`, which
/// leaves the missing rows untouched.
fn decode_rows(decoder: &mut Decoder<'_>, out: &mut [u8], stride: usize, skip: usize) -> Option<()> {
    let mut session = start_at(decoder, skip)?;
    let mut done = 0;
    while done < out.len() {
        match read_rows(&mut session, &mut out[done..], stride)? {
            0 => return None,
            rows => done += rows * stride,
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode_generic;

    const FILES: [(&str, &[u8]); 8] = [
        ("rst_420", include_bytes!("../tests/data/rst_420.jpg")),
        ("rst_422", include_bytes!("../tests/data/rst_422.jpg")),
        ("rst_444", include_bytes!("../tests/data/rst_444.jpg")),
        ("grey", include_bytes!("../tests/data/grey.jpg")),
        ("plain_420", include_bytes!("../tests/data/plain_420.jpg")),
        ("progressive_420", include_bytes!("../tests/data/progressive_420.jpg")),
        ("cmyk", include_bytes!("../tests/data/cmyk.jpg")),
        ("rgb", include_bytes!("../tests/data/rgb.jpg")),
    ];
    const SIZE: (usize, usize) = (202, 306);
    const THREADS: [usize; 5] = [2, 3, 4, 8, 16];

    /// All thread counts for a small picture, a different one for each `turn` for a big one.
    fn thread_counts((w, h): (usize, usize), turn: usize) -> Vec<usize> {
        if w * h < 100_000 { THREADS.to_vec() } else { vec![THREADS[turn % THREADS.len()]] }
    }

    thread_local! {
        /// Counts the pictures this thread has decoded with `decode_turned_bands`.
        pub(super) static TURNED_IN_BANDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    fn generic(bytes: &[u8], max_dimension: Option<u32>) -> Vec<u8> {
        let opts = DecodeOptions { max_dimension, ..Default::default() };
        decode_generic(bytes, ImageFormat::Jpeg, &opts).unwrap().image.pixels
    }

    fn worst(a: &[u8], b: &[u8]) -> u8 {
        assert_eq!(a.len(), b.len());
        a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0)
    }

    #[test]
    fn direct_and_piped_decoding_match_the_generic_path() {
        for (name, bytes) in FILES {
            let want = generic(bytes, None);
            let direct = decode(bytes, &DecodeOptions::default(), 1);
            if name == "rgb" {
                assert!(direct.is_none());
                assert!(crate::decode_bytes(bytes, &DecodeOptions::default()).unwrap().image.pixels == want);
                continue;
            }
            assert!(worst(&direct.unwrap().image.pixels, &want) <= 1, "{name}");
            for exif in 1..=8 {
                let o = Orientation::from_exif(exif);
                let mut piped = vec![0; want.len()];
                decode_piped(&mut open(bytes, ColorSpace::RGBA, false).unwrap(), &mut piped, SIZE, o).unwrap();
                let turned = pixels::orient(want.clone(), SIZE.0 as u32, SIZE.1 as u32, o).unwrap().2;
                assert!(worst(&piped, &turned) <= 1, "{name} exif {exif}");
            }
        }
    }

    #[test]
    fn bands_match_the_generic_path_without_seams() {
        for (name, bytes) in &FILES[..4] {
            let want = generic(bytes, None);
            for threads in [2, 3, 4, 16] {
                let mut out = vec![0; want.len()];
                let done = decode_bands(bytes, &mut out, SIZE.0 * 4, ColorSpace::RGBA, None, threads);
                assert!(done.is_some(), "{name} x{threads}");
                assert!(worst(&out, &want) <= 1, "{name} x{threads}");
            }
            for scale in [JpegScale::Eighth, JpegScale::Quarter, JpegScale::Half] {
                let mut decoder = open(bytes, ColorSpace::RGB, false).unwrap();
                let (w, h) = decoder.scaled_dimensions(scale).unwrap();
                let (mut whole, mut out) = (vec![0; w * h * 3], vec![0; w * h * 3]);
                decoder.decode_scaled_into(scale, &mut whole).unwrap();
                decode_bands(bytes, &mut out, w * 3, ColorSpace::RGB, Some(scale), 3).unwrap();
                assert!(worst(&out, &whole) <= 1, "{name} {scale:?}");
            }
        }
        for (name, bytes) in &FILES[4..] {
            assert!(Restarts::parse(bytes).is_none(), "{name}");
        }
    }

    #[test]
    fn dct_scaling_looks_like_a_full_decode_and_resize() {
        for (name, bytes) in &FILES[..7] {
            for max in [30, 39, 76, 100, 153, 200] {
                let opts = DecodeOptions { max_dimension: Some(max), ..Default::default() };
                let (out, want) = (decode(bytes, &opts, 1).unwrap(), generic(bytes, Some(max)));
                assert_eq!(out.original_size, (202, 306));
                assert_eq!(out.image.pixels.len(), want.len());
                let sum: u64 = out.image.pixels.iter().zip(&want).map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
                let mean = sum as f64 / want.len() as f64;
                assert!(mean < 2.0, "{name} at {max}: mean difference {mean}");
            }
        }
    }

    #[test]
    fn damaged_files_behave_like_the_generic_path() {
        let limited = DecodeOptions { max_dimension: Some(100), ..Default::default() };
        for (name, bytes) in FILES {
            for cut in (0..bytes.len()).step_by(bytes.len() / 25 + 1) {
                let cut = &bytes[..cut];
                let fast = crate::decode_bytes(cut, &DecodeOptions::default());
                let slow = decode_generic(cut, ImageFormat::Jpeg, &DecodeOptions::default());
                assert_eq!(fast.is_ok(), slow.is_ok(), "{name} cut to {}", cut.len());
                if let (Ok(fast), Ok(slow)) = (fast, slow) {
                    assert!(worst(&fast.image.pixels, &slow.image.pixels) <= 1, "{name} cut to {}", cut.len());
                }
                let fast = crate::decode_bytes(cut, &limited);
                assert_eq!(fast.is_ok(), decode_generic(cut, ImageFormat::Jpeg, &limited).is_ok(), "{name}");
                let mut out = vec![0; SIZE.0 * SIZE.1 * 4];
                assert!(decode_bands(cut, &mut out, SIZE.0 * 4, ColorSpace::RGBA, None, 4).is_none());
            }
        }
        for (name, bytes) in FILES {
            let data = bytes.windows(2).position(|w| w == [0xff, 0xda]).unwrap() + 20;
            for at in (data..bytes.len() - 4).step_by(bytes.len() / 25) {
                let mut bad = bytes.to_vec();
                bad[at..at + 3].copy_from_slice(&[0x5a, 0xff, 0x00]);
                let opts = DecodeOptions::default();
                let fast = crate::decode_bytes(&bad, &opts).map(|d| d.image);
                let slow = decode_generic(&bad, ImageFormat::Jpeg, &opts).map(|d| d.image);
                assert_eq!(fast.is_ok(), slow.is_ok(), "{name} damaged at {at}");
                if let Ok(slow) = &slow {
                    let mut out = vec![0; slow.pixels.len()];
                    if decode_bands(&bad, &mut out, SIZE.0 * 4, ColorSpace::RGBA, None, 4).is_some() {
                        assert!(worst(&out, &slow.pixels) <= 1, "{name} damaged at {at}, bands");
                    }
                    let piped = open(&bad, ColorSpace::RGBA, false)
                        .and_then(|mut d| decode_piped(&mut d, &mut out, SIZE, Orientation::Normal));
                    if piped.is_some() && name != "rgb" {
                        assert!(worst(&out, &slow.pixels) <= 1, "{name} damaged at {at}, piped");
                    }
                }
                if let (Ok(fast), Ok(slow)) = (fast, slow) {
                    let off = worst(&fast.pixels, &slow.pixels);
                    assert!(off <= 1, "{name} damaged at {at}: {off}");
                }
            }
        }
        let mut lost_marker = FILES[0].1.to_vec();
        let at = lost_marker.windows(2).position(|w| w == [0xff, 0xd3]).unwrap();
        lost_marker.drain(at..at + 2);
        assert!(Restarts::parse(&lost_marker).is_none());
    }

    /// Hard edges and strong colours, where any seam would show.
    fn picture(w: usize, h: usize) -> Vec<u8> {
        let mut noise = 1u32;
        let mut pixels = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            for x in 0..w {
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                pixels.extend_from_slice(&match (x / 48 + y / 40) % 4 {
                    0 => [(x * 2) as u8, (y * 3) as u8, (x + y) as u8],
                    1 => noise.to_le_bytes()[1..].try_into().unwrap(),
                    2 => [255, (y % 2 * 255) as u8, 0],
                    _ => [(x / 3 % 2 * 255) as u8, 0, 255],
                });
            }
        }
        pixels
    }

    /// Encodes with ImageMagick. `None` where it is not installed.
    fn magick(w: usize, h: usize, args: &str) -> Option<Vec<u8>> {
        if cfg!(windows) {
            return None;
        }
        let name = format!("glint-jpeg-{}-{:?}", std::process::id(), std::thread::current().id());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let (input, output) = (dir.join("in.ppm"), dir.join("out.jpg"));
        std::fs::write(&input, [format!("P6 {w} {h} 255\n").as_bytes(), &picture(w, h)].concat()).unwrap();
        let done = std::process::Command::new("convert")
            .arg(&input)
            .args(args.split_whitespace())
            .arg(&output)
            .status()
            .is_ok_and(|s| s.success());
        let jpeg = done.then(|| std::fs::read(output).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
        jpeg
    }

    /// Compares every way of decoding in bands with a sequential decode, to the bit.
    fn assert_bands_exact(name: &str, bytes: &[u8]) {
        let mut decoder = open(bytes, ColorSpace::RGBA, false).unwrap();
        let (w, h) = decoder.dimensions().unwrap();
        let mut want = vec![0; w * h * 4];
        decode_rows(&mut decoder, &mut want, w * 4, 0).unwrap();
        let units = RowIndex::build(bytes, 1).unwrap_or_else(|| panic!("{name} refused")).mcu_rows();
        for threads in thread_counts((w, h), bytes.len()) {
            let mut out = vec![0; want.len()];
            let done = decode_bands(bytes, &mut out, w * 4, ColorSpace::RGBA, None, threads);
            assert_eq!(done.is_some(), units >= 8, "{name} x{threads}");
            assert!(done.is_none() || out == want, "{name} x{threads}");
        }
        for scale in [JpegScale::Eighth, JpegScale::Quarter, JpegScale::Half] {
            let mut decoder = open(bytes, ColorSpace::RGB, false).unwrap();
            let (w, h) = decoder.scaled_dimensions(scale).unwrap();
            let (mut want, mut out) = (vec![0; w * h * 3], vec![0; w * h * 3]);
            decoder.decode_scaled_into(scale, &mut want).unwrap();
            let done = decode_bands(bytes, &mut out, w * 3, ColorSpace::RGB, Some(scale), 5);
            assert!(done.is_none() || out == want, "{name} {scale:?}");
        }
    }

    #[test]
    fn bands_of_files_without_restarts_are_exact() {
        assert_bands_exact("plain_420", FILES[4].1);
        for (w, h) in [(1, 1), (7, 5), (1, 300), (203, 307), (333, 129), (640, 512)] {
            for quality in [30, 90, 100] {
                let mut jpeg = Vec::new();
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality)
                    .encode(&picture(w, h), w as u32, h as u32, image::ExtendedColorType::Rgb8)
                    .unwrap();
                assert_bands_exact(&format!("{w}x{h} q{quality}"), &jpeg);
            }
            for sampling in ["1x1", "2x1", "2x2", "1x2", "4x1"] {
                for rest in ["-quality 90", "-quality 60 -define jpeg:optimize-coding=true", "-colorspace Gray"] {
                    let args = format!("-interlace none -sampling-factor {sampling} {rest}");
                    if let Some(jpeg) = magick(w, h, &args) {
                        assert_bands_exact(&format!("{w}x{h} {args}"), &jpeg);
                    }
                }
            }
        }
    }

    fn with_orientation(jpeg: &[u8], exif: u8) -> Vec<u8> {
        let mut app1 = *b"\xff\xe1\0\x22Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x01\0\0\0\0\0\0";
        app1[29] = exif;
        [&jpeg[..2], &app1, &jpeg[2..]].concat()
    }

    /// The same picture with a restart marker after every MCU row.
    fn with_restarts(jpeg: &[u8]) -> Vec<u8> {
        let index = RowIndex::build(jpeg, 1).unwrap();
        let (width, height) = open(jpeg, ColorSpace::RGBA, false).unwrap().dimensions().unwrap();
        let mut out = Vec::new();
        for row in 0..index.mcu_rows() {
            let slice = index.slice(row..row + 1).unwrap();
            let sos = slice.windows(2).position(|w| w == [0xff, 0xda]).unwrap();
            let data = sos + 2 + usize::from(slice[sos + 3]);
            if row == 0 {
                let frame = find_height(&slice).unwrap() - 5;
                let sampling = slice[frame + 10..].chunks_exact(3).take(usize::from(slice[frame + 9]));
                let mcu_width = 8 * usize::from(sampling.map(|c| c[1] >> 4).max().unwrap());
                let interval = (width.div_ceil(mcu_width) as u16).to_be_bytes();
                out.extend_from_slice(&slice[..sos]);
                out[frame + 5..frame + 7].copy_from_slice(&(height as u16).to_be_bytes());
                out.extend_from_slice(&[0xff, 0xdd, 0, 4, interval[0], interval[1]]);
                out.extend_from_slice(&slice[sos..data]);
            } else {
                out.extend_from_slice(&[0xff, 0xd0 + ((row - 1) % 8) as u8]);
            }
            out.extend_from_slice(&slice[data..slice.len() - 2]);
        }
        out.extend_from_slice(&[0xff, 0xd9]);
        out
    }

    /// Compares turning in bands with a sequential decode turned afterwards, to the bit.
    fn assert_turned_bands_exact(name: &str, bytes: &[u8]) {
        let mut decoder = open(bytes, ColorSpace::RGBA, false).unwrap();
        let (w, h) = decoder.dimensions().unwrap();
        let mut upright = vec![0; w * h * 4];
        decode_rows(&mut decoder, &mut upright, w * 4, 0).unwrap();
        let units = Sliceable::open(bytes, 1).unwrap().units();
        let mut out = vec![0; upright.len()];
        for exif in 1..=8 {
            let o = Orientation::from_exif(exif);
            let want = pixels::orient(upright.clone(), w as u32, h as u32, o).unwrap().2;
            for threads in thread_counts((w, h), exif as usize) {
                out.fill(0);
                let done = decode_turned_bands(bytes, &mut out, (w, h), o, threads);
                assert_eq!(done.is_some(), units >= 8, "{name} exif {exif} x{threads}");
                assert!(done.is_none() || out == want, "{name} exif {exif} x{threads}");
            }
        }
    }

    const SAMPLINGS: [&str; 5] = [
        "-sampling-factor 1x1",
        "-sampling-factor 2x1",
        "-sampling-factor 2x2",
        "-sampling-factor 1x2",
        "-colorspace Gray",
    ];

    #[test]
    fn bands_turn_the_picture_exactly() {
        for (name, bytes) in &FILES[..5] {
            assert_turned_bands_exact(name, bytes);
        }
        for (w, h) in [(1, 1), (17, 9), (250, 133), (1001, 777)] {
            for sampling in SAMPLINGS {
                let Some(jpeg) = magick(w, h, &format!("{sampling} -quality 85")) else { return };
                assert_turned_bands_exact(&format!("{w}x{h} {sampling}"), &jpeg);
                let restarts = with_restarts(&jpeg);
                assert!(Restarts::parse(&restarts).is_some());
                assert_turned_bands_exact(&format!("{w}x{h} {sampling} with restarts"), &restarts);
            }
        }
    }

    #[test]
    fn large_rotated_files_are_turned_while_decoding() {
        let as_stored = DecodeOptions { apply_orientation: false, ..Default::default() };
        for (i, sampling) in SAMPLINGS.into_iter().enumerate() {
            let Some(plain) = magick(1307, 1003, &format!("{sampling} -quality 85")) else { return };
            let upright = decode(&plain, &as_stored, 1).unwrap().image;
            for (restarts, jpeg) in [(true, with_restarts(&plain)), (false, plain)] {
                // Every orientation for 4:2:0, two others for each of the rest.
                let turns = if i == 2 { (1..=8).collect() } else { vec![i as u8 + 1, i as u8 + 4] };
                for exif in turns {
                    let o = Orientation::from_exif(exif.into());
                    let jpeg = with_orientation(&jpeg, exif);
                    let (w, h, want) = pixels::orient(upright.pixels.clone(), 1307, 1003, o).unwrap();
                    for threads in [1, 2, THREADS[1 + exif as usize % 4]] {
                        let name = format!("{sampling} restarts {restarts} exif {exif} x{threads}");
                        let before = TURNED_IN_BANDS.get();
                        let out = decode(&jpeg, &DecodeOptions::default(), threads).unwrap();
                        let expected = exif > 1 && threads >= if restarts { 2 } else { MIN_TURNED_THREADS };
                        assert_eq!(TURNED_IN_BANDS.get() - before, usize::from(expected), "{name}");
                        assert_eq!((out.orientation, out.image.size()), (o, (w, h)), "{name}");
                        assert!(out.image.pixels == want, "{name}");
                    }
                    let before = TURNED_IN_BANDS.get();
                    let out = decode(&jpeg, &as_stored, 4).unwrap();
                    assert!(out.image == upright && out.orientation == o && TURNED_IN_BANDS.get() == before);
                }
            }
        }
    }

    /// Averages blocks of `k`x`k` RGBA pixels the plain way.
    fn box_average(rgba: &[u8], (w, h): (usize, usize), k: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for top in (0..h).step_by(k) {
            for left in (0..w).step_by(k) {
                let (bottom, right) = ((top + k).min(h), (left + k).min(w));
                let n = (bottom - top) * (right - left);
                for c in 0..4 {
                    let column = |y: usize| (left..right).map(move |x| usize::from(rgba[(y * w + x) * 4 + c]));
                    out.push((((top..bottom).flat_map(column).sum::<usize>() + n / 2) / n) as u8);
                }
            }
        }
        out
    }

    fn without_alpha(rgba: &[u8]) -> Vec<u8> {
        rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect()
    }

    /// Compares shrinking in bands with averaging a sequential decode, to the bit.
    fn assert_shrunk_bands_exact(name: &str, bytes: &[u8]) {
        let mut decoder = open(bytes, ColorSpace::RGBA, false).unwrap();
        let (w, h) = decoder.dimensions().unwrap();
        let mut full = vec![0; w * h * 4];
        decode_rows(&mut decoder, &mut full, w * 4, 0).unwrap();
        let banded = Sliceable::open(bytes, 1).unwrap().units() >= 8;
        for k in [2, 4] {
            let rgba = box_average(&full, (w, h), k);
            let rgb = without_alpha(&rgba);
            let (sw, sh) = (w.div_ceil(k), h.div_ceil(k));
            for threads in THREADS {
                let out = decode_shrunk_bands::<3>(bytes, (w, h), k, Orientation::Normal, threads);
                assert_eq!(out.is_some(), banded, "{name} by {k} x{threads}");
                assert!(out.is_none_or(|out| out == rgb), "{name} by {k} x{threads}");
            }
            for exif in 1..=8 {
                let o = Orientation::from_exif(exif);
                let want = pixels::orient(rgba.clone(), sw as u32, sh as u32, o).unwrap().2;
                let out = decode_shrunk_bands::<4>(bytes, (w, h), k, o, 2 + exif as usize % 3);
                assert_eq!(out.is_some(), banded, "{name} by {k} exif {exif}");
                assert!(out.is_none_or(|out| out == want), "{name} by {k} exif {exif}");
            }
        }
    }

    #[test]
    fn bands_shrink_the_picture_exactly() {
        for (name, bytes) in &FILES[..5] {
            assert_shrunk_bands_exact(name, bytes);
        }
        for (w, h) in [(1, 1), (17, 9), (1, 300), (250, 133), (515, 389)] {
            for sampling in SAMPLINGS {
                let Some(jpeg) = magick(w, h, &format!("{sampling} -quality 85")) else { return };
                assert_shrunk_bands_exact(&format!("{w}x{h} {sampling}"), &jpeg);
                assert_shrunk_bands_exact(&format!("{w}x{h} {sampling} with restarts"), &with_restarts(&jpeg));
            }
        }
        for (name, bytes) in &FILES[5..] {
            assert!(decode_shrunk_bands::<3>(bytes, SIZE, 2, Orientation::Normal, 4).is_none(), "{name}");
        }
    }

    #[test]
    fn large_files_shrink_while_decoding() {
        let route = "every core, at screen size";
        let decode_to = |jpeg: &[u8], max: u32, apply_orientation: bool, threads: usize| {
            crate::note(|n| n.route = "");
            let opts = DecodeOptions { max_dimension: Some(max), apply_orientation, ..Default::default() };
            let out = decode(jpeg, &opts, threads).unwrap();
            (out.image, crate::how_decoded().route == route)
        };
        // The first size can be halved and quartered exactly, which needs no resampling.
        for (w, h, targets) in [(1312, 1008, [(656, 2), (328, 4)]), (1307, 1003, [(653, 2), (300, 4)])] {
            let Some(plain) = magick(w, h, "-sampling-factor 2x2 -quality 85") else { return };
            let full = decode(&plain, &DecodeOptions::default(), 1).unwrap().image.pixels;
            let restarts = with_restarts(&plain);
            for (max, k) in targets {
                let (tw, th) = pixels::fit_within(w as u32, h as u32, max).unwrap();
                let reduced = without_alpha(&box_average(&full, (w, h), k));
                let extent = (w as f64 / k as f64, h as f64 / k as f64);
                let size = (w.div_ceil(k), h.div_ceil(k));
                let small =
                    pixels::downscale_extent::<3>(&reduced, size, extent, (tw as usize, th as usize)).unwrap();
                for exif in 1..=8 {
                    let (ow, oh, want) =
                        pixels::orient(small.clone(), tw, th, Orientation::from_exif(exif.into())).unwrap();
                    for (jpeg, threads) in [(&plain, THREADS[exif as usize % 5]), (&restarts, 2)] {
                        let (out, shrunk) = decode_to(&with_orientation(jpeg, exif), max, true, threads);
                        assert!(shrunk, "{w}x{h} to {max} exif {exif} x{threads}");
                        assert_eq!(out.size(), (ow, oh), "{w}x{h} to {max} exif {exif} x{threads}");
                        assert!(out.pixels == want, "{w}x{h} to {max} exif {exif} x{threads}");
                    }
                }
                let (as_stored, shrunk) = decode_to(&with_orientation(&plain, 6), max, false, 2);
                assert!(shrunk && as_stored.pixels == small);
                assert!(!decode_to(&plain, max, true, 1).1);
            }
            // Too little to gain, or less work for the decoder's own scaling.
            assert!(!decode_to(&plain, 800, true, 2).1);
            assert!(!decode_to(&plain, 120, true, 2).1);
        }
    }

    #[test]
    fn large_progressive_files_decode_on_every_core() {
        let route = "progressive JPEG, every core";
        for (i, sampling) in SAMPLINGS.into_iter().enumerate() {
            let Some(jpeg) = magick(1307, 1003, &format!("{sampling} -quality 85 -interlace JPEG")) else { return };
            let decode_with = |jpeg: &[u8], max_dimension: Option<u32>, threads: usize| {
                crate::note(|n| n.route = "");
                let opts = DecodeOptions { max_dimension, ..Default::default() };
                let image = decode(jpeg, &opts, threads).unwrap().image;
                (image, crate::how_decoded().route == route)
            };
            let turns = if i == 2 { (1..=8).collect() } else { vec![i as u8 + 1, i as u8 + 4] };
            for exif in turns {
                let jpeg = with_orientation(&jpeg, exif);
                let (want, one_core) = decode_with(&jpeg, None, 1);
                assert!(!one_core);
                for threads in [2, THREADS[1 + exif as usize % 4]] {
                    let (out, every_core) = decode_with(&jpeg, None, threads);
                    assert!(every_core && out == want, "{sampling} exif {exif} x{threads}");
                }
            }
            // The decoder's own scaling gives the same result for both forms.
            for max in [900, 100] {
                let (out, every_core) = decode_with(&jpeg, Some(max), 3);
                assert!(every_core && out == decode_with(&jpeg, Some(max), 1).0, "{sampling} to {max}");
            }
            let (half, every_core) = decode_with(&jpeg, Some(653), 2);
            assert!(every_core && half.size() == (653, 501));
            let cut = &jpeg[..jpeg.len() / 2];
            let (one, four) = (decode(cut, &Default::default(), 1), decode(cut, &Default::default(), 4));
            assert!(one.map(|d| d.image) == four.map(|d| d.image));
        }
    }

    #[test]
    fn large_files_decode_the_same_on_any_number_of_threads() {
        let Some(plain) = magick(1307, 1003, "-sampling-factor 2x2 -quality 88") else { return };
        let turned = with_orientation(&plain, 6);
        let sizes = [None, Some(700), Some(150)];
        for (jpeg, max_dimension) in [&plain, &turned].into_iter().flat_map(|j| sizes.map(|s| (j, s))) {
            let opts = DecodeOptions { max_dimension, ..Default::default() };
            // One thread shrinks with the decoder's own scaling, which rounds differently.
            let want = decode(jpeg, &opts, if max_dimension.is_none() { 1 } else { 2 }).unwrap();
            assert_eq!(want.orientation == Orientation::Normal, jpeg.len() == plain.len());
            for threads in [2, 3, 8] {
                assert!(decode(jpeg, &opts, threads).unwrap().image == want.image, "{max_dimension:?} x{threads}");
            }
            let cut = &jpeg[..jpeg.len() / 2];
            let (one, four) = (decode(cut, &opts, 1), decode(cut, &opts, 4));
            assert!(one.map(|d| d.image) == four.map(|d| d.image));
        }
    }

    /// `GLINT_PHOTOS=<dir> cargo test --release -p glint-decode -- --ignored photos`.
    #[test]
    #[ignore]
    fn photos_from_a_directory_are_exact() {
        for (w, h) in [(4000, 3000), (6000, 4000)] {
            for args in ["-sampling-factor 2x2 -quality 92", "-sampling-factor 1x1 -quality 75"] {
                if let Some(jpeg) = magick(w, h, args) {
                    assert_bands_exact(args, &jpeg);
                }
            }
        }
        let Ok(dir) = std::env::var("GLINT_PHOTOS") else { return };
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let bytes = std::fs::read(&path).unwrap();
            if let Some(baseline) = progressive_to_baseline(&bytes, 3) {
                let [one, two] = [&bytes, &baseline].map(|b| decode(b, &DecodeOptions::default(), 1).unwrap());
                let turned = pixels::orient(two.image.pixels, two.image.width, two.image.height, one.orientation);
                assert!(one.image.pixels == turned.unwrap().2, "{}", path.display());
            }
            if bytes.starts_with(&[0xff, 0xd8]) && RowIndex::build(&bytes, 1).is_some() {
                assert_bands_exact(&path.display().to_string(), &bytes);
                assert_turned_bands_exact(&path.display().to_string(), &bytes);
                assert_shrunk_bands_exact(&path.display().to_string(), &bytes);
            }
        }
    }
}
