//! `photo-collage` — turn a handful of photos into a print-ready collage.
//!
//! The crate is deliberately split so the same pipeline can be driven two ways:
//!
//! | module | responsibility |
//! | --- | --- |
//! | [`cli`] | `clap` arguments → validated [`cli::Config`] |
//! | [`grid`] | page geometry: slot rectangles, photo/slot matching, seeds |
//! | [`render`] | decode, crop, Lanczos3 resample, composite, write JPEG/PNG |
//! | [`logging`] | leveled stderr output mirrored into an in-app log buffer |
//! | [`console`] | Windows: windowless launch, plus console attach for CLI modes |
//! | [`app`] | the interactive eframe/egui front-end (drag-and-drop, preview, export) |
//!
//! [`run_headless`] is the non-GUI path used by `--export`; it reuses [`grid`] and [`render`]
//! verbatim, so a scripted run and a hand-arranged run produce identical pixels for the same seed.

// Launch as a windowless app on Windows: double-clicking the binary must not open a terminal, and
// closing a terminal must not kill the GUI. CLI modes get a console back via [`console::attach`].
// (Left as a console app while testing, so `cargo test` output stays visible.)
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod app;
mod cli;
mod console;
mod grid;
mod logging;
mod render;

use std::process::ExitCode;
use std::sync::Arc;

use clap::Parser;
use eframe::egui;
use log::{debug, error, info, trace, warn};

use crate::cli::{Args, Config};
use crate::logging::LogStore;

/// Entry point: parse, validate, then either export headlessly or open the editor.
///
/// # What it does
/// 1. Parses the command line with `clap` (which handles `--help`/`--version` itself).
/// 2. Installs the logger so that even validation problems are reported consistently.
/// 3. Validates the arguments into a [`Config`], printing hints and exiting with code 2 on error.
/// 4. Prints non-fatal advisories (e.g. an unusual photo count) as warnings.
/// 5. Dispatches to [`run_headless`] or [`run_gui`].
///
/// # How to use
/// ```text
/// photo-collage --export -v -o collage.jpg photos/*.jpg   # scripted
/// photo-collage photos/*.jpg                              # interactive
/// ```
///
/// # Output
/// [`ExitCode::SUCCESS`] on success, [`ExitCode::FAILURE`] when rendering/saving failed, and `2`
/// when the command line itself was wrong (the same convention `clap` uses).
fn main() -> ExitCode {
    // The console has to be sorted out before clap runs, because `--help` and `--version` print to
    // the terminal. Only the modes that talk to one ask for it; a plain GUI launch stays windowless.
    prepare_console();

    let args = Args::parse();

    // The logger must exist before validation: `Config::try_from_args` can log (e.g. "no --output
    // given, writing …"), and the GUI needs the buffer it returns.
    let logs = logging::init(args.verbose, args.quiet, args.debug);
    info!(
        "photo-collage {} ({} {} at {} PPI)",
        env!("CARGO_PKG_VERSION"),
        args.format.into_page().label(),
        args.orientation.into_orientation().label(),
        args.dpi
    );

    let config = match Config::try_from_args(&args) {
        Ok(config) => config,
        Err(error) => {
            error.report();
            return ExitCode::from(2);
        }
    };

    for warning in config.warnings() {
        warn!("{warning}");
    }

    if config.headless {
        run_headless(&config)
    } else {
        run_gui(config, logs)
    }
}

/// Attach a console for the modes that print.
///
/// # What it does
/// Reads the raw arguments (before clap, so `--help` and `--version` can print) and decides whether
/// this invocation wants to print: `--debug`, `--export`, `--help` and `--version` do. When it does,
/// the app attaches to the terminal it was started from — a console is never created, so running the
/// GUI without one of those flags stays completely windowless. Explicit redirection wins either way.
///
/// # How to use
/// Called at the very top of [`main`], before any parsing or logging.
///
/// # Output
/// On Windows, may attach to the parent console and rebind stdout/stderr; a no-op elsewhere.
fn prepare_console() {
    let console_worthy = std::env::args_os().any(|argument| {
        matches!(
            argument.to_string_lossy().as_ref(),
            "--debug" | "--export" | "-h" | "--help" | "-V" | "--version"
        )
    });
    console::attach(console_worthy);
}

/// Render and save without opening a window.
///
/// # What it does
/// 1. Reads only the image *headers* (`image_dimensions`) to learn each photo's shape — much
///    cheaper than decoding everything twice, and enough to build the grid.
/// 2. Builds the layout from the CLI seed (logging the seed so the grid is reproducible).
/// 3. Renders every cell in parallel, logging progress.
/// 4. Writes the page and reports size, elapsed time and any skipped photos.
///
/// # How to use
/// Reached via `--export`. `Config::try_from_args` has already guaranteed at least one photo and a
/// usable destination path.
///
/// # Output
/// [`ExitCode::SUCCESS`] when the file was written (even if some photos were skipped, in which
/// case the page has white holes and a warning is logged), [`ExitCode::FAILURE`] otherwise.
fn run_headless(config: &Config) -> ExitCode {
    let (canvas_w, canvas_h) = config.canvas_px();
    info!(
        "headless export: {} photo(s) → {} @ {} PPI ({}×{} px), {} {} on a {} border, {} mm margin, {} mm gaps",
        config.photos.len(),
        config
            .output
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "<no output>".to_string()),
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

    // 2. Deterministic layout: same photos + same seed + same paper = same grid.
    let (mut rng, seed) = grid::make_rng(config.seed);
    info!("layout seed {seed} (reproduce this grid with --seed {seed})");
    let layout = grid::build_layout(
        &aspects,
        (canvas_w, canvas_h),
        config.margin_px(),
        config.gutter_px(),
        &mut rng,
    );
    debug!(
        "{} cells, largest is {} px wide and {} px²",
        layout.len(),
        layout
            .slots
            .iter()
            .map(|slot| slot.w)
            .max()
            .unwrap_or_default(),
        layout
            .slots
            .iter()
            .map(|slot| slot.area())
            .max()
            .unwrap_or_default()
    );
    for (index, slot) in layout.slots.iter().enumerate() {
        // Trace level is for reproducing a specific layout while debugging geometry.
        trace!(
            "cell {}: x={} y={} w={} h={} photo={} zoom={:.2}",
            index + 1,
            slot.x,
            slot.y,
            slot.w,
            slot.h,
            layout.photo_for_slot(index) + 1,
            layout.crop.get(index).map(|crop| crop.zoom).unwrap_or(1.0)
        );
    }
    for divider in layout.dividers((canvas_w, canvas_h), config.margin_px(), config.gutter_px()) {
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

    // 3. Render in parallel, logging every few cells so a long run looks alive.
    // Headless runs have no GUI state, so every photo is upright (`--export` has no rotation flag).
    let started = std::time::Instant::now();
    let photo_refs: Vec<render::PhotoRef> =
        usable_photos.iter().map(render::PhotoRef::from).collect();
    let jobs = render::jobs_for(&layout, &photo_refs);
    let outcome =
        render::render_collage(&jobs, (canvas_w, canvas_h), config.border, |done, total| {
            if done == total || done % 4 == 0 {
                info!("rendered {done}/{total} cells");
            }
        });
    for failure in &outcome.failures {
        warn!("{failure}");
    }

    // 4. Write it out.
    let output = config
        .output
        .as_ref()
        .expect("headless mode always resolves an output path");
    match render::save_image(&outcome.canvas, output, config.dpi) {
        Ok(bytes) => {
            info!(
                "wrote {} ({:.0} KB) in {:.1} s",
                output.display(),
                bytes as f64 / 1024.0,
                started.elapsed().as_secs_f32()
            );
            if !outcome.failures.is_empty() {
                warn!(
                    "{} photo(s) were skipped; those cells are white",
                    outcome.failures.len()
                );
            }
            ExitCode::SUCCESS
        }
        Err(reason) => {
            error!("cannot save {}: {reason}", output.display());
            for hint in render::hints_for(&reason) {
                error!("hint: {hint}");
            }
            ExitCode::FAILURE
        }
    }
}

/// Open the interactive editor.
///
/// # What it does
/// Configures the window (title, size, minimum size) and hands control to eframe, which calls
/// [`app::CollageApp::ui`] on every frame. The log store is moved into the app so the activity
/// panel shows the same lines the terminal prints.
///
/// # How to use
/// Reached when `--export` is not passed; photos given on the command line are loaded immediately.
///
/// # Output
/// [`ExitCode::SUCCESS`] after the window closes normally, [`ExitCode::FAILURE`] if a window could
/// not be created (missing GPU driver, headless session, …) — with a hint for that case.
fn run_gui(config: Config, logs: Arc<LogStore>) -> ExitCode {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 900.0])
            .with_min_inner_size([760.0, 580.0])
            .with_title("PhotoCollage"),
        ..Default::default()
    };

    let result = eframe::run_native(
        "PhotoCollage",
        options,
        Box::new(move |cc| Ok(Box::new(app::CollageApp::new(cc, config, logs)))),
    );

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            error!("cannot open a window: {err}");
            error!("hint: a GPU/driver supporting Vulkan, Metal, DX12 or OpenGL is required");
            error!("hint: on a remote/headless session, use --export instead of the editor");
            ExitCode::FAILURE
        }
    }
}
