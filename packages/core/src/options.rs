//! The settings shared by every front-end: defaults, limits, validation and serialisation.
//!
//! The desktop toolbar, the CLI flags, the REST API fields and the browser form all end up in one
//! [`CollageOptions`]. Keeping it here (instead of in the CLI, where it used to live) is what lets
//! the four front-ends stay in step: the defaults are identical, the ranges are identical and the
//! error messages are identical.
//!
//! ```ignore
//! let options = CollageOptions { dpi: 600, seed: Some(4212), ..Default::default() };
//! assert_eq!(options.canvas_px(), (4961, 7016));
//! options.validate()?;
//! ```

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::layout::{self, Orientation, Page, PageFormat, PageSize};
use crate::render::PageBorder;

/// The photo counts the grid generator is tuned for. A single photo is not a collage, and more than
/// the upper bound turns the cells into slivers. Used for the "that might not look great"
/// advisories only — any non-zero count is technically supported.
pub const COMFORTABLE_PHOTO_RANGE: std::ops::RangeInclusive<usize> = 2..=12;

/// Lowest margin accepted, in millimetres.
pub const MIN_MARGIN_MM: f32 = 0.0;
/// Highest margin accepted, in millimetres. The real limit is the page's short side, which
/// [`CollageOptions::validate`] checks so the message can name the actual number.
pub const MAX_MARGIN_MM: f32 = 120.0;
/// Largest gap between photos, in millimetres — past this the cells stop reading as a collage.
pub const MAX_GAP_MM: f32 = 20.0;

/// A hand-sized sheet in millimetres, used instead of a named format.
///
/// This is the free-form page the desktop gets by dragging a page edge; the API exposes it as
/// `page_mm: { "width_mm": 210, "height_mm": 240 }`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageMm {
    pub width_mm: f32,
    pub height_mm: f32,
}

/// Everything a front-end can let the user choose.
///
/// # How to use
/// ```ignore
/// let options: CollageOptions = serde_json::from_str(r#"{"format":"letter","border":"black"}"#)?;
/// let options = CollageOptions { dpi: 150, ..CollageOptions::default() };
/// ```
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CollageOptions {
    /// Sheet format: A4, US Letter, Square, or a 4:3 / 16:9 / 21:9 / 32:9 screen ratio.
    pub format: PageFormat,
    /// Portrait or landscape. Ignored when [`Self::page_mm`] is set.
    pub orientation: Orientation,
    /// Colour of the page behind the photos.
    pub border: PageBorder,
    /// Page margin, millimetres.
    pub margin_mm: f32,
    /// Gap between cells, millimetres.
    pub gap_mm: f32,
    /// Print resolution in dots per inch.
    #[serde(alias = "ppi")]
    pub dpi: u32,
    /// Layout seed (`None` = pick a random one and report it back).
    pub seed: Option<u64>,
    /// Free-form page size; wins over `format`/`orientation` when present.
    pub page_mm: Option<PageMm>,
}

impl Default for CollageOptions {
    /// The same defaults the app has always shipped: A4 portrait, white page, 4 mm margin and
    /// gap, 300 PPI, random seed.
    fn default() -> Self {
        Self {
            format: PageFormat::A4,
            orientation: Orientation::Portrait,
            border: PageBorder::White,
            margin_mm: 4.0,
            gap_mm: 4.0,
            dpi: 300,
            seed: None,
            page_mm: None,
        }
    }
}

impl CollageOptions {
    /// The page these options describe: a named format, or the free-form override.
    pub fn page(&self) -> Page {
        match self.page_mm {
            Some(PageMm {
                width_mm,
                height_mm,
            }) => Page::free_form(width_mm, height_mm),
            None => Page::standard(self.format, self.orientation),
        }
    }

    /// The named page size, regardless of any free-form override (used by the toolbar readouts).
    pub fn preset_page(&self) -> PageSize {
        PageSize::new(self.format, self.orientation)
    }

    /// Export canvas size in pixels for the configured page and PPI.
    pub fn canvas_px(&self) -> (u32, u32) {
        self.page().canvas_px(self.dpi)
    }

    /// Page margin in pixels at the configured PPI.
    pub fn margin_px(&self) -> u32 {
        layout::mm_to_px(self.margin_mm, self.dpi)
    }

    /// Gap between cells in pixels at the configured PPI.
    pub fn gutter_px(&self) -> u32 {
        layout::mm_to_px(self.gap_mm, self.dpi)
    }

    /// Drop the free-form page size (the "Use preset" button and picking a format).
    pub fn use_preset(&mut self) {
        self.page_mm = None;
    }

    /// Turn a page edge drag into a free-form page.
    ///
    /// # What it does
    /// Keeps the current page and moves the dragged side by `delta_mm`, clamped to the sizes the
    /// grid can fill. Mirrors [`Page::moved_edge`] so the browser and the desktop agree.
    pub fn drag_page_edge(&mut self, edge: layout::PageEdge, delta_mm: f32) {
        let (width_mm, height_mm) = self.page().moved_edge(edge, delta_mm).mm();
        self.page_mm = Some(PageMm {
            width_mm,
            height_mm,
        });
    }

    /// Check everything `serde`/`clap` cannot: combinations that produce no usable page.
    ///
    /// # How to use
    /// ```ignore
    /// if let Err(error) = options.validate() {
    ///     eprintln!("error: {}", error.message);
    /// }
    /// ```
    ///
    /// # Output
    /// `Ok(())`, or an [`OptionsError`] carrying a message plus "how to fix it" hints.
    pub fn validate(&self) -> Result<(), OptionsError> {
        if !(MIN_MARGIN_MM..=MAX_MARGIN_MM).contains(&self.margin_mm) {
            return Err(OptionsError::new(format!(
                "margin must be between {MIN_MARGIN_MM:.0} and {MAX_MARGIN_MM:.0} mm (got {})",
                self.margin_mm
            ))
            .with_hint("4 mm is the default; 10–20 mm gives a quieter, gallery-like page"));
        }
        if !(0.0..=MAX_GAP_MM).contains(&self.gap_mm) {
            return Err(OptionsError::new(format!(
                "gap must be between 0 and {MAX_GAP_MM:.0} mm (got {})",
                self.gap_mm
            ))
            .with_hint("0 mm makes the photos tile edge to edge"));
        }
        if !(layout::MIN_DPI..=layout::MAX_DPI).contains(&self.dpi) {
            return Err(OptionsError::new(format!(
                "dpi must be between {} and {} (got {}); 300 is print quality",
                layout::MIN_DPI,
                layout::MAX_DPI,
                self.dpi
            ))
            .with_hint("150 for small files, 300 for print, 600–1200 for large-format output"));
        }

        if let Some(PageMm {
            width_mm,
            height_mm,
        }) = self.page_mm
        {
            for (side, value) in [("width_mm", width_mm), ("height_mm", height_mm)] {
                if !(layout::MIN_PAGE_MM..=layout::MAX_PAGE_MM).contains(&value) {
                    return Err(OptionsError::new(format!(
                        "{side} must be between {:.0} and {:.0} mm (got {value})",
                        layout::MIN_PAGE_MM,
                        layout::MAX_PAGE_MM
                    ))
                    .with_hint("pick a named format instead, or drag a page edge in the editor"));
                }
            }
        }

        // The margin must leave a usable printable area on the *short* side of the sheet.
        let page = self.page();
        let short_side = match page {
            Page::Standard(size) => size.short_side_mm(),
            Page::FreeForm {
                width_mm,
                height_mm,
            } => width_mm.min(height_mm),
        };
        if self.margin_mm * 2.0 >= short_side {
            return Err(OptionsError::new(format!(
                "margin {} mm leaves no printable area on the {:.0} mm side of the {} page",
                self.margin_mm,
                short_side,
                page.label()
            ))
            .with_hint(format!(
                "use a margin below {:.0} mm (default is 4)",
                short_side / 2.0 - 1.0
            )));
        }
        Ok(())
    }

    /// Non-fatal advisories to show or log at start-up.
    ///
    /// # What it does
    /// Warns about photo counts outside the range the grid generator is tuned for, about a margin
    /// that technically fits but leaves a strip too thin to look like a collage, and about high
    /// resolutions (legitimate, just slow and memory hungry).
    ///
    /// # Output
    /// Zero or more sentences, each suitable for a status line or `log::warn!`.
    pub fn warnings(&self, photo_count: usize) -> Vec<String> {
        let mut warnings = Vec::new();
        if photo_count > 0 && !COMFORTABLE_PHOTO_RANGE.contains(&photo_count) {
            warnings.push(format!(
                "{photo_count} photos is outside the recommended {}–{} range; the grid may look cramped or sparse",
                COMFORTABLE_PHOTO_RANGE.start(),
                COMFORTABLE_PHOTO_RANGE.end()
            ));
        }
        let (width_mm, height_mm) = self.page().mm();
        let short_side = width_mm.min(height_mm);
        let printable_mm = short_side - 2.0 * self.margin_mm;
        if printable_mm < 40.0 {
            warnings.push(format!(
                "only {printable_mm:.0} mm of printable height left; the collage will look like a thin strip (lower the margin or gap)"
            ));
        }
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

    /// The page size readout used by every front-end: `"A4 portrait · 210 × 297 mm"`.
    pub fn page_label(&self) -> String {
        let (width_mm, height_mm) = self.page().mm();
        format!(
            "{} · {width_mm:.0} × {height_mm:.0} mm",
            self.page().label()
        )
    }

    /// The pixel readout used next to the PPI control: `"2480 × 3508 px"`.
    pub fn pixel_label(&self) -> String {
        let (width, height) = self.canvas_px();
        format!("{width} × {height} px")
    }
}

/// A settings problem, plus the advice that turns it into a fixable one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionsError {
    /// What went wrong, phrased without jargon.
    pub message: String,
    /// Concrete next steps ("use a margin below 104", "pick a .png filename", …).
    pub hints: Vec<String>,
}

impl OptionsError {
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

    /// True when `other` is one of the hints (used by tests and front-ends that match on advice).
    pub fn has_hint(&self, needle: &str) -> bool {
        self.hints.iter().any(|hint| hint.contains(needle))
    }
}

impl fmt::Display for OptionsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.message)
    }
}

impl std::error::Error for OptionsError {}

// ---------------------------------------------------------------- serialisation vocabulary
//
// The enums have serde strings equal to their CLI slugs (`"a4"`, `"16x9"`, `"white"`…), so the same
// value works in a query string, a JSON body, a form field and on the command line. The friendly
// aliases (`"us-letter"`, `"4:3"`, `"jpg"`…) are accepted on the way in.

impl Serialize for PageFormat {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.slug())
    }
}

impl<'de> Deserialize<'de> for PageFormat {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        PageFormat::from_slug(&raw).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "unknown format `{raw}`; use one of a4, letter, square, 4x3, 16x9, 21x9, 32x9"
            ))
        })
    }
}

impl Serialize for Orientation {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.slug())
    }
}

impl<'de> Deserialize<'de> for Orientation {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Orientation::from_slug(&raw).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "unknown orientation `{raw}`; use `portrait` or `landscape`"
            ))
        })
    }
}

impl Serialize for PageBorder {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.slug())
    }
}

impl<'de> Deserialize<'de> for PageBorder {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        PageBorder::from_slug(&raw).ok_or_else(|| {
            serde::de::Error::custom(format!("unknown border `{raw}`; use `white` or `black`"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The defaults must build the same page the old CLI did.
    #[test]
    fn defaults_are_print_quality() {
        let options = CollageOptions::default();
        assert_eq!(options.orientation, Orientation::Portrait);
        assert_eq!(options.margin_mm, 4.0);
        assert_eq!(options.gap_mm, 4.0);
        assert_eq!(options.dpi, 300);
        assert_eq!(options.canvas_px(), (2480, 3508));
        assert!(options.page_mm.is_none());
        options.validate().unwrap();
    }

    /// The JSON vocabulary is the CLI vocabulary, aliases included.
    #[test]
    fn json_uses_the_cli_vocabulary() {
        let options: CollageOptions = serde_json::from_str(
            r#"{"format":"us-letter","orientation":"landscape","border":"black","dpi":150,
                "margin_mm":6,"gap_mm":2,"seed":4212}"#,
        )
        .unwrap();
        assert_eq!(options.format, PageFormat::UsLetter);
        assert_eq!(options.orientation, Orientation::Landscape);
        assert_eq!(options.border, PageBorder::Black);
        assert_eq!(options.canvas_px(), (1650, 1275));

        let json = serde_json::to_string(&options).unwrap();
        assert!(json.contains(r#""format":"letter""#), "{json}");
        assert!(json.contains(r#""orientation":"landscape""#), "{json}");
        assert!(json.contains(r#""border":"black""#), "{json}");

        // Unknown values are rejected with the list of valid ones.
        let error = serde_json::from_str::<CollageOptions>(r#"{"format":"a5"}"#).unwrap_err();
        assert!(error.to_string().contains("a4"), "{error}");
        // Unknown fields are a typo, not a silent default.
        assert!(serde_json::from_str::<CollageOptions>(r#"{"dip":300}"#).is_err());
    }

    /// `ppi` is accepted as an alias because that is what the desktop calls it.
    #[test]
    fn ppi_is_an_alias_for_dpi() {
        let options: CollageOptions = serde_json::from_str(r#"{"ppi":600}"#).unwrap();
        assert_eq!(options.dpi, 600);
        assert_eq!(options.canvas_px(), (4961, 7016));
    }

    /// The free-form page overrides the preset and survives a round trip.
    #[test]
    fn free_form_page_overrides_the_format() {
        let options = CollageOptions {
            page_mm: Some(PageMm {
                width_mm: 273.0,
                height_mm: 297.0,
            }),
            ..Default::default()
        };
        assert!(options.page().is_free_form());
        assert_eq!(options.canvas_px(), (3224, 3508));
        let json = serde_json::to_string(&options).unwrap();
        let parsed: CollageOptions = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, options);
    }

    /// Limits are enforced with hints, and the margin limit names the real page geometry.
    #[test]
    fn validation_reports_actionable_limits() {
        let error = CollageOptions {
            margin_mm: 110.0,
            ..Default::default()
        }
        .validate()
        .unwrap_err();
        assert!(error.message.contains("no printable area"), "{error}");
        assert!(error.has_hint("use a margin below"), "{error:?}");

        // Above the numeric limit the message names the range instead.
        let error = CollageOptions {
            margin_mm: 200.0,
            ..Default::default()
        }
        .validate()
        .unwrap_err();
        assert!(error.message.contains("between 0 and 120"), "{error}");

        let error = CollageOptions {
            gap_mm: 40.0,
            ..Default::default()
        }
        .validate()
        .unwrap_err();
        assert!(error.message.contains("gap"), "{error}");

        let error = CollageOptions {
            dpi: 10,
            ..Default::default()
        }
        .validate()
        .unwrap_err();
        assert!(error.message.contains("dpi"), "{error}");

        let error = CollageOptions {
            page_mm: Some(PageMm {
                width_mm: 10.0,
                height_mm: 10.0,
            }),
            ..Default::default()
        }
        .validate()
        .unwrap_err();
        assert!(error.message.contains("width_mm"), "{error}");
    }

    /// Dragging a page edge produces a free-form page clamped to the draggable range.
    #[test]
    fn dragging_an_edge_makes_a_free_form_page() {
        let mut options = CollageOptions::default();
        options.drag_page_edge(layout::PageEdge::Bottom, 20.0);
        assert_eq!(
            options.page_mm,
            Some(PageMm {
                width_mm: 210.0,
                height_mm: 317.0
            })
        );
        options.use_preset();
        assert!(options.page_mm.is_none());
        assert_eq!(options.page_label(), "A4 Portrait · 210 × 297 mm");
    }

    /// The old advisories still fire, with the same thresholds.
    #[test]
    fn warnings_match_the_old_thresholds() {
        let quiet = CollageOptions::default();
        assert!(quiet.warnings(8).is_empty(), "{:?}", quiet.warnings(8));
        assert!(quiet.warnings(2).is_empty(), "{:?}", quiet.warnings(2));
        assert!(
            quiet
                .warnings(1)
                .iter()
                .any(|warning| warning.contains("outside the recommended"))
        );

        let thin = CollageOptions {
            margin_mm: 95.0,
            ..Default::default()
        };
        assert!(
            thin.warnings(8)
                .iter()
                .any(|warning| warning.contains("printable height"))
        );

        let heavy = CollageOptions {
            dpi: 1200,
            ..Default::default()
        };
        assert!(
            heavy
                .warnings(8)
                .iter()
                .any(|warning| warning.contains("9921×14031")),
            "{:?}",
            heavy.warnings(8)
        );
    }
}
