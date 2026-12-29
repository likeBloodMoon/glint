use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

const BUFFER: usize = 256 * 1024;

/// A buffered file that keeps its buffer when seeking nearby. An export holds many tiny files in a row, and
/// `BufReader` alone would read the whole buffer again for each of them.
pub struct Source {
    inner: BufReader<File>,
    position: u64,
}

impl Source {
    pub fn open(path: &Path) -> io::Result<Self> {
        Ok(Self { inner: BufReader::with_capacity(BUFFER, File::open(path)?), position: 0 })
    }
}

impl Read for Source {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.position += n as u64;
        Ok(n)
    }
}

impl Seek for Source {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let offset = match to {
            SeekFrom::Start(target) => i64::try_from(i128::from(target) - i128::from(self.position)).ok(),
            SeekFrom::Current(offset) => Some(offset),
            SeekFrom::End(_) => None,
        };
        let target = offset.and_then(|o| Some((o, self.position.checked_add_signed(o)?)));
        self.position = match target {
            Some((offset, target)) => {
                self.inner.seek_relative(offset)?;
                target
            }
            None => self.inner.seek(to)?,
        };
        Ok(self.position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::TempDir;

    #[test]
    fn seeks_like_a_plain_file() {
        let tmp = TempDir::new();
        let bytes: Vec<u8> = (0..700_000u32).map(|i| (i * 7 / 3) as u8).collect();
        let path = tmp.write("data", &bytes);
        let (mut ours, mut plain) = (Source::open(&path).unwrap(), File::open(&path).unwrap());
        let mut random = 1u64;
        for _ in 0..3000 {
            random = random.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            let n = (random >> 33) % 720_000;
            let to = match random >> 62 {
                0 => SeekFrom::Start(n),
                1 => SeekFrom::Current(n as i64 - 360_000),
                2 => SeekFrom::End(-(n as i64)),
                _ => SeekFrom::Current((n % 100) as i64),
            };
            assert_eq!(ours.seek(to).ok(), plain.seek(to).ok(), "{to:?}");
            let (mut a, mut b) = ([0; 50], [0; 50]);
            let read = ours.by_ref().take(50).read_to_end(&mut Vec::new()).unwrap();
            assert_eq!(read, plain.by_ref().take(50).read_to_end(&mut Vec::new()).unwrap());
            ours.seek(SeekFrom::Current(-(read as i64))).unwrap();
            plain.seek(SeekFrom::Current(-(read as i64))).unwrap();
            ours.read_exact(&mut a[..read]).unwrap();
            plain.read_exact(&mut b[..read]).unwrap();
            assert_eq!(a, b);
        }
    }
}
