//! Times the full-size decode of a JPEG against decodes at a half and a quarter of its size.
//! `cargo run --release -p glint-decode --example sizes -- <file>...`
use glint_decode::DecodeOptions;
use std::time::Instant;

fn main() {
    for file in std::env::args().skip(1) {
        let path = std::path::Path::new(&file);
        let full = glint_decode::decode_file(path, &DecodeOptions::default()).expect("decodes");
        let long = full.image.width.max(full.image.height);
        let time = |side: Option<u32>| {
            let opts = DecodeOptions { max_dimension: side, ..Default::default() };
            let mut runs: Vec<f32> = (0..7)
                .map(|_| {
                    let started = Instant::now();
                    std::hint::black_box(glint_decode::decode_file(path, &opts).expect("decodes"));
                    started.elapsed().as_secs_f32() * 1000.0
                })
                .collect();
            runs.sort_by(f32::total_cmp);
            (runs[3], glint_decode::how_decoded().route)
        };
        let ((whole, how), (half, _), (quarter, _)) = (time(None), time(Some(long / 2)), time(Some(long / 4)));
        println!("{file}: {long} px full {whole:.0} ms ({how}), half {half:.0} ms, quarter {quarter:.0} ms");
    }
}
