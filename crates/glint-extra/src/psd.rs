use crate::check_size;
use glint_core::{GlintError, ImageData, Result};
use psd::Psd;

const GRAYSCALE: u16 = 1;
const RGB: u16 = 3;
const DUOTONE: u16 = 8;

/// The parts of the file that matter for the flattened composite.
struct Layout<'a> {
    width: u32,
    height: u32,
    channels: usize,
    gray: bool,
    alpha: Alpha,
    /// Compression tag and planar pixels.
    composite: &'a [u8],
}

#[derive(Clone, Copy, PartialEq)]
enum Alpha {
    None,
    Straight,
    /// Photoshop blends the merged colours with white wherever they are transparent.
    OnWhite,
}

pub fn probe(bytes: &[u8]) -> Result<(u32, u32)> {
    layout(bytes).map(|l| (l.width, l.height))
}

pub fn decode(bytes: &[u8]) -> Result<ImageData> {
    let layout = layout(bytes)?;
    let slim = slim_file(&layout)?;
    let psd = Psd::from_bytes(&slim).map_err(|e| GlintError::decode(e.to_string()))?;
    drop(slim);
    let mut img = ImageData::from_rgba(layout.width, layout.height, psd.rgba())?;
    if layout.alpha == Alpha::OnWhite {
        remove_white(&mut img.pixels);
    }
    Ok(img)
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(n).ok_or_else(truncated)?;
        self.0 = tail;
        Ok(head)
    }
    fn u16(&mut self) -> Result<u16> {
        self.take(2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Result<u32> {
        self.take(4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn section(&mut self) -> Result<&'a [u8]> {
        let len = self.u32()?;
        self.take(len as usize)
    }
}

fn layout(bytes: &[u8]) -> Result<Layout<'_>> {
    let mut r = Reader(bytes);
    if r.take(4)? != b"8BPS" {
        return Err(GlintError::decode("not a Photoshop file"));
    }
    match r.u16()? {
        1 => {}
        2 => return Err(GlintError::unsupported("large Photoshop documents (PSB)")),
        _ => return Err(GlintError::decode("unknown Photoshop file version")),
    }
    r.take(6)?;
    let channels = r.u16()? as usize;
    let (height, width) = (r.u32()?, r.u32()?);
    let (depth, mode) = (r.u16()?, r.u16()?);
    let mode_name = match mode {
        GRAYSCALE | RGB | DUOTONE => None,
        0 => Some("bitmap"),
        2 => Some("indexed colour"),
        4 => Some("CMYK"),
        7 => Some("multichannel"),
        9 => Some("Lab"),
        _ => return Err(GlintError::decode("unknown Photoshop colour mode")),
    };
    if let Some(name) = mode_name {
        return Err(GlintError::unsupported(format!("Photoshop files in {name} mode")));
    }
    if depth != 8 {
        return Err(GlintError::unsupported(format!("Photoshop files with {depth} bits per channel")));
    }
    check_size(width, height)?;
    let gray = mode != RGB;
    let colours = if gray { 1 } else { 3 };
    if !(colours..=56).contains(&channels) {
        return Err(GlintError::decode("wrong number of channels"));
    }

    r.section()?;
    let resources = Resources::read(r.section()?);
    let layers = r.section()?;
    if !resources.has_composite {
        return Err(GlintError::unsupported("Photoshop files saved without \"Maximize Compatibility\""));
    }
    let alpha = if channels == colours {
        Alpha::None
    } else if merged_transparency(layers) {
        Alpha::OnWhite
    } else if layers.is_empty() && !resources.names_channels {
        Alpha::Straight
    } else {
        Alpha::None
    };
    if r.0.is_empty() {
        return Err(GlintError::unsupported("Photoshop files without a flattened picture"));
    }
    Ok(Layout { width, height, channels, gray, alpha, composite: r.0 })
}

struct Resources {
    has_composite: bool,
    /// Extra channels are saved selections with names, not transparency.
    names_channels: bool,
}

impl Resources {
    fn read(section: &[u8]) -> Self {
        let mut found = Self { has_composite: true, names_channels: false };
        let mut r = Reader(section);
        while let Ok((id, data)) = next_resource(&mut r) {
            match id {
                1006 | 1045 => found.names_channels = true,
                1057 => found.has_composite = data.get(4) != Some(&0),
                _ => {}
            }
        }
        found
    }
}

fn next_resource<'a>(r: &mut Reader<'a>) -> Result<(u16, &'a [u8])> {
    r.take(4)?;
    let id = r.u16()?;
    let name_len = r.take(1)?[0] as usize;
    r.take(name_len | 1)?;
    let data = r.section()?;
    if data.len() % 2 == 1 {
        r.take(1)?;
    }
    Ok((id, data))
}

/// A negative layer count, or an `Mtrn` block when there are no layers, marks the first extra channel of the
/// composite as its transparency.
fn merged_transparency(section: &[u8]) -> bool {
    let mut r = Reader(section);
    match r.section() {
        Ok([]) => r.0.windows(8).any(|w| w == b"8BIMMtrn"),
        Ok(info) => info.first().is_some_and(|b| b & 0x80 != 0),
        Err(_) => false,
    }
}

/// The same picture as a layerless RGB or RGBA file. The `psd` crate reads every layer up front, which is slow
/// and fails on newer layer types, and it takes any fourth channel for transparency.
fn slim_file(l: &Layout) -> Result<Vec<u8>> {
    let (width, height) = (l.width as usize, l.height as usize);
    let mut r = Reader(l.composite);
    let compression = r.u16()?;
    let colours = if l.gray { 1 } else { 3 };
    let mut planes = if l.gray { vec![0, 0, 0] } else { vec![0, 1, 2] };
    if l.alpha != Alpha::None {
        planes.push(colours);
    }

    let mut out = Vec::new();
    out.extend_from_slice(b"8BPS\0\x01\0\0\0\0\0\0");
    out.extend_from_slice(&(planes.len() as u16).to_be_bytes());
    out.extend_from_slice(&l.height.to_be_bytes());
    out.extend_from_slice(&l.width.to_be_bytes());
    out.extend_from_slice(&[0, 8, 0, RGB as u8]);
    out.extend_from_slice(&[0; 12]);
    out.extend_from_slice(&compression.to_be_bytes());

    match compression {
        0 => {
            let size = width * height;
            let data = r.take(size * l.channels)?;
            for p in planes {
                out.extend_from_slice(&data[p * size..(p + 1) * size]);
            }
        }
        1 => {
            let table = r.take(l.channels * height * 2)?;
            let rows: Vec<&[u8]> = table.chunks_exact(height * 2).collect();
            let mut data = Vec::with_capacity(l.channels);
            for counts in &rows {
                let len = counts.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]]) as usize).sum();
                data.push(r.take(len)?);
            }
            for &p in &planes {
                out.extend_from_slice(rows[p]);
            }
            for &p in &planes {
                out.extend_from_slice(data[p]);
            }
        }
        _ => return Err(GlintError::unsupported("Photoshop files with a ZIP-compressed composite")),
    }
    Ok(out)
}

fn remove_white(pixels: &mut [u8]) {
    for px in pixels.chunks_exact_mut(4) {
        let a = px[3] as i32;
        if a != 0 && a != 255 {
            for c in &mut px[..3] {
                *c = (((*c as i32 - 255) * 255 - a / 2) / a + 255).clamp(0, 255) as u8;
            }
        }
    }
}

fn truncated() -> GlintError {
    GlintError::decode("the Photoshop file is cut short")
}
