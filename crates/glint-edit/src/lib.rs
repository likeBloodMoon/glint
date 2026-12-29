//! Pixel transforms and image saving.

mod lossless;
mod metadata;
mod save;
mod transform;

pub use lossless::{compose_orientation, rotate_jpeg_bytes, rotate_jpeg_lossless};
pub use metadata::{read_metadata_for_save, CarriedMetadata};
pub use save::{encode, save, save_with_metadata, save_with_options, SaveFormat};
pub use transform::{apply_orientation, crop, flip_h, flip_v, rotate};

const PARALLEL_PIXELS: usize = 4_000_000;

fn threads_for(pixels: usize) -> usize {
    if pixels < PARALLEL_PIXELS {
        return 1;
    }
    std::thread::available_parallelism().map_or(1, |n| n.get().min(8))
}
