//! `photo-collage` — the desktop editor.
//!
//! This is one of four front-ends over the same engine: the desktop window (here), the headless
//! `photo-collage-cli`, the browser build in `apps/web`, and the REST API in `apps/api`.
//!
//! Scripting flags (`--export`, `--format`, `--dpi`, …) belong to the CLI: this binary deliberately
//! only takes photo paths plus `--help`/`--version`, so "double-clicked from Explorer" and "run
//! from the terminal" behave the same and no windowless GUI has to parse a command line it does not
//! use. Every setting from the CLI is reachable in the toolbar.

// Launch as a windowless app on Windows: double-clicking the binary must not open a terminal, and
// closing a terminal must not kill the GUI. `--help`/`--version` attach to the launching console.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod app;
mod console;

use std::path::PathBuf;
use std::process::ExitCode;

use collage_core::options::CollageOptions;
use collage_utils::logging;
use eframe::egui;
use log::{error, info};

/// Everything the editor needs from a launch: the photos to open and an optional export target.
///
/// The GUI-specific extras live here rather than in [`CollageOptions`], because "where to pre-fill
/// the save dialog" is not a collage setting any other front-end has.
pub struct Startup {
    /// Photo files to load at start-up (also folders: they are expanded by the app).
    pub photos: Vec<PathBuf>,
    /// Export target pre-filled in the save dialog, if any.
    pub output: Option<PathBuf>,
    /// Page and quality settings (the editor's defaults).
    pub options: CollageOptions,
}

/// Entry point: parse the (tiny) argument list, then open the editor.
fn main() -> ExitCode {
    // `--help` and `--version` print to a terminal, which a windowless binary does not have on
    // Windows. Attach to the launching console for those two flags only.
    prepare_console();

    let startup = match parse_args() {
        Ok(Some(startup)) => startup,
        Ok(None) => return ExitCode::SUCCESS,
        Err(problem) => {
            eprintln!("error: {problem}");
            eprintln!("  hint: run `photo-collage --help` for usage");
            eprintln!(
                "  hint: for --export/--format/--dpi scripting use `photo-collage-cli --help`"
            );
            return ExitCode::from(2);
        }
    };

    // The logger must exist before the app is built: the GUI shows the buffer it returns.
    let logs = logging::init(0, false, false);
    info!(
        "photo-collage {} ({} at {} PPI)",
        env!("CARGO_PKG_VERSION"),
        startup.options.page_label(),
        startup.options.dpi
    );

    run_gui(startup, logs)
}

/// Read the arguments into a [`Startup`].
///
/// # What it does
/// Accepts photo paths (files or folders), `-h/--help` and `-V/--version`. Any other flag is an
/// error that points at the CLI, because silently ignoring `--dpi 600` would be worse than refusing
/// it: the user would export at the wrong resolution.
///
/// # Output
/// `Some(startup)` to open the editor, `None` when help/version was printed, or a message for the
/// user.
fn parse_args() -> Result<Option<Startup>, String> {
    let mut photos = Vec::new();
    let mut output = None;
    let mut arguments = std::env::args_os().skip(1);
    while let Some(argument) = arguments.next() {
        let text = argument.to_string_lossy();
        match text.as_ref() {
            "-h" | "--help" => {
                println!("{HELP}");
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("photo-collage {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "-o" | "--output" => {
                let Some(path) = arguments.next() else {
                    return Err("--output needs a file path".to_string());
                };
                output = Some(PathBuf::from(path));
            }
            _ if text.starts_with('-') => {
                return Err(format!("`{text}` is a command-line option, not a photo"));
            }
            _ => photos.push(PathBuf::from(argument)),
        }
    }

    Ok(Some(Startup {
        photos,
        output,
        options: CollageOptions::default(),
    }))
}

/// Long help for the desktop binary.
const HELP: &str = "\
Usage: photo-collage [PHOTOS]... [-o PATH]

PhotoCollage editor: turn 2-12 photos into a print-ready collage.

Arguments:
  [PHOTOS]...     Photo files or folders to open in the editor
                  (jpg, jpeg, png, webp, tif, tiff)

Options:
  -o, --output <PATH>   Pre-fills the save dialog when exporting
  -h, --help            Show this help
  -V, --version         Show the version

Everything is adjustable in the window: format, orientation, border, margin, gap, PPI, seed.
For a scripted export (no window) use the CLI:

  photo-collage-cli --export -o collage.jpg --dpi 300 --format a4 photos/*.jpg
";

/// Attach a console for the modes that print.
///
/// # What it does
/// A windowless binary starts without stdout/stderr. When `--help` or `--version` was requested,
/// this attaches to the terminal the app was started from (a console is never created, so a plain
/// GUI launch stays completely windowless). A no-op outside Windows.
fn prepare_console() {
    let console_worthy = std::env::args_os().any(|argument| {
        matches!(
            argument.to_string_lossy().as_ref(),
            "-h" | "--help" | "-V" | "--version"
        )
    });
    console::attach(console_worthy);
}

/// Open the interactive editor.
///
/// # What it does
/// Configures the window (title, size, minimum size) and hands control to eframe, which calls
/// [`app::CollageApp::ui`] on every frame. The log store is moved into the app so the activity
/// panel shows the same lines the terminal prints.
///
/// # Output
/// [`ExitCode::SUCCESS`] after the window closes normally, [`ExitCode::FAILURE`] if a window could
/// not be created (missing GPU driver, headless session, …) — with a hint for that case.
fn run_gui(startup: Startup, logs: std::sync::Arc<collage_utils::logging::LogStore>) -> ExitCode {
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
        Box::new(move |cc| Ok(Box::new(app::CollageApp::new(cc, startup, logs)))),
    );

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            error!("cannot open a window: {err}");
            error!("hint: a GPU/driver supporting Vulkan, Metal, DX12 or OpenGL is required");
            error!("hint: on a remote/headless session, use `photo-collage-cli --export` instead");
            ExitCode::FAILURE
        }
    }
}
