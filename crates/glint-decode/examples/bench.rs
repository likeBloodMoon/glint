//! Times `decode_file` on every image in a directory: `cargo run --release --example bench -- <dir>`.

use glint_decode::{decode_file, DecodeOptions};
use std::path::{Path, PathBuf};
use std::time::Instant;

const RUNS: usize = 5;

fn median_ms(path: &Path, opts: &DecodeOptions) -> glint_core::Result<(f64, (u32, u32))> {
    let mut times = Vec::with_capacity(RUNS);
    let mut size = (0, 0);
    for _ in 0..RUNS {
        let start = Instant::now();
        let out = decode_file(path, opts)?;
        times.push(start.elapsed().as_secs_f64() * 1e3);
        size = out.original_size;
    }
    times.sort_by(f64::total_cmp);
    Ok((times[RUNS / 2], size))
}

fn main() -> glint_core::Result<()> {
    let dir = std::env::args().nth(1).ok_or_else(|| glint_core::GlintError::invalid("usage: bench <dir>"))?;
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?.filter_map(|e| Some(e.ok()?.path())).collect();
    files.retain(|p| glint_core::is_supported_path(p));
    files.sort();

    println!("{:<30} {:>6} {:>6} {:>9} {:>7} {:>9} {:>7}", "file", "MB", "MP", "full ms", "MP/s", "768 ms", "MP/s");
    for path in files {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let mb = std::fs::metadata(&path)?.len() as f64 / 1e6;
        let small = DecodeOptions { max_dimension: Some(768), ..Default::default() };
        match median_ms(&path, &DecodeOptions::default()).and_then(|a| Ok((a, median_ms(&path, &small)?))) {
            Ok(((full, (w, h)), (small, _))) => {
                let mp = f64::from(w) * f64::from(h) / 1e6;
                let rate = |ms: f64| mp * 1e3 / ms;
                println!(
                    "{name:<30} {mb:>6.1} {mp:>6.1} {full:>9.1} {:>7.0} {small:>9.1} {:>7.0}",
                    rate(full),
                    rate(small)
                );
            }
            Err(e) => println!("{name:<30} {mb:>6.1} {e}"),
        }
    }
    Ok(())
}
