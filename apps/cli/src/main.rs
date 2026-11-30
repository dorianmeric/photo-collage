//! `photo-collage-cli` — render a collage without opening a window.
//!
//! This is the scriptable front-end: it parses the full option set with `clap`, reads only the
//! photo headers to build the grid, renders with the shared engine and writes the page. The same
//! pipeline backs the desktop export button, the REST API and the browser, so a scripted run and a
//! hand-arranged run produce identical pixels for the same seed and options.
//!
//! ```text
//! photo-collage-cli -v --seed 4212 -o collage.jpg photos/*.jpg
//! ```
//!
//! Exit codes: `0` success, `1` render/save failure, `2` bad command line (the same convention
//! `clap` uses).

mod cli;

use std::process::ExitCode;

use clap::Parser;
use collage_core::RenderedPage;
use collage_core::render;
use collage_core::source::FileSource;
use collage_utils::logging;
use log::{debug, error, info, trace, warn};

use crate::cli::{Args, Config};

/// Entry point: parse, validate, then render headlessly.
fn main() -> ExitCode {
    let args = Args::parse();

    // The logger must exist before validation: `Config::try_from_args` can log (e.g. "no --output
    // given, writing …").
    let _store = logging::init(args.verbose, args.quiet, args.debug);
    info!(
        "photo-collage-cli {} ({} at {} PPI)",
        env!("CARGO_PKG_VERSION"),
        args.format.into_page().label(),
        args.dpi
    );

    let config = match Config::try_from_args(&args) {
        Ok(config) => config,
        Err(error) => {
            error.report();
            return ExitCode::from(2);
        }
    };

    if config.photos.is_empty() {
        error!("no photos given: this binary always renders, so it needs something to work with");
        error!("hint: photo-collage-cli --export -o collage.jpg photos/*.jpg");
        error!("hint: to arrange photos in a window instead, run `photo-collage photos/*.jpg`");
        return ExitCode::from(2);
    }

    for warning in config.warnings() {
        warn!("{warning}");
    }

    run_export(&config)
}

/// Render and save without opening a window.
///
/// # What it does
/// 1. Reads only the image *headers* (`probe_aspect`) to learn each photo's shape — much cheaper
///    than decoding everything twice, and enough to build the grid.
/// 2. Renders the page through [`collage_core::render_page`], logging the seed so the grid is
///    reproducible.
/// 3. Writes the page and reports size, elapsed time and any skipped photos.
///
/// # Output
/// [`ExitCode::SUCCESS`] when the file was written (even if some photos were skipped, in which
/// case the page has white holes and a warning is logged), [`ExitCode::FAILURE`] otherwise.
fn run_export(config: &Config) -> ExitCode {
    let (canvas_w, canvas_h) = config.canvas_px();
    info!(
        "headless export: {} photo(s) → {} @ {} PPI ({}×{} px), {} {} on a {} border, {} mm margin, {} mm gaps",
        config.photos.len(),
        config.output.display(),
        config.dpi,
        canvas_w,
        canvas_h,
        config.format.label(),
        config.orientation.label().to_lowercase(),
        config.border.slug(),
        config.margin_mm,
        config.gap_mm
    );

    // 1. Header-only dimension probing (EXIF-aware): skip unreadable files rather than fail the
    //    whole run. Using the oriented aspect keeps this identical to what the editor would do.
    let mut usable_photos = Vec::new();
    let mut aspects = Vec::new();
    for photo in &config.photos {
        match render::probe_aspect(photo) {
            Ok(aspect) => {
                debug!("{}: aspect {aspect:.3}", photo.display());
                usable_photos.push(photo.clone());
                aspects.push(aspect);
            }
            Err(reason) => {
                warn!("skipping {}: {reason}", photo.display());
                for hint in render::hints_for(&reason) {
                    info!("hint: {hint}");
                }
            }
        }
    }

    if usable_photos.is_empty() {
        error!("none of the given photos could be read");
        error!("hint: check they are ordinary JPEG/PNG/WebP/TIFF files and not RAW or damaged");
        error!("hint: run with -v to see the per-file reason");
        return ExitCode::FAILURE;
    }

    // 2. Render: the engine builds the layout from the seed, pairs slots with photos, crops and
    //    resamples them. Every photo is upright here — the CLI has no rotation flag.
    let started = std::time::Instant::now();
    let source = FileSource::new(&usable_photos);
    let page =
        match collage_core::render_page(&config.options, &aspects, &[], &source, |done, total| {
            if done == total || done % 4 == 0 {
                info!("rendered {done}/{total} cells");
            }
        }) {
            Ok(page) => page,
            Err(problem) => {
                error!("{}", problem.message);
                for hint in &problem.hints {
                    error!("hint: {hint}");
                }
                return ExitCode::from(2);
            }
        };

    log_layout(&page, canvas_w, canvas_h, config);
    for failure in &page.failures {
        warn!("{failure}");
    }

    // 3. Write it out.
    match render::save_image(&page.canvas, &config.output, config.dpi) {
        Ok(bytes) => {
            info!(
                "wrote {} ({:.0} KB) in {:.1} s",
                config.output.display(),
                bytes as f64 / 1024.0,
                started.elapsed().as_secs_f32()
            );
            if !page.failures.is_empty() {
                warn!(
                    "{} photo(s) were skipped; those cells are white",
                    page.failures.len()
                );
            }
            ExitCode::SUCCESS
        }
        Err(reason) => {
            error!("cannot save {}: {reason}", config.output.display());
            for hint in render::hints_for(&reason) {
                error!("hint: {hint}");
            }
            ExitCode::FAILURE
        }
    }
}

/// Log the seed and (at trace level) the geometry, so a layout can be reproduced or debugged.
fn log_layout(page: &RenderedPage, canvas_w: u32, canvas_h: u32, config: &Config) {
    info!(
        "layout seed {} (reproduce this grid with --seed {})",
        page.seed, page.seed
    );
    debug!(
        "{} cells, largest is {} px wide and {} px²",
        page.layout.len(),
        page.layout
            .slots
            .iter()
            .map(|slot| slot.w)
            .max()
            .unwrap_or_default(),
        page.layout
            .slots
            .iter()
            .map(|slot| slot.area())
            .max()
            .unwrap_or_default()
    );
    for (index, slot) in page.layout.slots.iter().enumerate() {
        // Trace level is for reproducing a specific layout while debugging geometry.
        trace!(
            "cell {}: x={} y={} w={} h={} photo={} zoom={:.2}",
            index + 1,
            slot.x,
            slot.y,
            slot.w,
            slot.h,
            page.layout.photo_for_slot(index) + 1,
            page.layout
                .crop
                .get(index)
                .map(|crop| crop.zoom)
                .unwrap_or(1.0)
        );
    }
    for divider in
        page.layout
            .dividers((canvas_w, canvas_h), config.margin_px(), config.gutter_px())
    {
        trace!(
            "divider {:?} {:?}: strip x={} y={} w={} h={} ratio={:.3}",
            divider.path,
            divider.axis,
            divider.strip.x,
            divider.strip.y,
            divider.strip.w,
            divider.strip.h,
            divider.ratio
        );
    }
}
