//! The collage engine: page geometry, rendering and the options they share.
//!
//! This crate is the whole product minus the front-ends. It deliberately has no knowledge of
//! windows, dialogs, HTTP or JavaScript, and it compiles for native targets *and*
//! `wasm32-unknown-unknown`, so the desktop app, the command-line exporter, the REST API and the
//! browser all run the same pipeline:
//!
//! | module | responsibility |
//! | --- | --- |
//! | [`layout`] | page geometry: slot rectangles, photo/slot matching, seeds, dividers |
//! | [`options`] | [`options::CollageOptions`]: the settings every front-end exposes, validated |
//! | [`render`] | decode, crop, Lanczos3 resample, composite, encode JPEG/PNG/AVIF |
//! | [`source`] | where pixels come from: files on disk, decoded images, or compressed bytes |
//!
//! Start with [`render_page`]: it takes the options plus each photo's aspect ratio and produces
//! the finished page. Everything else is a building block of that call.
//!
//! ```ignore
//! let options = CollageOptions { seed: Some(4212), ..Default::default() };
//! let paths: Vec<PathBuf> = /* … */;
//! let aspects: Vec<f32> = paths.iter().map(|p| render::probe_aspect(p)).collect::<Result<_,_>>()?;
//! let source = FileSource::new(&paths);
//! let page = render_page(&options, &aspects, &[], &source, |_, _| {})?;
//! ```

pub mod layout;
pub mod options;
pub mod render;
pub mod source;

use image::RgbImage;

use crate::layout::{Layout, Rotation, build_layout, make_rng};
use crate::options::{CollageOptions, OptionsError};
use crate::render::render_collage;
use crate::source::PhotoSource;

pub use crate::layout::{Crop, Page, PageFormat, PageSize, Rotation as PhotoRotation, Slot};
pub use crate::options::CollageOptions as Options;
pub use crate::render::OutputFormat;
pub use crate::source::{BytesSource, FileSource, MemorySource};

/// A finished page plus everything needed to explain or reproduce it.
#[derive(Debug)]
pub struct RenderedPage {
    /// The composited page, ready to be encoded.
    pub canvas: RgbImage,
    /// The layout that was used (slots, photo assignment, framing, split tree).
    pub layout: Layout,
    /// The seed actually used — the value to log or echo so the grid can be reproduced.
    pub seed: u64,
    /// One human-readable message per cell that could not be rendered (white holes on the page).
    pub failures: Vec<String>,
}

/// Build the layout for a set of photo shapes, without rendering.
///
/// # What it does
/// Validates the options, draws a seed (or uses the configured one), and runs the BSP generator.
/// This is the geometry half of [`render_page`], exposed for clients that want to preview or edit a
/// grid before spending time on pixels (`POST /api/layout`, the browser editor's `new_layout`).
///
/// # How to use
/// ```ignore
/// let (layout, seed) = compute_layout(&options, &[1.5, 1.0, 0.75])?;
/// log::info!("layout seed {seed}");
/// ```
///
/// # Output
/// The layout and the seed that produced it, or an [`OptionsError`] for unusable settings.
pub fn compute_layout(
    options: &CollageOptions,
    aspects: &[f32],
) -> Result<(Layout, u64), OptionsError> {
    options.validate()?;
    if aspects.is_empty() {
        return Err(OptionsError::new("a collage needs at least one photo")
            .with_hint("send one or more JPEG/PNG/WebP/TIFF/AVIF images"));
    }
    let (mut rng, seed) = make_rng(options.seed);
    let layout = build_layout(
        aspects,
        options.canvas_px(),
        options.margin_px(),
        options.gutter_px(),
        &mut rng,
    );
    Ok((layout, seed))
}

/// Render a complete page: layout, crop, resample, composite.
///
/// # What it does
/// 1. [`options::CollageOptions::validate`] rejects settings that cannot produce a page.
/// 2. [`compute_layout`] turns the photo shapes into slot rectangles.
/// 3. [`render::jobs_for`] pairs every cell with its photo, framing and rotation.
/// 4. [`render::render_collage`] decodes/crops/resamples tiles (in parallel when the `parallel`
///    feature is on) and composites them onto the border colour.
///
/// # How to use
/// ```ignore
/// let source = FileSource::new(&paths);
/// let page = render_page(&options, &aspects, &rotations, &source, |done, total| {
///     log::info!("rendered {done}/{total} cells");
/// })?;
/// render::encode_image(&page.canvas, OutputFormat::Jpeg, options.dpi)?;
/// ```
///
/// # Output
/// A [`RenderedPage`]; per-tile failures are collected in [`RenderedPage::failures`] instead of
/// aborting the whole page, so one unreadable photo cannot destroy a twelve-photo print.
pub fn render_page<S: PhotoSource>(
    options: &CollageOptions,
    aspects: &[f32],
    rotations: &[Rotation],
    source: &S,
    progress: impl Fn(usize, usize) + Sync,
) -> Result<RenderedPage, OptionsError> {
    if !rotations.is_empty() && rotations.len() != aspects.len() {
        return Err(OptionsError::new(format!(
            "{} rotation(s) were given for {} photo(s)",
            rotations.len(),
            aspects.len()
        ))
        .with_hint("send one rotation per photo, or no rotations at all"));
    }

    let (layout, seed) = compute_layout(options, aspects)?;
    let rotations = if rotations.is_empty() {
        vec![Rotation::UPRIGHT; aspects.len()]
    } else {
        rotations.to_vec()
    };
    let jobs = render::jobs_for(&layout, &rotations);
    let outcome = render_collage(&jobs, source, options.canvas_px(), options.border, progress);

    Ok(RenderedPage {
        canvas: outcome.canvas,
        layout,
        seed,
        failures: outcome.failures,
    })
}

/// Encode a rendered page to bytes using the options' DPI for JPEG density tags.
///
/// Convenience wrapper over [`render::encode_image`] for the API and the browser.
pub fn encode_page(
    page: &RenderedPage,
    options: &CollageOptions,
    format: crate::render::OutputFormat,
) -> Result<Vec<u8>, String> {
    render::encode_image(&page.canvas, format, options.dpi)
}
