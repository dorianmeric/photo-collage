//! Pixel work: decode, crop, resample and save.
//!
//! Nothing in this module touches egui, so the headless exporter and the GUI export button run
//! exactly the same pipeline. Every function returns `Result`/failure lists with a human-readable
//! reason, and [`hints_for`] turns the common failure modes into actionable advice for the UI.

use std::fs::File;
use std::path::{Path, PathBuf};

use image::codecs::avif::AvifEncoder;
use image::codecs::jpeg::{JpegEncoder, PixelDensity};
use image::imageops::{FilterType, replace};
use image::metadata::Orientation;
use image::{
    DynamicImage, ExtendedColorType, GenericImageView, ImageDecoder, ImageEncoder, ImageReader, Rgb,
    RgbImage,
};
use rayon::prelude::*;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::grid::{Crop, Layout, Rotation, Slot};

/// Colour of the page behind the photos: what shows through the gutters and the margins.
///
/// The page is a solid colour rather than transparent, because print shops expect an opaque sheet
/// and because a black page is the classic "dark edit" look for a collage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PageBorder {
    /// White page (default): the classic print look.
    #[default]
    White,
    /// Black page: photos float on black, like a lightbox or a dark editorial layout.
    Black,
}

impl PageBorder {
    /// Every option, in the order the GUI combo and the CLI help list them.
    pub const ALL: [Self; 2] = [Self::White, Self::Black];

    /// Human-readable name, used in the combo box, the status bar and the CLI help.
    pub fn label(self) -> &'static str {
        match self {
            Self::White => "White",
            Self::Black => "Black",
        }
    }

    /// Lowercase identifier — the `--border` value and what goes into log lines.
    pub fn slug(self) -> &'static str {
        match self {
            Self::White => "white",
            Self::Black => "black",
        }
    }

    /// The page colour as 8-bit RGB, ready for both the exporter and the preview.
    ///
    /// # How to use
    /// ```ignore
    /// let page = RgbImage::from_pixel(w, h, Rgb(PageBorder::Black.rgb()));
    /// ```
    pub fn rgb(self) -> [u8; 3] {
        match self {
            Self::White => [255, 255, 255],
            Self::Black => [0, 0, 0],
        }
    }
}

/// One photo/cell pair to render.
///
/// Built with [`jobs_for`] so the renderer doesn't need to know anything about the layout type.
#[derive(Clone, Debug)]
pub struct TileJob {
    /// Source file, re-read at full resolution when rendering (never the preview texture).
    pub photo: PathBuf,
    /// Destination rectangle on the page, in canvas pixels.
    pub slot: Slot,
    /// Zoom + pan of the photo inside that cell.
    pub crop: Crop,
    /// How far the *photo* has been turned clockwise (it keeps this across layouts).
    pub rotation: Rotation,
}

/// A photo as the renderer needs it: the file on disk and how far it has been turned.
///
/// The GUI keeps one of these per loaded photo, which is what makes a rotation outlive the grid it
/// was made in. [`From<PathBuf>`] gives an upright photo, which is what the headless `--export` path
/// uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhotoRef {
    /// Source file on disk.
    pub path: PathBuf,
    /// Clockwise quarter turns applied to the photo before it is cropped.
    pub rotation: Rotation,
}

impl From<PathBuf> for PhotoRef {
    fn from(path: PathBuf) -> Self {
        Self {
            path,
            rotation: Rotation::UPRIGHT,
        }
    }
}

impl From<&PathBuf> for PhotoRef {
    fn from(path: &PathBuf) -> Self {
        Self::from(path.clone())
    }
}

/// Result of a full page render: the composited page plus one message per cell that failed.
#[derive(Debug)]
pub struct RenderOutcome {
    /// Page filled with the chosen border colour, with every tile that could be rendered
    /// composited onto it.
    pub canvas: RgbImage,
    /// Human-readable failures. The page is still usable (with white holes) when this is non-empty.
    pub failures: Vec<String>,
}

/// Build the render jobs for a layout.
///
/// # What it does
/// Flattens `layout` + `photos` into a plain list of [`TileJob`]s: cell rectangle, source file, the
/// cell's crop anchor and the photo's rotation.
///
/// # How to use
/// ```ignore
/// let jobs = jobs_for(&layout, &photos);
/// let outcome = render_collage(&jobs, (2480, 3508), |done, total| { /* progress */ });
/// ```
///
/// # Output
/// One job per slot (empty when there are no photos, in which case nothing should be rendered).
pub fn jobs_for(layout: &Layout, photos: &[PhotoRef]) -> Vec<TileJob> {
    if photos.is_empty() {
        return Vec::new();
    }
    layout
        .slots
        .iter()
        .enumerate()
        .map(|(slot_index, slot)| {
            let photo = &photos[layout.photo_for_slot(slot_index) % photos.len()];
            let crop = layout.crop.get(slot_index).copied().unwrap_or_default();
            TileJob {
                photo: photo.path.clone(),
                slot: *slot,
                crop,
                rotation: photo.rotation,
            }
        })
        .collect()
}

/// Read a photo's oriented aspect ratio without decoding its pixels.
///
/// # What it does
/// Opens the file, guesses the format from its *content* (so extensionless files work), reads the
/// EXIF orientation and reports `width / height` as the image will actually appear. A quarter-turn
/// orientation swaps width and height, which is exactly the case that used to make the headless
/// exporter pair portrait phone shots with landscape cells.
///
/// # How to use
/// ```ignore
/// match probe_aspect(path) {
///     Ok(aspect) => aspects.push(aspect),
///     Err(reason) => log::warn!("skipping {}: {reason}", path.display()),
/// }
/// ```
///
/// # Output
/// The display aspect ratio, or a user-facing reason. Header parsing only — no pixels are decoded.
pub fn probe_aspect(path: &Path) -> Result<f32, String> {
    let reader = ImageReader::open(path)
        .map_err(|err| format!("cannot open file ({err})"))?
        .with_guessed_format()
        .map_err(|err| format!("cannot read image header ({err})"))?;
    let mut decoder = reader
        .into_decoder()
        .map_err(|err| format!("unsupported or corrupt image format ({err})"))?;
    let orientation = decoder
        .orientation()
        .map_err(|err| format!("cannot read EXIF orientation ({err})"))?;
    let (width, height) = decoder.dimensions();

    // A quarter turn means the stored width becomes the displayed height (and vice versa).
    let quarter_turned = matches!(
        orientation,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    );
    let (width, height) = if quarter_turned {
        (height, width)
    } else {
        (width, height)
    };

    Ok(width as f32 / height.max(1) as f32)
}

/// Decode an image from disk with its EXIF orientation applied.
///
/// # What it does
/// Opens the file, guesses the format from its content (not its extension), reads the EXIF
/// orientation tag, decodes, and then rotates/flips the pixels so a photo shot in portrait on a
/// phone is actually upright.
///
/// # How to use
/// ```ignore
/// match load_oriented_image(path) {
///     Ok(img) => { /* img.dimensions(), img.crop_imm(..) */ }
///     Err(reason) => log::warn!("skipping {}: {reason}", path.display()),
/// }
/// ```
///
/// # Output
/// The decoded [`DynamicImage`], or a single-sentence reason suitable for showing to the user.
pub fn load_oriented_image(path: &Path) -> Result<DynamicImage, String> {
    let reader = ImageReader::open(path)
        .map_err(|err| format!("cannot open file ({err})"))?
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
    Ok(image)
}

/// The visible fraction of the image at zoom 1, per axis, before any pan is applied.
///
/// # What it does
/// One axis is always fully visible (span `1.0`); the other is trimmed so the visible region
/// matches the cell's shape. This is the "fit" crop that [`Crop::zoom`] then divides down.
///
/// # How to use
/// ```ignore
/// let (u_span, v_span) = crop_spans(3.0 / 2.0, 1.0); // (0.6667, 1.0)
/// ```
///
/// # Output
/// `(u_span, v_span)` in `0.01..=1.0` — the fraction of width and height that is visible.
pub fn crop_spans(image_aspect: f32, slot_aspect: f32) -> (f32, f32) {
    if image_aspect > slot_aspect {
        // Photo is wider than the cell: keep full height, trim the sides.
        ((slot_aspect / image_aspect).clamp(0.01, 1.0), 1.0)
    } else {
        // Photo is taller than the cell: keep full width, trim top/bottom.
        (1.0, (image_aspect / slot_aspect).clamp(0.01, 1.0))
    }
}

/// Compute normalized `(u0, v0, u1, v1)` crop bounds for a cell's framing.
///
/// # What it does
/// Starts from the fit crop from [`crop_spans`], divides it by the zoom, then slides the resulting
/// window within the leftover slack according to the pan (`0.0` = flush top/left, `0.5` = centred,
/// `1.0` = flush bottom/right). Zoom 1 therefore reproduces the old "fit and centre" behaviour.
///
/// The same function feeds the *preview* UVs and the *export* crop, which is what makes the
/// on-screen framing match the saved file.
///
/// # How to use
/// ```ignore
/// let crop = Crop { zoom: 2.0, pan: (0.5, 0.5) };
/// let (u0, v0, u1, v1) = compute_crop_uv(photo_aspect, slot.aspect(), crop);
/// ```
///
/// # Output
/// UV bounds in `0.0..=1.0`, always non-empty (each span is clamped to a minimum of 1%).
pub fn compute_crop_uv(image_aspect: f32, slot_aspect: f32, crop: Crop) -> (f32, f32, f32, f32) {
    let (fit_u, fit_v) = crop_spans(image_aspect, slot_aspect);
    let zoom = crop.zoom.clamp(1.0, Crop::MAX_ZOOM);
    let u_span = (fit_u / zoom).clamp(0.01, 1.0);
    let v_span = (fit_v / zoom).clamp(0.01, 1.0);

    let u_min = (1.0 - u_span) * crop.pan.0.clamp(0.0, 1.0);
    let v_min = (1.0 - v_span) * crop.pan.1.clamp(0.0, 1.0);
    (u_min, v_min, u_min + u_span, v_min + v_span)
}

/// The aspect ratio the photo presents once its quarter turns are applied.
///
/// # What it does
/// A 90° or 270° turn swaps width and height, so a 3:2 landscape photo becomes 2:3. Even turns
/// (0 and 180) leave the shape alone.
///
/// # How to use
/// ```ignore
/// assert!((oriented_aspect(1.5, 1) - 2.0 / 3.0).abs() < 1e-6);
/// ```
///
/// # Output
/// Width ÷ height after rotation; the input is returned unchanged for even turns.
pub fn oriented_aspect(aspect: f32, quarter_turns: u8) -> f32 {
    if quarter_turns % 2 == 1 {
        1.0 / aspect.max(1e-6)
    } else {
        aspect
    }
}

/// Source UVs for the four corners of a cell, after the photo's rotation is applied.
///
/// # What it does
/// Computes the crop window in *rotated* image space with [`compute_crop_uv`], then maps the cell's
/// corners back to the matching points in the *unrotated* source. That is what lets the preview
/// draw a rotated photo with an ordinary textured quad: the corner positions stay on the cell, only
/// the UVs move.
///
/// # How to use
/// ```ignore
/// let quad = crop_uv_quad(photo.aspect, slot.aspect(), crop, rotation);
/// // quad[0] = top-left, [1] = top-right, [2] = bottom-right, [3] = bottom-left
/// ```
///
/// # Output
/// Four `(u, v)` pairs in `0.0..=1.0`, clockwise from the cell's top-left corner.
///
/// # Notes
/// For a clockwise turn the mapping is `u' = 1 - v, v' = u`; inverting it gives the source
/// coordinates used below. The exporter produces the same pixels by rotating the image first and
/// then cropping with [`compute_crop_uv`].
pub fn crop_uv_quad(
    image_aspect: f32,
    slot_aspect: f32,
    crop: Crop,
    rotation: Rotation,
) -> [(f32, f32); 4] {
    let (u0, v0, u1, v1) = compute_crop_uv(
        oriented_aspect(image_aspect, rotation.quarter_turns()),
        slot_aspect,
        crop,
    );
    match rotation.quarter_turns() % 4 {
        // Upright: the crop window is already in source coordinates.
        0 => [(u0, v0), (u1, v0), (u1, v1), (u0, v1)],
        // 90° clockwise: the source's top edge becomes the right edge.
        1 => [
            (v0, 1.0 - u0),
            (v0, 1.0 - u1),
            (v1, 1.0 - u1),
            (v1, 1.0 - u0),
        ],
        // 180°: both axes reversed.
        2 => [
            (1.0 - u0, 1.0 - v0),
            (1.0 - u1, 1.0 - v0),
            (1.0 - u1, 1.0 - v1),
            (1.0 - u0, 1.0 - v1),
        ],
        // 270° clockwise (= 90° counter-clockwise): the source's bottom edge becomes the left edge.
        _ => [
            (1.0 - v0, u0),
            (1.0 - v0, u1),
            (1.0 - v1, u1),
            (1.0 - v1, u0),
        ],
    }
}

/// Rotate a decoded image by a photo's quarter turns.
///
/// # What it does
/// Wraps the four `image` rotation helpers so the exporter can honour [`Rotation`] with one call.
/// Rotating the *decoded* image (rather than the crop) keeps the pixel maths simple: the crop then
/// runs exactly as it does for an upright photo.
///
/// # How to use
/// Internal helper for [`render_tile`].
///
/// # Output
/// The rotated image; the input is returned unchanged for 0 turns.
fn rotate_image(image: DynamicImage, rotation: Rotation) -> DynamicImage {
    match rotation.quarter_turns() % 4 {
        1 => image.rotate90(),
        2 => image.rotate180(),
        3 => image.rotate270(),
        _ => image,
    }
}

/// Crop and resample one source photo into its page cell.
///
/// # What it does
/// Re-reads the original file (so exports are never limited by preview resolution), converts the
/// normalized crop bounds from [`compute_crop_uv`] into whole-pixel coordinates, crops, and
/// Lanczos3-resamples to the exact cell size.
///
/// # How to use
/// Internal helper for [`render_collage`]; use [`render_collage`] unless you need a single tile.
///
/// # Output
/// `(x, y, tile)` — the cell's top-left corner in canvas pixels plus the finished tile — or a
/// reason string when the file could not be read.
fn render_tile(job: &TileJob) -> Result<(u32, u32, RgbImage), String> {
    let image = rotate_image(load_oriented_image(&job.photo)?, job.rotation);
    let (image_w, image_h) = image.dimensions();
    let (u0, v0, u1, v1) = compute_crop_uv(
        image_w as f32 / image_h.max(1) as f32,
        job.slot.aspect(),
        job.crop,
    );

    // Pixel coordinates of the crop window. Every `min`/`max` here is there to keep the window
    // inside the image: `crop_imm` panics (or silently pads) if asked for pixels that don't exist.
    let crop_x = ((u0 * image_w as f32).round() as u32).min(image_w.saturating_sub(1));
    let crop_y = ((v0 * image_h as f32).round() as u32).min(image_h.saturating_sub(1));
    let crop_w = (((u1 - u0) * image_w as f32).round() as u32)
        .max(1)
        .min(image_w - crop_x);
    let crop_h = (((v1 - v0) * image_h as f32).round() as u32)
        .max(1)
        .min(image_h - crop_y);

    let cropped = image.crop_imm(crop_x, crop_y, crop_w, crop_h);
    let resized = cropped.resize_exact(job.slot.w.max(1), job.slot.h.max(1), FilterType::Lanczos3);
    Ok((job.slot.x, job.slot.y, resized.to_rgb8()))
}

/// Render every tile in parallel and composite them onto the page.
///
/// # What it does
/// Runs [`render_tile`] across all CPU cores while reporting progress, then copies each finished
/// tile into the canvas at its slot position. Tiles that fail are collected instead of aborting,
/// so one unreadable photo can't destroy a 12-photo print. The page starts out as `border` — that
/// is what shows through the gutters and around the photos.
///
/// # How to use
/// ```ignore
/// let outcome = render_collage(&jobs, (2480, 3508), PageBorder::White, |done, total| {
///     log::info!("rendered {done}/{total} tiles");
/// });
/// if !outcome.failures.is_empty() { log::warn!("{}", outcome.failures.join("; ")); }
/// save_image(&outcome.canvas, out_path, 300)?;
/// ```
///
/// # Output
/// [`RenderOutcome`] with the composited page and a (possibly empty) list of per-tile failures.
/// `progress` is `Sync` so it can be called from worker threads; it may arrive out of order.
pub fn render_collage(
    jobs: &[TileJob],
    canvas: (u32, u32),
    border: PageBorder,
    progress: impl Fn(usize, usize) + Sync,
) -> RenderOutcome {
    let total = jobs.len();
    let done = AtomicUsize::new(0);

    let tiles: Vec<Result<(u32, u32, RgbImage), String>> = jobs
        .par_iter()
        .map(|job| {
            let result = render_tile(job);
            // Progress is best-effort: relaxed ordering is enough for a UI counter.
            let finished = done.fetch_add(1, Ordering::Relaxed) + 1;
            progress(finished, total);
            result
        })
        .collect();

    // Solid page, not transparent: print shops expect an opaque sheet.
    let mut page = RgbImage::from_pixel(canvas.0.max(1), canvas.1.max(1), Rgb(border.rgb()));
    let mut failures = Vec::new();
    for (index, tile) in tiles.into_iter().enumerate() {
        match tile {
            Ok((x, y, tile)) => replace(&mut page, &tile, x as i64, y as i64),
            Err(reason) => failures.push(format!(
                "cell {} ({}) {reason}",
                index + 1,
                jobs[index].photo.display()
            )),
        }
    }

    RenderOutcome {
        canvas: page,
        failures,
    }
}

/// JPEG quality (1-100) used for `.jpg`/`.jpeg` exports.
const JPEG_QUALITY: u8 = 95;

/// AVIF quality (1-100) used for `.avif` exports.
///
/// AVIF is roughly ten times more efficient than JPEG, so 90 lands near a quality-95 JPEG in
/// apparent sharpness while staying far smaller. It is still lossy — use `.png` when every pixel
/// must survive.
const AVIF_QUALITY: u8 = 90;

/// AVIF encoder speed (1-10, 10 fastest). 6 keeps a 300 PPI A4 page to a few seconds on a
/// desktop while still compressing well; the encoder is multithreaded.
const AVIF_SPEED: u8 = 6;

/// Write the finished page to disk as JPEG, PNG or AVIF.
///
/// # What it does
/// Picks the encoder from the file extension:
///
/// * `.png` — lossless, for archiving or further editing;
/// * `.avif` — lossy AVIF at quality [`AVIF_QUALITY`], the smallest option by far, for sharing
///   and web use;
/// * anything else — JPEG at quality [`JPEG_QUALITY`] with the pixel density tagged so printers
///   lay it out at the requested size. Only JPEG carries that tag; PNG and AVIF are written without
///   a DPI hint, so use JPEG when the print size matters.
///
/// The page is encoded into a sibling `<name>.part` file and renamed into place only after the
/// encoder succeeds, so a failed export can never truncate a collage that was already there.
///
/// # How to use
/// ```ignore
/// let bytes = save_image(&page, Path::new("collage.jpg"), 300)?;
/// log::info!("wrote {} KB", bytes / 1024);
/// ```
///
/// # Output
/// The number of bytes written, or a reason string for the UI/log.
pub fn save_image(image: &RgbImage, path: &Path, dpi: u32) -> Result<u64, String> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .unwrap_or_default();

    // Encode next to the destination (same filesystem, so the rename is atomic) and only then
    // swap it in.
    let temporary = temporary_sibling(path);
    let encoded = match extension.as_str() {
        "png" => image
            .save_with_format(&temporary, image::ImageFormat::Png)
            .map_err(|err| format!("cannot write PNG ({err})")),
        "avif" => save_avif(image, &temporary),
        _ => save_jpeg(image, &temporary, dpi),
    };

    if let Err(reason) = encoded {
        // Don't leave a half-written file behind.
        let _ = std::fs::remove_file(&temporary);
        return Err(reason);
    }

    if let Err(err) = std::fs::rename(&temporary, path) {
        let _ = std::fs::remove_file(&temporary);
        return Err(format!("cannot replace the destination file ({err})"));
    }

    std::fs::metadata(path)
        .map(|metadata| metadata.len())
        .map_err(|err| format!("file was written but cannot be inspected ({err})"))
}

/// Encode the page as AVIF into `path`.
///
/// # What it does
/// Runs the pure-Rust AV1 encoder from the [`image`] crate. The encoded bytes are built in memory
/// first: [`AvifEncoder::write_image`] consumes the writer, so a buffered file handle could not be
/// flushed or checked afterwards, and a few megabytes of scratch space is cheap insurance against
/// a silently truncated AVIF.
///
/// # Output
/// `Ok(())` once the file is on disk, or a reason string.
fn save_avif(image: &RgbImage, path: &Path) -> Result<(), String> {
    let mut bytes = Vec::new();
    AvifEncoder::new_with_speed_quality(&mut bytes, AVIF_SPEED, AVIF_QUALITY)
        .write_image(
            image.as_raw(),
            image.width(),
            image.height(),
            ExtendedColorType::Rgb8,
        )
        .map_err(|err| format!("cannot write AVIF ({err})"))?;
    std::fs::write(path, &bytes).map_err(|err| format!("cannot write AVIF ({err})"))
}

/// Encode the page as JPEG into `path`, tagging the pixel density.
///
/// # What it does
/// Quality [`JPEG_QUALITY`], with the DPI written into the JFIF density fields so a print shop
/// lays the page out at the requested physical size.
///
/// # Output
/// `Ok(())` once the file is on disk, or a reason string.
fn save_jpeg(image: &RgbImage, path: &Path, dpi: u32) -> Result<(), String> {
    let file = File::create(path).map_err(|err| format!("cannot create file ({err})"))?;
    let mut encoder = JpegEncoder::new_with_quality(file, JPEG_QUALITY);
    // JPEG density tags are 16-bit; DPI is validated to <= 1200 by the CLI.
    encoder.set_pixel_density(PixelDensity::dpi(dpi.min(u16::MAX as u32) as u16));
    encoder
        .encode_image(image)
        .map_err(|err| format!("cannot write JPEG ({err})"))
}

/// Build the temporary sibling path used by [`save_image`] (`collage.jpg` → `collage.jpg.part`).
fn temporary_sibling(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    path.with_file_name(name)
}

/// Turn a failure reason into "here is what to try next" advice.
///
/// # What it does
/// Pattern-matches the error text produced by this module and the standard library, and returns
/// zero or more hints. Purely cosmetic, so unknown errors simply return an empty list.
///
/// # How to use
/// ```ignore
/// for hint in hints_for(reason) { log::info!("hint: {hint}"); }
/// ```
///
/// # Output
/// A `Vec<String>` of short, actionable sentences.
pub fn hints_for(reason: &str) -> Vec<String> {
    let lower = reason.to_ascii_lowercase();
    let mut hints = Vec::new();

    if lower.contains("cannot open")
        || lower.contains("cannot decode")
        || lower.contains("unsupported")
    {
        hints.push(
            "check the file is a normal JPEG/PNG/WebP/TIFF photo (RAW files such as .cr2/.nef are not supported)"
                .to_string(),
        );
        hints
            .push("if the file is on a network/cloud drive, copy it locally and retry".to_string());
    }
    if lower.contains("denied") || lower.contains("permission") {
        hints.push(
            "the file may be locked by another program, or the folder is read-only".to_string(),
        );
        hints.push("close any app that has it open, or choose a different folder".to_string());
    }
    if lower.contains("no such file") || lower.contains("not found") {
        hints.push("the photo or destination folder was moved or deleted".to_string());
    }
    if lower.contains("space") || lower.contains("full") {
        hints.push(
            "free up disk space and retry (a 300 PPI A4 JPEG is a few megabytes)".to_string(),
        );
    }
    if lower.contains("cannot create file") {
        hints.push("pick a folder you can write to, e.g. your Pictures folder".to_string());
    }

    hints
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cropping must never stretch: the returned window keeps the shorter axis whole.
    #[test]
    fn crop_uv_keeps_the_shorter_axis_whole() {
        // Photo 3:2, cell 1:1 -> trim the sides, keep full height.
        let (u0, v0, u1, v1) = compute_crop_uv(1.5, 1.0, Crop::centred());
        assert_eq!((v0, v1), (0.0, 1.0));
        assert!((u1 - u0 - 1.0 / 1.5).abs() < 1e-6);
        assert!((u0 - (1.0 - 1.0 / 1.5) / 2.0).abs() < 1e-6);
    }

    /// Panning must slide the window within the slack, and only within it.
    #[test]
    fn pan_moves_the_window_within_the_slack() {
        // Photo 1:2 in a 2:1 cell: 25% of the height is visible, so the slack is 0.75.
        let top = Crop {
            zoom: 1.0,
            pan: (0.5, 0.0),
        };
        let middle = Crop::centred();
        let bottom = Crop {
            zoom: 1.0,
            pan: (0.5, 1.0),
        };

        let (_, v0, _, v1) = compute_crop_uv(0.5, 2.0, top);
        assert!((v0 - 0.0).abs() < 1e-6 && (v1 - 0.25).abs() < 1e-6);
        let (_, v0, _, v1) = compute_crop_uv(0.5, 2.0, middle);
        assert!((v0 - 0.375).abs() < 1e-6 && (v1 - 0.625).abs() < 1e-6);
        let (_, v0, _, v1) = compute_crop_uv(0.5, 2.0, bottom);
        assert!((v0 - 0.75).abs() < 1e-6 && (v1 - 1.0).abs() < 1e-6);
    }

    /// Zooming must shrink the visible window symmetrically around the chosen pan.
    #[test]
    fn zoom_shrinks_the_window() {
        let (u0, _, u1, _) = compute_crop_uv(1.5, 1.0, Crop::centred());
        let (zu0, _, zu1, _) = compute_crop_uv(
            1.5,
            1.0,
            Crop {
                zoom: 2.0,
                pan: (0.5, 0.5),
            },
        );
        // Half the span, still centred on the same image point.
        assert!(((zu1 - zu0) - (u1 - u0) / 2.0).abs() < 1e-6);
        assert!(((zu0 + zu1) / 2.0 - (u0 + u1) / 2.0).abs() < 1e-6);

        // At maximum zoom the crop window is still non-empty.
        let (u0, v0, u1, v1) = compute_crop_uv(
            1.0,
            1.0,
            Crop {
                zoom: Crop::MAX_ZOOM,
                pan: (0.0, 0.0),
            },
        );
        assert!(u1 > u0 && v1 > v0);
    }

    /// Cropping a small generated image must produce a tile of exactly the slot size.
    #[test]
    fn render_collage_produces_slot_sized_tiles() {
        let dir = std::env::temp_dir().join("pcs-render-test");
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("source.png");
        let image = RgbImage::from_pixel(400, 300, Rgb([200, 30, 60]));
        image.save(&source).unwrap();

        let layout = Layout {
            slots: vec![Slot {
                x: 10,
                y: 20,
                w: 100,
                h: 150,
            }],
            assignment: vec![0],
            crop: vec![Crop::centred()],
            tree: None,
        };
        let jobs = jobs_for(&layout, std::slice::from_ref(&PhotoRef::from(&source)));
        let outcome = render_collage(&jobs, (300, 300), PageBorder::White, |_, _| {});

        assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
        assert_eq!(outcome.canvas.dimensions(), (300, 300));
        // Inside the slot the composited pixel came from the photo, outside it is still white.
        assert_eq!(outcome.canvas.get_pixel(50, 50), &Rgb([200, 30, 60]));
        assert_eq!(outcome.canvas.get_pixel(290, 290), &Rgb([255, 255, 255]));
        let _ = std::fs::remove_file(&source);
    }

    /// The page colour must show through the gutters and margins, not just in the preview.
    #[test]
    fn render_collage_paints_the_border_colour() {
        let dir = std::env::temp_dir().join("pcs-border-test");
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("tile.png");
        RgbImage::from_pixel(100, 100, Rgb([200, 30, 60]))
            .save(&source)
            .unwrap();

        let layout = Layout {
            slots: vec![Slot {
                x: 40,
                y: 40,
                w: 100,
                h: 100,
            }],
            assignment: vec![0],
            crop: vec![Crop::centred()],
            tree: None,
        };
        let jobs = jobs_for(&layout, std::slice::from_ref(&PhotoRef::from(&source)));

        for border in PageBorder::ALL {
            let outcome = render_collage(&jobs, (200, 200), border, |_, _| {});
            // Margin corner (outside every tile) holds exactly the chosen border colour...
            assert_eq!(
                outcome.canvas.get_pixel(5, 5),
                &Rgb(border.rgb()),
                "{border:?}"
            );
            // ...while the tile itself is untouched.
            assert_eq!(outcome.canvas.get_pixel(90, 90), &Rgb([200, 30, 60]));
        }
        let _ = std::fs::remove_file(&source);
    }

    /// Header-only probing must agree with a full decode for an upright image.
    #[test]
    fn probe_aspect_matches_the_decoded_aspect() {
        let dir = std::env::temp_dir().join("pcs-probe-test");
        std::fs::create_dir_all(&dir).unwrap();
        // Extensionless filename on purpose: the format must be guessed from the content.
        let path = dir.join("no-extension");
        RgbImage::from_pixel(600, 300, Rgb([10, 20, 30]))
            .save_with_format(&path, image::ImageFormat::Png)
            .unwrap();

        let probed = probe_aspect(&path).unwrap();
        let decoded = load_oriented_image(&path).unwrap();
        let (width, height) = decoded.dimensions();
        assert!((probed - width as f32 / height as f32).abs() < 1e-6);
        let _ = std::fs::remove_file(&path);
    }

    /// Saving must leave exactly one file behind: no half-written `.part` leftovers.
    #[test]
    fn save_image_writes_in_one_step() {
        let dir = std::env::temp_dir().join("pcs-save-test");
        std::fs::create_dir_all(&dir).unwrap();
        let page = RgbImage::from_pixel(40, 30, Rgb([1, 2, 3]));

        for name in ["page.jpg", "page.png", "page.avif"] {
            let path = dir.join(name);
            let bytes = save_image(&page, &path, 300).unwrap();
            assert!(bytes > 0, "{name} should not be empty");
            assert!(path.exists(), "{name} should exist");
            assert!(
                !dir.join(format!("{name}.part")).exists(),
                "no temporary file should be left behind for {name}"
            );
            let _ = std::fs::remove_file(&path);
        }
    }

    /// `.avif` must produce a real AVIF container (an ISO-BMFF `ftyp` box with the `avif` brand),
    /// not JPEG bytes under an AVIF name.
    #[test]
    fn save_image_writes_avif() {
        let dir = std::env::temp_dir().join("pcs-avif-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let page = RgbImage::from_pixel(64, 48, Rgb([12, 200, 240]));

        let path = dir.join("page.avif");
        let bytes = save_image(&page, &path, 300).unwrap();
        let written = std::fs::read(&path).unwrap();
        assert_eq!(bytes, written.len() as u64);
        assert!(written.len() > 16, "{} bytes is too small", written.len());
        assert_eq!(&written[4..8], b"ftyp", "not an ISO-BMFF container");
        assert_eq!(&written[8..12], b"avif", "not the AVIF brand");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Only quarter turns that are odd change the shape a photo presents.
    #[test]
    fn oriented_aspect_swaps_on_odd_turns() {
        for turns in 0..8 {
            let aspect = oriented_aspect(1.5, turns);
            if turns % 2 == 0 {
                assert!((aspect - 1.5).abs() < 1e-6, "{turns} turns");
            } else {
                assert!((aspect - 1.0 / 1.5).abs() < 1e-6, "{turns} turns");
            }
        }
    }

    /// Each rotation must move the cell's corners to the matching source corners.
    #[test]
    fn crop_uv_quad_follows_the_rotation() {
        // A square photo in a square cell: the whole image is visible, so the UVs are the corners.
        let crop = Crop::centred();
        let upright = crop_uv_quad(1.0, 1.0, crop, Rotation::UPRIGHT);
        assert!((upright[0].0 - 0.0).abs() < 1e-6 && (upright[0].1 - 0.0).abs() < 1e-6);
        assert!((upright[2].0 - 1.0).abs() < 1e-6 && (upright[2].1 - 1.0).abs() < 1e-6);

        // 90° clockwise: the cell's top-left shows the source's bottom-left.
        let once = crop_uv_quad(1.0, 1.0, crop, Rotation::UPRIGHT.cw());
        assert!(
            (once[0].0 - 0.0).abs() < 1e-6 && (once[0].1 - 1.0).abs() < 1e-6,
            "{once:?}"
        );
        assert!(
            (once[1].0 - 0.0).abs() < 1e-6 && (once[1].1 - 0.0).abs() < 1e-6,
            "{once:?}"
        );

        // 180°: the cell's top-left shows the source's bottom-right.
        let twice = crop_uv_quad(1.0, 1.0, crop, Rotation::UPRIGHT.cw().cw());
        assert!(
            (twice[0].0 - 1.0).abs() < 1e-6 && (twice[0].1 - 1.0).abs() < 1e-6,
            "{twice:?}"
        );

        // 270°: the cell's top-left shows the source's top-right.
        let thrice = crop_uv_quad(1.0, 1.0, crop, Rotation::UPRIGHT.cw().cw().cw());
        assert!(
            (thrice[0].0 - 1.0).abs() < 1e-6 && (thrice[0].1 - 0.0).abs() < 1e-6,
            "{thrice:?}"
        );
    }

    /// A rotated photo must land in the exported page rotated, not stretched or letterboxed.
    #[test]
    fn render_collage_rotates_the_photo() {
        let dir = std::env::temp_dir().join("pcs-rotate-test");
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("quadrants.png");

        // Four quadrants with unmistakable colours: red, green, blue, yellow.
        let mut image = RgbImage::from_pixel(200, 200, Rgb([0, 0, 0]));
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            *pixel = match (x < 100, y < 100) {
                (true, true) => Rgb([255, 0, 0]),     // top-left
                (false, true) => Rgb([0, 255, 0]),    // top-right
                (true, false) => Rgb([0, 0, 255]),    // bottom-left
                (false, false) => Rgb([255, 255, 0]), // bottom-right
            };
        }
        image.save(&source).unwrap();

        let layout = Layout {
            slots: vec![Slot {
                x: 0,
                y: 0,
                w: 200,
                h: 200,
            }],
            assignment: vec![0],
            crop: vec![Crop::centred()],
            tree: None,
        };
        let jobs = jobs_for(
            &layout,
            &[PhotoRef {
                path: source.clone(),
                rotation: Rotation::UPRIGHT.cw(),
            }],
        );
        let outcome = render_collage(&jobs, (200, 200), PageBorder::White, |_, _| {});
        assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);

        // 90° clockwise: red (top-left) moves to the top-right, blue to the top-left, etc.
        assert_eq!(
            outcome.canvas.get_pixel(50, 50),
            &Rgb([0, 0, 255]),
            "top-left"
        );
        assert_eq!(
            outcome.canvas.get_pixel(150, 50),
            &Rgb([255, 0, 0]),
            "top-right"
        );
        assert_eq!(
            outcome.canvas.get_pixel(50, 150),
            &Rgb([255, 255, 0]),
            "bottom-left"
        );
        assert_eq!(
            outcome.canvas.get_pixel(150, 150),
            &Rgb([0, 255, 0]),
            "bottom-right"
        );
        let _ = std::fs::remove_file(&source);
    }

    /// Unknown errors must not invent hints.
    #[test]
    fn hints_are_empty_for_unknown_errors() {
        assert!(hints_for("something entirely unexpected").is_empty());
        assert!(!hints_for("cannot open file (permission denied)").is_empty());
    }
}
