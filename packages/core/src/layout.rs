//! Page geometry: turns a page size plus a list of photo shapes into slot rectangles.
//!
//! The whole layout problem lives here so that every front-end (the desktop editor, the headless
//! command-line exporter, the REST API and the browser editor) produces exactly the same grid for
//! the same seed.
//!
//! Three ideas do the heavy lifting:
//!
//! 1. [`build_node`] recursively cuts the printable area in half, alternating cut direction and
//!    jittering the cut point. The result is the deliberately lopsided "editorial" grid instead
//!    of an even table of cells. The cuts are kept as a [`Node`] tree, not thrown away.
//! 2. [`pair_by_aspect`] sorts both the slots and the photos by aspect ratio and zips them, so
//!    portrait photos land in tall slots and landscape photos land in wide ones.
//! 3. Because the tree is retained, every divider (gutter) can be listed with [`Layout::dividers`]
//!    and moved with [`Layout::set_divider_ratio`] + [`Layout::reflow`]. Moving one split re-flows
//!    only the geometry below it, which is what makes the GUI's border dragging feel local: the
//!    cells on either side change size, everything else keeps its proportions.

use rand::rngs::StdRng;
use rand::seq::{IndexedRandom, SliceRandom};
use rand::{RngExt, SeedableRng};
use serde::{Deserialize, Serialize};

/// Sheet format: which shape of paper the collage is laid out for.
///
/// A4 and US Letter are real print sizes with their true millimetre dimensions, so a margin in
/// millimetres means the same thing on paper as it does on screen. `Square` and the wide ratios
/// (`Wide4x3`, `Wide16x9`, `Wide21x9`, `Wide32x9`) are screen/photo formats, so they get a nominal
/// physical size (the A4 width, or the A4 long edge) to keep millimetres and PPI consistent across
/// every format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageFormat {
    A4,
    UsLetter,
    Square,
    Wide4x3,
    Wide16x9,
    Wide21x9,
    Wide32x9,
}

impl PageFormat {
    /// Parse the slug or a friendly alias (`a4`, `letter`, `us-letter`, `4:3`, `16x9`, …).
    ///
    /// # How to use
    /// ```ignore
    /// assert_eq!(PageFormat::from_slug("16:9"), Some(PageFormat::Wide16x9));
    /// ```
    pub fn from_slug(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "a4" => Some(Self::A4),
            "letter" | "us-letter" | "usletter" => Some(Self::UsLetter),
            "square" => Some(Self::Square),
            "4x3" | "4:3" => Some(Self::Wide4x3),
            "16x9" | "16:9" | "wide" => Some(Self::Wide16x9),
            "21x9" | "21:9" => Some(Self::Wide21x9),
            "32x9" | "32:9" => Some(Self::Wide32x9),
            _ => None,
        }
    }

    /// Every format, in the order the GUI and the help text list them: the two print sizes first,
    /// then square, then the screen ratios from least to most panoramic.
    pub const ALL: [Self; 7] = [
        Self::A4,
        Self::UsLetter,
        Self::Square,
        Self::Wide4x3,
        Self::Wide16x9,
        Self::Wide21x9,
        Self::Wide32x9,
    ];

    /// Human-readable name, used in the combo box, the status bar and the CLI help.
    pub fn label(self) -> &'static str {
        match self {
            Self::A4 => "A4",
            Self::UsLetter => "US Letter",
            Self::Square => "Square",
            Self::Wide4x3 => "4:3",
            Self::Wide16x9 => "16:9",
            Self::Wide21x9 => "21:9",
            Self::Wide32x9 => "32:9",
        }
    }

    /// Short, lowercase identifier — the `--format` value and what goes in log lines.
    pub fn slug(self) -> &'static str {
        match self {
            Self::A4 => "a4",
            Self::UsLetter => "letter",
            Self::Square => "square",
            Self::Wide4x3 => "4x3",
            Self::Wide16x9 => "16x9",
            Self::Wide21x9 => "21x9",
            Self::Wide32x9 => "32x9",
        }
    }

    /// The sheet in millimetres, portrait (width, height).
    ///
    /// # How to use
    /// `PageFormat::UsLetter.portrait_mm()` returns `(215.9, 279.4)` — 8.5 × 11 inches.
    ///
    /// # Output
    /// `(width_mm, height_mm)` with `height >= width`.
    pub fn portrait_mm(self) -> (f32, f32) {
        match self {
            // ISO 216 A4.
            Self::A4 => (210.0, 297.0),
            // 8.5 in × 11 in, in millimetres.
            Self::UsLetter => (215.9, 279.4),
            // A square with the A4 width.
            Self::Square => (210.0, 210.0),
            // The screen ratios all keep the A4 long edge (297 mm) so millimetres and PPI stay
            // meaningful; portrait just means the ratio is turned on its side (a tall strip).
            Self::Wide4x3 => (297.0 * 3.0 / 4.0, 297.0),
            Self::Wide16x9 => (297.0 * 9.0 / 16.0, 297.0),
            Self::Wide21x9 => (297.0 * 9.0 / 21.0, 297.0),
            Self::Wide32x9 => (297.0 * 9.0 / 32.0, 297.0),
        }
    }
}

/// Which way the sheet is turned: it decides whether the format's width or height goes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orientation {
    Portrait,
    Landscape,
}

impl Orientation {
    /// Parse the slug (`portrait` / `landscape`, case-insensitive).
    pub fn from_slug(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "portrait" => Some(Self::Portrait),
            "landscape" => Some(Self::Landscape),
            _ => None,
        }
    }

    /// Human-readable name, used in the GUI combo box, the status bar and the CLI help.
    pub fn label(self) -> &'static str {
        match self {
            Self::Portrait => "Portrait",
            Self::Landscape => "Landscape",
        }
    }

    /// Short, lowercase identifier — the `--orientation` value.
    pub fn slug(self) -> &'static str {
        match self {
            Self::Portrait => "portrait",
            Self::Landscape => "landscape",
        }
    }

    /// Lay a portrait `(width, height)` pair out on this orientation.
    ///
    /// # How to use
    /// `Orientation::Landscape.arrange((210.0, 297.0))` returns `(297.0, 210.0)`.
    pub fn arrange(self, portrait_mm: (f32, f32)) -> (f32, f32) {
        match self {
            Self::Portrait => portrait_mm,
            Self::Landscape => (portrait_mm.1, portrait_mm.0),
        }
    }
}

/// A concrete page: format plus orientation. This is what the canvas size is computed from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageSize {
    pub format: PageFormat,
    pub orientation: Orientation,
}

impl PageSize {
    /// A new page of `format`, turned `orientation`.
    pub fn new(format: PageFormat, orientation: Orientation) -> Self {
        Self {
            format,
            orientation,
        }
    }

    /// The sheet in millimetres as `(width, height)`, already turned.
    ///
    /// # How to use
    /// `PageSize::new(PageFormat::UsLetter, Orientation::Landscape).mm()` → `(279.4, 215.9)`.
    pub fn mm(self) -> (f32, f32) {
        self.orientation.arrange(self.format.portrait_mm())
    }

    /// The shorter side of the sheet in millimetres (the margin limit).
    pub fn short_side_mm(self) -> f32 {
        let (width, height) = self.mm();
        width.min(height)
    }

    /// The export canvas size in whole pixels at the given print resolution.
    ///
    /// # How to use
    /// `PageSize::new(PageFormat::A4, Orientation::Portrait).canvas_px(300)` yields `(2480, 3508)` — a true 300 PPI A4 page.
    ///
    /// # Output
    /// `(width_px, height_px)`; never zero (a 1 DPI request still yields a 1-pixel-tall page).
    pub fn canvas_px(self, dpi: u32) -> (u32, u32) {
        let (w_mm, h_mm) = self.mm();
        (mm_to_px(w_mm, dpi), mm_to_px(h_mm, dpi))
    }

    /// "A4 portrait", "US Letter landscape", … — for logs and the status bar.
    pub fn label(self) -> String {
        format!("{} {}", self.format.label(), self.orientation.label())
    }
}

/// One edge of the sheet — the four handles that turn a preset page into a free-form one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageEdge {
    Left,
    Right,
    Top,
    Bottom,
}

impl PageEdge {
    /// All four edges, clockwise from the left.
    pub const ALL: [Self; 4] = [Self::Left, Self::Top, Self::Right, Self::Bottom];

    /// Which direction the edge runs, so callers can pick a cursor and an axis of movement.
    pub fn axis(self) -> Axis {
        match self {
            Self::Left | Self::Right => Axis::Vertical,
            Self::Top | Self::Bottom => Axis::Horizontal,
        }
    }

    /// `true` for `Left`/`Top`, the edges that grow the page when dragged towards zero.
    pub fn is_leading(self) -> bool {
        matches!(self, Self::Left | Self::Top)
    }
}

/// The sheet a collage is printed on: a standard format, or a size the user dragged to.
///
/// # What it does
/// Wraps [`PageSize`] with the free-form case so the rest of the app asks one type for "how big is
/// the paper in millimetres" and "how many pixels is that at `dpi`". Dragging a page edge replaces
/// the preset with a free-form size, which is how a collage ends up with a ratio no preset offers.
///
/// # How to use
/// ```ignore
/// let page = Page::standard(PageFormat::A4, Orientation::Portrait);
/// let wider = page.moved_edge(PageEdge::Right, 20.0);
/// assert!(wider.is_free_form());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Page {
    /// A named format in one of the two orientations.
    Standard(PageSize),
    /// A hand-sized sheet, in millimetres (never the result of a preset).
    FreeForm { width_mm: f32, height_mm: f32 },
}

/// Smallest side a free-form page may be dragged to. Below this the grid has no room for cells.
pub const MIN_PAGE_MM: f32 = 60.0;

/// Largest side a free-form page may be dragged to — about A2, still a sane export at 300 PPI.
pub const MAX_PAGE_MM: f32 = 594.0;

impl Page {
    /// A named format turned `orientation`.
    pub fn standard(format: PageFormat, orientation: Orientation) -> Self {
        Self::Standard(PageSize::new(format, orientation))
    }

    /// A free-form sheet, clamped to the draggable range.
    pub fn free_form(width_mm: f32, height_mm: f32) -> Self {
        Self::FreeForm {
            width_mm: width_mm.clamp(MIN_PAGE_MM, MAX_PAGE_MM),
            height_mm: height_mm.clamp(MIN_PAGE_MM, MAX_PAGE_MM),
        }
    }

    /// The sheet in millimetres as `(width, height)`.
    pub fn mm(self) -> (f32, f32) {
        match self {
            Self::Standard(size) => size.mm(),
            Self::FreeForm {
                width_mm,
                height_mm,
            } => (width_mm, height_mm),
        }
    }

    /// The export canvas size in whole pixels at `dpi`.
    pub fn canvas_px(self, dpi: u32) -> (u32, u32) {
        match self {
            Self::Standard(size) => size.canvas_px(dpi),
            Self::FreeForm {
                width_mm,
                height_mm,
            } => (mm_to_px(width_mm, dpi), mm_to_px(height_mm, dpi)),
        }
    }

    /// `true` once a preset has been resized by hand.
    pub fn is_free_form(self) -> bool {
        matches!(self, Self::FreeForm { .. })
    }

    /// "A4 portrait" or "free form 210 × 240 mm" — for logs and the status bar.
    pub fn label(self) -> String {
        match self {
            Self::Standard(size) => size.label(),
            Self::FreeForm {
                width_mm,
                height_mm,
            } => format!("free form {width_mm:.0} × {height_mm:.0} mm"),
        }
    }

    /// Grow or shrink the sheet by dragging `edge` `delta_mm` outwards (negative shrinks).
    ///
    /// # What it does
    /// Turns a preset into a free-form page the first time it is called, then moves only the dragged
    /// dimension. Each side is clamped to [`MIN_PAGE_MM`]..=[`MAX_PAGE_MM`], so a sheet can never be
    /// dragged into something the grid cannot fill.
    ///
    /// # How to use
    /// `page.moved_edge(PageEdge::Bottom, 15.0)` makes the page 15 mm taller.
    ///
    /// # Output
    /// A [`Page::FreeForm`] page.
    pub fn moved_edge(self, edge: PageEdge, delta_mm: f32) -> Self {
        let (width_mm, height_mm) = self.mm();
        let grow = |side: f32| (side + delta_mm).clamp(MIN_PAGE_MM, MAX_PAGE_MM);
        match edge.axis() {
            Axis::Vertical => Self::free_form(grow(width_mm), height_mm),
            Axis::Horizontal => Self::free_form(width_mm, grow(height_mm)),
        }
    }
}

/// Lowest print resolution the app accepts: roughly screen quality, tiny files.
pub const MIN_DPI: u32 = 72;

/// Highest print resolution the app accepts. An A4 page is about 420 MB of RGB pixels at this
/// size, which is why the GUI warns above 600 ppi.
pub const MAX_DPI: u32 = 1200;

/// How much of a split a side must keep when the user drags a divider: 8% of the usable length.
/// This is what stops a border drag from crushing a column to zero pixels.
pub const MIN_RATIO: f32 = 0.08;

/// Largest share one side of a split can take (the mirror of [`MIN_RATIO`]).
pub const MAX_RATIO: f32 = 1.0 - MIN_RATIO;

/// Largest number of cells a client-supplied layout may describe.
///
/// The splitter never comes close (a twelve-photo page has twelve cells); the cap exists so that
/// untrusted input cannot hand the renderer a million-cell job. [`Layout::validate_against`]
/// enforces it.
pub const MAX_CELLS: usize = 200;

/// The band generated layouts keep their split points in. Tighter than the drag limits so the
/// first grid always looks deliberate rather than accidental.
const GENERATED_RATIO_RANGE: std::ops::RangeInclusive<f32> = 0.32..=0.68;

/// Convert millimetres to whole pixels at `dpi`.
///
/// # How to use
/// `mm_to_px(10.0, 300)` returns `118` (10 mm at 300 PPI, rounded to the nearest pixel).
///
/// # Output
/// The rounded pixel count as `u32`, clamped to at least `1` so downstream code never divides
/// by zero or creates zero-sized image buffers.
pub fn mm_to_px(mm: f32, dpi: u32) -> u32 {
    let px = (mm.max(0.0) / 25.4) * dpi as f32;
    (px.round() as i64).clamp(1, u32::MAX as i64) as u32
}

/// One photo cell on the page, in canvas pixel coordinates (`x`/`y` = top-left corner).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slot {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Slot {
    /// Width divided by height, i.e. the crop shape this slot wants.
    ///
    /// # Output
    /// Always positive; a zero-height slot (which the splitter never produces) reports `1.0`.
    pub fn aspect(&self) -> f32 {
        self.w as f32 / self.h.max(1) as f32
    }

    /// Pixel area of the slot, handy for logging which cell got the "hero" treatment.
    pub fn area(&self) -> u64 {
        self.w as u64 * self.h as u64
    }

    /// True when the two rectangles share at least one pixel (used by the layout tests).
    #[cfg(test)]
    fn overlaps(&self, other: &Slot) -> bool {
        self.x < other.x + other.w
            && other.x < self.x + self.w
            && self.y < other.y + other.h
            && other.y < self.y + self.h
    }
}

/// Which way a split divides its rectangle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    /// Left | Right — the gutter is a vertical band.
    Vertical,
    /// Top / Bottom — the gutter is a horizontal band.
    Horizontal,
}

impl Axis {
    /// The JSON/API slug for this axis (`"vertical"` / `"horizontal"`).
    pub fn slug(self) -> &'static str {
        match self {
            Self::Vertical => "vertical",
            Self::Horizontal => "horizontal",
        }
    }
}

/// One retained cut of the layout tree.
///
/// `ratio` is the share of the *available* length (rectangle minus gutter) given to `first`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Split {
    pub axis: Axis,
    pub ratio: f32,
    pub first: Box<Node>,
    pub second: Box<Node>,
}

/// A node of the layout tree: either a cell or a cut dividing two subtrees.
///
/// The tree is what makes dividers draggable: [`Layout::reflow`] re-derives every rectangle from
/// it, so changing one [`Split::ratio`] resizes exactly the two sides of that cut.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Node {
    /// A cell; `slot` is the index into [`Layout::slots`].
    Leaf { slot: usize },
    /// A cut between two subtrees.
    Split(Split),
}

/// A divider the user can drag, as seen from the current geometry.
///
/// All rectangles are in canvas pixels. `path` locates the [`Split`] inside the tree
/// (`false` = first child, `true` = second child), which is how the GUI keeps hold of "the same"
/// divider across frames and across re-flows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Divider {
    /// Location of the split in the tree.
    pub path: Vec<bool>,
    /// Direction of the gutter.
    pub axis: Axis,
    /// The gutter strip itself — the band the user hovers over and that gets filled in blue.
    pub strip: Slot,
    /// The rectangle the split divides, used to turn a pointer position into a ratio.
    pub area: Slot,
    /// Current share of the first side (identical to [`Split::ratio`]).
    pub ratio: f32,
}

/// How far a photo has been turned clockwise, in quarter turns.
///
/// Rotation belongs to the *photo*, not to the cell it happens to occupy: a photo that has been
/// turned stays turned when the grid is re-rolled, when the page is resized, and when the photo is
/// swapped into another cell. Zoom and pan are the opposite — they belong to the cell (see [`Crop`]),
/// so swapping two photos keeps each cell's framing.
///
/// # How to use
/// ```ignore
/// let mut rotation = Rotation::UPRIGHT;
/// rotation = rotation.cw();
/// assert_eq!(rotation.degrees(), 90);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Rotation(u8);

impl Rotation {
    /// Upright, as the camera (or its EXIF tag) left it.
    pub const UPRIGHT: Self = Self(0);

    /// Turn a further 90° clockwise, wrapping back to upright after four turns.
    ///
    /// # Output
    /// The new rotation; four calls always return to [`Rotation::UPRIGHT`].
    pub fn cw(self) -> Self {
        Self((self.0 + 1) % 4)
    }

    /// Build a rotation from a quarter-turn count (any `u8`, wrapped to `0..=3`).
    ///
    /// # How to use
    /// The API's `rotations` field and the browser's saved state send plain numbers:
    /// ```ignore
    /// assert_eq!(Rotation::from_quarter_turns(5), Rotation::UPRIGHT.cw());
    /// ```
    pub fn from_quarter_turns(turns: u8) -> Self {
        Self(turns % 4)
    }

    /// The number of quarter turns, `0..=3` — what [`crate::render`] needs to swap the source axes.
    pub fn quarter_turns(self) -> u8 {
        self.0
    }

    /// Clockwise angle in degrees: `0`, `90`, `180` or `270`.
    pub fn degrees(self) -> u32 {
        self.0 as u32 * 90
    }

    /// `true` when the photo has not been turned.
    pub fn is_upright(self) -> bool {
        self.0 == 0
    }
}

/// How a photo is framed inside its cell: which part of the image is visible.
///
/// Zoom 1 means "the whole frame fits" (one axis is cropped to match the cell's shape); zoom 2 shows
/// half as much in each direction. `pan` is where the visible window sits in the leftover slack on
/// each axis: `0.0` = flush top/left, `0.5` = centred, `1.0` = flush bottom/right. On an axis with no
/// slack (zoom 1 on the fitting axis) `pan` has no visible effect.
///
/// Framing is a property of the *cell*: swapping two photos keeps each cell's zoom and pan, so the
/// collage does not jump around. Rotation is deliberately not here — see [`Rotation`], which travels
/// with the photo instead.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Crop {
    /// 1.0 = fit, larger = zoomed in. Kept inside `1.0..=Crop::MAX_ZOOM`.
    pub zoom: f32,
    /// Window position within the slack, per axis (`x` = horizontal, `y` = vertical).
    pub pan: (f32, f32),
}

impl Crop {
    /// How far in the user may zoom. Beyond ~8× the source pixels are visibly soft on paper.
    pub const MAX_ZOOM: f32 = 8.0;

    /// Centred, un-zoomed framing.
    pub fn centred() -> Self {
        Self {
            zoom: 1.0,
            pan: (0.5, 0.5),
        }
    }

    /// Set the zoom, clamped to the allowed range.
    ///
    /// # How to use
    /// `crop.set_zoom(2.0)` shows a quarter of the previously visible area.
    pub fn set_zoom(&mut self, zoom: f32) {
        self.zoom = zoom.clamp(1.0, Self::MAX_ZOOM);
    }
}

impl Default for Crop {
    fn default() -> Self {
        Self::centred()
    }
}

/// A complete, renderable arrangement: the cells, which photo sits in each cell, the framing of
/// each cell, and the split tree they were derived from.
///
/// `assignment[slot] -> photo index` and `crop[slot] -> framing`. Both vectors have the same length
/// as `slots`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Layout {
    pub slots: Vec<Slot>,
    pub assignment: Vec<usize>,
    pub crop: Vec<Crop>,
    /// Retained cut tree; `None` for an empty layout. Every non-empty layout has one.
    pub tree: Option<Node>,
}

impl Layout {
    /// Number of cells (== number of photos placed).
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// True when nothing has been arranged yet.
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// Check a layout that came from *outside* before it is rendered.
    ///
    /// # Why this exists
    /// A layout is normally produced by the splitter, so its geometry is sound by construction. The
    /// REST API also accepts a client-supplied layout (`layout=…` in the multipart form) so an
    /// edited grid can be re-rendered, and that input is untrusted: a cell of 4 000 000 000 pixels
    /// would make the renderer try to allocate a 12 GB tile before clipping it to the page. Every
    /// field that reaches a buffer allocation is therefore checked here.
    ///
    /// # How to use
    /// ```ignore
    /// layout.validate_against((2480, 3508), photos.len())?;
    /// ```
    ///
    /// # Output
    /// `Ok(())` when the layout can be rendered onto `canvas` with `photos` uploads, or a single
    /// sentence naming the field that is wrong.
    pub fn validate_against(&self, canvas: (u32, u32), photos: usize) -> Result<(), String> {
        let cells = self.slots.len();
        if cells == 0 {
            return Err("`layout` has no cells".to_string());
        }
        if cells > MAX_CELLS {
            return Err(format!(
                "`layout` has {cells} cells; {MAX_CELLS} is the maximum"
            ));
        }
        if self.assignment.len() != cells || self.crop.len() != cells {
            return Err(format!(
                "`layout` is inconsistent: {cells} slots, {} assignments, {} crops",
                self.assignment.len(),
                self.crop.len()
            ));
        }
        if let Some(bad) = self.assignment.iter().find(|photo| **photo >= photos) {
            return Err(format!(
                "`layout` refers to photo {bad}, but only {photos} photo(s) were uploaded"
            ));
        }
        for (index, crop) in self.crop.iter().enumerate() {
            if !crop.zoom.is_finite() || !(1.0..=Crop::MAX_ZOOM).contains(&crop.zoom) {
                return Err(format!(
                    "cell {} has zoom {}; it must be between 1 and {}",
                    index + 1,
                    crop.zoom,
                    Crop::MAX_ZOOM
                ));
            }
            if !crop.pan.0.is_finite()
                || !crop.pan.1.is_finite()
                || !(0.0..=1.0).contains(&crop.pan.0)
                || !(0.0..=1.0).contains(&crop.pan.1)
            {
                return Err(format!(
                    "cell {} has pan [{}, {}]; both must be between 0 and 1",
                    index + 1,
                    crop.pan.0,
                    crop.pan.1
                ));
            }
        }
        for (index, slot) in self.slots.iter().enumerate() {
            let right = u64::from(slot.x) + u64::from(slot.w);
            let bottom = u64::from(slot.y) + u64::from(slot.h);
            if slot.w == 0 || slot.h == 0 {
                return Err(format!(
                    "cell {} is {}×{} px; both sides must be at least 1",
                    index + 1,
                    slot.w,
                    slot.h
                ));
            }
            if right > u64::from(canvas.0) || bottom > u64::from(canvas.1) {
                return Err(format!(
                    "cell {} spans ({}, {}) to ({right}, {bottom}), outside the {}×{} px page",
                    index + 1,
                    slot.x,
                    slot.y,
                    canvas.0,
                    canvas.1
                ));
            }
        }
        Ok(())
    }

    /// Which photo index is currently shown in `slot`.
    ///
    /// # How to use
    /// Returns `0` for an out-of-range slot so painting code can't panic on stale indices.
    pub fn photo_for_slot(&self, slot: usize) -> usize {
        self.assignment.get(slot).copied().unwrap_or(0)
    }

    /// Exchange the photos of two cells (the crop anchors stay with the cells).
    ///
    /// # How to use
    /// Called both by the click-to-swap interaction and when a drag-and-drop is released over
    /// another cell. Out-of-range or identical indices are ignored.
    pub fn swap(&mut self, a: usize, b: usize) {
        if a == b || a >= self.assignment.len() || b >= self.assignment.len() {
            return;
        }
        self.assignment.swap(a, b);
    }

    /// Reset a cell's framing to centred and un-zoomed.
    ///
    /// # How to use
    /// The "Reset zoom & pan" item in a cell's context menu.
    pub fn reset_crop(&mut self, slot: usize) {
        if let Some(crop) = self.crop.get_mut(slot) {
            *crop = Crop::centred();
        }
    }

    /// Apply a framing to a cell, clamped by [`Crop`]'s own rules at use time.
    ///
    /// # How to use
    /// ```ignore
    /// layout.set_crop(slot, Crop { zoom: 2.0, pan: (0.3, 0.5) });
    /// ```
    pub fn set_crop(&mut self, slot: usize, crop: Crop) {
        if let Some(entry) = self.crop.get_mut(slot) {
            *entry = crop;
        }
    }

    /// Remove one cell, giving its area to the neighbouring subtree.
    ///
    /// # What it does
    /// This is the "delete this photo from the collage" operation, and it is deliberately local:
    /// the split node that owns the cell is replaced by its sibling, so the rest of the grid keeps
    /// its shape and only the removed cell's area is redistributed. Leaf indices above the removed
    /// one shift down, photo indices are renumbered, and `reflow` afterwards turns the tree back
    /// into rectangles.
    ///
    /// # How to use
    /// ```ignore
    /// layout.remove_slot(slot_holding_the_photo);
    /// layout.reflow(canvas, margin_px, gutter_px);
    /// ```
    ///
    /// # Output
    /// The photo index that was removed from this layout, or `None` when the cell does not exist or
    /// is the last one (a collage needs at least one photo).
    pub fn remove_slot(&mut self, slot: usize) -> Option<usize> {
        if self.slots.len() <= 1 || slot >= self.slots.len() {
            return None;
        }
        let tree = self.tree.as_mut()?;
        if !prune_leaf(tree, slot) {
            return None;
        }
        renumber_leaves(tree, slot);

        // Drop the cell from the parallel vectors, then fix up the photo numbering.
        let removed_photo = self.assignment.remove(slot);
        self.crop.remove(slot);
        for photo in &mut self.assignment {
            if *photo > removed_photo {
                *photo -= 1;
            }
        }
        // `reflow` refills exactly one entry per remaining leaf.
        self.slots.pop();
        Some(removed_photo)
    }

    /// Grow the layout by `count` cells, splitting the biggest cell each time.
    ///
    /// # What it does
    /// This is how dropped photos join an existing collage: the largest cell is cut in half along
    /// its longer side, the existing photo keeps the first half and the new photo takes the second.
    /// Repeating for every new photo keeps the growth local and deterministic — existing cells keep
    /// their photos and framing, they just shrink a little as the space is shared out.
    ///
    /// # How to use
    /// ```ignore
    /// // after appending the new photos to the app's photo list:
    /// layout.add_cells(3, canvas, margin_px, gutter_px);
    /// layout.reflow(canvas, margin_px, gutter_px);
    /// ```
    ///
    /// # Output
    /// The number of cells actually added (0 for an empty or tree-less layout), with `slots`,
    /// `assignment` and `crop` grown to match.
    pub fn add_cells(
        &mut self,
        count: usize,
        canvas: (u32, u32),
        margin_px: u32,
        gutter_px: u32,
    ) -> usize {
        if count == 0 || self.tree.is_none() {
            return 0;
        }

        let mut added = 0;
        for _ in 0..count {
            // Always split the roomiest cell so the new photos get usable space.
            let Some((target, rect)) = self
                .slots
                .iter()
                .enumerate()
                .max_by_key(|(_, slot)| slot.area())
                .map(|(index, slot)| (index, *slot))
            else {
                break;
            };

            let new_slot = self.slots.len();
            // Cut across the longer side, so both halves stay roughly photo-shaped.
            let axis = if rect.aspect() >= 1.0 {
                Axis::Vertical
            } else {
                Axis::Horizontal
            };
            let Some(tree) = self.tree.as_mut() else {
                break;
            };
            if !split_leaf(tree, target, new_slot, axis) {
                break;
            }

            self.slots.push(rect);
            // Photos are appended in order, so the next free photo index is the current length.
            self.assignment.push(self.assignment.len());
            self.crop.push(Crop::centred());
            added += 1;
            // Re-flow so the next iteration sees the shrunken cell.
            self.reflow(canvas, margin_px, gutter_px);
        }

        if added > 0 {
            self.reflow(canvas, margin_px, gutter_px);
        }
        added
    }

    /// Randomize which photo sits in which cell, keeping the grid itself intact.
    ///
    /// # How to use
    /// The GUI's "Shuffle" button; `rng` is any `StdRng` from [`make_rng`].
    pub fn shuffle(&mut self, rng: &mut StdRng) {
        self.assignment.shuffle(rng);
    }

    /// The printable rectangle for the given canvas and margin.
    ///
    /// # Output
    /// The inner page rectangle in canvas pixels, never degenerate (`.max(1)`).
    fn inner_rect(canvas: (u32, u32), margin_px: u32) -> Slot {
        Slot {
            x: margin_px,
            y: margin_px,
            w: canvas.0.saturating_sub(margin_px.saturating_mul(2)).max(1),
            h: canvas.1.saturating_sub(margin_px.saturating_mul(2)).max(1),
        }
    }

    /// Recompute `slots` from the retained tree.
    ///
    /// # What it does
    /// Walks the [`Node`] tree, applying [`split_rect`] at every cut, and overwrites each cell
    /// rectangle. This is the operation that turns "the user dragged a border" into "the grid
    /// changed": only the geometry below the dragged split is recomputed, and everything stays
    /// tiled inside the page.
    ///
    /// # How to use
    /// ```ignore
    /// layout.set_divider_ratio(&divider.path, 0.62);
    /// layout.reflow(canvas, margin_px, gutter_px); // slots now reflect the new ratio
    /// ```
    ///
    /// # Output
    /// Mutates `self.slots` in place. Assignment and crop anchors are untouched, so each cell keeps
    /// its photo and focal point while it grows or shrinks.
    pub fn reflow(&mut self, canvas: (u32, u32), margin_px: u32, gutter_px: u32) {
        let Some(tree) = self.tree.as_ref() else {
            return;
        };
        // `tree` borrows `self.tree`, `slots` borrows `self.slots`: disjoint fields, so this is fine.
        flatten_node(
            tree,
            Self::inner_rect(canvas, margin_px),
            gutter_px,
            &mut self.slots,
        );
    }

    /// List every draggable divider of the current layout.
    ///
    /// # What it does
    /// Walks the tree, and for each split reports the gutter strip it produces plus the rectangle
    /// it divides. A layout with `n` cells always has `n - 1` dividers.
    ///
    /// # How to use
    /// ```ignore
    /// for divider in layout.dividers(canvas, margin_px, gutter_px) {
    ///     if pointer_in(divider.strip) { /* highlight it, start a drag with its path */ }
    /// }
    /// ```
    ///
    /// # Output
    /// Dividers in depth-first tree order (parents before children).
    pub fn dividers(&self, canvas: (u32, u32), margin_px: u32, gutter_px: u32) -> Vec<Divider> {
        let mut dividers = Vec::new();
        if let Some(tree) = self.tree.as_ref() {
            let mut path = Vec::new();
            collect_dividers(
                tree,
                Self::inner_rect(canvas, margin_px),
                gutter_px,
                &mut path,
                &mut dividers,
            );
        }
        dividers
    }

    /// Move the divider at `path` to a new ratio, clamped to the draggable range.
    ///
    /// # What it does
    /// Writes `ratio` into the matching [`Split`], clamped to `MIN_RATIO..=MAX_RATIO` so neither
    /// side can be squeezed to nothing. It does **not** recompute the slots — call
    /// [`Layout::reflow`] afterwards (the GUI does both in one step while the mouse is held).
    ///
    /// # How to use
    /// ```ignore
    /// let applied = layout.set_divider_ratio(&divider.path, 0.55);
    /// layout.reflow(canvas, margin_px, gutter_px);
    /// ```
    ///
    /// # Output
    /// The ratio that was actually stored (after clamping), or the clamped input when the path
    /// does not exist.
    pub fn set_divider_ratio(&mut self, path: &[bool], ratio: f32) -> f32 {
        let clamped = ratio.clamp(MIN_RATIO, MAX_RATIO);
        if let Some(tree) = self.tree.as_mut()
            && let Some(split) = split_at_path_mut(tree, path)
        {
            split.ratio = clamped;
        }
        clamped
    }

    /// Look up the current ratio stored at `path`.
    ///
    /// # Output
    /// `Some(ratio)` for a valid divider path, `None` otherwise (e.g. after the grid was rerolled).
    pub fn divider_ratio(&self, path: &[bool]) -> Option<f32> {
        let tree = self.tree.as_ref()?;
        split_at_path(tree, path).map(|split| split.ratio)
    }
}

/// Build a random number generator, optionally from a fixed seed.
///
/// # What it does
/// When `seed` is `Some(s)` the layout is fully reproducible; when it is `None` a fresh random
/// seed is drawn from the OS-backed thread RNG so every run looks different.
///
/// # How to use
/// ```ignore
/// let (mut rng, seed) = make_rng(config.seed);
/// log::info!("layout seed {seed}"); // tell the user so they can reproduce the grid
/// let layout = build_layout(&aspects, canvas, margin_px, gutter_px, &mut rng);
/// ```
///
/// # Output
/// `(rng, seed)` — the generator and the seed actually used, which is what gets logged and
/// shown in the GUI so a nice layout can be reproduced with `--seed`.
pub fn make_rng(seed: Option<u64>) -> (StdRng, u64) {
    let seed = seed.unwrap_or_else(fresh_seed);
    (StdRng::seed_from_u64(seed), seed)
}

/// A fresh seed from the operating system (desktop, CLI, server).
#[cfg(not(target_arch = "wasm32"))]
fn fresh_seed() -> u64 {
    rand::rng().random::<u64>()
}

/// Browser fallback: `rand` has no OS entropy on `wasm32-unknown-unknown` (getrandom is disabled).
/// The web front-end supplies seeds from `crypto.getRandomValues`; this keeps successive rerolls
/// distinct when a caller does pass `None`.
#[cfg(target_arch = "wasm32")]
fn fresh_seed() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let step = COUNTER.fetch_add(1, Ordering::Relaxed);
    StdRng::seed_from_u64(0x5EED_CAFE ^ step).random::<u64>()
}

/// Turn a list of photo aspect ratios into a complete [`Layout`] for the given canvas.
///
/// # What it does
/// 1. Draws a weight per photo (a quarter of them are "heroes" and get roughly twice the area).
/// 2. Recursively cuts the printable area with [`build_node`], collecting one slot per weight and
///    keeping the cut tree so dividers can be dragged later.
/// 3. Matches slots to photos by aspect ratio with [`pair_by_aspect`].
/// 4. Starts every cell at the centred crop anchor (`0`).
///
/// # How to use
/// ```ignore
/// let layout = build_layout(&[0.75, 1.5, 0.66], (2480, 3508), 118, 47, &mut rng);
/// assert_eq!(layout.len(), 3);
/// ```
///
/// # Output
/// A [`Layout`] whose `slots`, `assignment` and `crop` all have `aspects.len()` entries, plus the
/// `tree` they came from. An empty input yields an empty layout.
pub fn build_layout(
    aspects: &[f32],
    canvas: (u32, u32),
    margin_px: u32,
    gutter_px: u32,
    rng: &mut StdRng,
) -> Layout {
    let count = aspects.len();
    if count == 0 {
        return Layout::default();
    }

    let root = Layout::inner_rect(canvas, margin_px);
    let weights = photo_weights(count, rng);

    // Pre-fill with the whole page: every leaf overwrites its own entry, so a bug in the recursion
    // degrades to overlapping cells rather than missing ones.
    let mut slots = vec![root; count];
    let mut next_slot = 0;
    let tree = build_node(root, &weights, gutter_px, &mut next_slot, &mut slots, rng);

    let assignment = pair_by_aspect(&slots, aspects);
    Layout {
        slots,
        assignment,
        crop: vec![Crop::centred(); count],
        tree: Some(tree),
    }
}

/// Draw one layout weight per photo.
///
/// # What it does
/// A quarter of the photos (at least one) are "heroes" with weights in `1.65..=2.15`; the rest
/// get `0.85..=1.15`. Weights are shuffled so heroes are not always the first photos, then fed
/// to [`build_node`] which gives heavier leaves proportionally more area.
///
/// # How to use
/// Internal helper for [`build_layout`]. Split out so the weighting rule is easy to tune.
///
/// # Output
/// A `Vec<f32>` with exactly `count` positive entries.
fn photo_weights(count: usize, rng: &mut StdRng) -> Vec<f32> {
    let hero_count = (count / 4).max(1);
    let mut weights = Vec::with_capacity(count);
    for index in 0..count {
        weights.push(if index < hero_count {
            rng.random_range(1.65..=2.15)
        } else {
            rng.random_range(0.85..=1.15)
        });
    }
    weights.shuffle(rng);
    weights
}

/// Sort slot indices and photo indices by aspect ratio, then zip them together.
///
/// # What it does
/// Turns `[slot]` + `[photo_aspect]` into `assignment[slot] = photo`, pairing the tallest slots
/// with the most portrait photos and the widest slots with the most landscape ones.
///
/// # How to use
/// Internal helper for [`build_layout`]; also the reason a portrait shot stops getting
/// letterboxed into a wide hero cell.
///
/// # Output
/// A vector of length `slots.len()` where every photo index appears exactly once (when the input
/// lengths match; on a mismatch the tail is left pointing at photo `0`).
fn pair_by_aspect(slots: &[Slot], photo_aspects: &[f32]) -> Vec<usize> {
    let mut slot_order: Vec<usize> = (0..slots.len()).collect();
    slot_order.sort_by(|&a, &b| slots[a].aspect().total_cmp(&slots[b].aspect()));

    let mut photo_order: Vec<usize> = (0..photo_aspects.len()).collect();
    photo_order.sort_by(|&a, &b| photo_aspects[a].total_cmp(&photo_aspects[b]));

    let mut assignment = vec![0; slots.len()];
    for (slot_index, photo_index) in slot_order.into_iter().zip(photo_order) {
        assignment[slot_index] = photo_index;
    }
    assignment
}

/// Divide `rect` along `axis` at `ratio`, leaving `gutter` pixels of gap between the two sides.
///
/// # What it does
/// The single source of truth for how a split turns into two rectangles: `available` is the
/// rectangle's length minus the gutter, `first` gets `round(available * ratio)` of it, `second`
/// gets the rest. Used both when generating the layout and on every re-flow, so a dragged ratio
/// reproduces exactly the geometry a freshly generated layout would have.
///
/// # How to use
/// ```ignore
/// let (left, right) = split_rect(page, Axis::Vertical, 0.5, 40);
/// assert!(left.x + left.w < right.x); // the gutter is between them
/// ```
///
/// # Output
/// `(first, second)` in the same coordinate space as `rect`. Both are at least 1 px on each axis,
/// and `second` never starts outside the parent.
fn split_rect(rect: Slot, axis: Axis, ratio: f32, gutter: u32) -> (Slot, Slot) {
    let ratio = ratio.clamp(MIN_RATIO, MAX_RATIO);
    match axis {
        Axis::Vertical => {
            let available = rect.w.saturating_sub(gutter);
            let first_w = ((available as f32) * ratio).round() as u32;
            let second_w = available.saturating_sub(first_w);
            // Keep the second origin inside the parent even for degenerate (tiny) rectangles.
            let second_x = (rect.x + first_w + gutter.min(rect.w.saturating_sub(first_w)))
                .min(rect.x + rect.w.saturating_sub(second_w.max(1)));
            (
                Slot {
                    x: rect.x,
                    y: rect.y,
                    w: first_w.max(1),
                    h: rect.h,
                },
                Slot {
                    x: second_x,
                    y: rect.y,
                    w: second_w.max(1),
                    h: rect.h,
                },
            )
        }
        Axis::Horizontal => {
            let available = rect.h.saturating_sub(gutter);
            let first_h = ((available as f32) * ratio).round() as u32;
            let second_h = available.saturating_sub(first_h);
            let second_y = (rect.y + first_h + gutter.min(rect.h.saturating_sub(first_h)))
                .min(rect.y + rect.h.saturating_sub(second_h.max(1)));
            (
                Slot {
                    x: rect.x,
                    y: rect.y,
                    w: rect.w,
                    h: first_h.max(1),
                },
                Slot {
                    x: rect.x,
                    y: second_y,
                    w: rect.w,
                    h: second_h.max(1),
                },
            )
        }
    }
}

/// Recursively cut a rectangle into `weights.len()` proportional, aspect-balanced cells.
///
/// # What it does
/// Binary space partitioning with three deliberate "anti-grid" touches:
/// * the cut point is placed by cumulative weight, then clamped to [`GENERATED_RATIO_RANGE`] so no
///   cell becomes a sliver;
/// * the cut runs perpendicular to the longer side, so cells stay roughly photo-shaped;
/// * with four or more weights the recursion index is nudged by `-1/0/+1`, which breaks the
///   symmetry you get from a plain `mid = n / 2` split.
///
/// Every cut is returned as a [`Node`] so the layout can be re-flowed later.
///
/// # How to use
/// ```
/// # use collage_core::layout::{make_rng, split_bsp};
/// let (mut rng, _) = make_rng(Some(42));
/// let slots = split_bsp(0, 0, 1000, 1000, &[1.0, 1.0, 1.0], 10, &mut rng);
/// assert_eq!(slots.len(), 3);
/// ```
///
/// # Output
/// Exactly one [`Slot`] per weight, laid out inside the input rectangle (the gutter is subtracted
/// from the usable length before splitting, so gaps never push cells outside the page).
fn build_node(
    rect: Slot,
    weights: &[f32],
    gutter: u32,
    next_slot: &mut usize,
    slots: &mut [Slot],
    rng: &mut StdRng,
) -> Node {
    let count = weights.len();
    if count <= 1 {
        // Leaf: a single cell. `.max(1)` keeps degenerate input from producing 0-pixel photos.
        let slot = *next_slot;
        *next_slot += 1;
        if let Some(entry) = slots.get_mut(slot) {
            *entry = Slot {
                x: rect.x,
                y: rect.y,
                w: rect.w.max(1),
                h: rect.h.max(1),
            };
        }
        return Node::Leaf { slot };
    }

    // Where to cut the weight list: half, jittered by one when there are enough weights that the
    // jitter stays meaningful. Clamped so both halves are non-empty.
    let mut mid = count / 2;
    if count >= 4 {
        let jitter = [-1_isize, 0, 0, 1].choose(rng).copied().unwrap_or(0);
        mid = (mid as isize + jitter).clamp(1, (count - 1) as isize) as usize;
    }

    let (first_weights, second_weights) = weights.split_at(mid);
    let sum_first: f32 = first_weights.iter().sum();
    let sum_total: f32 = weights.iter().sum();
    // Clamp so a heavy hero can't squeeze its neighbour to nothing.
    let ratio = (sum_first / sum_total.max(0.001))
        .clamp(*GENERATED_RATIO_RANGE.start(), *GENERATED_RATIO_RANGE.end());

    // Prefer splitting the long side: wide rectangles are cut vertically, tall ones horizontally,
    // and squares get a coin flip.
    let aspect = rect.w as f32 / rect.h.max(1) as f32;
    let axis = if aspect > 1.15 {
        Axis::Vertical
    } else if aspect < 1.0 / 1.15 {
        Axis::Horizontal
    } else if rng.random_bool(0.5) {
        Axis::Vertical
    } else {
        Axis::Horizontal
    };

    let (first_rect, second_rect) = split_rect(rect, axis, ratio, gutter);
    let first = Box::new(build_node(
        first_rect,
        first_weights,
        gutter,
        next_slot,
        slots,
        rng,
    ));
    let second = Box::new(build_node(
        second_rect,
        second_weights,
        gutter,
        next_slot,
        slots,
        rng,
    ));

    Node::Split(Split {
        axis,
        ratio,
        first,
        second,
    })
}

/// Compatibility wrapper that returns just the slots of a fresh tree.
///
/// # What it does
/// Builds a one-off layout and throws the tree away. Kept because it is the easiest way to talk
/// about "partition this rectangle into n cells" in tests and examples.
///
/// # How to use
/// `split_bsp(0, 0, 1000, 1000, &[1.0; 4], 10, &mut rng)` → four slots inside a 1000×1000 box.
///
/// # Output
/// One slot per weight; empty when `weights` is empty.
// The GUI and the headless exporter both go through `build_layout`, which needs the tree, so the
// wrapper is only reachable from tests and the example above.
#[allow(dead_code)]
pub fn split_bsp(
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    weights: &[f32],
    gutter: u32,
    rng: &mut StdRng,
) -> Vec<Slot> {
    if weights.is_empty() {
        return Vec::new();
    }
    let rect = Slot { x, y, w, h };
    let mut slots = vec![rect; weights.len()];
    let mut next_slot = 0;
    let _tree = build_node(rect, weights, gutter, &mut next_slot, &mut slots, rng);
    slots
}

/// Overwrite `slots` from a retained tree.
///
/// # What it does
/// Mirror image of [`build_node`]: same recursion, same [`split_rect`] maths, but driven by the
/// stored ratios instead of random draws. Because both use `split_rect`, re-flowing a layout never
/// drifts from what the generator would have produced.
///
/// # Output
/// Writes one rectangle per leaf; leaves outside `slots` are ignored (defensive).
fn flatten_node(node: &Node, rect: Slot, gutter: u32, slots: &mut [Slot]) {
    match node {
        Node::Leaf { slot } => {
            if let Some(entry) = slots.get_mut(*slot) {
                *entry = Slot {
                    x: rect.x,
                    y: rect.y,
                    w: rect.w.max(1),
                    h: rect.h.max(1),
                };
            }
        }
        Node::Split(split) => {
            let (first, second) = split_rect(rect, split.axis, split.ratio, gutter);
            flatten_node(&split.first, first, gutter, slots);
            flatten_node(&split.second, second, gutter, slots);
        }
    }
}

/// Collect the gutter strip of every split, depth-first.
///
/// # What it does
/// For each split: computes the two child rectangles, then reports the *gap* between them as the
/// strip. That strip is exactly the white band the user sees, which makes it the natural hover
/// target and the thing to paint blue.
///
/// # Output
/// Appends to `out`, recursively, with `path` describing how to reach each split.
fn collect_dividers(
    node: &Node,
    rect: Slot,
    gutter: u32,
    path: &mut Vec<bool>,
    out: &mut Vec<Divider>,
) {
    let Node::Split(split) = node else {
        return;
    };
    let (first, second) = split_rect(rect, split.axis, split.ratio, gutter);

    let strip = match split.axis {
        Axis::Vertical => Slot {
            x: first.x + first.w,
            y: rect.y,
            w: second.x.saturating_sub(first.x + first.w),
            h: rect.h,
        },
        Axis::Horizontal => Slot {
            x: rect.x,
            y: first.y + first.h,
            w: rect.w,
            h: second.y.saturating_sub(first.y + first.h),
        },
    };

    out.push(Divider {
        path: path.clone(),
        axis: split.axis,
        strip,
        area: rect,
        ratio: split.ratio,
    });

    path.push(false);
    collect_dividers(&split.first, first, gutter, path, out);
    path.pop();
    path.push(true);
    collect_dividers(&split.second, second, gutter, path, out);
    path.pop();
}

/// Follow `path` to a split, mutably.
fn split_at_path_mut<'a>(node: &'a mut Node, path: &[bool]) -> Option<&'a mut Split> {
    match node {
        Node::Leaf { .. } => None,
        Node::Split(split) => match path.split_first() {
            None => Some(split),
            Some((true, rest)) => split_at_path_mut(&mut split.second, rest),
            Some((false, rest)) => split_at_path_mut(&mut split.first, rest),
        },
    }
}

/// Follow `path` to a split, immutably.
fn split_at_path<'a>(node: &'a Node, path: &[bool]) -> Option<&'a Split> {
    match node {
        Node::Leaf { .. } => None,
        Node::Split(split) => match path.split_first() {
            None => Some(split),
            Some((true, rest)) => split_at_path(&split.second, rest),
            Some((false, rest)) => split_at_path(&split.first, rest),
        },
    }
}

/// Replace one leaf with a split holding that leaf plus a brand-new leaf.
///
/// # What it does
/// Used by [`Layout::add_cells`]: finds the leaf for `target_slot` and swaps it for a 50/50 split
/// whose second half is the new cell. Everything else in the tree is untouched.
///
/// # Output
/// `true` when the leaf was found and split.
fn split_leaf(node: &mut Node, target_slot: usize, new_slot: usize, axis: Axis) -> bool {
    match node {
        Node::Leaf { slot } if *slot == target_slot => {
            *node = Node::Split(Split {
                axis,
                ratio: 0.5,
                first: Box::new(Node::Leaf { slot: target_slot }),
                second: Box::new(Node::Leaf { slot: new_slot }),
            });
            true
        }
        Node::Leaf { .. } => false,
        Node::Split(split) => {
            split_leaf(&mut split.first, target_slot, new_slot, axis)
                || split_leaf(&mut split.second, target_slot, new_slot, axis)
        }
    }
}

/// Replace the split node that owns cell `target` with its sibling.
///
/// # What it does
/// Walks the tree looking for a split whose child is the leaf for `target`. When found, the whole
/// split node is overwritten by the *other* child, so the removed cell's rectangle is absorbed by
/// the neighbouring subtree and nothing else in the grid has to move.
///
/// # Output
/// `true` when the leaf was found and pruned.
fn prune_leaf(node: &mut Node, target: usize) -> bool {
    let Node::Split(split) = node else {
        return false;
    };

    // `Node::Leaf` is cheap, so a throwaway placeholder is simpler than juggling Options.
    let is_target = |candidate: &Node| matches!(candidate, Node::Leaf { slot } if *slot == target);
    if is_target(&split.first) {
        let sibling = std::mem::replace(&mut *split.second, Node::Leaf { slot: 0 });
        *node = sibling;
        return true;
    }
    if is_target(&split.second) {
        let sibling = std::mem::replace(&mut *split.first, Node::Leaf { slot: 0 });
        *node = sibling;
        return true;
    }

    prune_leaf(&mut split.first, target) || prune_leaf(&mut split.second, target)
}

/// Shift leaf indices above `removed` down by one, keeping them dense after a removal.
fn renumber_leaves(node: &mut Node, removed: usize) {
    match node {
        Node::Leaf { slot } => {
            if *slot > removed {
                *slot -= 1;
            }
        }
        Node::Split(split) => {
            renumber_leaves(&mut split.first, removed);
            renumber_leaves(&mut split.second, removed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The default page used by most of these tests.
    fn a4() -> PageSize {
        PageSize::new(PageFormat::A4, Orientation::Portrait)
    }

    /// Dragging a page edge must turn the preset into a free-form sheet that only moved one side.
    #[test]
    fn moving_a_page_edge_makes_a_free_form_sheet() {
        let page = Page::standard(PageFormat::A4, Orientation::Portrait);
        assert!(!page.is_free_form());
        assert_eq!(page.mm(), (210.0, 297.0));

        let wider = page.moved_edge(PageEdge::Right, 30.0);
        assert!(wider.is_free_form());
        assert_eq!(wider.mm(), (240.0, 297.0));

        // A negative delta shrinks, and the label reports the millimetres the user dragged to.
        let shorter = wider.moved_edge(PageEdge::Bottom, -40.0);
        assert_eq!(shorter.mm(), (240.0, 257.0));
        assert_eq!(shorter.label(), "free form 240 × 257 mm");
    }

    /// Free-form sides are clamped so the grid can never be dragged out of existence or off the map.
    #[test]
    fn free_form_sides_stay_within_the_draggable_range() {
        let page = Page::standard(PageFormat::Square, Orientation::Portrait);
        let tiny = page.moved_edge(PageEdge::Left, -10_000.0);
        assert_eq!(tiny.mm(), (MIN_PAGE_MM, page.mm().1));

        let huge = page.moved_edge(PageEdge::Top, 10_000.0);
        assert_eq!(huge.mm(), (page.mm().0, MAX_PAGE_MM));
    }

    /// A free-form page must export at the same physical size no matter the resolution.
    #[test]
    fn free_form_pages_scale_with_dpi() {
        let page = Page::free_form(200.0, 150.0);
        assert_eq!(page.canvas_px(300), (2362, 1772));
        let (w72, h72) = page.canvas_px(72);
        assert_eq!((w72, h72), (567, 425));
    }

    /// The partition helper must return one slot per weight, inside the input rectangle.
    #[test]
    fn split_bsp_returns_one_slot_per_weight() {
        let (mut rng, _) = make_rng(Some(42));
        let slots = split_bsp(0, 0, 1000, 1000, &[1.0, 1.0, 1.0, 1.0], 10, &mut rng);
        assert_eq!(slots.len(), 4);
        for slot in &slots {
            assert!(slot.w >= 1 && slot.h >= 1);
            assert!(slot.x + slot.w <= 1000 && slot.y + slot.h <= 1000);
        }
        assert!(split_bsp(0, 0, 10, 10, &[], 0, &mut rng).is_empty());
    }

    /// Every slot must stay inside the page and never collapse to zero pixels.
    #[test]
    fn slots_stay_inside_the_page_and_are_non_degenerate() {
        let canvas = a4().canvas_px(300);
        for count in 1..=16 {
            let aspects = vec![1.0; count];
            let (mut rng, _) = make_rng(Some(count as u64));
            let layout = build_layout(&aspects, canvas, 118, 47, &mut rng);
            assert_eq!(layout.len(), count);
            assert_eq!(layout.assignment.len(), count);
            for slot in &layout.slots {
                assert!(slot.w >= 1 && slot.h >= 1);
                assert!(slot.x + slot.w <= canvas.0);
                assert!(slot.y + slot.h <= canvas.1);
            }
        }
    }

    /// The same seed must produce the same grid, and every photo must be used exactly once.
    #[test]
    fn layout_is_deterministic_and_assigns_each_photo_once() {
        let aspects = [0.75_f32, 1.5, 0.66, 1.0, 1.33, 0.5];
        let canvas = PageSize::new(PageFormat::UsLetter, Orientation::Landscape).canvas_px(300);
        let (mut rng_a, _) = make_rng(Some(7));
        let (mut rng_b, _) = make_rng(Some(7));
        let a = build_layout(&aspects, canvas, 118, 47, &mut rng_a);
        let b = build_layout(&aspects, canvas, 118, 47, &mut rng_b);
        assert_eq!(a, b);

        let mut seen = a.assignment.clone();
        seen.sort_unstable();
        assert_eq!(seen, (0..aspects.len()).collect::<Vec<_>>());
    }

    /// Every format/orientation must give the expected pixel size at 300 PPI, and portrait and
    /// landscape must be exact mirror images of each other.
    #[test]
    fn canvas_size_per_format_and_orientation() {
        let expected = [
            (PageFormat::A4, (2480, 3508)),
            (PageFormat::UsLetter, (2550, 3300)),
            (PageFormat::Square, (2480, 2480)),
            (PageFormat::Wide4x3, (2631, 3508)),
            (PageFormat::Wide16x9, (1973, 3508)),
            (PageFormat::Wide21x9, (1503, 3508)),
            (PageFormat::Wide32x9, (987, 3508)),
        ];
        for (format, portrait) in expected {
            let portrait_size = PageSize::new(format, Orientation::Portrait);
            let landscape_size = PageSize::new(format, Orientation::Landscape);
            assert_eq!(
                portrait_size.canvas_px(300),
                portrait,
                "{format:?} portrait"
            );
            assert_eq!(
                landscape_size.canvas_px(300),
                (portrait.1, portrait.0),
                "{format:?} landscape"
            );
            // The long edge is the tall one when portrait, and the wide one when landscape.
            assert_eq!(
                format.portrait_mm().1,
                format.portrait_mm().1.max(format.portrait_mm().0)
            );
        }
    }

    /// The page size must scale linearly with the chosen resolution.
    #[test]
    fn canvas_size_scales_with_dpi() {
        let at_300 = a4().canvas_px(300);
        let at_600 = a4().canvas_px(600);
        let at_150 = a4().canvas_px(150);
        assert_eq!(at_300, (2480, 3508));
        assert_eq!(at_600, (4961, 7016));
        assert_eq!(at_150, (1240, 1754));
    }

    /// Labels and slugs must stay in sync, because the CLI and the log lines rely on both.
    #[test]
    fn format_labels_and_slugs_are_stable() {
        assert_eq!(PageFormat::ALL.len(), 7);
        assert_eq!(PageFormat::UsLetter.label(), "US Letter");
        assert_eq!(PageFormat::UsLetter.slug(), "letter");
        assert_eq!(PageFormat::Wide4x3.label(), "4:3");
        assert_eq!(PageFormat::Wide21x9.slug(), "21x9");
        assert_eq!(PageFormat::Wide32x9.label(), "32:9");
        assert_eq!(
            PageSize::new(PageFormat::Wide16x9, Orientation::Landscape).label(),
            "16:9 Landscape"
        );
        // The shorter side is the margin limit, whichever way the sheet is turned.
        let page = PageSize::new(PageFormat::UsLetter, Orientation::Landscape);
        assert!((page.short_side_mm() - 215.9).abs() < 1e-3);
    }

    /// Adding photos must grow the grid without breaking the tiling or losing assignments.
    #[test]
    fn adding_cells_splits_the_biggest_cell() {
        let canvas = a4().canvas_px(300);
        let (mut rng, _) = make_rng(Some(17));
        let mut layout = build_layout(&[1.0; 3], canvas, 118, 47, &mut rng);
        let before = layout.assignment.clone();
        let biggest = layout.slots.iter().map(|slot| slot.area()).max().unwrap();

        let added = layout.add_cells(3, canvas, 118, 47);
        layout.reflow(canvas, 118, 47);

        assert_eq!(added, 3);
        assert_eq!(layout.len(), 6);
        assert_eq!(layout.assignment.len(), 6);
        assert_eq!(layout.crop.len(), 6);

        // Existing photos kept their cells; the new ones took the next indices.
        assert_eq!(&layout.assignment[..3], &before[..]);
        assert_eq!(&layout.assignment[3..], &[3, 4, 5]);
        // No cell grew: the new photos were carved out of existing space.
        let after_biggest = layout.slots.iter().map(|slot| slot.area()).max().unwrap();
        assert!(after_biggest <= biggest);

        // Still tiled and inside the page.
        for (index, slot) in layout.slots.iter().enumerate() {
            assert!(slot.w >= 1 && slot.h >= 1);
            assert!(slot.x >= 118 && slot.y >= 118);
            assert!(slot.x + slot.w <= canvas.0 - 118);
            assert!(slot.y + slot.h <= canvas.1 - 118);
            for other in &layout.slots[index + 1..] {
                let overlap = slot.x < other.x + other.w
                    && other.x < slot.x + slot.w
                    && slot.y < other.y + other.h
                    && other.y < slot.y + slot.h;
                assert!(!overlap, "{slot:?} overlaps {other:?}");
            }
        }

        // An empty layout cannot be grown: the app rebuilds it instead.
        let mut empty = Layout::default();
        assert_eq!(empty.add_cells(2, canvas, 118, 47), 0);
    }

    /// A layout of n cells must expose exactly n-1 draggable dividers.
    #[test]
    fn there_is_one_divider_per_split() {
        for count in 2..=10 {
            let aspects = vec![1.2_f32; count];
            let (mut rng, _) = make_rng(Some(11));
            let layout = build_layout(&aspects, a4().canvas_px(300), 118, 47, &mut rng);
            let dividers = layout.dividers(a4().canvas_px(300), 118, 47);
            assert_eq!(dividers.len(), count - 1, "count = {count}");

            // Each strip must be a real band: non-empty along its axis and between the two sides.
            for divider in &dividers {
                match divider.axis {
                    Axis::Vertical => {
                        assert!(divider.strip.w >= 1);
                        assert!(divider.strip.w <= 47);
                        assert!(divider.strip.h > 0);
                    }
                    Axis::Horizontal => {
                        assert!(divider.strip.h >= 1);
                        assert!(divider.strip.h <= 47);
                        assert!(divider.strip.w > 0);
                    }
                }
            }
        }
    }

    /// Dragging a divider must resize the two sides and keep the page perfectly tiled.
    #[test]
    fn reflow_after_drag_keeps_the_page_tiled() {
        let canvas = a4().canvas_px(300);
        let aspects = vec![1.0_f32; 6];
        let (mut rng, _) = make_rng(Some(3));
        let mut layout = build_layout(&aspects, canvas, 118, 47, &mut rng);
        let dividers = layout.dividers(canvas, 118, 47);
        let root = dividers.first().unwrap().clone();
        assert!(root.path.is_empty(), "the first divider is the root split");

        for target in [0.25_f32, 0.5, 0.75] {
            layout.set_divider_ratio(&root.path, target);
            layout.reflow(canvas, 118, 47);

            // Everything stays inside the printable area...
            for slot in &layout.slots {
                assert!(slot.x >= 118 && slot.y >= 118);
                assert!(slot.x + slot.w <= canvas.0 - 118);
                assert!(slot.y + slot.h <= canvas.1 - 118);
                assert!(slot.w >= 1 && slot.h >= 1);
            }
            // ...and no two cells overlap.
            for (index, slot) in layout.slots.iter().enumerate() {
                for other in &layout.slots[index + 1..] {
                    assert!(!slot.overlaps(other), "{slot:?} overlaps {other:?}");
                }
            }
            // The applied ratio really moved.
            let applied = layout.divider_ratio(&root.path).unwrap();
            assert!((applied - target).abs() < 1e-6);
        }
    }

    /// A drag must never be able to crush one side of a split.
    #[test]
    fn divider_ratio_is_clamped() {
        let canvas = a4().canvas_px(300);
        let (mut rng, _) = make_rng(Some(5));
        let mut layout = build_layout(&[1.0_f32; 4], canvas, 118, 47, &mut rng);
        let root = layout.dividers(canvas, 118, 47).remove(0);

        let applied = layout.set_divider_ratio(&root.path, -3.0);
        assert!((applied - MIN_RATIO).abs() < 1e-6);

        let applied = layout.set_divider_ratio(&root.path, 9.0);
        assert!((applied - MAX_RATIO).abs() < 1e-6);

        // The same clamps apply to the geometry, not just the stored ratio.
        layout.reflow(canvas, 118, 47);
        let inner = Layout::inner_rect(canvas, 118);
        let available = (inner.w - 47) as f32;
        let widest = layout.slots.iter().map(|slot| slot.w).max().unwrap();
        assert!(widest as f32 <= available * MAX_RATIO + 2.0);
    }

    /// Moving a divider must not change which photo sits in which cell.
    #[test]
    fn reflow_preserves_photo_assignment() {
        let canvas = a4().canvas_px(300);
        let aspects = [0.7_f32, 1.4, 1.0, 0.8, 1.6];
        let (mut rng, _) = make_rng(Some(21));
        let mut layout = build_layout(&aspects, canvas, 118, 47, &mut rng);
        let assignment_before = layout.assignment.clone();
        let crop_before = layout.crop.clone();

        let divider = layout.dividers(canvas, 118, 47).remove(0);
        layout.set_divider_ratio(&divider.path, 0.3);
        layout.reflow(canvas, 118, 47);

        assert_eq!(layout.assignment, assignment_before);
        assert_eq!(layout.crop, crop_before);
    }

    /// An invalid divider path must be ignored instead of panicking.
    #[test]
    fn unknown_divider_paths_are_ignored() {
        let canvas = a4().canvas_px(300);
        let (mut rng, _) = make_rng(Some(2));
        let mut layout = build_layout(&[1.0_f32; 3], canvas, 118, 47, &mut rng);
        let before = layout.slots.clone();

        let applied = layout.set_divider_ratio(&[true, true, true, true], 0.5);
        assert!((applied - 0.5).abs() < 1e-6);
        layout.reflow(canvas, 118, 47);
        assert_eq!(layout.slots, before);
        assert!(layout.divider_ratio(&[true, true, true, true]).is_none());
    }

    /// Swapping is a no-op for identical or out-of-range indices and never panics.
    #[test]
    fn swap_ignores_bad_indices() {
        let mut layout = Layout {
            slots: vec![
                Slot {
                    x: 0,
                    y: 0,
                    w: 10,
                    h: 10
                };
                3
            ],
            assignment: vec![0, 1, 2],
            crop: vec![Crop::centred(); 3],
            tree: None,
        };
        layout.swap(0, 0);
        layout.swap(9, 1);
        assert_eq!(layout.assignment, vec![0, 1, 2]);
        layout.swap(0, 2);
        assert_eq!(layout.assignment, vec![2, 1, 0]);
    }

    /// Rotating must step through four quarter turns and wrap back to upright.
    #[test]
    fn rotation_wraps_after_four_turns() {
        let mut rotation = Rotation::UPRIGHT;
        assert!(rotation.is_upright());
        assert_eq!(rotation.degrees(), 0);
        for (turns, degrees) in [(1, 90), (2, 180), (3, 270), (0, 0)] {
            rotation = rotation.cw();
            assert_eq!(rotation.quarter_turns(), turns);
            assert_eq!(rotation.degrees(), degrees);
        }
        assert_eq!(rotation, Rotation::UPRIGHT);
    }

    /// Right-click cycling test replaced by the free framing API: reset must centre the cell.
    #[test]
    fn crop_reset_and_clamp() {
        let mut layout = Layout {
            slots: vec![Slot {
                x: 0,
                y: 0,
                w: 10,
                h: 10,
            }],
            assignment: vec![0],
            crop: vec![Crop::centred()],
            tree: None,
        };

        let mut crop = layout.crop[0];
        crop.set_zoom(99.0);
        assert!((crop.zoom - Crop::MAX_ZOOM).abs() < 1e-6);
        crop.set_zoom(0.1);
        assert!((crop.zoom - 1.0).abs() < 1e-6);
        crop.pan = (-9.0, 9.0);

        layout.set_crop(0, crop);
        assert_eq!(layout.crop[0].pan, (-9.0, 9.0));
        layout.reset_crop(0);
        assert_eq!(layout.crop[0], Crop::centred());
    }

    /// Deleting a photo must shrink the grid by one cell and keep everything tiled.
    #[test]
    fn removing_a_cell_keeps_the_page_tiled() {
        let canvas = a4().canvas_px(300);
        for removed in 0..6 {
            let (mut rng, _) = make_rng(Some(31));
            let mut layout = build_layout(&[1.0; 6], canvas, 118, 47, &mut rng);
            let removed_photo = layout.remove_slot(removed).unwrap();
            layout.reflow(canvas, 118, 47);

            assert_eq!(layout.len(), 5, "removed {removed}");
            assert_eq!(layout.assignment.len(), 5);
            assert_eq!(layout.crop.len(), 5);

            // Photo numbering must stay dense after the removal, because the GUI's photo list
            // shrinks by the same index.
            let mut photos = layout.assignment.clone();
            photos.sort_unstable();
            assert_eq!(photos, (0..5).collect::<Vec<_>>(), "removed {removed}");
            assert!(removed_photo < 6);

            // Still inside the page and never overlapping.
            for (index, slot) in layout.slots.iter().enumerate() {
                assert!(slot.w >= 1 && slot.h >= 1);
                assert!(slot.x >= 118 && slot.y >= 118);
                assert!(slot.x + slot.w <= canvas.0 - 118);
                assert!(slot.y + slot.h <= canvas.1 - 118);
                for other in &layout.slots[index + 1..] {
                    let overlap = slot.x < other.x + other.w
                        && other.x < slot.x + slot.w
                        && slot.y < other.y + other.h
                        && other.y < slot.y + slot.h;
                    assert!(!overlap, "{slot:?} overlaps {other:?}");
                }
            }
        }
    }

    /// The last cell must not be removable: a collage with no photos is not a collage.
    #[test]
    fn removing_the_only_cell_is_refused() {
        let canvas = a4().canvas_px(300);
        let (mut rng, _) = make_rng(Some(4));
        let mut layout = build_layout(&[1.0], canvas, 118, 47, &mut rng);
        assert!(layout.remove_slot(0).is_none());
        assert_eq!(layout.len(), 1);
        // Out-of-range indices are ignored too.
        assert!(layout.remove_slot(7).is_none());
    }

    /// A layout the splitter produced always validates against its own canvas.
    #[test]
    fn generated_layouts_validate() {
        for seed in [1u64, 7, 4212] {
            for count in 1..=12 {
                let options = crate::CollageOptions {
                    seed: Some(seed),
                    ..Default::default()
                };
                let aspects: Vec<f32> = (0..count).map(|index| 1.0 + index as f32 * 0.1).collect();
                let (layout, _) =
                    crate::compute_layout(&options, &aspects).unwrap_or_else(|error| {
                        panic!("{count} photos, seed {seed}: {}", error.message)
                    });
                let canvas = options.canvas_px();
                layout
                    .validate_against(canvas, count)
                    .unwrap_or_else(|error| panic!("{count} photos, seed {seed}: {error}"));
            }
        }
    }

    /// A cell larger than the page is refused: that is the shape a malicious `layout` uses.
    #[test]
    fn a_cell_bigger_than_the_page_is_refused() {
        let canvas = a4().canvas_px(300);
        let layout = Layout {
            slots: vec![Slot {
                x: 0,
                y: 0,
                w: u32::MAX,
                h: u32::MAX,
            }],
            assignment: vec![0],
            crop: vec![Crop::centred()],
            tree: None,
        };
        let error = layout
            .validate_against(canvas, 1)
            .expect_err("a 4-billion-pixel cell must be refused");
        assert!(error.contains("outside the"), "{error}");
    }

    /// Zero-sized cells, unknown photos and out-of-range framing are refused too.
    #[test]
    fn malformed_layouts_are_refused() {
        let canvas = a4().canvas_px(300);
        let good = Slot {
            x: 118,
            y: 118,
            w: 100,
            h: 100,
        };

        let empty = Layout::default();
        assert!(
            empty
                .validate_against(canvas, 1)
                .unwrap_err()
                .contains("no cells")
        );

        let mismatched = Layout {
            slots: vec![good],
            assignment: vec![0, 1],
            crop: vec![Crop::centred()],
            tree: None,
        };
        assert!(
            mismatched
                .validate_against(canvas, 2)
                .unwrap_err()
                .contains("inconsistent")
        );

        let missing_photo = Layout {
            slots: vec![good],
            assignment: vec![3],
            crop: vec![Crop::centred()],
            tree: None,
        };
        assert!(
            missing_photo
                .validate_against(canvas, 1)
                .unwrap_err()
                .contains("refers to photo 3")
        );

        let flat = Layout {
            slots: vec![Slot { w: 0, ..good }],
            assignment: vec![0],
            crop: vec![Crop::centred()],
            tree: None,
        };
        assert!(
            flat.validate_against(canvas, 1)
                .unwrap_err()
                .contains("at least 1")
        );

        let over_zoomed = Layout {
            slots: vec![good],
            assignment: vec![0],
            crop: vec![Crop {
                zoom: 50.0,
                pan: (0.5, 0.5),
            }],
            tree: None,
        };
        assert!(
            over_zoomed
                .validate_against(canvas, 1)
                .unwrap_err()
                .contains("zoom")
        );

        let off_pan = Layout {
            slots: vec![good],
            assignment: vec![0],
            crop: vec![Crop {
                zoom: 1.0,
                pan: (9.0, 0.5),
            }],
            tree: None,
        };
        assert!(
            off_pan
                .validate_against(canvas, 1)
                .unwrap_err()
                .contains("pan")
        );
    }
}
