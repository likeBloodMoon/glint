use super::*;
use crate::sevenz::{DAMAGED, SIGNATURE};
use flate2::Crc;
use std::process::{Command, Stdio};

/// Solid LZMA archive with a compressed header, written by libarchive. Each file repeats its own path 40 times.
const REAL: &[u8] = &[
    0x37, 0x7a, 0xbc, 0xaf, 0x27, 0x1c, 0x00, 0x03, 0x7c, 0x2d, 0x2c, 0xb8, 0x17, 0x01, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x22, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x2e, 0x4f, 0x93, 0x16,
    0x00, 0x21, 0x9a, 0x00, 0x03, 0x11, 0x9d, 0x3b, 0x92, 0xc6, 0xfd, 0xe0, 0x3a, 0x74, 0x97, 0x5e,
    0x58, 0xf7, 0xda, 0x64, 0x52, 0x65, 0xbb, 0x0e, 0x27, 0x26, 0x6e, 0xc0, 0xd0, 0x0b, 0x60, 0x97,
    0xfc, 0x28, 0xe5, 0x6c, 0xad, 0x8e, 0xbc, 0x7b, 0xf1, 0x4d, 0x1e, 0x53, 0xd1, 0xe4, 0x8e, 0xd9,
    0x92, 0x52, 0xd5, 0xe5, 0x03, 0x8d, 0x1d, 0x2a, 0x43, 0x6d, 0xfc, 0x34, 0x0c, 0xca, 0x8b, 0xff,
    0xff, 0xf1, 0xcf, 0x9e, 0x80, 0x00, 0x00, 0x81, 0x33, 0x07, 0xae, 0x0f, 0xd2, 0x33, 0x80, 0x3d,
    0x40, 0xc0, 0x90, 0xd3, 0x43, 0xc4, 0xe1, 0xf9, 0xe8, 0xb2, 0x00, 0x59, 0x29, 0x36, 0x8b, 0x26,
    0xf6, 0xca, 0x88, 0xde, 0x54, 0x0f, 0x96, 0x10, 0xa6, 0x96, 0xf1, 0x19, 0x07, 0xfe, 0xc9, 0xef,
    0xda, 0x22, 0x12, 0x3c, 0x35, 0xd9, 0xa4, 0xd5, 0xd1, 0xdc, 0x5f, 0x3c, 0xe0, 0x32, 0x2d, 0x90,
    0xf8, 0x28, 0x51, 0xf2, 0x1e, 0x69, 0x12, 0x94, 0xe0, 0x11, 0xa1, 0x8b, 0xc5, 0x29, 0xc1, 0xa2,
    0x40, 0x63, 0xec, 0xe0, 0xdf, 0xd3, 0x05, 0x47, 0x87, 0x13, 0x78, 0xf0, 0x4c, 0x94, 0xeb, 0x3e,
    0x5a, 0xda, 0xeb, 0x2a, 0x88, 0xb0, 0xf7, 0x06, 0x07, 0xfa, 0x65, 0x4d, 0xf1, 0x31, 0xfc, 0xf5,
    0x7a, 0xc2, 0xaf, 0x3e, 0xde, 0x45, 0x70, 0xa4, 0x43, 0xcb, 0x3d, 0x45, 0xf0, 0x06, 0x97, 0x1e,
    0x62, 0x6a, 0xb6, 0x7f, 0xa7, 0xb8, 0x96, 0xa7, 0x0d, 0x5a, 0xd8, 0xaa, 0xcd, 0xe2, 0x02, 0x7a,
    0xd5, 0x96, 0xf4, 0xd2, 0x7f, 0x87, 0xc0, 0x1c, 0x3f, 0xb7, 0x2f, 0x82, 0x73, 0x6e, 0x3f, 0xb1,
    0xff, 0x09, 0xf3, 0x2d, 0x82, 0xcd, 0xec, 0x87, 0x5f, 0x41, 0xe7, 0x2a, 0xda, 0xb9, 0x76, 0x6c,
    0xe2, 0x42, 0x39, 0x55, 0x6e, 0x62, 0xe7, 0xac, 0x06, 0x77, 0x8e, 0x87, 0xdf, 0x82, 0x0e, 0x1f,
    0x2c, 0xbd, 0x49, 0xe0, 0x00, 0x4d, 0x12, 0xe7, 0x9f, 0xe2, 0x8c, 0x64, 0xa7, 0x99, 0x20, 0x5d,
    0x71, 0xff, 0xff, 0x0f, 0x47, 0x40, 0x00, 0x17, 0x06, 0x45, 0x01, 0x09, 0x80, 0xd2, 0x00, 0x07,
    0x0b, 0x01, 0x00, 0x01, 0x23, 0x03, 0x01, 0x01, 0x05, 0x5d, 0x00, 0x00, 0x80, 0x00, 0x0c, 0x81,
    0xa8, 0x0a, 0x01, 0x80, 0x6e, 0x48, 0x2e, 0x00, 0x00,
];
const REAL_PAGES: [&str; 4] = ["Ch 2/9.png", "Ch 2/10.png", "Ch 2/ü 11.jpg", "Ch 10/1.png"];

const COPY: Coder = (&[0], &[]);
const DELTA: Coder = (&[3], &[0]);
const LZMA2: Coder = (&[0x21], &[16]);
const PPMD: Coder = (&[3, 4, 1], &[8, 0, 0, 0, 2]);
const BZIP2: Coder = (&[4, 2, 2], &[]);
const DEFLATE64: Coder = (&[4, 1, 9], &[]);
const AES: Coder = (&[6, 0xf1, 7, 1], &[0x13, 0]);

/// 64 KiB of zeros as one LZMA2 chunk that depends on nothing before it.
const ZEROS: &[u8] = &[
    0xe0, 0xff, 0xff, 0x00, 0x4c, 0x5d, 0x00, 0x00, 0x6f, 0xfd, 0xff, 0xff, 0xa3, 0xb7, 0xff, 0x47,
    0x3e, 0x48, 0x15, 0x72, 0x39, 0x61, 0x51, 0xb8, 0x92, 0x28, 0xe6, 0xa3, 0x86, 0x07, 0xf9, 0xee,
    0xe4, 0x1e, 0x82, 0xd3, 0x2f, 0xc5, 0x3a, 0x3c, 0x01, 0x4b, 0xb1, 0x7e, 0xc9, 0x8a, 0x8a, 0x4d,
    0x2f, 0xa3, 0x0d, 0xd9, 0x7f, 0xa6, 0xe3, 0x8c, 0x23, 0x11, 0x53, 0xe0, 0x59, 0x18, 0xc5, 0x75,
    0x8a, 0xe2, 0x77, 0xf8, 0xb6, 0x94, 0x7f, 0x0c, 0x6a, 0xc0, 0xde, 0x74, 0x49, 0x64, 0x5c, 0x9e,
    0x3a, 0xd1, 0x00,
];
const ZEROS_LEN: usize = 1 << 16;

/// Method id and properties.
type Coder = (&'static [u8], &'static [u8]);

#[derive(Clone)]
struct Item {
    name: String,
    size: u64,
    crc: u32,
    attributes: u32,
}

fn item(name: &str, data: &[u8]) -> Item {
    Item { name: name.into(), size: data.len() as u64, crc: crc(data), attributes: 0x20 }
}

struct Block {
    /// The last one reads the packed bytes, the first one yields the files.
    coders: Vec<Coder>,
    packed: Vec<u8>,
    items: Vec<Item>,
}

/// Block of files that hold their own name.
fn block(coder: Coder, names: &[&str]) -> Block {
    let items = names.iter().map(|n| item(n, n.as_bytes())).collect();
    Block { coders: vec![coder], packed: names.concat().into_bytes(), items }
}

fn crc(data: &[u8]) -> u32 {
    let mut crc = Crc::new();
    crc.update(data);
    crc.sum()
}

fn number(out: &mut Vec<u8>, n: u64) {
    if n < 0x80 {
        out.push(n as u8);
    } else {
        out.push(0xff);
        out.extend(n.to_le_bytes());
    }
}

fn coders(out: &mut Vec<u8>, coders: &[Coder]) {
    number(out, coders.len() as u64);
    for (id, properties) in coders {
        out.push(id.len() as u8 | 0x20);
        out.extend(*id);
        number(out, properties.len() as u64);
        out.extend(*properties);
    }
    for i in 1..coders.len() as u64 {
        number(out, i - 1);
        number(out, i);
    }
}

fn header(blocks: &[Block], empty: &[Item]) -> Vec<u8> {
    let mut h = vec![1, 4, 6, 0];
    number(&mut h, blocks.len() as u64);
    h.push(9);
    blocks.iter().for_each(|b| number(&mut h, b.packed.len() as u64));
    h.extend([0, 7, 0x0b]);
    number(&mut h, blocks.len() as u64);
    h.push(0);
    blocks.iter().for_each(|b| coders(&mut h, &b.coders));
    h.push(0x0c);
    for b in blocks {
        b.coders.iter().for_each(|_| number(&mut h, b.items.iter().map(|i| i.size).sum()));
    }
    h.extend([0, 8, 0x0d]);
    blocks.iter().for_each(|b| number(&mut h, b.items.len() as u64));
    h.push(9);
    for b in blocks {
        b.items[..b.items.len() - 1].iter().for_each(|i| number(&mut h, i.size));
    }
    h.extend([0x0a, 1]);
    blocks.iter().flat_map(|b| &b.items).for_each(|i| h.extend(i.crc.to_le_bytes()));
    h.extend([0, 0, 5]);

    let items: Vec<&Item> = blocks.iter().flat_map(|b| &b.items).chain(empty).collect();
    let full = items.len() - empty.len();
    number(&mut h, items.len() as u64);
    let mut property = |kind: u8, data: &[u8]| {
        h.push(kind);
        number(&mut h, data.len() as u64);
        h.extend(data);
    };
    if !empty.is_empty() {
        let mut bits = vec![0u8; items.len().div_ceil(8)];
        (full..items.len()).for_each(|i| bits[i / 8] |= 0x80 >> (i % 8));
        property(0x0e, &bits);
        let mut bits = vec![0u8; empty.len().div_ceil(8)];
        let files = empty.iter().enumerate().filter(|(_, i)| i.attributes & 0x10 == 0);
        files.for_each(|(i, _)| bits[i / 8] |= 0x80 >> (i % 8));
        property(0x0f, &bits);
    }
    let names = items.iter().flat_map(|i| i.name.encode_utf16().chain([0])).flat_map(u16::to_le_bytes);
    property(0x11, &[0].into_iter().chain(names).collect::<Vec<_>>());
    let attributes = items.iter().flat_map(|i| i.attributes.to_le_bytes());
    property(0x15, &[1, 0].into_iter().chain(attributes).collect::<Vec<_>>());
    h.extend([0, 0]);
    h
}

/// Archive file with valid checksums around `header`.
fn seal(packed: &[u8], header: &[u8]) -> Vec<u8> {
    let mut start = (packed.len() as u64).to_le_bytes().to_vec();
    start.extend((header.len() as u64).to_le_bytes());
    start.extend(crc(header).to_le_bytes());
    [SIGNATURE, &[0, 4], &crc(&start).to_le_bytes(), &start, packed, header].concat()
}

fn packed(blocks: &[Block]) -> Vec<u8> {
    blocks.iter().flat_map(|b| b.packed.clone()).collect()
}

fn seven(blocks: &[Block], empty: &[Item]) -> Vec<u8> {
    seal(&packed(blocks), &header(blocks, empty))
}

/// Uncompressed LZMA2 chunks.
fn lzma2(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for chunk in data.chunks(ZEROS_LEN) {
        out.push(1);
        out.extend((chunk.len() as u16).wrapping_sub(1).to_be_bytes());
        out.extend(chunk);
    }
    out.push(0);
    out
}

/// Files of zeros, `chunks` times 64 KiB each, as one solid block.
fn zeros(files: &[(&str, usize)]) -> Block {
    let mut packed = ZEROS.repeat(files.iter().map(|f| f.1).sum());
    packed.push(0);
    let items = files.iter().map(|(name, chunks)| item(name, &vec![0; chunks * ZEROS_LEN])).collect();
    Block { coders: vec![LZMA2], packed, items }
}

/// What `first` and `progress` were told, in order: pages by content, progress as numbers.
fn events(archive: &Path, cache: &Path) -> (Unpacked, Vec<String>) {
    let log = RefCell::new(Vec::new());
    let unpacked =
        unpack(archive, cache, &mut |p| log.borrow_mut().push(fs::read_to_string(p).unwrap()), &mut |done, total| {
            log.borrow_mut().push(format!("{done}/{total}"));
            true
        })
        .unwrap();
    (unpacked, log.into_inner())
}

#[test]
fn recognises_7z_by_extension() {
    for name in ["a.7z", "a.7Z", "dir/b.cb7", "b.CB7"] {
        assert!(is_archive(Path::new(name)), "{name}");
    }
    for name in ["7z", ".cb7", "a.7z.001", "a.7zip"] {
        assert!(!is_archive(Path::new(name)), "{name}");
    }
}

#[test]
fn real_archive_unpacks_in_reading_order() {
    let tmp = TempDir::new();
    let archive = tmp.archive(REAL);
    let (unpacked, events) = events(&archive, &tmp.cache());
    assert_eq!(contents(&unpacked), REAL_PAGES.map(|n| format!("{n}\n").repeat(40)));
    let expected = ["0001 Ch 2 - 9.png", "0002 Ch 2 - 10.png", "0003 Ch 2 - ü 11.jpg", "0004 Ch 10 - 1.png"];
    assert_eq!(names(&unpacked), expected);
    assert_eq!((unpacked.skipped, &unpacked.dir), (0, &unpack_dir(&archive, &tmp.cache())));
    assert_eq!(events.iter().filter(|e| e.contains("Ch 2/9.png")).count(), 1);
    assert_eq!(events.len(), 5);
    for file in &unpacked.files {
        let modified = fs::metadata(file).unwrap().modified().unwrap();
        assert_eq!(modified.duration_since(UNIX_EPOCH).unwrap().as_secs(), 1_709_209_858);
    }

    let modified = fs::metadata(&archive).unwrap().modified().unwrap();
    fs::write(&archive, vec![0; REAL.len()]).unwrap();
    File::options().write(true).open(&archive).unwrap().set_modified(modified).unwrap();
    assert_eq!(simple(&archive, &tmp.cache()).unwrap(), unpacked, "reused without reading the archive");
}

#[test]
fn content_decides_the_format() {
    let tmp = TempDir::new();
    for (name, bytes, pages) in [("a.zip", REAL, 4), ("a.cb7", &zip_of(&["1.png"]), 1), ("b.7z", REAL, 4)] {
        let path = tmp.0.join(name);
        fs::write(&path, bytes).unwrap();
        assert_eq!(simple(&path, &tmp.cache()).unwrap().files.len(), pages, "{name}");
    }
    let path = tmp.0.join("c.7z");
    for bytes in [&b"neither"[..], b"", SIGNATURE] {
        fs::write(&path, bytes).unwrap();
        assert!(matches!(simple(&path, &tmp.cache()), Err(GlintError::Decode(m)) if m == DAMAGED));
    }
}

#[test]
fn separate_blocks_unpack_like_a_zip() {
    let tmp = TempDir::new();
    let archive = tmp.archive(&seven(&["3.png", "1.png", "2.png"].map(|n| block(COPY, &[n])), &[]));
    let (unpacked, events) = events(&archive, &tmp.cache());
    assert_eq!(contents(&unpacked), ["1.png", "2.png", "3.png"]);
    assert_eq!(events, ["1.png", "1/3", "2/3", "3/3"]);
}

#[test]
fn block_of_the_first_page_comes_first() {
    let tmp = TempDir::new();
    let blocks = [block(COPY, &["5.png", "4.png"]), block(COPY, &["3.png", "1.png", "2.png"])];
    let (unpacked, events) = events(&tmp.archive(&seven(&blocks, &[])), &tmp.cache());
    assert_eq!(contents(&unpacked), ["1.png", "2.png", "3.png", "4.png", "5.png"]);
    assert_eq!(events, ["1/5", "1.png", "2/5", "3/5", "4/5", "5/5"]);
}

#[test]
fn damaged_first_page_gives_way_to_the_next() {
    let tmp = TempDir::new();
    let mut solid = block(COPY, &["3.png", "2.png", "1.png", "4.png"]);
    solid.items[2].crc ^= 1;
    let (unpacked, events) = events(&tmp.archive(&seven(&[solid], &[])), &tmp.cache());
    assert_eq!(contents(&unpacked), ["2.png", "3.png", "4.png"]);
    assert_eq!(unpacked.skipped, 1);
    assert_eq!(events, ["1/4", "2/4", "2.png", "3/4", "4/4"]);
}

#[test]
fn methods_and_filters() {
    let tmp = TempDir::new();
    let names = ["10.png", "2.png"];
    let with = |coders: &[Coder], packed: &[u8]| {
        Block { coders: coders.to_vec(), packed: packed.to_vec(), ..block(COPY, &names) }
    };
    let plain = names.concat().into_bytes();
    let mut last = 0u8;
    let delta: Vec<u8> = plain.iter().map(|&b| b.wrapping_sub(std::mem::replace(&mut last, b))).collect();
    let ppmd = [0, 0x31, 0x03, 0x24, 0xf4, 0x9c, 0x4f, 0x78, 0xaf, 0x5c, 0xc9, 0x52, 0];
    let bzip2 = [
        0x42, 0x5a, 0x68, 0x36, 0x31, 0x41, 0x59, 0x26, 0x53, 0x59, 0xd7, 0xba, 0x37, 0x1d, 0x00, 0x00,
        0x01, 0x99, 0x80, 0x00, 0x01, 0x70, 0x00, 0x00, 0x81, 0x40, 0x00, 0x20, 0x00, 0x31, 0x0c, 0x00,
        0x94, 0xd3, 0x46, 0x3d, 0x7c, 0x79, 0x08, 0x51, 0x77, 0x24, 0x53, 0x85, 0x09, 0x0d, 0x7b, 0xa3,
        0x71, 0xd0,
    ];
    for (name, block) in [
        ("copy", with(&[COPY], &plain)),
        ("lzma2", with(&[LZMA2], &lzma2(&plain))),
        ("delta", with(&[DELTA, LZMA2], &lzma2(&delta))),
        ("ppmd", with(&[PPMD], &ppmd)),
        ("bzip2", with(&[BZIP2], &bzip2)),
    ] {
        let unpacked = simple(&tmp.archive(&seven(&[block], &[])), &tmp.cache()).expect(name);
        assert_eq!(contents(&unpacked), ["2.png", "10.png"], "{name}");
    }

    let blocks = [with(&[DEFLATE64], &plain), block(COPY, &["3.png"])];
    let unpacked = simple(&tmp.archive(&seven(&blocks, &[])), &tmp.cache()).unwrap();
    assert_eq!((contents(&unpacked), unpacked.skipped), (vec!["3.png".to_owned()], 2));
}

#[test]
fn hostile_and_equal_names_stay_inside() {
    let tmp = TempDir::new();
    let hostile = [
        "../../evil.png",
        "C:\\x.png",
        "/abs.png",
        "..\\..\\back.png",
        "a<b>|?*.png",
        "NUL.png",
        "evil.png",
        "x/../evil.png",
    ];
    let unpacked = simple(&tmp.archive(&seven(&[block(COPY, &hostile)], &[])), &tmp.cache()).unwrap();
    assert_eq!((unpacked.files.len(), unpacked.skipped), (8, 0));
    assert_eq!(fs::read_dir(&unpacked.dir).unwrap().count(), 9, "the pictures and the marker");
    assert!(unpacked.files.iter().all(|f| f.parent() == Some(&*unpacked.dir) && f.is_file()));
    assert!(tmp.outside().is_empty());
}

#[test]
fn only_picture_files_are_unpacked() {
    let tmp = TempDir::new();
    let mut solid = block(COPY, &["info.txt", "link.png", "__MACOSX/a.png", "junction.png", "2.png", "end.txt"]);
    solid.items[1].attributes = 0xa1ff_8000;
    solid.items[3].attributes = 0x400;
    // Nobody needs the end of the block, so it may be damaged.
    solid.items[5].crc ^= 1;
    solid.packed.truncate(solid.packed.len() - 3);
    let mut folder = item("folder.png", b"");
    folder.attributes = 0x10;
    let archive = tmp.archive(&seven(&[solid], &[folder, item("1.png", b"")]));
    let (unpacked, events) = events(&archive, &tmp.cache());
    assert_eq!(names(&unpacked), ["0001 1.png", "0002 2.png"]);
    assert_eq!((contents(&unpacked), unpacked.skipped), (vec![String::new(), "2.png".into()], 0));
    assert_eq!(events, ["", "1/2", "2/2"]);

    let none = simple(&tmp.archive(&seven(&[block(COPY, &["readme.txt"])], &[])), &tmp.cache());
    assert!(matches!(none, Err(GlintError::Unsupported(m)) if m == "There are no pictures in this archive"));
}

#[test]
fn cancel_stops_inside_a_block() {
    let tmp = TempDir::new();
    let archive = tmp.archive(REAL);
    let mut calls = 0;
    let result = unpack(&archive, &tmp.cache(), &mut |_| {}, &mut |done, _| {
        calls += 1;
        done < 2
    });
    assert!(matches!(result, Err(GlintError::Other(m)) if m == "cancelled"));
    assert_eq!((calls, unpacked_folders(&tmp.cache())), (2, 0));
    assert_eq!(simple(&archive, &tmp.cache()).unwrap().files.len(), 4);
}

#[test]
fn panic_of_a_callback_is_passed_on() {
    let tmp = TempDir::new();
    let archive = tmp.archive(REAL);
    let run = || unpack(&archive, &tmp.cache(), &mut |_| {}, &mut |_, _| std::panic::resume_unwind(Box::new("mine")));
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).unwrap_err();
    assert_eq!(panic.downcast_ref::<&str>(), Some(&"mine"));
}

#[test]
fn write_failure_is_an_io_error_for_7z() {
    let tmp = TempDir::new();
    let archive = tmp.archive(REAL);
    let dir = unpack_dir(&archive, &tmp.cache());
    let result = unpack(&archive, &tmp.cache(), &mut |_| {}, &mut |_, _| {
        fs::remove_dir_all(&dir).unwrap();
        true
    });
    assert!(matches!(result, Err(GlintError::Io(_))));
    assert!(!dir.exists());
}

#[test]
fn encrypted_archives() {
    let tmp = TempDir::new();
    let secret = || Block { coders: vec![LZMA2, AES], packed: vec![7; 16], ..block(COPY, &["1.png", "3.png"]) };
    let blocks = [secret(), block(COPY, &["2.png"])];
    let (unpacked, events) = events(&tmp.archive(&seven(&blocks, &[])), &tmp.cache());
    assert_eq!((names(&unpacked), unpacked.skipped), (vec!["0002 2.png".to_owned()], 2));
    assert_eq!(events.len(), 4);

    let all = simple(&tmp.archive(&seven(&[secret()], &[])), &tmp.cache());
    assert!(matches!(all, Err(GlintError::Unsupported(m)) if m.contains("encrypted")));

    let mut hidden = vec![0x17, 6, 0, 1, 9, 16, 0, 7, 0x0b, 1, 0];
    coders(&mut hidden, &[LZMA2, AES]);
    hidden.extend([0x0c, 60, 60, 0, 0]);
    let result = simple(&tmp.archive(&seal(&[7; 16], &hidden)), &tmp.cache());
    assert!(matches!(result, Err(GlintError::Unsupported(m)) if m == "password-protected archives are not supported"));
    assert_eq!(unpacked_folders(&tmp.cache()), 1);
}

#[test]
fn limits_hold_in_solid_and_separate_blocks() {
    let tmp = TempDir::new();
    let run = |limits: Limits, blocks: &[Block]| {
        let _ = fs::remove_dir_all(tmp.cache());
        let archive = tmp.archive(&seven(blocks, &[]));
        let unpacked = unpack_within(&limits, &archive, &tmp.cache(), &mut |_| {}, &mut |_, _| true).unwrap();
        (names(&unpacked), unpacked.skipped)
    };
    const CHUNK: u64 = ZEROS_LEN as u64;
    let files = [("1.png", 1), ("2.png", 8), ("3.png", 1)];
    let solid = || [zeros(&files)];
    let separate = || files.map(|f| zeros(&[f]));
    let two = |a: &str, b: &str| (vec![a.to_owned(), b.to_owned()], 1);

    let pictures = || Limits { pictures: 2, ..LIMITS };
    let picture_bytes = || Limits { picture_bytes: 8 * CHUNK - 1, ..LIMITS };
    let total_bytes = |chunks| Limits { total_bytes: chunks * CHUNK, ..LIMITS };
    assert_eq!(run(pictures(), &solid()), two("0001 1.png", "0002 2.png"));
    assert_eq!(run(pictures(), &separate()), two("0001 1.png", "0002 2.png"));
    assert_eq!(run(picture_bytes(), &solid()), two("0001 1.png", "0003 3.png"));
    assert_eq!(run(picture_bytes(), &separate()), two("0001 1.png", "0003 3.png"));
    assert_eq!(run(total_bytes(9), &solid()), two("0001 1.png", "0002 2.png"));
    assert_eq!(run(total_bytes(2), &separate()), two("0001 1.png", "0003 3.png"));
    // Reading past the big one would cost more than is left.
    assert_eq!(run(total_bytes(2), &solid()), (vec!["0001 1.png".to_owned()], 2));
    // The same goes for files that are not pictures.
    let blocks = [zeros(&[("bomb.txt", 8), ("1.png", 1)]), block(COPY, &["2.png"])];
    let limits = Limits { total_bytes: 8 * CHUNK + 10, ..LIMITS };
    assert_eq!(run(limits, &blocks), (vec!["0002 2.png".to_owned()], 1));
}

#[test]
fn bombs_cost_no_more_than_the_limits() {
    let tmp = TempDir::new();
    // 5 MB that unpack to 4 GB, declared honestly, too small and absurdly large.
    let chunks = 1 << 16;
    let mut bomb = Block { coders: vec![LZMA2], packed: ZEROS.repeat(chunks), items: vec![item("1.png", b"")] };
    let honest = (chunks * ZEROS_LEN) as u64;
    for size in [honest, 10, honest - 1, 100 << 20, 1 << 40, u64::MAX] {
        bomb.items[0].size = size;
        let start = Instant::now();
        let result = simple(&tmp.archive(&seven(&[clone(&bomb), block(COPY, &["2.png"])], &[])), &tmp.cache());
        if let Ok(unpacked) = result {
            assert_eq!((contents(&unpacked), unpacked.skipped), (vec!["2.png".to_owned()], 1), "{size}");
            fs::remove_dir_all(&unpacked.dir).unwrap();
        } else {
            assert_eq!(size, u64::MAX);
        }
        assert!(start.elapsed() < Duration::from_secs(10), "{size}");
    }
}

fn clone(block: &Block) -> Block {
    Block { coders: block.coders.clone(), packed: block.packed.clone(), items: block.items.clone() }
}

/// Unpack within small limits. Whatever comes out must be intact.
fn attack(tmp: &TempDir, bytes: &[u8], intact: &dyn Fn(&str) -> bool) -> bool {
    let limits = Limits { pictures: 10, picture_bytes: 1 << 20, total_bytes: 1 << 22 };
    // Overwriting in place makes some file systems wait for the disk.
    let _ = fs::remove_file(tmp.0.join("book.cbz"));
    let result = unpack_within(&limits, &tmp.archive(bytes), &tmp.cache(), &mut |_| {}, &mut |_, _| true);
    if let Ok(unpacked) = &result {
        assert!(contents(unpacked).iter().all(|c| intact(c)));
        fs::remove_dir_all(&unpacked.dir).unwrap();
    }
    assert_eq!(unpacked_folders(&tmp.cache()), 0);
    fs::remove_dir_all(tmp.cache()).unwrap();
    result.is_ok()
}

#[test]
fn truncation_anywhere_is_harmless() {
    let tmp = TempDir::new();
    let small = seven(&[block(COPY, &["1.png", "a.txt"]), block(COPY, &["2.png"])], &[item("3.png", b"")]);
    for whole in [REAL, &small] {
        for len in 0..whole.len() {
            assert!(!attack(&tmp, &whole[..len], &|_| true), "{len}");
        }
    }
}

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % n
    }

    fn damage(&mut self, bytes: &mut Vec<u8>) {
        for _ in 0..=self.below(3) {
            let at = self.below(bytes.len());
            match self.below(5) {
                0 => bytes[at] = 0xff,
                1 => bytes[at] = self.below(32) as u8,
                2 => bytes[at] ^= 1 << self.below(8),
                3 => bytes.insert(at, self.below(256) as u8),
                _ if bytes.len() > 1 => drop(bytes.remove(at)),
                _ => {}
            }
        }
    }
}

#[test]
fn random_damage_is_harmless() {
    let tmp = TempDir::new();
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let whole = |c: &str| REAL_PAGES.iter().any(|n| c == format!("{n}\n").repeat(40));
    for _ in 0..1000 {
        let mut bytes = REAL.to_vec();
        random.damage(&mut bytes);
        attack(&tmp, &bytes, &whole);
    }

    // With the checksums made right again, the damage reaches the header parser and the decoders.
    let ppmd = Block { coders: vec![PPMD], packed: vec![0, 0x31, 3, 0x24, 0xf4, 0x9c], ..block(COPY, &["7.png"]) };
    let blocks = [
        block(COPY, &["1.png", "a.txt", "2.png"]),
        zeros(&[("b.txt", 1), ("3.png", 1)]),
        Block { coders: vec![DELTA, LZMA2], packed: lzma2(b"4.png5.png"), ..block(COPY, &["4.png", "5.png"]) },
        ppmd,
    ];
    let (packed, header) = (packed(&blocks), header(&blocks, &[item("6.png", b"")]));
    let mut opened = 0;
    for i in 0..2500 {
        let (mut packed, mut header) = (packed.clone(), header.clone());
        random.damage(if i % 4 == 0 { &mut packed } else { &mut header });
        opened += usize::from(attack(&tmp, &seal(&packed, &header), &|_| true));
    }
    assert!(opened > 250, "most of the damage is caught too early to test much: {opened}");
}

/// Files for the tools to pack: pictures and others, 100 kB each.
fn files_to_pack(root: &Path) -> Vec<(String, Vec<u8>)> {
    let names = ["Ch 10/1.png", "Ch 2/10.png", "Ch 2/9.png", "Ch 2/ü 11.jpg", "Ch 2/notes.txt", "info.txt"];
    let mut random = Random(42);
    names.map(|name| {
        let mut byte = |i| if i % 1000 < 500 { i as u8 } else { random.below(256) as u8 };
        let data: Vec<u8> = (0..100_000).map(&mut byte).collect();
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, &data).unwrap();
        (name.to_owned(), data)
    })
    .into()
}

fn check_packed(tmp: &TempDir, archive: &Path, files: &[(String, Vec<u8>)], what: &str) {
    let unpacked = simple(archive, &tmp.cache()).expect(what);
    assert_eq!((unpacked.files.len(), unpacked.skipped), (4, 0), "{what}");
    for (path, name) in unpacked.files.iter().zip(REAL_PAGES) {
        let expected = &files.iter().find(|(n, _)| n == name).unwrap().1;
        assert!(fs::read(path).unwrap() == *expected, "{what}: {name}");
    }
}

/// False if the program is not installed.
fn run(program: &str, args: &[&str], dir: &Path) -> bool {
    let mut command = Command::new(program);
    command.args(args).current_dir(dir).env("LC_ALL", "C.UTF-8").stdout(Stdio::null()).stderr(Stdio::null());
    command.status().is_ok_and(|s| s.success())
}

#[test]
fn archives_made_by_7zip() {
    let tmp = TempDir::new();
    let Some(tool) = ["7z", "7zz", "7za", "7zr"].into_iter().find(|t| run(t, &["i"], &tmp.0)) else { return };
    let root = tmp.0.join("in");
    let files = files_to_pack(&root);
    for (i, options) in [
        &["-m0=lzma2", "-ms=on"][..],
        &["-m0=lzma2", "-ms=off"],
        &["-m0=lzma", "-ms=on"],
        &["-m0=lzma", "-ms=off", "-mhc=off"],
        &["-m0=copy"],
        &["-m0=bcj2", "-m1=lzma2", "-m2=lzma", "-m3=lzma", "-mb0:1", "-mb0s1:2", "-mb0s2:3"],
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("../{i}.7z");
        let args = [&["a", "-t7z", "-y"], options, &[&name, "."]].concat();
        assert!(run(tool, &args, &root), "{options:?}");
        check_packed(&tmp, &tmp.0.join(format!("{i}.7z")), &files, &format!("{options:?}"));
    }
}

#[test]
fn archives_made_by_cmake() {
    let tmp = TempDir::new();
    let root = tmp.0.join("in");
    let files = files_to_pack(&root);
    if run("cmake", &["-E", "tar", "cf", "../book.7z", "--format=7zip", "Ch 10", "Ch 2", "info.txt"], &root) {
        check_packed(&tmp, &tmp.0.join("book.7z"), &files, "cmake");
    }
}
