//! Times locating and cutting MCU rows next to a plain decode:
//! `cargo run --release --example phases -p glint-pjpeg -- <jpeg>...`.

use glint_pjpeg::RowIndex;
use std::hint::black_box;
use std::time::Instant;
use zune_core::bytestream::ZCursor;
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

const RUNS: usize = 15;

/// The fastest of several runs, which other load on the machine disturbs least.
fn best_ms<T>(mut f: impl FnMut() -> T) -> f64 {
    let time = |_| {
        let start = Instant::now();
        black_box(f());
        start.elapsed().as_secs_f64() * 1e3
    };
    (0..RUNS).map(time).fold(f64::INFINITY, f64::min)
}

fn decode(jpeg: &[u8]) -> Option<Vec<u8>> {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    JpegDecoder::new_with_options(ZCursor::new(jpeg), options).decode().ok()
}

fn main() {
    println!(
        "{:<28} {:>6} {:>8} {:>8} {:>8} {:>8} {:>10} {:>10}",
        "file", "MB", "decode", "index 1", "index 2", "index 8", "slice all", "band 1/8"
    );
    for path in std::env::args().skip(1) {
        let Ok(jpeg) = std::fs::read(&path) else {
            println!("{path}: cannot be read");
            continue;
        };
        let name = path.rsplit('/').next().unwrap_or(&path);
        let Some(index) = RowIndex::build(&jpeg, 1) else {
            println!("{name:<28} not supported");
            continue;
        };
        let rows = index.mcu_rows();
        let band = index.slice(rows * 3 / 8 - 1..rows / 2 + 1).unwrap_or_default();
        println!(
            "{name:<28} {:>6.1} {:>8.1} {:>8.1} {:>8.1} {:>8.1} {:>10.1} {:>10.1}",
            jpeg.len() as f64 / 1e6,
            best_ms(|| decode(&jpeg)),
            best_ms(|| RowIndex::build(&jpeg, 1)),
            best_ms(|| RowIndex::build(&jpeg, 2)),
            best_ms(|| RowIndex::build(&jpeg, 8)),
            best_ms(|| index.slice(0..rows)),
            best_ms(|| decode(&band)),
        );
    }
}
