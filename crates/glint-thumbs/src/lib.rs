//! Thumbnails: fast area-averaged downscaling, embedded EXIF previews and an on-disk cache.

mod cache;
mod embedded;
mod portable;
mod scale;

pub use cache::ThumbCache;
pub use embedded::embedded_thumbnail;
pub use scale::make_thumbnail;
