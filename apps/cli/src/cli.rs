//! Command-line interface: `clap` definitions, validation and the runtime configuration.
//!
//! This binary is the headless exporter, so it always renders: `--export` is accepted for
//! compatibility with older scripts but no longer changes anything. The settings it validates are
//! the shared [`CollageOptions`], so the API and the desktop editor accept exactly the same ranges.

use std::ops::Deref;
use std::path::{Path, PathBuf};

use clap::{Parser, ValueEnum};

use collage_core::layout::{MAX_DPI, MIN_DPI, Orientation, PageFormat};
use collage_core::options::{CollageOptions, OptionsError};
use collage_core::render::{OutputFormat, PageBorder};
use collage_utils::paths::default_export_name;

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
  # Render a folder of holiday photos to a JPEG (-v prints what happens)
  photo-collage-cli -v -o rome-collage.jpg ~/Pictures/rome/*.jpg

  # Reproduce a layout you liked, on a different page
  photo-collage-cli --seed 4212 --format letter -O landscape --margin-mm 6 -o letter.jpg ~/Pictures/rome/*.jpg

  # Square post, or a 16:9 screen background: same engine
  photo-collage-cli --seed 4212 --format square -o square.jpg ~/Pictures/rome/*.jpg
  photo-collage-cli --seed 4212 --format 16x9 -O landscape -o wide.jpg ~/Pictures/rome/*.jpg

  # Panoramic screens: 21:9 and 32:9
  photo-collage-cli --format 21x9 -O landscape -o ultrawide.jpg ~/Pictures/rome/*.jpg
  photo-collage-cli --format 32x9 -O landscape -o superwide.jpg ~/Pictures/rome/*.jpg

  # Same grid, but rendered at high resolution for a large print
  photo-collage-cli -v --dpi 600 -o big.png ~/Pictures/rome/*.jpg

Tips:
  * The layout is random; -v prints the seed so you can reproduce it with --seed.
  * Formats: a4 (210×297 mm), letter (8.5×11 in), square (210 mm), and the screen ratios
    4x3, 16x9, 21x9 and 32x9 (all 297 mm on the long edge). -O landscape turns any of them
    on their side.
  * Supported input formats: jpg, jpeg, png, webp, tif, tiff (RAW files are not supported).
  * Output formats: .jpg (print quality, DPI tag), .png (lossless), .avif (smallest).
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
    name = "photo-collage-cli",
    version,
    about = "Turn a handful of photos into a print-ready collage (headless exporter)",
    long_about = "Turn a handful of photos into a print-ready collage, without opening a window.\n\n\
                  Photos are cut into a randomised, deliberately lopsided grid (a quarter of them \
                  get the bigger cells), cropped rather than stretched, and rendered at true print \
                  resolution onto A4, US Letter, square or 4:3 / 16:9 / 21:9 / 32:9 pages — portrait \
                  or landscape, with white or black borders.\n\n\
                  This binary always renders and exits. To arrange a layout by hand in a window, run \
                  the separate `photo-collage` desktop app; for a browser or HTTP service, use the \
                  web build or `collage-api`.",
    after_help = EXAMPLES,
    next_line_help = false
)]
pub struct Args {
    /// Photo files to render (jpg, jpeg, png, webp, tif, tiff).
    ///
    /// Shell globs are fine: the shell expands them before the app sees them.
    #[arg(value_name = "PHOTOS", value_hint = clap::ValueHint::FilePath)]
    pub photos: Vec<PathBuf>,

    /// Where to write the collage.
    ///
    /// Defaults to `collage-<timestamp>.jpg` in the current directory. The extension picks the
    /// encoder: `.jpg`/`.jpeg`, `.png` or `.avif`.
    #[arg(short, long, value_name = "PATH", value_hint = clap::ValueHint::FilePath)]
    pub output: Option<PathBuf>,

    /// Render and save immediately instead of opening a window.
    ///
    /// Accepted for compatibility with older scripts: this binary is the headless exporter, so it
    /// always renders and exits. The desktop editor is the separate `photo-collage` binary.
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

/// Validated, defaulted runtime configuration for a scripted export.
///
/// The page and quality settings are the shared [`CollageOptions`] (reachable through `Deref`, so
/// `config.dpi` and `config.canvas_px()` behave as they always did). This struct only adds the two
/// things a command-line run has that the engine does not: the photos and the destination file.
#[derive(Clone, Debug)]
pub struct Config {
    /// Photos to render (already checked to exist).
    pub photos: Vec<PathBuf>,
    /// Where the collage will be written (always resolved, never `None`).
    pub output: PathBuf,
    /// Page format, border, margins, PPI and seed.
    pub options: CollageOptions,
}

impl Deref for Config {
    type Target = CollageOptions;

    fn deref(&self) -> &Self::Target {
        &self.options
    }
}

impl Config {
    /// Turn parsed arguments into a validated [`Config`].
    ///
    /// # What it does
    /// Resolves the defaults that depend on other options (the output name and its extension), then
    /// checks the things `clap` cannot: that the photos exist, that the destination folder is there,
    /// and that the page still has a printable area with this margin.
    ///
    /// # How to use
    /// ```ignore
    /// match Config::try_from_args(&Args::parse()) {
    ///     Ok(config) => run(&config),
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

        // 2. Resolve the destination: --output, or a timestamped name in the current directory.
        let mut output = args.output.clone();
        if output.is_none() {
            let name = default_export_name("collage", "jpg");
            log::info!("no --output given, writing {name} in the current directory");
            output = Some(PathBuf::from(name));
        }

        // 3. Normalise the output path: reject a directory, add a .jpg extension if the user
        //    omitted one, and make sure we will not write into a folder that does not exist.
        let path = output.expect("an output path is always resolved above");
        if path.is_dir() {
            return Err(CliError::new(format!(
                "--output is a folder, not a file: {}",
                path.display()
            ))
            .with_hint("add a filename, for example --output collage.jpg"));
        }
        let path = ensure_image_extension(&path)?;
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

        // 4. The shared options carry every page and quality setting, including the checks that
        //    depend on the page geometry (the margin must leave a printable area).
        let options = CollageOptions {
            format: args.format.into(),
            orientation: args.orientation.into(),
            border: args.border.into(),
            margin_mm: args.margin_mm,
            gap_mm: args.gap_mm,
            dpi: args.dpi,
            seed: args.seed,
            page_mm: None,
        };
        options.validate().map_err(CliError::from)?;

        Ok(Self {
            photos: args.photos.clone(),
            output: path,
            options,
        })
    }

    /// Non-fatal advisories to print at start-up (the shared "outside the comfortable range",
    /// "thin printable strip" and "high PPI" messages).
    pub fn warnings(&self) -> Vec<String> {
        self.options.warnings(self.photos.len())
    }
}

impl From<OptionsError> for CliError {
    fn from(error: OptionsError) -> Self {
        Self {
            message: error.message,
            hints: error.hints,
        }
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
        eprintln!("  hint: run `photo-collage-cli --help` for usage");
    }
}

/// Ensure an output path ends in a format this app can actually write.
///
/// # What it does
/// Leaves `.jpg`/`.jpeg`/`.png`/`.avif` alone (case-insensitively), appends `.jpg` when there is no
/// extension, and rejects anything else with a hint.
///
/// # Output
/// The (possibly extended) path, or a [`CliError`] naming the formats that do work.
fn ensure_image_extension(path: &Path) -> Result<PathBuf, CliError> {
    match path.extension().and_then(|extension| extension.to_str()) {
        None => Ok(path.with_extension("jpg")),
        Some(extension) => {
            if OutputFormat::from_extension(extension).is_some() {
                Ok(path.to_path_buf())
            } else {
                Err(
                    CliError::new(format!("cannot write .{extension} files with --output"))
                        .with_hint(
                            "use a .jpg (print quality, smaller), .png (lossless) or .avif filename",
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
        assert!(
            config.output.to_string_lossy().ends_with(".jpg"),
            "{:?}",
            config.output
        );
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
        assert_eq!(config.output.extension().unwrap(), "jpg");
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
