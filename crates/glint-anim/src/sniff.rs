use std::io::{self, BufRead, ErrorKind, Read, Seek};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// `plays` is the total number of plays, `None` = forever.
    Gif { plays: Option<u32> },
    Apng,
    WebP,
}

/// Identifies a file with at least two animation frames by content, seeking over pixel data.
pub(crate) fn sniff(r: &mut (impl BufRead + Seek)) -> io::Result<Option<Kind>> {
    match scan(r) {
        Err(e) if e.kind() == ErrorKind::UnexpectedEof => Ok(None),
        other => other,
    }
}

fn scan(r: &mut (impl BufRead + Seek)) -> io::Result<Option<Kind>> {
    let magic: [u8; 6] = read(r)?;
    match &magic {
        b"GIF87a" | b"GIF89a" => scan_gif(r),
        b"\x89PNG\r\n" => {
            let _: [u8; 2] = read(r)?;
            scan_png(r)
        }
        [b'R', b'I', b'F', b'F', ..] => {
            let [_, _, form @ ..]: [u8; 6] = read(r)?;
            if &form == b"WEBP" { scan_webp(r) } else { Ok(None) }
        }
        _ => Ok(None),
    }
}

fn scan_gif(r: &mut (impl BufRead + Seek)) -> io::Result<Option<Kind>> {
    let [_, _, _, _, flags, _, _]: [u8; 7] = read(r)?;
    skip_color_table(r, flags)?;
    let mut plays = Some(1);
    let mut images = 0;
    loop {
        match read(r)? {
            [0x21u8] => {
                let [label]: [u8; 1] = read(r)?;
                if label == 0xFF {
                    if let Some(p) = read_loop_extension(r)? {
                        plays = p;
                    }
                } else {
                    skip_sub_blocks(r)?;
                }
            }
            [0x2C] => {
                images += 1;
                if images == 2 {
                    return Ok(Some(Kind::Gif { plays }));
                }
                let [.., flags]: [u8; 9] = read(r)?;
                skip_color_table(r, flags)?;
                let _lzw_code_size: [u8; 1] = read(r)?;
                skip_sub_blocks(r)?;
            }
            _ => return Ok(None),
        }
    }
}

/// Reads an application extension; `Some(plays)` if it is a loop extension.
/// The stored value counts repeats after the first play, as browsers interpret it.
fn read_loop_extension(r: &mut (impl BufRead + Seek)) -> io::Result<Option<Option<u32>>> {
    let [len]: [u8; 1] = read(r)?;
    if len != 11 {
        r.seek_relative(len.into())?;
        if len != 0 {
            skip_sub_blocks(r)?;
        }
        return Ok(None);
    }
    let app: [u8; 11] = read(r)?;
    let is_loop = &app == b"NETSCAPE2.0" || &app == b"ANIMEXTS1.0";
    let mut plays = None;
    loop {
        let [len]: [u8; 1] = read(r)?;
        match len {
            0 => return Ok(plays),
            3 if is_loop => {
                let [id, lo, hi]: [u8; 3] = read(r)?;
                if id & 7 == 1 {
                    plays = Some(match u16::from_le_bytes([lo, hi]) {
                        0 => None,
                        n => Some(u32::from(n) + 1),
                    });
                }
            }
            n => r.seek_relative(n.into())?,
        }
    }
}

fn skip_color_table(r: &mut impl Seek, flags: u8) -> io::Result<()> {
    if flags & 0x80 != 0 {
        r.seek_relative(3 << ((flags & 7) + 1))?;
    }
    Ok(())
}

fn skip_sub_blocks(r: &mut (impl Read + Seek)) -> io::Result<()> {
    loop {
        match read(r)? {
            [0u8] => return Ok(()),
            [n] => r.seek_relative(n.into())?,
        }
    }
}

fn scan_png(r: &mut (impl Read + Seek)) -> io::Result<Option<Kind>> {
    loop {
        let len = u32::from_be_bytes(read(r)?);
        match &read::<4>(r)? {
            b"acTL" => return Ok((u32::from_be_bytes(read(r)?) > 1).then_some(Kind::Apng)),
            b"IDAT" | b"IEND" => return Ok(None),
            _ => r.seek_relative(i64::from(len) + 4)?,
        }
    }
}

fn scan_webp(r: &mut (impl Read + Seek)) -> io::Result<Option<Kind>> {
    const ANIMATION_FLAG: u8 = 0x02;
    let mut frames = 0;
    let mut extended = false;
    loop {
        let id: [u8; 4] = read(r)?;
        let len = i64::from(u32::from_le_bytes(read(r)?));
        let padded = len + (len & 1);
        match &id {
            b"VP8X" if !extended && len >= 1 => {
                let [flags]: [u8; 1] = read(r)?;
                if flags & ANIMATION_FLAG == 0 {
                    return Ok(None);
                }
                extended = true;
                r.seek_relative(padded - 1)?;
            }
            _ if !extended => return Ok(None),
            b"ANMF" => {
                frames += 1;
                if frames == 2 {
                    return Ok(Some(Kind::WebP));
                }
                r.seek_relative(padded)?;
            }
            _ => r.seek_relative(padded)?,
        }
    }
}

fn read<const N: usize>(r: &mut impl Read) -> io::Result<[u8; N]> {
    let mut buf = [0; N];
    r.read_exact(&mut buf)?;
    Ok(buf)
}
