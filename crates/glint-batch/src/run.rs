use crate::names::{uses_size, Names};
use crate::{expected_format, extension_for, output_format, Conflict, Format, Job, Report};
use glint_core::{GlintError, ImageFormat, Result};
use glint_decode::{decode_file, DecodeOptions};
use glint_edit::{save_with_options, SaveFormat};
use glint_resize::{resize, Filter};
use glint_xmp::Mark;
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Longest side an enlarged picture may get.
const MAX_ENLARGED_SIDE: u32 = 32_768;

enum Outcome {
    Written(PathBuf),
    /// Written, but the rating did not make it.
    WithoutRating(PathBuf, String),
    Skipped,
}

struct Batch<'a> {
    job: &'a Job,
    /// Targets settled up front; empty when the names depend on the picture sizes.
    planned: Vec<PathBuf>,
    names: Mutex<Names>,
}

/// Convert everything on `threads` worker threads and report what happened.
///
/// `progress(done, total)` is called after each file, from the worker threads but one call at a time and with
/// `done` counting up. Returning false cancels: files already being worked on are finished, no others started.
///
/// A picture that needs neither a new format nor a new size is copied byte for byte, unless metadata is to be
/// removed from it. One that fails is reported and never stops the others.
pub fn run(
    sources: &[PathBuf],
    job: &Job,
    threads: usize,
    progress: &(dyn Fn(usize, usize) -> bool + Sync),
) -> Report {
    let mut names = Names::new(sources);
    let planned = if uses_size(&job.name) {
        Vec::new()
    } else {
        sources.iter().enumerate().map(|(i, s)| names.target(s, i, job)).collect()
    };
    let batch = Batch { job, planned, names: Mutex::new(names) };

    let next = AtomicUsize::new(0);
    let cancelled = AtomicBool::new(false);
    let done = Mutex::new(0);
    let results = Mutex::new(Vec::with_capacity(sources.len()));
    let work = || {
        while !cancelled.load(Ordering::Relaxed) {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(source) = sources.get(index) else { return };
            let result = catch_unwind(AssertUnwindSafe(|| batch.convert(index, source)))
                .unwrap_or_else(|_| Err(GlintError::other("the picture could not be processed")));
            lock(&results).push((index, result));
            let mut done = lock(&done);
            *done += 1;
            if !progress(*done, sources.len()) {
                cancelled.store(true, Ordering::Relaxed);
            }
        }
    };
    std::thread::scope(|scope| {
        for _ in 0..threads.clamp(1, sources.len().max(1)) {
            scope.spawn(work);
        }
    });

    let mut results = results.into_inner().unwrap_or_else(PoisonError::into_inner);
    results.sort_unstable_by_key(|(index, _)| *index);
    let mut report = Report::default();
    for (index, result) in results {
        match result {
            Ok(Outcome::Written(path)) => report.written.push(path),
            Ok(Outcome::WithoutRating(path, e)) => {
                report.written.push(path);
                report.failed.push((sources[index].clone(), format!("converted, but without its rating: {e}")));
            }
            Ok(Outcome::Skipped) => report.skipped += 1,
            Err(e) => report.failed.push((sources[index].clone(), e.to_string())),
        }
    }
    report
}

impl Batch<'_> {
    fn convert(&self, index: usize, source: &Path) -> Result<Outcome> {
        let job = self.job;
        if job.conflict == Conflict::Skip && self.planned.get(index).is_some_and(|t| t.exists()) {
            return Ok(Outcome::Skipped);
        }
        // Read first: the source may be about to be replaced by its converted self.
        let mark = glint_xmp::read(source);

        let format = output_format(source, job);
        let probed = glint_decode::probe(source).ok();
        let same_format = format.is_some_and(|f| {
            job.format == Format::Keep || probed.is_some_and(|(_, _, content)| is_format(content, f))
        });
        // BMP and QOI have no metadata that would have to be removed.
        let can_copy =
            same_format && (job.keep_metadata || matches!(format, Some(SaveFormat::Bmp | SaveFormat::Qoi)));

        if let (Some(format), Some((w, h, _)), true) = (format, probed, can_copy && !self.planned.is_empty()) {
            // The stored size may be on its side, so a copy must be right either way round.
            if job.size.apply(w, h) == (w, h) && job.size.apply(h, w) == (h, w) {
                return self.copy(index, source, format, (w, h), mark);
            }
        }

        let decoded = decode_file(source, &DecodeOptions::default())?;
        let old = decoded.image.size();
        let new = job.size.apply(old.0, old.1);
        let format = format.unwrap_or_else(|| {
            if decoded.image.has_alpha() {
                SaveFormat::Png
            } else {
                SaveFormat::Jpeg { quality: job.jpeg_quality.clamp(1, 100) }
            }
        });
        if can_copy && new == old {
            return self.copy(index, source, format, new, mark);
        }
        if new.0.max(new.1) > MAX_ENLARGED_SIDE && new.0 > old.0 {
            return Err(GlintError::invalid(format!("{} x {} pixels would be too large", new.0, new.1)));
        }
        let Some(target) = self.settle(index, source, format, new) else { return Ok(Outcome::Skipped) };

        let image = if new == old { decoded.image } else { resize(&decoded.image, new.0, new.1, Filter::Lanczos3) };
        create_parent(&target)?;
        save_with_options(&image, &target, format, job.keep_metadata.then_some(source), !decoded.converted)?;
        Ok(self.finish(source, target, mark))
    }

    fn copy(
        &self,
        index: usize,
        source: &Path,
        format: SaveFormat,
        size: (u32, u32),
        mark: Mark,
    ) -> Result<Outcome> {
        let Some(target) = self.settle(index, source, format, size) else { return Ok(Outcome::Skipped) };
        let mut names = lock(&self.names);
        let unchanged = names.key(source) == names.key(&target);
        drop(names);
        if unchanged {
            return Ok(Outcome::Skipped);
        }
        create_parent(&target)?;
        copy_file(source, &target)?;
        Ok(self.finish(source, target, mark))
    }

    /// The final target, `None` to skip the picture. Looks at the disk once more, as a long batch leaves time for
    /// other files to appear.
    fn settle(&self, index: usize, source: &Path, format: SaveFormat, size: (u32, u32)) -> Option<PathBuf> {
        let job = self.job;
        let extension = extension_for(source, format);
        let mut names = lock(&self.names);
        let target = match self.planned.get(index) {
            Some(planned) if extension == extension_for(source, expected_format(source, job)) => {
                if job.conflict == Conflict::Number && planned.exists() {
                    names.claim(source, planned.clone(), job.conflict)
                } else {
                    planned.clone()
                }
            }
            _ => names.target_with(source, index, job, &extension, Some(size)),
        };
        (job.conflict != Conflict::Skip || !target.exists()).then_some(target)
    }

    fn finish(&self, source: &Path, target: PathBuf, mark: Mark) -> Outcome {
        match carry_rating(source, &target, mark, self.job.keep_metadata) {
            Ok(()) => Outcome::Written(target),
            Err(e) => Outcome::WithoutRating(target, e.to_string()),
        }
    }
}

/// The sidecar can hold far more than stars, so without metadata only the rating itself is written. A rating
/// embedded in the source is not part of what saving carries over, and becomes a sidecar as well.
fn carry_rating(source: &Path, target: &Path, mark: Mark, keep_metadata: bool) -> Result<()> {
    if keep_metadata {
        glint_xmp::follow_copy(source, target)?;
    }
    if mark == Mark::default() || glint_xmp::sidecar_path(target).exists() || glint_xmp::read(target) == mark {
        return Ok(());
    }
    glint_xmp::write(target, mark)
}

fn is_format(content: ImageFormat, format: SaveFormat) -> bool {
    matches!(
        (content, format),
        (ImageFormat::Jpeg, SaveFormat::Jpeg { .. })
            | (ImageFormat::Png, SaveFormat::Png)
            | (ImageFormat::WebP, SaveFormat::WebP)
            | (ImageFormat::Bmp, SaveFormat::Bmp)
            | (ImageFormat::Tiff, SaveFormat::Tiff)
            | (ImageFormat::Qoi, SaveFormat::Qoi)
    )
}

fn create_parent(target: &Path) -> std::io::Result<()> {
    target.parent().map_or(Ok(()), fs::create_dir_all)
}

/// Copies through a temporary file, so a failure leaves no half-written target.
fn copy_file(source: &Path, target: &Path) -> std::io::Result<()> {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = target.with_file_name(format!(".glint-batch-{}-{n}.tmp", std::process::id()));
    let copied = fs::copy(source, &tmp).and_then(|_| fs::rename(&tmp, target));
    if copied.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    copied
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
