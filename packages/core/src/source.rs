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
use image::{ColorType, DynamicImage, ImageDecoder, ImageError, ImageReader, Limits};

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
    limits: DecodeLimits,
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
        Self::with_limits(blobs, max_edge, DecodeLimits::default())
    }

    /// The same source with an explicit decode budget.
    ///
    /// # How to use
    /// Used by the browser, where the wasm heap is much smaller than a desktop's memory:
    /// a file that would not fit is refused instead of aborting the module.
    /// ```ignore
    /// let source = BytesSource::with_limits(&uploads, Some(4000), DecodeLimits::from_megabytes(20_000, 384));
    /// ```
    pub fn with_limits(blobs: &'a [Vec<u8>], max_edge: Option<u32>, limits: DecodeLimits) -> Self {
        Self {
            blobs,
            max_edge,
            limits,
        }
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
        let image = decode_bytes_with_limits(bytes, self.max_edge, self.limits)?;
        Ok(use_image(&image))
    }

    fn describe(&self, index: usize) -> String {
        format!("photo {}", index + 1)
    }
}

/// Hard caps applied to an image *before* its pixels are allocated.
///
/// # Why this exists
/// Compressed formats are extremely dense: a 40 KB PNG can describe a 50 000 × 50 000 image, and a
/// decoder that trusts the header would try to allocate tens of gigabytes for it. That is a
/// one-request denial of service for any server that accepts uploads, so every decode that starts
/// from untrusted bytes goes through these limits.
///
/// Both caps are checked against the header dimensions *before* any pixel buffer is created, which
/// makes the rejection independent of what the individual format decoder supports.
///
/// # How to use
/// ```ignore
/// let limits = DecodeLimits::from_megabytes(20_000, 256);
/// let image = decode_bytes_with_limits(&upload, None, limits)?;
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodeLimits {
    /// Largest accepted width or height, in pixels.
    pub max_side: u32,
    /// Largest accepted decoded image, in bytes (width × height × bytes per pixel).
    pub max_alloc_bytes: u64,
}

impl DecodeLimits {
    /// Limits from a side length in pixels and a decoded-size budget in bytes.
    pub const fn new(max_side: u32, max_alloc_bytes: u64) -> Self {
        Self {
            max_side,
            max_alloc_bytes,
        }
    }

    /// Limits from a side length in pixels and a decoded-size budget in megabytes.
    pub const fn from_megabytes(max_side: u32, megabytes: u64) -> Self {
        Self::new(max_side, megabytes * 1024 * 1024)
    }

    /// The decoded-size budget in whole megabytes, for log lines and error messages.
    pub fn megabytes(&self) -> u64 {
        self.max_alloc_bytes / (1024 * 1024)
    }

    /// The same limits in `image`'s vocabulary, handed to decoders that enforce them themselves.
    fn to_image_limits(self) -> Limits {
        // `Limits` is `#[non_exhaustive]`, so it is built from the default and then adjusted.
        let mut limits = Limits::default();
        limits.max_image_width = Some(self.max_side);
        limits.max_image_height = Some(self.max_side);
        limits.max_alloc = Some(self.max_alloc_bytes);
        limits
    }

    /// Reject a header whose dimensions would not fit the budget, naming the limit.
    fn check_dimensions(self, width: u32, height: u32, colour: ColorType) -> Result<(), String> {
        if width > self.max_side || height > self.max_side {
            return Err(format!(
                "image is {width}×{height} px; this build accepts at most {} px per side",
                self.max_side
            ));
        }
        let bytes = width as u64 * height as u64 * u64::from(colour.bytes_per_pixel());
        if bytes > self.max_alloc_bytes {
            return Err(format!(
                "image is {width}×{height} px, which decodes to {} MB; the limit is {} MB",
                bytes / (1024 * 1024),
                self.megabytes()
            ));
        }
        Ok(())
    }
}

/// Largest width or height, in pixels, accepted from an upload.
///
/// 20 000 px is far above any camera (a 200-megapixel photo is ~16 000 px on its long edge) and far
/// below the point where a single decode would take a server down.
pub const MAX_PHOTO_SIDE: u32 = 20_000;

impl Default for DecodeLimits {
    /// Generous enough for a 48-megapixel phone photo, small enough to keep a server alive.
    fn default() -> Self {
        Self::from_megabytes(MAX_PHOTO_SIDE, 512)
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
    decode_bytes_with_limits(bytes, max_edge, DecodeLimits::default())
}

/// Decode an image from memory, refusing anything bigger than `limits` allows.
///
/// # What it does
/// The same decode as [`decode_bytes`], but the header dimensions are checked against `limits`
/// first (so a decompression bomb is rejected before allocating) and the limits are then passed to
/// the decoder, which bounds its own working memory for the formats that support it.
///
/// # How to use
/// ```ignore
/// let limits = DecodeLimits::from_megabytes(20_000, 256);
/// let image = decode_bytes_with_limits(&upload, Some(4000), limits)?;
/// ```
///
/// # Output
/// The decoded, upright [`DynamicImage`], or a single-sentence reason: a corrupt file, or an image
/// that is too large for the budget.
pub fn decode_bytes_with_limits(
    bytes: &[u8],
    max_edge: Option<u32>,
    limits: DecodeLimits,
) -> Result<DynamicImage, String> {
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|err| format!("cannot read image header ({err})"))?;
    let mut decoder = reader
        .into_decoder()
        .map_err(|err| format!("unsupported or corrupt image format ({err})"))?;

    // Check the header before any pixel buffer exists: this is the limit that stops a
    // decompression bomb, and it does not depend on the decoder honouring `set_limits`.
    let (header_width, header_height) = decoder.dimensions();
    limits.check_dimensions(header_width, header_height, decoder.color_type())?;
    decoder
        .set_limits(limits.to_image_limits())
        .map_err(|err| format!("cannot apply decode limits ({err})"))?;

    // Orientation must be read from the decoder *before* it is consumed by the decode step.
    let orientation = decoder
        .orientation()
        .map_err(|err| format!("cannot read EXIF orientation ({err})"))?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(|err| match err {
        ImageError::Limits(_) => format!(
            "image is {header_width}×{header_height} px, which is over this build's decode budget ({} MB)",
            limits.megabytes()
        ),
        other => format!("cannot decode pixels ({other})"),
    })?;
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
    let (width, height) = probe_oriented_size_bytes(bytes)?;
    Ok(width as f32 / height.max(1) as f32)
}

/// Read an image's width and height from its header, without decoding any pixels.
///
/// # What it does
/// Guesses the format from the content, reads the EXIF orientation and swaps the sides for a
/// quarter turn, so the result is the size the photo will have once upright.
///
/// # How to use
/// This is what lets a client reject a photo that is too large *before* paying for a decode:
/// ```ignore
/// let (width, height) = probe_oriented_size_bytes(&upload)?;
/// ```
///
/// # Output
/// `(width, height)` in pixels, or a user-facing reason why the file is not a usable image.
pub fn probe_oriented_size_bytes(bytes: &[u8]) -> Result<(u32, u32), String> {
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
    if quarter_turned {
        Ok((height, width))
    } else {
        Ok((width, height))
    }
}

/// Display aspect ratio of a decoded image (`width / height`).
pub fn aspect_of(image: &DynamicImage) -> f32 {
    let (width, height) = (image.width(), image.height());
    width as f32 / height.max(1) as f32
}

/// How much memory a decoded photo occupies (`width × height × bytes per pixel`).
///
/// # How to use
/// Used by the server to keep a running total while decoding an upload, so that forty legal photos
/// still cannot add up to more memory than the box has.
pub fn decoded_bytes(image: &DynamicImage) -> u64 {
    u64::from(image.width())
        * u64::from(image.height())
        * u64::from(image.color().bytes_per_pixel())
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

    /// An image wider than the limit is refused from its header, before any pixels are allocated.
    #[test]
    fn decode_limits_reject_an_oversized_header() {
        let mut bytes = Vec::new();
        RgbImage::from_pixel(400, 200, Rgb([1, 2, 3]))
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        let error = decode_bytes_with_limits(&bytes, None, DecodeLimits::new(100, u64::MAX))
            .expect_err("a 400 px wide image must not pass a 100 px limit");
        assert!(error.contains("400×200"), "{error}");
        assert!(error.contains("100 px per side"), "{error}");
    }

    /// A wide-but-legal header whose pixels would not fit the byte budget is refused too.
    #[test]
    fn decode_limits_reject_an_oversized_pixel_budget() {
        let mut bytes = Vec::new();
        RgbImage::from_pixel(400, 200, Rgb([1, 2, 3]))
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        // 400 × 200 RGB is 240 000 bytes; 1 MB is plenty, 0 is not.
        let error = decode_bytes_with_limits(&bytes, None, DecodeLimits::new(10_000, 1024))
            .expect_err("a 240 KB image must not pass a 1 KB budget");
        assert!(error.contains("limit is 0 MB"), "{error}");
    }

    /// Generous limits change nothing: the default budget accepts an ordinary photo.
    #[test]
    fn default_limits_accept_an_ordinary_photo() {
        let mut bytes = Vec::new();
        RgbImage::from_pixel(640, 480, Rgb([9, 8, 7]))
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        let image = decode_bytes_with_limits(&bytes, None, DecodeLimits::default())
            .expect("the default limits must accept a normal photo");
        assert_eq!((image.width(), image.height()), (640, 480));
    }

    /// A missing index is an error, not a panic — the renderer turns it into a white hole.
    #[test]
    fn missing_photos_report_a_reason() {
        let source = BytesSource::new(&[], None);
        assert!(source.with_image(0, |_| ()).is_err());
        assert_eq!(source.describe(3), "photo 4");
    }
}
