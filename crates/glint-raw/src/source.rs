use std::io::{self, Read, Seek, SeekFrom};

const HEAD: u64 = 64 * 1024;
const WINDOW: u64 = 4 * 1024;

/// Random access over a reader: the first 64 KiB stay in memory, other small reads go through one window.
pub struct Source<R> {
    reader: R,
    len: u64,
    head: Vec<u8>,
    window: Vec<u8>,
    window_at: u64,
    error: Option<io::Error>,
}

impl<R: Read + Seek> Source<R> {
    pub fn new(mut reader: R) -> io::Result<Self> {
        let len = reader.seek(SeekFrom::End(0))?;
        let mut src = Self { reader, len, head: Vec::new(), window: Vec::new(), window_at: 0, error: None };
        src.head = src.read_vec(0, len.min(HEAD))?;
        Ok(src)
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    /// True when `offset..offset + len` lies inside the file.
    pub fn contains(&self, offset: u64, len: u64) -> bool {
        offset.checked_add(len).is_some_and(|end| end <= self.len)
    }

    pub fn starts_with(&self, magic: &[u8]) -> bool {
        self.head.starts_with(magic)
    }

    /// A small structure at `offset`, or `None` if it is out of bounds or unreadable.
    pub fn bytes(&mut self, offset: u64, len: u64) -> Option<&[u8]> {
        if !self.contains(offset, len) {
            return None;
        }
        let n = usize::try_from(len).ok()?;
        if offset + len <= self.head.len() as u64 {
            return self.head.get(offset as usize..)?.get(..n);
        }
        if offset < self.window_at || offset + len > self.window_at + self.window.len() as u64 {
            match self.read_vec(offset, len.max(WINDOW).min(self.len - offset)) {
                Ok(data) => {
                    self.window = data;
                    self.window_at = offset;
                }
                Err(e) => {
                    self.error.get_or_insert(e);
                    return None;
                }
            }
        }
        self.window.get((offset - self.window_at) as usize..)?.get(..n)
    }

    pub fn array<const N: usize>(&mut self, offset: u64) -> Option<[u8; N]> {
        self.bytes(offset, N as u64)?.try_into().ok()
    }

    pub fn be16(&mut self, offset: u64) -> Option<u16> {
        self.array(offset).map(u16::from_be_bytes)
    }

    pub fn be32(&mut self, offset: u64) -> Option<u32> {
        self.array(offset).map(u32::from_be_bytes)
    }

    pub fn be64(&mut self, offset: u64) -> Option<u64> {
        self.array(offset).map(u64::from_be_bytes)
    }

    /// Exactly `len` bytes at `offset`.
    pub fn read_vec(&mut self, offset: u64, len: u64) -> io::Result<Vec<u8>> {
        if !self.contains(offset, len) {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if offset + len <= self.head.len() as u64 {
            return Ok(self.head[offset as usize..(offset + len) as usize].to_vec());
        }
        let mut data = Vec::new();
        data.try_reserve_exact(len as usize).map_err(|_| io::Error::from(io::ErrorKind::OutOfMemory))?;
        self.reader.seek(SeekFrom::Start(offset))?;
        (&mut self.reader).take(len).read_to_end(&mut data)?;
        if data.len() as u64 != len {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(data)
    }

    /// The first I/O error that `bytes` swallowed.
    pub fn take_error(&mut self) -> Option<io::Error> {
        self.error.take()
    }
}
