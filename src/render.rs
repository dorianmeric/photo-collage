//! Pixel work: decode, crop, resample and save.
//!
//! Nothing in this module touches egui, so the headless exporter and the GUI export button run
//! exactly the same pipeline. Every function returns `Result`/failure lists with a human-readable
//! reason, and [`hints_for`] turns the common failure modes into actionable advice for the UI.

use std::fs::File;
use std::path::{Path, PathBuf};

use image::codecs::jpeg::{JpegEncoder, PixelDensity};
use image::imageops::{FilterType, replace};
use image::metadata::Orientation;
use image::{DynamicImage, GenericImageView, ImageDecoder, ImageReader, Rgb, RgbImage};
use rayon::prelude::*;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::grid::{Layout, Slot};

/// Where inside the source photo the crop window is anchored, as a fraction of the available
/// slack: `(0.5, 0.5)` is centred, `(0.5, 0.2)` keeps the top of the frame (heads), and so on.
pub const CROP_ANCHORS: [(f32, f32); 5] = [
    (0.5, 0.5), // Centre
    (0.5, 0.2), // Top bias — portraits / heads
    (0.5, 0.8), // Bottom bias
    (0.2, 0.5), // Left bias
    (0.8, 0.5), // Right bias
];

/// Names for [`CROP_ANCHORS`], in the same order, used for status/log messages.
pub const CROP_ANCHOR_NAMES: [&str; 5] = ["centre", "top", "bottom", "left", "right"];

/// One photo/cell pair to render.
///
/// Built with [`jobs_for`] so the renderer doesn't need to know anything about the layout type.
#[derive(Clone, Debug)]
pub struct TileJob {
    /// Source file, re-read at full resolution when rendering (never the preview texture).
    pub photo: PathBuf,
    /// Destination rectangle on the page, in canvas pixels.
    pub slot: Slot,
    /// Crop anchor from [`CROP_ANCHORS`].
    pub anchor: (f32, f32),
}

/// Result of a full page render: the composited page plus one message per cell that failed.
#[derive(Debug)]
pub struct RenderOutcome {
    /// White-filled A4 page with every tile that could be rendered composited onto it.
    pub canvas: RgbImage,
    /// Human-readable failures. The page is still usable (with white holes) when this is non-empty.
    pub failures: Vec<String>,
}

/// Build the render jobs for a layout.
///
/// # What it does
/// Flattens `layout` + `photos` into a plain list of [`TileJob`]s: cell rectangle, source file and
/// crop anchor per cell.
///
/// # How to use
/// ```ignore
/// let jobs = jobs_for(&layout, &photo_paths);
/// let outcome = render_collage(&jobs, (2480, 3508), |done, total| { /* progress */ });
/// ```
///
/// # Output
/// One job per slot (empty when there are no photos, in which case nothing should be rendered).
pub fn jobs_for(layout: &Layout, photos: &[PathBuf]) -> Vec<TileJob> {
    if photos.is_empty() {
        return Vec::new();
    }
    layout
        .slots
        .iter()
        .enumerate()
        .map(|(slot_index, slot)| {
            let photo = photos[layout.photo_for_slot(slot_index) % photos.len()].clone();
            let anchor_index =
                layout.crop.get(slot_index).copied().unwrap_or(0) % CROP_ANCHORS.len();
            TileJob {
                photo,
                slot: *slot,
                anchor: CROP_ANCHORS[anchor_index],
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

/// Compute normalized `(u0, v0, u1, v1)` crop bounds for a non-stretching crop.
///
/// # What it does
/// Given how wide the photo is versus how wide the cell is, keeps the full extent of the shorter
/// axis and slides a window of the correct length along the longer axis. The window position is
/// `anchor` (0 = flush left/top, 0.5 = centred, 1 = flush right/bottom).
///
/// The same function feeds the *preview* UVs and the *export* crop, which is what makes the
/// on-screen result match the saved file.
///
/// # How to use
/// ```ignore
/// let (u0, v0, u1, v1) = compute_crop_uv(3.0 / 4.0, slot.w as f32 / slot.h as f32, (0.5, 0.5));
/// ```
///
/// # Output
/// UV bounds in `0.0..=1.0`, always non-empty (clamped to a minimum span of 1%).
pub fn compute_crop_uv(
    image_aspect: f32,
    slot_aspect: f32,
    anchor: (f32, f32),
) -> (f32, f32, f32, f32) {
    if image_aspect > slot_aspect {
        // Photo is wider than the cell: keep full height, trim the sides.
        let u_span = (slot_aspect / image_aspect).clamp(0.01, 1.0);
        let u_min = (1.0 - u_span) * anchor.0.clamp(0.0, 1.0);
        (u_min, 0.0, u_min + u_span, 1.0)
    } else {
        // Photo is taller than the cell: keep full width, trim top/bottom.
        let v_span = (image_aspect / slot_aspect).clamp(0.01, 1.0);
        let v_min = (1.0 - v_span) * anchor.1.clamp(0.0, 1.0);
        (0.0, v_min, 1.0, v_min + v_span)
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
    let image = load_oriented_image(&job.photo)?;
    let (image_w, image_h) = image.dimensions();
    let (u0, v0, u1, v1) = compute_crop_uv(
        image_w as f32 / image_h.max(1) as f32,
        job.slot.aspect(),
        job.anchor,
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

/// Render every tile in parallel and composite them onto a white page.
///
/// # What it does
/// Runs [`render_tile`] across all CPU cores while reporting progress, then copies each finished
/// tile into the canvas at its slot position. Tiles that fail are collected instead of aborting,
/// so one unreadable photo can't destroy a 12-photo print.
///
/// # How to use
/// ```ignore
/// let outcome = render_collage(&jobs, (2480, 3508), |done, total| {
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

    // White page, not transparent: print shops expect an opaque sheet.
    let mut page = RgbImage::from_pixel(canvas.0.max(1), canvas.1.max(1), Rgb([255, 255, 255]));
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

/// Write the finished page to disk as JPEG or PNG.
///
/// # What it does
/// Picks the encoder from the file extension: `.png` is written losslessly, everything else as
/// JPEG at quality 95 with the pixel density tagged so printers lay it out at the requested size.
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
    let is_png = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.eq_ignore_ascii_case("png"))
        .unwrap_or(false);

    // Encode next to the destination (same filesystem, so the rename is atomic) and only then
    // swap it in.
    let temporary = temporary_sibling(path);
    let encoded = if is_png {
        image
            .save_with_format(&temporary, image::ImageFormat::Png)
            .map_err(|err| format!("cannot write PNG ({err})"))
    } else {
        let file = File::create(&temporary).map_err(|err| format!("cannot create file ({err})"))?;
        let mut encoder = JpegEncoder::new_with_quality(file, 95);
        // JPEG density tags are 16-bit; DPI is validated to <= 1200 by the CLI.
        encoder.set_pixel_density(PixelDensity::dpi(dpi.min(u16::MAX as u32) as u16));
        encoder
            .encode_image(image)
            .map_err(|err| format!("cannot write JPEG ({err})"))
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
        let (u0, v0, u1, v1) = compute_crop_uv(1.5, 1.0, (0.5, 0.5));
        assert_eq!((v0, v1), (0.0, 1.0));
        assert!((u1 - u0 - 1.0 / 1.5).abs() < 1e-6);
        assert!((u0 - (1.0 - 1.0 / 1.5) / 2.0).abs() < 1e-6);
    }

    /// A top-biased anchor must put the crop window above the centre of the slack.
    #[test]
    fn top_anchor_sits_above_centre() {
        // Photo 1:2 in a 2:1 cell: 25% of the height is visible, so the slack is 0.75.
        // Anchor 0.2 spends 20% of that slack on the top side -> v0 = 0.15, v1 = 0.40.
        let (_, v0, _, v1) = compute_crop_uv(0.5, 2.0, (0.5, 0.2));
        assert!((v0 - 0.15).abs() < 1e-6, "v0 = {v0}");
        assert!((v1 - 0.40).abs() < 1e-6, "v1 = {v1}");
        assert!(
            v0 < 0.5 * (1.0 - 0.25),
            "should sit above the centred window"
        );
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
            crop: vec![0],
            tree: None,
        };
        let jobs = jobs_for(&layout, std::slice::from_ref(&source));
        let outcome = render_collage(&jobs, (300, 300), |_, _| {});

        assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
        assert_eq!(outcome.canvas.dimensions(), (300, 300));
        // Inside the slot the composited pixel came from the photo, outside it is still white.
        assert_eq!(outcome.canvas.get_pixel(50, 50), &Rgb([200, 30, 60]));
        assert_eq!(outcome.canvas.get_pixel(290, 290), &Rgb([255, 255, 255]));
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

        for name in ["page.jpg", "page.png"] {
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

    /// Unknown errors must not invent hints.
    #[test]
    fn hints_are_empty_for_unknown_errors() {
        assert!(hints_for("something entirely unexpected").is_empty());
        assert!(!hints_for("cannot open file (permission denied)").is_empty());
    }
}
