//! Reading .7z and .cb7 archives.
//!
//! The entries of a 7z archive are spread over independent blocks, each one compressed stream. A solid archive
//! has many entries per block, and those can only be read in order.

use crate::{GlintError, Outcome, Page, PageWriter, Result};
use flate2::Crc;
use sevenz_rust2::{Archive, ArchiveEntry, BlockDecoder, EncoderMethod, Error, NtTime, Password};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, ErrorKind, Read, Seek, SeekFrom};
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const SIGNATURE: &[u8] = b"7z\xBC\xAF\x27\x1C";
pub const DAMAGED: &str = "This archive is damaged or not a 7z file";

/// Most memory for the file list and for one dictionary. 7-Zip's strongest preset uses 256 MB.
const MEMORY_KB: usize = 512 << 10;

const UNIX_LINK: u32 = 0o120_000;
const UNIX_TYPE: u32 = 0o170_000;
const HAS_UNIX_MODE: u32 = 0x8000;
const REPARSE_POINT: u32 = 0x400;

pub struct SevenZ {
    archive: Archive,
    /// CRC-32 of each entry. Taken out of `archive`, because the decoder gives up on the rest of a block when
    /// it finds a wrong one.
    checksums: Vec<Option<u64>>,
    source: Source,
}

impl SevenZ {
    pub fn open(file: BufReader<File>) -> Result<Self> {
        let mut source = Source { file, error: None };
        let read = || Archive::read_with_memory_limit(&mut source, &Password::empty(), MEMORY_KB);
        let result = catch_unwind(AssertUnwindSafe(read));
        if let Some(e) = source.error.take() {
            return Err(e.into());
        }
        match result {
            Ok(Ok(mut archive)) => {
                let files = archive.files.iter_mut();
                let checksums = files.map(|f| std::mem::take(&mut f.has_crc).then_some(f.crc)).collect();
                Ok(Self { archive, checksums, source })
            }
            Ok(Err(Error::UnsupportedCompressionMethod(m))) if m == EncoderMethod::AES256_SHA256.name() => {
                Err(GlintError::unsupported("password-protected archives are not supported"))
            }
            _ => Err(GlintError::decode(DAMAGED)),
        }
    }

    pub fn pages(&self) -> Vec<Page> {
        let files = self.archive.files.iter().enumerate();
        files.filter(|(_, f)| is_file(f)).filter_map(|(index, f)| Page::new(index, f.name())).collect()
    }

    /// Blocks are read in the order of their earliest page, and only as far as their last page.
    pub fn unpack(&mut self, writer: &mut PageWriter<'_>) -> Result<()> {
        let pages = writer.pages;
        let block_of = |archive: &Archive, i: usize| archive.stream_map.file_block_index.get(i).copied().flatten();
        let mut blocks: HashMap<usize, Vec<usize>> = HashMap::new();
        for (i, page) in pages.iter().enumerate() {
            if let Some(block) = block_of(&self.archive, page.index) {
                blocks.entry(block).or_default().push(i);
            }
        }

        for (i, page) in pages.iter().enumerate() {
            if writer.is_settled(i) {
                continue;
            }
            let entry = &self.archive.files[page.index];
            match block_of(&self.archive, page.index).and_then(|block| blocks.remove_entry(&block)) {
                Some((block, members)) => self.unpack_block(block, &members, writer)?,
                None if !entry.has_stream() => writer.write(i, 0, modified(entry), &mut io::empty())?,
                None => writer.skip(i)?,
            }
        }
        Ok(())
    }

    fn unpack_block(&mut self, block: usize, members: &[usize], writer: &mut PageWriter<'_>) -> Result<()> {
        let Self { archive, checksums, source } = self;
        let pages = writer.pages;
        // By index in the archive.
        let mut wanted: HashMap<usize, usize> = members
            .iter()
            .map(|&i| (pages[i].index, i))
            .filter(|&(index, _)| !archive.is_file_encrypted(index) && writer.fits(archive.files[index].size()))
            .collect();

        if !wanted.is_empty() {
            let password = Password::empty();
            let decoder = BlockDecoder::new(1, block, archive, &password, source);
            let mut index = archive.stream_map.block_first_file_index[block];
            let mut failure = None;
            let mut each = |entry: &ArchiveEntry, data: &mut dyn Read| {
                let page = wanted.remove(&index);
                let checksum = checksums.get(index).copied().flatten();
                index += 1;
                let go_on = match page {
                    Some(i) if writer.fits(entry.size()) => {
                        let mut data = Verified { data, left: entry.size(), crc: Crc::new(), checksum };
                        match writer.write(i, entry.size(), modified(entry), &mut data) {
                            Ok(()) => true,
                            Err(e) => {
                                failure = Some(e);
                                false
                            }
                        }
                    }
                    _ => match writer.budget.checked_sub(entry.size()) {
                        Some(rest) => {
                            // What is left unread here, the decoder reads past; never more than this size.
                            writer.budget = rest;
                            true
                        }
                        None => false,
                    },
                };
                Ok(go_on && !wanted.is_empty())
            };
            // An error ends the block; the pages it leaves unsettled are skipped below.
            let result = catch_unwind(AssertUnwindSafe(|| decoder.for_each_entries(&mut each)));
            if let Some(e) = failure {
                return Err(e);
            }
            if let Err(panic) = result {
                if writer.in_callback {
                    resume_unwind(panic);
                }
                for &i in members.iter().filter(|&&i| !writer.is_settled(i)) {
                    let _ = std::fs::remove_file(writer.partial(i));
                }
            }
        }

        let mut read_error = source.error.take();
        for &i in members {
            if !writer.is_settled(i) {
                writer.settle(i, read_error.take().map_or(Outcome::Skipped, Outcome::Unreadable))?;
            }
        }
        Ok(())
    }
}

fn is_file(entry: &ArchiveEntry) -> bool {
    let attributes = if entry.has_windows_attributes { entry.windows_attributes() } else { 0 };
    let unix_link = attributes & HAS_UNIX_MODE != 0 && (attributes >> 16) & UNIX_TYPE == UNIX_LINK;
    !(entry.is_directory() || entry.is_anti_item() || unix_link || attributes & REPARSE_POINT != 0)
}

fn modified(entry: &ArchiveEntry) -> Option<SystemTime> {
    const PER_SECOND: u64 = 10_000_000;
    if !entry.has_last_modified_date {
        return None;
    }
    let ticks = u64::from(entry.last_modified_date()).checked_sub(NtTime::UNIX_EPOCH.into())?;
    UNIX_EPOCH.checked_add(Duration::new(ticks / PER_SECOND, (ticks % PER_SECOND) as u32 * 100))
}

/// Remembers a failing drive: the decoders on top report most errors in their own words.
struct Source {
    file: BufReader<File>,
    error: Option<io::Error>,
}

impl Read for Source {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let result = self.file.read(buf);
        if let Err(e) = &result {
            if e.kind() != ErrorKind::Interrupted {
                self.error = e.raw_os_error().map(io::Error::from_raw_os_error);
            }
        }
        result
    }
}

impl Seek for Source {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.file.seek(pos)
    }
}

/// The data of an entry, ending in an error if its checksum is wrong.
struct Verified<'a> {
    data: &'a mut dyn Read,
    left: u64,
    crc: Crc,
    checksum: Option<u64>,
}

impl Read for Verified<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.checksum {
            Some(crc) if self.left == 0 && crc == u64::from(self.crc.sum()) => return Ok(0),
            Some(_) if self.left == 0 => return Err(ErrorKind::InvalidData.into()),
            _ => {}
        }
        let n = self.data.read(buf)?;
        self.crc.update(&buf[..n]);
        self.left = self.left.saturating_sub(n as u64);
        Ok(n)
    }
}
