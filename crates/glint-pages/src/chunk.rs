//! Unpacks single strips and tiles.
//!
//! The `tiff` crate reads whole files and is picky about their tags (no palettes, no page-sized
//! `RowsPerStrip`, every earlier directory must be valid). Each strip or tile is therefore handed to
//! it as a small one-strip greyscale or multiband file, which leaves colour to this crate.

use glint_core::{GlintError, Result};
use std::io::{Cursor, ErrorKind};
use std::panic::{catch_unwind, AssertUnwindSafe};
use tiff::decoder::{Decoder, Limits};
use tiff::TiffError;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Codec {
    None,
    Lzw,
    Deflate,
    PackBits,
    Jpeg,
    Fax4,
}

impl Codec {
    pub fn from_tag(value: u64) -> Result<Self> {
        let name = match value {
            1 => return Ok(Self::None),
            4 => return Ok(Self::Fax4),
            5 => return Ok(Self::Lzw),
            7 => return Ok(Self::Jpeg),
            8 | 32946 => return Ok(Self::Deflate),
            32773 => return Ok(Self::PackBits),
            2 => "CCITT Huffman fax",
            3 => "CCITT Group 3 fax",
            6 => "old-style JPEG",
            32766 => "NeXT",
            32809 => "ThunderScan",
            34661 => "JBIG",
            34712 => "JPEG 2000",
            34887 => "LERC",
            34925 => "LZMA",
            50000 => "Zstandard",
            50001 => "WebP",
            50002 => "JPEG XL",
            other => return Err(GlintError::unsupported(format!("TIFF compression {other}"))),
        };
        Err(GlintError::unsupported(format!("{name} compression in TIFF files")))
    }

    fn tag(self) -> u32 {
        match self {
            Self::None => 1,
            Self::Fax4 => 4,
            Self::Lzw => 5,
            Self::Jpeg => 7,
            Self::Deflate => 8,
            Self::PackBits => 32773,
        }
    }

    /// Upper bound for the unpacked size of `len` bytes, so a tiny damaged file cannot claim gigabytes.
    pub fn max_unpacked(self, len: u64) -> u64 {
        match self {
            Self::None => len,
            Self::PackBits => len.saturating_mul(64),
            Self::Deflate => len.saturating_mul(1100),
            Self::Lzw => len.saturating_mul(4096),
            // The frame header is checked against the page instead.
            Self::Jpeg => u64::MAX,
            // One bit can hold a blank line, and trailing blank lines may be left out altogether.
            Self::Fax4 => len.saturating_mul(1 << 16).saturating_add(4 << 20),
        }
    }
}

/// How the samples of one strip or tile are stored.
pub(crate) struct Format {
    pub codec: Codec,
    pub little_endian: bool,
    /// Samples per pixel within the chunk.
    pub samples: u16,
    pub bits: u16,
    pub float: bool,
    pub predictor: u16,
    pub lsb_first: bool,
    pub jpeg_tables: Vec<u8>,
}

const ENTRIES: usize = 13;
const TABLES_AT: usize = 8 + 2 + ENTRIES * 12 + 4;

impl Format {
    /// Bytes the caller has to leave free in front of the packed data.
    pub fn prefix_len(&self) -> usize {
        if self.codec == Codec::None {
            0
        } else {
            TABLES_AT + self.jpeg_tables.len()
        }
    }

    /// Unpacks `width` x `height` pixels to `unpacked` bytes with samples in native byte order.
    pub fn unpack(&self, mut data: Vec<u8>, width: u32, height: u32, unpacked: usize) -> Result<Vec<u8>> {
        let prefix = self.prefix_len();
        if self.lsb_first && self.codec != Codec::Jpeg {
            data[prefix..].iter_mut().for_each(|b| *b = b.reverse_bits());
        }
        match self.codec {
            Codec::None => {
                if self.little_endian != cfg!(target_endian = "little") {
                    swap_bytes(&mut data, usize::from(self.bits / 8));
                }
                return Ok(data);
            }
            Codec::Jpeg => self.check_jpeg(&data[prefix..], width, height)?,
            _ => {}
        }
        self.write_prefix(&mut data, width, height)?;

        let mut raw = Vec::new();
        raw.try_reserve_exact(unpacked).map_err(|_| GlintError::unsupported("the page does not fit in memory"))?;
        raw.resize(unpacked, 0);
        let result = catch_unwind(AssertUnwindSafe(|| {
            Decoder::new(Cursor::new(&data))?.with_limits(Limits::unlimited()).read_chunk_bytes(0, &mut raw)
        }));
        match result {
            Ok(Ok(())) => Ok(raw),
            // The end-of-block code came early: the lines left out are blank.
            Ok(Err(TiffError::IoError(e))) if self.codec == Codec::Fax4 && e.kind() == ErrorKind::UnexpectedEof => {
                Ok(raw)
            }
            Ok(Err(e)) => Err(tiff_error(e)),
            Err(_) => Err(GlintError::decode("the compressed data is damaged")),
        }
    }

    /// Fills the space in front of the packed data with a header describing it as a one-strip file.
    fn write_prefix(&self, data: &mut [u8], width: u32, height: u32) -> Result<()> {
        let prefix = self.prefix_len();
        let packed =
            u32::try_from(data.len()).map_err(|_| GlintError::unsupported("TIFF strips over 4 GB"))? - prefix as u32;
        const SHORT: u16 = 3;
        const LONG: u16 = 4;
        const UNDEFINED: u16 = 7;
        let tables = self.jpeg_tables.len() as u32;
        let entries: [(u16, u16, u32, u32); ENTRIES] = [
            (256, LONG, 1, width),
            (257, LONG, 1, height),
            (258, SHORT, 1, self.bits.into()),
            (259, SHORT, 1, self.codec.tag()),
            (262, SHORT, 1, 1),
            (273, LONG, 1, prefix as u32),
            (277, SHORT, 1, self.samples.into()),
            (278, LONG, 1, height),
            (279, LONG, 1, packed),
            (284, SHORT, 1, 1),
            (317, SHORT, 1, self.predictor.into()),
            (339, SHORT, 1, if self.float { 3 } else { 1 }),
            (347, UNDEFINED, tables, TABLES_AT as u32),
        ];
        // Without shared tables the last entry is dropped.
        let used = if tables == 0 { ENTRIES - 1 } else { ENTRIES };

        let short = |v: u16| if self.little_endian { v.to_le_bytes() } else { v.to_be_bytes() };
        let long = |v: u32| if self.little_endian { v.to_le_bytes() } else { v.to_be_bytes() };
        let mut head = Vec::with_capacity(prefix);
        head.extend_from_slice(if self.little_endian { b"II" } else { b"MM" });
        head.extend_from_slice(&short(42));
        head.extend_from_slice(&long(8));
        head.extend_from_slice(&short(used as u16));
        for &(tag, kind, count, value) in &entries[..used] {
            head.extend_from_slice(&short(tag));
            head.extend_from_slice(&short(kind));
            head.extend_from_slice(&long(count));
            if kind == SHORT {
                head.extend_from_slice(&short(value as u16));
                head.extend_from_slice(&[0, 0]);
            } else {
                head.extend_from_slice(&long(value));
            }
        }
        head.resize(TABLES_AT, 0);
        head.extend_from_slice(&self.jpeg_tables);
        data[..prefix].copy_from_slice(&head);
        Ok(())
    }

    /// The decoder trusts the JPEG's own frame size, so it has to agree with the page.
    fn check_jpeg(&self, jpeg: &[u8], width: u32, height: u32) -> Result<()> {
        let frame = jpeg_frame(jpeg).ok_or_else(|| GlintError::decode("the JPEG data is damaged"))?;
        if frame.precision != 8 {
            return Err(GlintError::unsupported(format!("{}-bit JPEG compression", frame.precision)));
        }
        if u32::from(frame.width) != width
            || u32::from(frame.height) < height
            || u16::from(frame.components) != self.samples
        {
            return Err(GlintError::decode("the JPEG data does not match the page size"));
        }
        Ok(())
    }
}

struct Frame {
    precision: u8,
    width: u16,
    height: u16,
    components: u8,
}

fn jpeg_frame(jpeg: &[u8]) -> Option<Frame> {
    let mut at = 2;
    loop {
        let &[0xff, marker, hi, lo] = jpeg.get(at..at + 4)? else { return None };
        match marker {
            0xff => {
                at += 1;
                continue;
            }
            0xc0..=0xcf if !matches!(marker, 0xc4 | 0xc8 | 0xcc) => {
                let &[precision, h1, h0, w1, w0, components] = jpeg.get(at + 4..at + 10)? else { return None };
                return Some(Frame {
                    precision,
                    width: u16::from_be_bytes([w1, w0]),
                    height: u16::from_be_bytes([h1, h0]),
                    components,
                });
            }
            0xd9 | 0xda => return None,
            _ => at += 2 + usize::from(u16::from_be_bytes([hi, lo])),
        }
    }
}

fn swap_bytes(data: &mut [u8], size: usize) {
    if size > 1 {
        data.chunks_exact_mut(size).for_each(<[u8]>::reverse);
    }
}

fn tiff_error(e: TiffError) -> GlintError {
    match e {
        TiffError::IoError(e) if e.kind() == ErrorKind::UnexpectedEof => {
            GlintError::decode("the compressed data ends too early")
        }
        TiffError::UnsupportedError(e) => GlintError::unsupported(e.to_string()),
        TiffError::LimitsExceeded => GlintError::unsupported("the page is too large"),
        e => GlintError::decode(e.to_string()),
    }
}
