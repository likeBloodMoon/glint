//! Reads Google Photos exports made with Google Takeout: finds the sidecar of a picture, lists a whole
//! export as one library, and unpacks the export's zip files.

mod details;
mod folder;
mod import;
mod library;
mod matcher;
mod names;
mod roots;
#[cfg(test)]
mod tests;
mod work;

pub use details::{read_details, Details};
pub use folder::{details_for, rename_sidecar, same_file, sidecar_for};
pub use import::{import, is_export_zip, plan_import, sibling_parts, ImportPlan, ImportProgress, ImportReport};
pub use library::{scan, Library, Photo};
pub use matcher::{match_sidecars, Match};
pub use names::is_video;
pub use roots::find_roots;

use glint_core::GlintError;

fn cancelled() -> GlintError {
    GlintError::other("cancelled")
}
