//! Command-line interface: `clap` definitions, validation and the runtime configuration.
//!
//! The GUI and the headless exporter share the same [`Config`]; the only difference is
//! [`Config::headless`]. Everything a user can set from the terminal is also reachable in the GUI
//! toolbar, so the CLI is a convenience for scripting, not a second code path.

use std::path::{Path, PathBuf};

use clap::{Parser, ValueEnum};

use crate::grid::{self, MAX_DPI, MIN_DPI, Orientation, PageFormat, PageSize};
use crate::logging;
use crate::render::PageBorder;

/// Photos fewer than this look sparse; more than the upper bound makes slivers. Used for the
/// "that might not look great" warnings only — any non-zero count is technically supported.
const COMFORTABLE_PHOTO_RANGE: std::ops::RangeInclusive<usize> = 6..=12;

/// Paper orientation as a CLI value (`portrait` / `landscape`).
///
/// Kept separate from [`Orientation`] so the layout module doesn't need `clap` in scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum OrientationArg {
    Portrait,
    Landscape,
}

impl From<OrientationArg> for Orientation {
    fn from(value: OrientationArg) -> Self {
        match value {
            OrientationArg::Portrait => Self::Portrait,
            OrientationArg::Landscape => Self::Landscape,
        }
    }
}

/// Sheet format as a CLI value (`a4`, `letter`, `square`, `4x3`, `16x9`, `21x9`, `32x9`).
///
/// The colon spellings (`us-letter`, `4:3`, `16:9`, `21:9`, `32:9`) are accepted as aliases so the
/// obvious forms work too.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum FormatArg {
    #[value(name = "a4")]
    A4,
    #[value(name = "letter", alias = "us-letter", alias = "usletter")]
    Letter,
    #[value(name = "square")]
    Square,
    #[value(name = "4x3", alias = "4:3")]
    Wide4x3,
    #[value(name = "16x9", alias = "16:9", alias = "wide")]
    Wide16x9,
    #[value(name = "21x9", alias = "21:9")]
    Wide21x9,
    #[value(name = "32x9", alias = "32:9")]
    Wide32x9,
}

impl From<FormatArg> for PageFormat {
    fn from(value: FormatArg) -> Self {
        match value {
            FormatArg::A4 => Self::A4,
            FormatArg::Letter => Self::UsLetter,
            FormatArg::Square => Self::Square,
            FormatArg::Wide4x3 => Self::Wide4x3,
            FormatArg::Wide16x9 => Self::Wide16x9,
            FormatArg::Wide21x9 => Self::Wide21x9,
            FormatArg::Wide32x9 => Self::Wide32x9,
        }
    }
}

/// Page (border/gutter) colour as a CLI value (`white` / `black`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum BorderArg {
    /// White page — the classic print look (default).
    White,
    /// Black page — photos float on black.
    Black,
}

impl From<BorderArg> for PageBorder {
    fn from(value: BorderArg) -> Self {
        match value {
            BorderArg::White => Self::White,
            BorderArg::Black => Self::Black,
        }
    }
}

/// Long help shown after `--help`'s option list.
const EXAMPLES: &str = "\
Examples:
  # Open the editor with a folder of holiday photos (any shell glob works)
  photo-collage ~/Pictures/rome/*.jpg

  # Render straight to a file without opening a window -v prints what happens
  photo-collage -v --export -o rome-collage.jpg ~/Pictures/rome/*.jpg

  # Reproduce a layout you liked, on a different page
  photo-collage --seed 4212 --format letter -O landscape --margin-mm 6 ~/Pictures/rome/*.jpg

  # Square post, or a 16:9 screen background: same engine
  photo-collage --seed 4212 --format square ~/Pictures/rome/*.jpg
  photo-collage --seed 4212 --format 16x9 -O landscape ~/Pictures/rome/*.jpg

  # Panoramic screens: 21:9 and 32:9
  photo-collage --seed 4212 --format 21x9 -O landscape -o ultrawide.jpg ~/Pictures/rome/*.jpg
  photo-collage --seed 4212 --format 32x9 -O landscape -o superwide.jpg ~/Pictures/rome/*.jpg

  # Same grid, but rendered at high resolution for a large print
  photo-collage -v --export --dpi 600 -o big.png ~/Pictures/rome/*.jpg

Tips:
  * The layout is random; -v prints the seed so you can reproduce it with --seed.
  * Formats: a4 (210×297 mm), letter (8.5×11 in), square (210 mm), and the screen ratios
    4x3, 16x9, 21x9 and 32x9 (all 297 mm on the long edge). -O landscape turns any of them
    on their side.
  * Supported formats: jpg, jpeg, png, webp, tif, tiff (RAW files are not supported).
  * Exit codes: 0 success, 1 export/runtime failure, 2 bad command line.";

/// Parsed command line.
///
/// # How to use
/// ```ignore
/// let args = Args::parse();
/// let config = Config::try_from_args(&args)?; // validated, defaults resolved
/// ```
#[derive(Debug, Parser)]
#[command(
    name = "photo-collage",
    version,
    about = "Turn a handful of photos into a print-ready collage",
    long_about = "Turn a handful of photos into a print-ready collage.\n\n\
                  Photos are cut into a randomised, deliberately lopsided grid (a quarter of them \
                  get the bigger cells), cropped rather than stretched, and rendered at true print \
                  resolution onto A4, US Letter, square or 4:3 / 16:9 / 21:9 / 32:9 pages — portrait \
                  or landscape, with white or black borders.\n\n\
                  Run without --export to arrange the layout in a window: drop photos or folders onto \
                  it, hover a photo for its swap / zoom / move buttons, drag a border to resize, and \
                  press Delete to drop a photo. Export… asks where to write.",
    after_help = EXAMPLES,
    next_line_help = false
)]
pub struct Args {
    /// Photo files to open in the editor (jpg, jpeg, png, webp, tif, tiff).
    ///
    /// Shell globs are fine: the shell expands them before the app sees them.
    #[arg(value_name = "PHOTOS", value_hint = clap::ValueHint::FilePath)]
    pub photos: Vec<PathBuf>,

    /// Where to write the collage when exporting.
    ///
    /// With `--export` this is the output file. Without it, the path pre-fills the GUI's export
    /// dialog (folder and name), so repeat exports start where you left off.
    #[arg(short, long, value_name = "PATH", value_hint = clap::ValueHint::FilePath)]
    pub output: Option<PathBuf>,

    /// Render and save immediately instead of opening a window.
    ///
    /// Requires at least one photo. Uses --output when given, otherwise writes
    /// collage-<timestamp>.jpg into the current directory.
    #[arg(long)]
    pub export: bool,

    /// Sheet format: what shape of page to lay out for.
    #[arg(long, value_enum, default_value_t = FormatArg::A4)]
    pub format: FormatArg,

    /// Page and border colour: white or black.
    #[arg(long, value_enum, default_value_t = BorderArg::White)]
    pub border: BorderArg,

    /// Paper orientation.
    #[arg(short = 'O', long, value_enum, default_value_t = OrientationArg::Portrait)]
    pub orientation: OrientationArg,

    /// White page margin in millimetres; must leave a printable area.
    #[arg(long, value_name = "MM", default_value_t = 4.0, value_parser = parse_margin_mm)]
    pub margin_mm: f32,

    /// Gap between photos in millimetres (0-20).
    #[arg(long, value_name = "MM", default_value_t = 4.0, value_parser = parse_gap_mm)]
    pub gap_mm: f32,

    /// Print resolution in dots per inch (72-1200). 300 is print quality.
    ///
    /// Any value in range is accepted, in both this mode and the editor's PPI control:
    /// 150 for small files, 300 for print, 600-1200 for large-format output.
    #[arg(long, value_name = "DPI", default_value_t = 300, value_parser = parse_dpi)]
    pub dpi: u32,

    /// Seed for the randomised layout; the same seed reproduces the same grid.
    #[arg(short, long, value_name = "N")]
    pub seed: Option<u64>,

    /// Print what the app is doing to stderr (repeat for more detail: -v info, -vv debug).
    #[arg(short, long, action = clap::ArgAction::Count)]
    pub verbose: u8,

    /// Attach to the console and log at debug level.
    ///
    /// The app is built as a windowless binary and never opens a terminal of its own. With this
    /// flag it attaches to the console it was started from (so run it from cmd/PowerShell, or with
    /// output redirected) and logs at debug level. Started from Explorer there is no console to
    /// attach to and the output goes nowhere.
    #[arg(long)]
    pub debug: bool,

    /// Only print errors to stderr.
    #[arg(short, long, conflicts_with = "verbose")]
    pub quiet: bool,
}

/// Validated, defaulted runtime configuration shared by both front-ends.
#[derive(Clone, Debug)]
pub struct Config {
    /// Photos to load at start-up (already checked to exist).
    pub photos: Vec<PathBuf>,
    /// Export target; `Some` in headless mode, optional in the GUI.
    pub output: Option<PathBuf>,
    /// `true` when `--export` was passed: render and exit, no window.
    pub headless: bool,
    /// Page format (A4, US Letter, Square, or a 4:3 / 16:9 / 21:9 / 32:9 screen ratio).
    pub format: PageFormat,
    /// Border colour of the page (white or black).
    pub border: PageBorder,
    /// Portrait or landscape.
    pub orientation: Orientation,
    /// Page margin, millimetres.
    pub margin_mm: f32,
    /// Gap between cells, millimetres.
    pub gap_mm: f32,
    /// Print resolution.
    pub dpi: u32,
    /// Layout seed (`None` = pick a random one and log it).
    pub seed: Option<u64>,
}

impl Config {
    /// The page this configuration describes.
    pub fn page(&self) -> PageSize {
        PageSize::new(self.format, self.orientation)
    }

    /// Export canvas size in pixels for the configured page and DPI.
    pub fn canvas_px(&self) -> (u32, u32) {
        self.page().canvas_px(self.dpi)
    }

    /// Page margin in pixels at the configured DPI.
    pub fn margin_px(&self) -> u32 {
        grid::mm_to_px(self.margin_mm, self.dpi)
    }

    /// Gap between cells in pixels at the configured DPI.
    pub fn gutter_px(&self) -> u32 {
        grid::mm_to_px(self.gap_mm, self.dpi)
    }

    /// Turn parsed arguments into a validated [`Config`].
    ///
    /// # What it does
    /// Resolves the defaults that depend on other options (headless output name, missing
    /// extension), then checks the things `clap` cannot: that the photos exist, that the
    /// destination folder is writable-looking, and that the margin leaves a printable area.
    ///
    /// # How to use
    /// ```ignore
    /// match Config::try_from_args(&Args::parse()) {
    ///     Ok(config) => run(config),
    ///     Err(err) => { err.report(); std::process::exit(2); }
    /// }
    /// ```
    ///
    /// # Output
    /// The [`Config`], or a [`CliError`] carrying a message plus "how to fix it" hints.
    pub fn try_from_args(args: &Args) -> Result<Self, CliError> {
        // 1. Every photo must exist and be a regular file: failing here beats failing mid-render.
        for photo in &args.photos {
            if !photo.exists() {
                return Err(CliError::new(format!("no such photo: {}", photo.display()))
                    .with_hint("check the path, and quote it if it contains spaces"));
            }
            if !photo.is_file() {
                return Err(CliError::new(format!("not a file: {}", photo.display()))
                    .with_hint("pass individual photo files, not a directory"));
            }
        }

        // 2. Headless mode needs photos and a destination.
        let mut output = args.output.clone();
        if args.export {
            if args.photos.is_empty() {
                return Err(CliError::new("--export needs photos to work with")
                    .with_hint("for example: photo-collage --export -o collage.jpg *.jpg"));
            }
            if output.is_none() {
                let name = format!("collage-{}.jpg", logging::utc_compact_timestamp());
                log::info!("no --output given, writing {name} in the current directory");
                output = Some(PathBuf::from(name));
            }
        }

        // 3. Normalise the output path: reject a directory, add a .jpg extension if the user
        //    omitted one, and make sure we will not write into a folder that does not exist.
        if let Some(path) = &output {
            if path.is_dir() {
                return Err(CliError::new(format!(
                    "--output is a folder, not a file: {}",
                    path.display()
                ))
                .with_hint("add a filename, for example --output collage.jpg"));
            }
            let path = ensure_image_extension(path)?;
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
                && !parent.is_dir()
            {
                return Err(CliError::new(format!(
                    "the folder for --output does not exist: {}",
                    parent.display()
                ))
                .with_hint("create it first, or point --output at an existing folder"));
            }
            output = Some(path);
        }

        // 4. The margin must leave a usable printable area on the *short* side of the sheet.
        let page = PageSize::new(args.format.into(), args.orientation.into());
        let short_side = page.short_side_mm();
        if args.margin_mm * 2.0 >= short_side {
            return Err(CliError::new(format!(
                "--margin-mm {} leaves no printable area on the {:.0} mm side of a {} page",
                args.margin_mm,
                short_side,
                page.format.label()
            ))
            .with_hint(format!(
                "use a margin below {:.0} mm (default is 4)",
                short_side / 2.0 - 1.0
            )));
        }

        Ok(Self {
            photos: args.photos.clone(),
            output,
            headless: args.export,
            format: args.format.into(),
            border: args.border.into(),
            orientation: args.orientation.into(),
            margin_mm: args.margin_mm,
            gap_mm: args.gap_mm,
            dpi: args.dpi,
            seed: args.seed,
        })
    }

    /// Non-fatal advisories to print at start-up.
    ///
    /// # What it does
    /// Warns about photo counts outside the range the grid generator is tuned for, and reminds the
    /// user that `--output` alone does not save anything.
    ///
    /// # Output
    /// Zero or more sentences, each suitable for `log::warn!`.
    pub fn warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        let count = self.photos.len();
        if count > 0 && !COMFORTABLE_PHOTO_RANGE.contains(&count) {
            warnings.push(format!(
                "{count} photos is outside the recommended {}–{} range; the grid may look cramped or sparse",
                COMFORTABLE_PHOTO_RANGE.start(),
                COMFORTABLE_PHOTO_RANGE.end()
            ));
        }
        if !self.headless && self.output.is_some() {
            warnings.push(
                "given --output without --export: the path is preset in the GUI, nothing is written yet"
                    .to_string(),
            );
        }
        // A margin that technically fits can still leave a band so thin that every cell collapses
        // to a few pixels (the splitter clamps cells to 1 px rather than failing).
        let printable_mm = self.page().short_side_mm() - 2.0 * self.margin_mm;
        if printable_mm < 40.0 {
            warnings.push(format!(
                "only {printable_mm:.0} mm of printable height left; the collage will look like a thin strip (lower --margin-mm or --gap-mm)"
            ));
        }
        // High resolutions are legitimate, just slow and memory hungry — say so up front.
        let (width, height) = self.canvas_px();
        if self.dpi > 600 {
            let megabytes = (width as f64 * height as f64 * 3.0) / (1024.0 * 1024.0);
            warnings.push(format!(
                "{} dpi means a {width}×{height} px page (~{megabytes:.0} MB in memory, slower export); 300 dpi is print quality",
                self.dpi
            ));
        }
        warnings
    }
}

impl OrientationArg {
    /// Convert to the layout-facing [`Orientation`] (kept as a method so `From` stays idiomatic).
    pub fn into_orientation(self) -> Orientation {
        self.into()
    }
}

impl FormatArg {
    /// Convert to the layout-facing [`PageFormat`].
    pub fn into_page(self) -> PageFormat {
        self.into()
    }
}

/// A command-line problem, plus the advice that turns it into a fixable one.
#[derive(Debug, Clone)]
pub struct CliError {
    /// What went wrong, phrased without jargon.
    pub message: String,
    /// Concrete next steps ("use --margin-mm below 104", "check the path", …).
    pub hints: Vec<String>,
}

impl CliError {
    /// Build an error from a message.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            hints: Vec::new(),
        }
    }

    /// Add one "how to fix it" line.
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hints.push(hint.into());
        self
    }

    /// Print the error and its hints to stderr, in the same shape `clap` uses.
    ///
    /// # How to use
    /// Called by `main` right before exiting with status 2.
    pub fn report(&self) {
        eprintln!("error: {}", self.message);
        for hint in &self.hints {
            eprintln!("  hint: {hint}");
        }
        eprintln!("  hint: run `photo-collage --help` for usage");
    }
}

/// Ensure an output path ends in a format this app can actually write.
///
/// # What it does
/// Leaves `.jpg`/`.jpeg`/`.png` alone (case-insensitively), appends `.jpg` when there is no
/// extension, and rejects anything else with a hint.
///
/// # Output
/// The (possibly extended) path, or a [`CliError`] naming the formats that do work.
fn ensure_image_extension(path: &Path) -> Result<PathBuf, CliError> {
    match path.extension().and_then(|extension| extension.to_str()) {
        None => Ok(path.with_extension("jpg")),
        Some(extension) => {
            let lower = extension.to_ascii_lowercase();
            if matches!(lower.as_str(), "jpg" | "jpeg" | "png") {
                Ok(path.to_path_buf())
            } else {
                Err(
                    CliError::new(format!("cannot write .{extension} files with --output"))
                        .with_hint(
                            "use a .jpg (print quality, smaller) or .png (lossless) filename",
                        ),
                )
            }
        }
    }
}

/// Parse `--margin-mm`, giving a much friendlier error than clap's default float parser.
///
/// The upper bound is generous on purpose: the real constraint is
/// "margin must leave a printable area", which [`Config::try_from_args`] checks against the
/// page size so the message can name the actual limit.
fn parse_margin_mm(raw: &str) -> Result<f32, String> {
    let value: f32 = raw
        .parse()
        .map_err(|_| format!("`{raw}` is not a number of millimetres (try 10)"))?;
    if !(0.0..=120.0).contains(&value) {
        return Err(format!("margin must be between 0 and 120 mm (got {value})"));
    }
    Ok(value)
}

/// Parse `--gap-mm`, bounded by what still looks like a collage.
fn parse_gap_mm(raw: &str) -> Result<f32, String> {
    let value: f32 = raw
        .parse()
        .map_err(|_| format!("`{raw}` is not a number of millimetres (try 4)"))?;
    if !(0.0..=20.0).contains(&value) {
        return Err(format!("gap must be between 0 and 20 mm (got {value})"));
    }
    Ok(value)
}

/// Parse `--dpi`, bounded so we neither produce unreadable thumbnails nor 20 GB files.
///
/// The bounds are shared with the GUI's PPI control ([`MIN_DPI`] / [`MAX_DPI`]) so both
/// front-ends accept exactly the same range.
fn parse_dpi(raw: &str) -> Result<u32, String> {
    let value: u32 = raw
        .parse()
        .map_err(|_| format!("`{raw}` is not a whole number of dots per inch (try 300)"))?;
    if !(MIN_DPI..=MAX_DPI).contains(&value) {
        return Err(format!(
            "dpi must be between {MIN_DPI} and {MAX_DPI} (got {value}); 300 is print quality"
        ));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build `Args` with clap's own parsing so the tests exercise the real definitions.
    fn parse(argv: &[&str]) -> Args {
        Args::try_parse_from(argv).expect("arguments should parse")
    }

    /// A bare run must default to a centred 10 mm / 4 mm A4 portrait at 300 DPI.
    #[test]
    fn defaults_are_print_quality() {
        let config = Config::try_from_args(&parse(&["app"])).unwrap();
        assert_eq!(config.orientation, Orientation::Portrait);
        assert_eq!(config.margin_mm, 4.0);
        assert_eq!(config.gap_mm, 4.0);
        assert_eq!(config.dpi, 300);
        assert_eq!(config.canvas_px(), (2480, 3508));
        assert!(!config.headless);
        assert!(config.output.is_none());
    }

    /// `--export` without photos must fail with a hint instead of starting a GUI.
    #[test]
    fn export_without_photos_is_rejected() {
        let error = Config::try_from_args(&parse(&["app", "--export"])).unwrap_err();
        assert!(error.message.contains("needs photos"));
        assert!(!error.hints.is_empty());
    }

    /// A missing output folder must be caught before the user waits for a 12-photo render.
    #[test]
    fn missing_output_folder_is_rejected() {
        let dir = std::env::temp_dir().join("pcs-cli-test");
        std::fs::create_dir_all(&dir).unwrap();
        let photo = dir.join("one.png");
        std::fs::write(&photo, b"not really a png").unwrap();

        let error = Config::try_from_args(&parse(&[
            "app",
            "--export",
            "-o",
            "/definitely/not/here/collage.jpg",
            photo.to_str().unwrap(),
        ]))
        .unwrap_err();
        assert!(error.message.contains("does not exist"), "{error:?}");
        let _ = std::fs::remove_file(&photo);
    }

    /// An output path without an extension gets `.jpg` rather than an error.
    #[test]
    fn extension_is_added_when_missing() {
        let dir = std::env::temp_dir().join("pcs-cli-test-ext");
        std::fs::create_dir_all(&dir).unwrap();
        let photo = dir.join("one.png");
        std::fs::write(&photo, b"not really a png").unwrap();
        let target = dir.join("collage");

        let config = Config::try_from_args(&parse(&[
            "app",
            "--export",
            "-o",
            target.to_str().unwrap(),
            photo.to_str().unwrap(),
        ]))
        .unwrap();
        assert_eq!(config.output.unwrap().extension().unwrap(), "jpg");
        let _ = std::fs::remove_file(&photo);
    }

    /// Out-of-range numbers must be rejected by the custom parsers with a readable message.
    #[test]
    fn numeric_ranges_are_enforced() {
        assert!(Args::try_parse_from(["app", "--margin-mm", "130"]).is_err());
        assert!(Args::try_parse_from(["app", "--gap-mm", "0.5"]).is_ok());
        assert!(Args::try_parse_from(["app", "--dpi", "10"]).is_err());
        assert!(Args::try_parse_from(["app", "--margin-mm", "wide"]).is_err());
    }

    /// A near-total margin is legal but must produce an advisory warning.
    #[test]
    fn thin_printable_area_is_warned_about() {
        let config = Config::try_from_args(&parse(&["app", "--margin-mm", "95"])).unwrap();
        assert!(
            config
                .warnings()
                .iter()
                .any(|warning| warning.contains("printable height")),
            "{:?}",
            config.warnings()
        );
    }

    /// High resolutions are allowed but must be flagged with their real pixel cost.
    #[test]
    fn high_dpi_is_warned_about() {
        let config = Config::try_from_args(&parse(&["app", "--dpi", "1200"])).unwrap();
        assert_eq!(config.dpi, 1200);
        assert_eq!(config.canvas_px(), (9921, 14031));
        assert!(
            config
                .warnings()
                .iter()
                .any(|warning| warning.contains("9921×14031")),
            "{:?}",
            config.warnings()
        );

        // 300 dpi stays quiet: it is the default and the recommended setting.
        let default = Config::try_from_args(&parse(&["app"])).unwrap();
        assert!(
            !default
                .warnings()
                .iter()
                .any(|warning| warning.contains("dpi means")),
            "{:?}",
            default.warnings()
        );
    }

    /// Lower-than-print resolutions are allowed too (small files, on-screen viewing).
    #[test]
    fn low_dpi_is_allowed_and_scales_the_page() {
        let config = Config::try_from_args(&parse(&["app", "--dpi", "150"])).unwrap();
        assert_eq!(config.canvas_px(), (1240, 1754));
    }

    /// `--border` must be accepted and reach both the preview and the exporter.
    #[test]
    fn border_colour_is_selectable() {
        // White is the default, and both slugs are accepted.
        let default = Config::try_from_args(&parse(&["app"])).unwrap();
        assert_eq!(default.border, PageBorder::White);
        assert_eq!(default.border.rgb(), [255, 255, 255]);

        let black = Config::try_from_args(&parse(&["app", "--border", "black"])).unwrap();
        assert_eq!(black.border, PageBorder::Black);
        assert_eq!(black.border.rgb(), [0, 0, 0]);
        assert_eq!(black.border.slug(), "black");

        assert!(Args::try_parse_from(["app", "--border", "grey"]).is_err());
        assert_eq!(PageBorder::ALL.len(), 2);
    }

    /// Every format must be accepted by clap (including the friendly aliases) and produce the
    /// expected page, in both orientations.
    #[test]
    fn formats_and_orientations_produce_the_expected_page() {
        let expected = [
            ("a4", (2480, 3508)),
            ("letter", (2550, 3300)),
            ("square", (2480, 2480)),
            ("4x3", (2631, 3508)),
            ("16x9", (1973, 3508)),
            ("21x9", (1503, 3508)),
            ("32x9", (987, 3508)),
        ];
        for (name, portrait) in expected {
            let config = Config::try_from_args(&parse(&["app", "--format", name])).unwrap();
            assert_eq!(config.canvas_px(), portrait, "--format {name}");
            assert_eq!(config.orientation, Orientation::Portrait);

            let landscape =
                Config::try_from_args(&parse(&["app", "--format", name, "-O", "landscape"]))
                    .unwrap();
            assert_eq!(
                landscape.canvas_px(),
                (portrait.1, portrait.0),
                "{name} landscape"
            );
        }

        // The obvious alternative spellings work too, so nobody has to read the help twice.
        assert_eq!(
            Config::try_from_args(&parse(&["app", "--format", "us-letter"]))
                .unwrap()
                .canvas_px(),
            (2550, 3300)
        );
        for (alias, expected) in [
            ("16:9", (1973, 3508)),
            ("4:3", (2631, 3508)),
            ("21:9", (1503, 3508)),
            ("32:9", (987, 3508)),
        ] {
            assert_eq!(
                Config::try_from_args(&parse(&["app", "--format", alias]))
                    .unwrap()
                    .canvas_px(),
                expected,
                "--format {alias}"
            );
        }
        // An unknown format is a command-line error, not a silent fallback.
        assert!(Args::try_parse_from(["app", "--format", "b5"]).is_err());
    }

    /// The margin limit has to follow the format: a 16:9 page is much narrower than A4.
    #[test]
    fn margin_limit_follows_the_format() {
        // 90 mm margins fit A4 (210 mm wide) but not a 167 mm wide 16:9 page.
        assert!(Config::try_from_args(&parse(&["app", "--margin-mm", "90"])).is_ok());
        let error =
            Config::try_from_args(&parse(&["app", "--format", "16x9", "--margin-mm", "90"]))
                .unwrap_err();
        assert!(error.message.contains("16:9"), "{error:?}");
        assert!(error.hints.iter().any(|hint| hint.contains("below")));

        // 32:9 is the narrowest format (83.5 mm wide), so a 42 mm margin leaves nothing.
        let error =
            Config::try_from_args(&parse(&["app", "--format", "32x9", "--margin-mm", "42"]))
                .unwrap_err();
        assert!(error.message.contains("32:9"), "{error:?}");
    }

    /// An existing directory as --output must be reported, not silently retargeted to `dir.jpg`.
    #[test]
    fn output_that_is_a_directory_is_rejected() {
        let dir = std::env::temp_dir().join("pcs-cli-test-dir");
        std::fs::create_dir_all(&dir).unwrap();
        let photo = dir.join("one.png");
        std::fs::write(&photo, b"not really a png").unwrap();

        let error = Config::try_from_args(&parse(&[
            "app",
            "--export",
            "-o",
            dir.to_str().unwrap(),
            photo.to_str().unwrap(),
        ]))
        .unwrap_err();
        assert!(error.message.contains("is a folder"), "{error:?}");
        let _ = std::fs::remove_file(&photo);
    }

    /// An absurd margin must be reported against the page size, not silently clamped.
    #[test]
    fn oversized_margin_is_rejected() {
        let error = Config::try_from_args(&parse(&["app", "--margin-mm", "110"])).unwrap_err();
        assert!(error.message.contains("no printable area"), "{error:?}");
    }
}
