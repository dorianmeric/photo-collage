//! Where the pixels come from.
//!
//! The renderer never touches a `PathBuf`; it asks a [`PhotoSource`] for photo `i`. That one
//! abstraction is what lets the same code read files on the desktop, hold decoded uploads on the
//! server, and decode compressed bytes in the browser:
//!
//! | source | used by | memory | decode cost |
//! | --- | --- | --- | --- |
//! | [`FileSource`] | desktop GUI, CLI | one photo at a time | re-reads the file per tile (full quality) |
//! | [`MemorySource`] | REST API | every photo decoded | none while rendering |
//! | [`BytesSource`] | browser (WASM) | compressed bytes only | one decode per tile |
//!
//! All three apply EXIF orientation before reporting the aspect ratio, so a portrait phone shot
//! gets a portrait cell no matter which front-end is asking.

use std::io::Cursor;
use std::path::PathBuf;

use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageReader};

use crate::render::load_oriented_image;

/// A supplier of decoded photos, indexed the way a [`crate::layout::Layout`] refers to them.
///
/// # How to use
/// Implement it for whatever owns the pixels, then pass it to
/// [`crate::render::render_collage`] or [`crate::render_page`]. The closure form avoids cloning
/// full-resolution images: the image is borrowed for exactly as long as the tile is being built.
///
/// # Notes
/// `Sync` is required so the renderer can hand different indices to different threads. Sources that
/// decode lazily must therefore be thread-safe (files and immutable byte slices are).
pub trait PhotoSource: Sync {
    /// Run `use_image` with the decoded photo at `index`.
    ///
    /// # Output
    /// Whatever `use_image` returns, or a human-readable reason when the photo could not be read
    /// (the renderer turns it into "cell N (photo M) …" and paints a white hole).
    fn with_image<R>(
        &self,
        index: usize,
        use_image: impl FnOnce(&DynamicImage) -> R,
    ) -> Result<R, String>;

    /// How to name photo `index` in a failure message (a path, or "photo 3").
    fn describe(&self, index: usize) -> String;
}

/// Photos on disk, re-read at full resolution for every tile.
///
/// This is the desktop and CLI behaviour and it is deliberate: exports are never limited by the
/// preview's resolution, and a twelve-photo page only holds one decoded photo at a time.
pub struct FileSource<'a> {
    paths: &'a [PathBuf],
}

impl<'a> FileSource<'a> {
    /// Wrap a list of photo paths (in layout index order).
    pub fn new(paths: &'a [PathBuf]) -> Self {
        Self { paths }
    }
}

impl PhotoSource for FileSource<'_> {
    fn with_image<R>(
        &self,
        index: usize,
        use_image: impl FnOnce(&DynamicImage) -> R,
    ) -> Result<R, String> {
        let path = self
            .paths
            .get(index)
            .ok_or_else(|| format!("photo {index} is not in this collage"))?;
        let image = load_oriented_image(path)?;
        Ok(use_image(&image))
    }

    fn describe(&self, index: usize) -> String {
        self.paths
            .get(index)
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| format!("photo {}", index + 1))
    }
}

/// Photos already decoded in memory, borrowed for every tile.
///
/// Used by the REST API: each upload is decoded and EXIF-corrected once, which keeps the render
/// itself free of repeated decoding work.
pub struct MemorySource {
    images: Vec<DynamicImage>,
}

impl MemorySource {
    /// Wrap decoded images (in layout index order).
    pub fn new(images: Vec<DynamicImage>) -> Self {
        Self { images }
    }

    /// Number of photos in the source.
    pub fn len(&self) -> usize {
        self.images.len()
    }

    /// True when no photo was decoded.
    pub fn is_empty(&self) -> bool {
        self.images.is_empty()
    }

    /// The decoded images, for callers that want to probe aspects after decoding.
    pub fn images(&self) -> &[DynamicImage] {
        &self.images
    }

    /// Display aspect ratio (`width / height`, EXIF already applied) of every photo.
    pub fn aspects(&self) -> Vec<f32> {
        self.images.iter().map(aspect_of).collect()
    }
}

impl PhotoSource for MemorySource {
    fn with_image<R>(
        &self,
        index: usize,
        use_image: impl FnOnce(&DynamicImage) -> R,
    ) -> Result<R, String> {
        let image = self
            .images
            .get(index)
            .ok_or_else(|| format!("photo {index} is not in this collage"))?;
        Ok(use_image(image))
    }

    fn describe(&self, index: usize) -> String {
        format!("photo {}", index + 1)
    }
}

/// Compressed photo bytes, decoded on demand.
///
/// Used by the browser: keeping the uploaded files compressed means twelve 12-megapixel photos cost
/// a few tens of megabytes instead of hundreds. Each tile pays one decode, which is the trade-off
/// that keeps WASM memory in check.
pub struct BytesSource<'a> {
    blobs: &'a [Vec<u8>],
    max_edge: Option<u32>,
}

impl<'a> BytesSource<'a> {
    /// Wrap compressed images (in layout index order).
    ///
    /// # How to use
    /// ```ignore
    /// let source = BytesSource::new(&uploads, Some(4000)); // cap the long edge at 4000 px
    /// ```
    ///
    /// # Output
    /// A source that decodes (and optionally downscales) each photo per tile.
    pub fn new(blobs: &'a [Vec<u8>], max_edge: Option<u32>) -> Self {
        Self { blobs, max_edge }
    }
}

impl PhotoSource for BytesSource<'_> {
    fn with_image<R>(
        &self,
        index: usize,
        use_image: impl FnOnce(&DynamicImage) -> R,
    ) -> Result<R, String> {
        let bytes = self
            .blobs
            .get(index)
            .ok_or_else(|| format!("photo {index} is not in this collage"))?;
        let image = decode_bytes(bytes, self.max_edge)?;
        Ok(use_image(&image))
    }

    fn describe(&self, index: usize) -> String {
        format!("photo {}", index + 1)
    }
}

/// Decode an image from memory with its EXIF orientation applied.
///
/// # How to use
/// ```ignore
/// let image = decode_bytes(&upload, None)?;
/// ```
///
/// # Output
/// The decoded, upright [`DynamicImage`], or a single-sentence reason suitable for the user.
pub fn decode_bytes(bytes: &[u8], max_edge: Option<u32>) -> Result<DynamicImage, String> {
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|err| format!("cannot read image header ({err})"))?;
    let mut decoder = reader
        .into_decoder()
        .map_err(|err| format!("unsupported or corrupt image format ({err})"))?;
    // Orientation must be read from the decoder *before* it is consumed by the decode step.
    let orientation = decoder
        .orientation()
        .map_err(|err| format!("cannot read EXIF orientation ({err})"))?;
    let mut image = DynamicImage::from_decoder(decoder)
        .map_err(|err| format!("cannot decode pixels ({err})"))?;
    image.apply_orientation(orientation);

    if let Some(max_edge) = max_edge {
        let (width, height) = (image.width(), image.height());
        if width.max(height) > max_edge {
            // Lanczos3 keeps small exports sharp; the cap only exists to bound memory.
            image = image.resize(max_edge, max_edge, FilterType::Lanczos3);
        }
    }
    Ok(image)
}

/// Read an image's oriented aspect ratio from memory without decoding its pixels.
///
/// # What it does
/// Mirrors [`crate::render::probe_aspect`] for uploads: guesses the format from the content, reads
/// the EXIF orientation and returns `width / height` as the image will appear once upright.
///
/// # Output
/// The display aspect ratio, or a user-facing reason.
pub fn probe_aspect_bytes(bytes: &[u8]) -> Result<f32, String> {
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|err| format!("cannot read image header ({err})"))?;
    let mut decoder = reader
        .into_decoder()
        .map_err(|err| format!("unsupported or corrupt image format ({err})"))?;
    let orientation = decoder
        .orientation()
        .map_err(|err| format!("cannot read EXIF orientation ({err})"))?;
    let (width, height) = decoder.dimensions();
    let quarter_turned = matches!(
        orientation,
        image::metadata::Orientation::Rotate90
            | image::metadata::Orientation::Rotate270
            | image::metadata::Orientation::Rotate90FlipH
            | image::metadata::Orientation::Rotate270FlipH
    );
    let (width, height) = if quarter_turned {
        (height, width)
    } else {
        (width, height)
    };
    Ok(width as f32 / height.max(1) as f32)
}

/// Display aspect ratio of a decoded image (`width / height`).
pub fn aspect_of(image: &DynamicImage) -> f32 {
    let (width, height) = (image.width(), image.height());
    width as f32 / height.max(1) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    /// Bytes, files and decoded images must report the same aspect for the same photo.
    #[test]
    fn all_sources_agree_on_the_aspect() {
        let dir = std::env::temp_dir().join("pcs-source-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("wide.png");
        RgbImage::from_pixel(600, 200, Rgb([10, 20, 30]))
            .save(&path)
            .unwrap();
        let bytes = std::fs::read(&path).unwrap();

        let from_file = crate::render::probe_aspect(&path).unwrap();
        let from_bytes = probe_aspect_bytes(&bytes).unwrap();
        let from_memory = MemorySource::new(vec![decode_bytes(&bytes, None).unwrap()]).aspects()[0];
        assert!((from_file - 3.0).abs() < 1e-6);
        assert!((from_bytes - from_file).abs() < 1e-6);
        assert!((from_memory - from_file).abs() < 1e-6);

        let _ = std::fs::remove_file(&path);
    }

    /// The memory cap must shrink the long edge without distorting the photo.
    #[test]
    fn bytes_can_be_capped() {
        let mut bytes = Vec::new();
        RgbImage::from_pixel(400, 200, Rgb([1, 2, 3]))
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        let image = decode_bytes(&bytes, Some(100)).unwrap();
        assert_eq!((image.width(), image.height()), (100, 50));
    }

    /// A missing index is an error, not a panic — the renderer turns it into a white hole.
    #[test]
    fn missing_photos_report_a_reason() {
        let source = BytesSource::new(&[], None);
        assert!(source.with_image(0, |_| ()).is_err());
        assert_eq!(source.describe(3), "photo 4");
    }
}
