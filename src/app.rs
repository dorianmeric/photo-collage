//!
//! Design notes that are easy to miss when reading the code:
//!
//! * Loading and exporting run on worker threads and stream [`LoadMsg`]/[`ExportMsg`] back over a
//!   channel. The UI polls them every frame, so the window keeps repainting and the user sees
//!   progress instead of a frozen app.
//! * A drag does not touch the layout until the mouse button is released. While the finger is
//!   down, [`CollageApp::preview_photo_index`] *pretends* the swap already happened, which is what
//!   gives the "see the result before you commit" behaviour.
//! * Anything the user applies to a *photo* lives on the photo ([`PhotoItem`]): today that is the
//!   rotation, which is why it survives New Layout, page resizes and swaps. Anything applied to a
//!   *cell* lives in [`grid::Layout`] (`crop`): zoom and pan, so a swap keeps each cell's framing.
//! * Everything the user might need to know ends up in three places: the status bar (one line +
//!   hint), the activity log panel (full history) and stderr (when `-v` is passed).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use image::GenericImageView;
use log::{debug, error, info, trace, warn};
use rayon::prelude::*;

use crate::cli::Config;
use crate::grid::{
    self, Axis, Crop, Divider, Layout, MAX_DPI, MIN_DPI, Orientation, Page, PageEdge, PageFormat,
    Rotation,
};
use crate::logging::{self, Entry, LogStore};
use crate::render::{self, PageBorder};

/// Height of the blue band painted along a page edge while it is hovered or dragged.
const PAGE_EDGE_BAND: f32 = 4.0;

/// How close (in screen pixels) the cursor has to be to a page edge to grab it.
const PAGE_EDGE_GRAB: f32 = 7.0;

/// Which page edge, if any, the cursor is close enough to grab.
///
/// # What it does
/// Measures the distance from the pointer to each of the four edges (positive inside the sheet,
/// negative just outside it) and returns the nearest one that is within [`PAGE_EDGE_GRAB`]. Near a
/// corner the closer edge wins, which is what makes the handles feel like ordinary window borders.
///
/// # How to use
/// ```ignore
/// let edge = hovered_page_edge(page_rect, ui.ctx().pointer_latest_pos()?);
/// ```
///
/// # Output
/// The edge under the cursor, or `None` when the pointer is away from the sheet's outline.
fn hovered_page_edge(page: egui::Rect, pointer: egui::Pos2) -> Option<PageEdge> {
    if !page.expand(PAGE_EDGE_GRAB).contains(pointer) {
        return None;
    }
    let mut best: Option<(f32, PageEdge)> = None;
    for edge in PageEdge::ALL {
        let distance = match edge {
            PageEdge::Left => pointer.x - page.left(),
            PageEdge::Right => page.right() - pointer.x,
            PageEdge::Top => pointer.y - page.top(),
            PageEdge::Bottom => page.bottom() - pointer.y,
        };
        if distance.abs() <= PAGE_EDGE_GRAB && best.is_none_or(|(closest, _)| distance < closest) {
            best = Some((distance, edge));
        }
    }
    best.map(|(_, edge)| edge)
}

/// Page shadow/dark backing behind the sheet.
const BACKDROP: egui::Color32 = egui::Color32::from_rgb(28, 28, 30);
/// Selection outline and drag source outline.
const ACCENT: egui::Color32 = egui::Color32::from_rgb(0, 168, 255);
/// The cell a drag would drop into.
const DROP_GREEN: egui::Color32 = egui::Color32::from_rgb(80, 220, 130);
/// A border (gutter) under the pointer: light blue, so it reads as "this one will move".
const DIVIDER_HOVER: egui::Color32 = egui::Color32::from_rgb(140, 200, 255);
/// A border that is actively being dragged: a deeper blue, so the hover state stays distinguishable.
const DIVIDER_DRAG: egui::Color32 = egui::Color32::from_rgb(70, 150, 255);
/// Extra grab room either side of a border, in screen points.
///
/// With a zero gap there is no gutter strip at all, so without this the border would be impossible
/// to grab (and impossible to see). The band is also what gets painted when the gap is zero.
const DIVIDER_GRAB_PAD: f32 = 4.0;

/// Prefix of the export names this app invents (`Collage-20260101-120000.jpg`).
///
/// A remembered name that starts with this is treated as ours and gets a fresh timestamp on the
/// next **Export…**; anything else is a name the user chose and is offered back unchanged.
const GENERATED_NAME_PREFIX: &str = "Collage-";

/// Success text.
const OK_GREEN: egui::Color32 = egui::Color32::from_rgb(120, 220, 150);
/// Warning text.
const WARN_YELLOW: egui::Color32 = egui::Color32::from_rgb(235, 190, 80);
/// Error text.
const ERROR_RED: egui::Color32 = egui::Color32::from_rgb(240, 110, 110);
/// Secondary/annotation text.
const MUTED: egui::Color32 = egui::Color32::from_rgb(155, 155, 162);
/// Longest edge of the preview texture. Big enough to look sharp on a 4K screen, small enough to
/// keep 12 textures in memory.
const PREVIEW_MAX_EDGE: u32 = 1200;
/// Above this resolution the toolbar starts advising against it: the page alone is ~105 MB at
/// 600 ppi, and the tiles roughly double that while rendering.
const WARN_DPI: u32 = 600;

/// One photo as the GUI knows it: where it came from, its preview texture, its shape and how far the
/// user has turned it.
struct PhotoItem {
    path: PathBuf,
    texture: egui::TextureHandle,
    /// width / height of the *oriented* image, used for aspect matching and the preview crop.
    aspect: f32,
    /// Clockwise quarter turns applied in the preview and the export. Lives here, on the photo,
    /// rather than on the cell: re-rolling the grid or moving the photo keeps its orientation.
    rotation: Rotation,
}

/// A drag in progress: which cell was grabbed, and which cell is currently underneath the cursor.
#[derive(Clone, Copy, Debug)]
struct DragState {
    source: usize,
    /// Cell the cursor is over right now, if it is a *different* cell. `None` means "dropped
    /// outside" and the release will cancel instead of swapping.
    target: Option<usize>,
}

/// A divider (border) drag in progress: which split is being moved and how far.
#[derive(Clone, Debug)]
struct ResizeState {
    /// Path to the split inside the layout tree (see [`grid::Divider::path`]).
    path: Vec<bool>,
    /// Direction of the gutter: drives the cursor and which pointer axis is read.
    axis: Axis,
    /// Rectangle the split divides, in canvas pixels. Stable for the whole drag, because only this
    /// split's own ratio changes (its ancestors are untouched).
    area: grid::Slot,
    /// Gutter width in canvas pixels, so the border stays centred under the cursor.
    gutter_px: u32,
    /// Ratio before the drag, restored if the drag is aborted (Escape or focus loss).
    original_ratio: f32,
    /// Ratio currently applied, used for the release message.
    applied_ratio: f32,
}

/// A page-edge drag in progress: which edge of the sheet is moving, and where it started.
///
/// The display scale is frozen for the whole drag (`scale`), so the edge stays glued to the cursor
/// even though a bigger page would normally be fitted smaller. On release the page re-fits.
#[derive(Clone, Copy, Debug)]
struct PageDrag {
    /// The edge being dragged.
    edge: PageEdge,
    /// Screen coordinate of the *opposite* edge at drag start; the anchor the page grows from.
    anchor: f32,
    /// The page rectangle at drag start, used to keep the page centred on its other axis.
    start_rect: egui::Rect,
    /// Screen pixels per canvas pixel, frozen at drag start.
    scale: f32,
    /// The page as it was when the drag started, restored if the drag is aborted.
    start_page: Page,
}

/// A framing gesture in progress: zooming with a corner handle, or panning the photo itself.
#[derive(Clone, Copy, Debug)]
struct CropDrag {
    /// Cell being re-framed.
    slot: usize,
    /// What the gesture does.
    kind: CropDragKind,
}

/// Which framing gesture is running, plus the state that makes it relative to where it started.
#[derive(Clone, Copy, Debug)]
enum CropDragKind {
    /// Dragging the magnifier button: vertical pointer travel drives the zoom.
    IconZoom {
        start_zoom: f32,
        start_pointer: egui::Pos2,
        start_crop: Crop,
    },
    /// Dragging the move button: pan follows the pointer, limited to the available slack.
    Pan {
        start_pointer: egui::Pos2,
        start_pan: (f32, f32),
        /// Remaining slack per axis, in screen pixels (0 means that axis cannot move).
        slack_screen: (f32, f32),
        /// Framing before the gesture, restored if it is aborted.
        start_crop: Crop,
    },
}

/// A pending export that collided with a file that already exists.
///
/// Holds both the path the user asked for and the suffixed alternative we would use for "use a new
/// name", so the dialog can show exactly what will happen before anything is written.
#[derive(Clone, Debug)]
struct ExportConflict {
    /// Where the user wanted to write (and would overwrite).
    requested: PathBuf,
    /// Free name to use instead, e.g. `collage_2.jpg`.
    alternative: PathBuf,
}

/// Which way the user resolved an export conflict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConflictChoice {
    /// Replace the existing file.
    Overwrite,
    /// Write to the suffixed name instead.
    UseNewName,
    /// Do nothing.
    Cancel,
}

/// The four action buttons drawn over the hovered photo.
///
/// Order matters: `buttons[0]` is swap, `buttons[1]` is zoom, `buttons[2]` is move,
/// `buttons[3]` is rotate.
#[derive(Clone, Copy, Debug)]
struct IconStrip {
    /// Cell the buttons belong to.
    slot: usize,
    /// Button rectangles in screen space, in display order.
    buttons: [egui::Rect; 4],
    /// Which button the pointer is over, if any (for the highlight).
    hovered: Option<usize>,
}

/// Corner radius of the empty-state drop zone.
const DROP_ZONE_RADIUS: f32 = 18.0;

/// Where the empty-state drop zone sits: centred on the canvas, sized relative to it.
///
/// # What it does
/// Keeps the dashed rectangle proportional to the window (so it looks right small and large) and
/// clamps it so it never outgrows the available space.
///
/// # How to use
/// ```ignore
/// let zone = drop_zone_rect(canvas_rect);
/// ```
///
/// # Output
/// A centred rectangle of roughly 45% × 26% of the canvas, at least 220 × 120 px.
fn drop_zone_rect(canvas: egui::Rect) -> egui::Rect {
    let width = (canvas.width() * 0.45).clamp(220.0, 460.0);
    let height = (width * 0.46).clamp(120.0, 240.0);
    egui::Rect::from_center_size(canvas.center(), egui::vec2(width, height))
}

/// Draw a dotted rounded rectangle.
///
/// # What it does
/// Walks the rounded perimeter (four corner arcs plus the straight edges) and emits short dashes,
/// so the border reads as "drop something here" instead of a hard frame. `dash` and `gap` are in
/// points along the path.
///
/// # How to use
/// ```ignore
/// paint_dashed_round_rect(painter, zone, 18.0, Stroke::new(2.0, Color32::GRAY), 7.0, 6.0);
/// ```
///
/// # Output
/// Paints the dashes; nothing is filled.
fn paint_dashed_round_rect(
    painter: &egui::Painter,
    rect: egui::Rect,
    radius: f32,
    stroke: egui::Stroke,
    dash: f32,
    gap: f32,
) {
    let period = (dash + gap).max(1.0);
    let path = rounded_perimeter(rect, radius, 8);
    let mut travelled = 0.0;

    for pair in path.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        let segment = to - from;
        let length = segment.length();
        if length <= f32::EPSILON {
            continue;
        }
        let direction = segment / length;
        let mut along = 0.0;
        while along < length {
            let phase = (travelled + along) % period;
            if phase < dash {
                let piece = (dash - phase).min(length - along);
                painter.line_segment(
                    [from + direction * along, from + direction * (along + piece)],
                    stroke,
                );
                along += piece.max(0.1);
            } else {
                along += (period - phase).max(0.1);
            }
        }
        travelled += length;
    }
}

/// Sample the outline of a rounded rectangle into a closed polyline.
///
/// # What it does
/// Emits the four corner arcs (with `corner_steps` segments each) in clockwise order, starting at
/// the top-right corner, so [`paint_dashed_round_rect`] can walk it as one continuous path.
///
/// # Output
/// Points in screen space; the last point equals the first to close the loop.
fn rounded_perimeter(rect: egui::Rect, radius: f32, corner_steps: usize) -> Vec<egui::Pos2> {
    let r = radius
        .min(rect.width() / 2.0)
        .min(rect.height() / 2.0)
        .max(0.0);
    let corners = [
        (egui::pos2(rect.right() - r, rect.top() + r), -90.0_f32),
        (egui::pos2(rect.right() - r, rect.bottom() - r), 0.0),
        (egui::pos2(rect.left() + r, rect.bottom() - r), 90.0),
        (egui::pos2(rect.left() + r, rect.top() + r), 180.0),
    ];

    let mut points = Vec::with_capacity(4 * (corner_steps + 1) + 1);
    for (centre, start_degrees) in corners {
        for step in 0..=corner_steps {
            let angle = (start_degrees + 90.0 * step as f32 / corner_steps as f32).to_radians();
            points.push(egui::pos2(
                centre.x + r * angle.cos(),
                centre.y + r * angle.sin(),
            ));
        }
    }
    if let Some(first) = points.first().copied() {
        points.push(first);
    }
    points
}

/// Icon button size in points (the square the glyph is drawn in).
const ICON_SIZE: f32 = 22.0;
/// Gap between the buttons.
const ICON_GAP: f32 = 6.0;
/// Padding around the buttons inside their strip.
const ICON_PAD: f32 = 4.0;

/// Severity of the one-line status message.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Severity {
    Info,
    Success,
    Warning,
    Error,
}

/// The one-line status message plus an optional "how to fix it" hint.
#[derive(Clone, Debug)]
struct Status {
    severity: Severity,
    text: String,
    hint: Option<String>,
}

impl Status {
    /// Neutral, in-progress or instructional message.
    fn info(text: impl Into<String>) -> Self {
        Self {
            severity: Severity::Info,
            text: text.into(),
            hint: None,
        }
    }

    /// Something the user asked for worked.
    fn success(text: impl Into<String>) -> Self {
        Self {
            severity: Severity::Success,
            text: text.into(),
            hint: None,
        }
    }

    /// Recoverable problem: the app keeps going, but the user should know.
    fn warning(text: impl Into<String>) -> Self {
        Self {
            severity: Severity::Warning,
            text: text.into(),
            hint: None,
        }
    }

    /// Hard failure with advice attached.
    fn error(text: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            severity: Severity::Error,
            text: text.into(),
            hint: Some(hint.into()),
        }
    }

    /// Attach (or replace) the hint line.
    fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

/// Message from the photo-loading thread.
enum LoadMsg {
    /// One photo decoded successfully and ready to become a texture.
    Item {
        /// Position in the original argument list. Decoding is parallel, so this is what keeps
        /// `photos` in the order the user gave them (and therefore `--seed` reproducible).
        index: usize,
        path: PathBuf,
        aspect: f32,
        image: egui::ColorImage,
    },
    /// One photo could not be read; `reason` is user-facing.
    Failed { path: PathBuf, reason: String },
    /// All photos have been attempted; carries the final tally.
    Finished { ok: usize, failed: usize },
}

/// Message from the export thread.
enum ExportMsg {
    /// A tile finished rendering (`done` of `total`).
    Progress { done: usize, total: usize },
    /// Page written to disk.
    Finished {
        bytes: u64,
        elapsed: Duration,
        failures: Vec<String>,
    },
    /// Page could not be written at all.
    Failed { reason: String },
}

/// Background work currently in flight. Exactly one job can run at a time.
enum Job {
    Loading {
        rx: Receiver<LoadMsg>,
        done: usize,
        total: usize,
        failed: usize,
        /// `true` when the photos are being *added* to an existing collage (file drop) instead of
        /// replacing the whole set (the "Select Photos" dialog).
        append: bool,
    },
    Exporting {
        rx: Receiver<ExportMsg>,
        done: usize,
        total: usize,
        path: PathBuf,
    },
}

impl Job {
    /// Short caption for the busy overlay.
    fn label(&self) -> &'static str {
        match self {
            Self::Loading { .. } => "Reading photos",
            Self::Exporting { .. } => "Rendering the page",
        }
    }

    /// Completion fraction in `0.0..=1.0`.
    fn progress(&self) -> f32 {
        let (done, total) = match self {
            Self::Loading { done, total, .. } | Self::Exporting { done, total, .. } => {
                (*done, *total)
            }
        };
        if total == 0 {
            0.0
        } else {
            (done as f32 / total as f32).clamp(0.0, 1.0)
        }
    }

    /// One line of detail under the progress bar (counts, destination, failures).
    fn detail(&self) -> String {
        match self {
            Self::Loading {
                done,
                total,
                failed,
                ..
            } => {
                if *failed == 0 {
                    format!("{done} of {total}")
                } else {
                    format!("{done} of {total} · {failed} unreadable")
                }
            }
            Self::Exporting {
                done, total, path, ..
            } => format!("{done} of {total} cells → {}", path.display()),
        }
    }
}

/// The application state.
pub struct CollageApp {
    /// Loaded photos in argument order. Empty until a load finishes.
    photos: Vec<PhotoItem>,
    /// Photos decoded by the current load, tagged with their argument index so they can be sorted
    /// back into the order the user gave them.
    incoming: Vec<(usize, PhotoItem)>,
    /// Current grid + assignment + crop anchors.
    layout: Layout,
    /// Sheet format (A4, US Letter, Square, or the 4:3 / 16:9 / 21:9 / 32:9 screen ratios).
    format: PageFormat,
    /// Sheet size in millimetres once the user has dragged a page edge. `None` means "use the
    /// preset"; picking a format or orientation in the toolbar clears it again.
    free_form: Option<(f32, f32)>,
    /// Colour of the page behind the photos (the gutters and margin).
    border: PageBorder,
    /// Portrait or landscape.
    orientation: Orientation,
    /// Page margin in millimetres.
    margin_mm: f32,
    /// Gap between cells in millimetres.
    gap_mm: f32,
    /// Print resolution.
    dpi: u32,
    /// Seed for the *next* layout (`None` = draw a fresh random one).
    seed: Option<u64>,
    /// Seed used by the layout currently on screen, shown in the toolbar and logged so the grid
    /// can be reproduced with `--seed`.
    last_seed: Option<u64>,
    /// First cell of a click-to-swap, or `None`.
    selection: Option<usize>,
    /// Active drag, or `None`.
    /// Active drag of a *photo* between cells, or `None`.
    drag: Option<DragState>,
    /// Active drag of a *divider* (border) between two cells, or `None`.
    resize: Option<ResizeState>,
    /// Active drag of a *page edge* (which turns the page free-form), or `None`.
    page_drag: Option<PageDrag>,
    /// Active pan/zoom of a photo inside its cell, or `None`.
    crop_drag: Option<CropDrag>,
    /// Export waiting on an overwrite decision, or `None`.
    export_conflict: Option<ExportConflict>,
    /// One-line status for the status bar.
    status: Status,
    /// Background job in flight, if any.
    job: Option<Job>,
    /// Where the next export goes (`--output`, or wherever the user last saved).
    output_path: Option<PathBuf>,
    /// Reasons collected while loading, summarised when the load finishes.
    failed_photos: Vec<String>,
    /// Shared log ring buffer (also written by the logger).
    logs: Arc<LogStore>,
    /// Revision of the buffer that `log_snapshot` reflects.
    log_revision: u64,
    /// Cached copy of the log for painting (refreshed only when the revision changes).
    log_snapshot: Vec<Entry>,
    /// Cache of the page rectangle + scale last reported at trace level, so scale changes are
    /// logged once instead of every frame.
    last_page_debug: Option<(egui::Rect, f32)>,
    /// Whether the activity log panel is open.
    show_log: bool,
    /// When true the log panel hides Info/Debug/Trace lines.
    log_errors_only: bool,
}

impl CollageApp {
    /// Create the app from a validated [`Config`], wiring up the log buffer.
    ///
    /// # What it does
    /// Seeds every field from the CLI, switches to the dark theme (photos look better on it), and
    /// immediately starts loading the photos passed on the command line.
    ///
    /// # How to use
    /// ```ignore
    /// eframe::run_native("app", options, Box::new(move |cc| Ok(Box::new(CollageApp::new(cc, config, logs)))))
    /// ```
    ///
    /// # Output
    /// A ready-to-paint `CollageApp`; no I/O happens synchronously (loading is on a worker thread).
    pub fn new(cc: &eframe::CreationContext, config: Config, logs: Arc<LogStore>) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        // Teaches egui to turn the `bytes://*.svg` icon assets into textures; without it the
        // action buttons would paint nothing at all.
        egui_extras::install_image_loaders(&cc.egui_ctx);

        let mut status = if config.photos.is_empty() {
            Status::info("Select 6–12 photos to begin, then hover a photo for its action buttons.")
                .with_hint("⇄ swaps two photos, the magnifier zooms, the arrows move the photo, ↻ turns it 90°.")
        } else {
            Status::info(format!("Loading {} photo(s) …", config.photos.len()))
        };

        // A high `--dpi` is legitimate but expensive; say so instead of letting the user wonder why
        // the export takes a minute.
        if config.dpi > WARN_DPI {
            let (width, height) = config.canvas_px();
            status = Status::warning(format!(
                "{} ppi means a {width}×{height} px page ({:.0} MB per page in memory).",
                config.dpi,
                page_memory_mb(width, height)
            ))
            .with_hint(
                "300 ppi is print quality for A4; go higher only for large-format printing.",
            );
        }

        let mut app = Self {
            photos: Vec::new(),
            incoming: Vec::new(),
            layout: Layout::default(),
            orientation: config.orientation,
            format: config.format,
            free_form: None,
            border: config.border,
            margin_mm: config.margin_mm,
            gap_mm: config.gap_mm,
            dpi: config.dpi,
            seed: config.seed,
            last_seed: config.seed,
            selection: None,
            drag: None,
            resize: None,
            page_drag: None,
            crop_drag: None,
            export_conflict: None,
            status,
            job: None,
            output_path: config.output.clone(),
            failed_photos: Vec::new(),
            logs,
            log_revision: 0,
            log_snapshot: Vec::new(),
            last_page_debug: None,
            show_log: config.dpi > WARN_DPI,
            log_errors_only: false,
        };

        if !config.photos.is_empty() {
            app.start_load(&cc.egui_ctx, config.photos, false);
        }
        info!(
            "ready: {} on a {} page ({} PPI, margin {} mm, gap {} mm)",
            app.page().label(),
            app.border.label().to_lowercase(),
            app.dpi,
            app.margin_mm,
            app.gap_mm
        );
        app
    }

    // ---------------------------------------------------------------- geometry helpers

    /// Preview colour of the page behind the photos.
    fn border_color(&self) -> egui::Color32 {
        let [red, green, blue] = self.border.rgb();
        egui::Color32::from_rgb(red, green, blue)
    }

    /// The page currently configured: the preset, or the size the user dragged to.
    fn page(&self) -> Page {
        match self.free_form {
            Some((width_mm, height_mm)) => Page::free_form(width_mm, height_mm),
            None => Page::standard(self.format, self.orientation),
        }
    }

    /// Export canvas size in pixels for the current page and DPI.
    fn canvas_px(&self) -> (u32, u32) {
        self.page().canvas_px(self.dpi)
    }

    /// Page margin in pixels at the current DPI.
    fn margin_px(&self) -> u32 {
        grid::mm_to_px(self.margin_mm, self.dpi)
    }

    /// Gap between cells in pixels at the current DPI.
    fn gutter_px(&self) -> u32 {
        grid::mm_to_px(self.gap_mm, self.dpi)
    }

    /// Paths of the loaded photos plus their rotations, in load order (the indexing the layout
    /// refers to). Rotation travels with the photo, so the exporter sees the same angle as the
    /// preview.
    fn photo_refs(&self) -> Vec<render::PhotoRef> {
        self.photos
            .iter()
            .map(|photo| render::PhotoRef {
                path: photo.path.clone(),
                rotation: photo.rotation,
            })
            .collect()
    }

    /// Which photo to draw in a cell, *including* the uncommitted drag preview.
    ///
    /// # What it does
    /// If a drag is hovering over another cell, reports the swapped photo for both the source and
    /// the hovered cell — so the user sees the result of the swap before releasing the mouse. The
    /// layout itself is only mutated on release (see [`Self::update_drag`]).
    ///
    /// # How to use
    /// Every paint of the grid goes through this instead of `layout.photo_for_slot`.
    ///
    /// # Output
    /// A valid index into `self.photos`.
    fn preview_photo_index(&self, slot: usize) -> usize {
        // `min` is a belt-and-braces guard: painting indexes `photos` unconditionally.
        let last_valid = self.photos.len().saturating_sub(1);
        if let Some(drag) = &self.drag
            && let Some(target) = drag.target
        {
            if slot == drag.source {
                return self.layout.photo_for_slot(target).min(last_valid);
            }
            if slot == target {
                return self.layout.photo_for_slot(drag.source).min(last_valid);
            }
        }
        self.layout.photo_for_slot(slot).min(last_valid)
    }

    // ---------------------------------------------------------------- background work

    /// Kick off a background load of `paths`.
    ///
    /// # What it does
    /// Spawns a named worker thread that decodes every photo in parallel (rayon), applies EXIF
    /// orientation, makes a bounded-size preview and streams the results back as [`LoadMsg`]s.
    /// Texts can only be created on the UI thread, so the worker ships raw pixels.
    ///
    /// # How to use
    /// Called by [`Self::pick_photos`] and from [`Self::new`] for CLI-supplied photos.
    ///
    /// # Output
    /// Sets `self.job` to a loading job; results arrive in [`Self::poll_jobs`].
    fn start_load(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>, append: bool) {
        if self.job.is_some() {
            self.status = Status::warning("Still busy — wait for the current job to finish.");
            return;
        }
        if paths.is_empty() {
            self.status = Status::info("No photos selected — nothing changed.");
            return;
        }

        let total = paths.len();
        info!("loading {total} photo(s)");
        let (tx, rx) = channel();
        let worker_ctx = ctx.clone();
        let spawn = std::thread::Builder::new()
            .name("photo-loader".to_string())
            .spawn(move || {
                // `Sender` is shared by the rayon workers through a mutex so sends stay ordered.
                let tx = Mutex::new(tx);
                let ok = AtomicUsize::new(0);
                let failed = AtomicUsize::new(0);

                paths.par_iter().enumerate().for_each(|(index, path)| {
                    let result = decode_preview(path);
                    let sender = tx.lock().expect("loader channel poisoned");
                    match result {
                        Ok((aspect, image)) => {
                            ok.fetch_add(1, Ordering::Relaxed);
                            let _ = sender.send(LoadMsg::Item {
                                index,
                                path: path.clone(),
                                aspect,
                                image,
                            });
                        }
                        Err(reason) => {
                            failed.fetch_add(1, Ordering::Relaxed);
                            let _ = sender.send(LoadMsg::Failed {
                                path: path.clone(),
                                reason,
                            });
                        }
                    }
                    drop(sender); // release the mutex before asking for a repaint
                    worker_ctx.request_repaint();
                });

                let _ = tx
                    .lock()
                    .expect("loader channel poisoned")
                    .send(LoadMsg::Finished {
                        ok: ok.into_inner(),
                        failed: failed.into_inner(),
                    });
                worker_ctx.request_repaint();
            });

        match spawn {
            Ok(_) => {
                self.failed_photos.clear();
                self.job = Some(Job::Loading {
                    rx,
                    done: 0,
                    total,
                    failed: 0,
                    append,
                });
                self.status = Status::info(format!(
                    "{} {total} photo(s) …",
                    if append { "Adding" } else { "Reading" }
                ))
                .with_hint("Large files take a moment; the window stays responsive.");
            }
            Err(err) => {
                self.report_error("Cannot start the photo reader", &err.to_string());
            }
        }
    }

    /// Kick off a background export of the current layout to `path`.
    ///
    /// # What it does
    /// Snapshots the layout into [`render::TileJob`]s, then renders and saves on a worker thread.
    /// Because the snapshot is taken up front, changing the layout while the export runs cannot
    /// corrupt the file.
    ///
    /// # How to use
    /// [`Self::export_clicked`] calls this with the preset path; [`Self::pick_output_and_export`]
    /// calls it after the save dialog.
    ///
    /// # Output
    /// Sets `self.job` to an exporting job; completion updates the status bar and the log.
    #[allow(dead_code)] // convenience wrapper; every UI path wants the overwrite question
    fn start_export(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.start_export_with(ctx, path, false);
    }

    /// Start an export, optionally asking first when the destination already exists.
    ///
    /// # What it does
    /// Same as [`Self::start_export`], plus the overwrite question: with `ask_on_conflict` the
    /// caller promises that nothing has asked the user yet (the preset `--output` path, or a repeat
    /// press of the Export button), so an existing file opens the overwrite dialog instead of being
    /// replaced silently. Paths that came from the native save dialog pass `false`, because that
    /// dialog already asked.
    ///
    /// # How to use
    /// ```ignore
    /// self.start_export_with(ctx, path, true);  // preset target
    /// self.start_export_with(ctx, path, false); // just picked in the save dialog
    /// ```
    ///
    /// # Output
    /// Either sets `export_conflict` (dialog) or starts the export job.
    fn start_export_with(&mut self, ctx: &egui::Context, path: PathBuf, ask_on_conflict: bool) {
        if self.job.is_some() {
            self.status = Status::warning("Still busy — wait for the current job to finish.");
            return;
        }
        if self.layout.is_empty() || self.photos.is_empty() {
            self.status = Status::warning("Nothing to export yet — load some photos first.")
                .with_hint("Click 'Select Photos', then 'Export'.");
            return;
        }

        if ask_on_conflict && path.exists() {
            let alternative = unique_sibling(&path);
            info!(
                "{} already exists; asking whether to overwrite or use {}",
                path.display(),
                alternative.display()
            );
            self.status = Status::warning(format!(
                "{} already exists — waiting for your choice.",
                path.file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_default()
            ));
            self.export_conflict = Some(ExportConflict {
                requested: path,
                alternative,
            });
            return;
        }

        self.spawn_export(ctx, path);
    }

    /// Draw the overwrite dialog and apply the user's answer.
    ///
    /// # What it does
    /// Presents a modal with the conflicting path, an **Overwrite** button, a **Use a new name**
    /// button that shows the suffixed name it would use (e.g. `collage_2.jpg`) and a **Cancel**
    /// button. Choosing either export option closes the dialog and starts the export to the chosen
    /// path; cancelling writes nothing.
    ///
    /// # How to use
    /// Called once per frame from [`eframe::App::ui`]; a no-op when there is no conflict pending.
    ///
    /// # Output
    /// May start an export job and update `output_path`/`status`.
    fn export_conflict_modal(&mut self, ctx: &egui::Context) {
        let Some(conflict) = self.export_conflict.clone() else {
            return;
        };

        let mut choice = None;
        egui::Modal::new(egui::Id::unique("export-conflict")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading("That file already exists");
            ui.add_space(6.0);
            ui.label(egui::RichText::new(format_path(&conflict.requested)).monospace());
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui
                    .button("Use a new name")
                    .on_hover_text(format!("Write to {}", format_path(&conflict.alternative)))
                    .clicked()
                {
                    choice = Some(ConflictChoice::UseNewName);
                }
                if ui
                    .button(egui::RichText::new("Overwrite").strong())
                    .on_hover_text("Replace the existing file")
                    .clicked()
                {
                    choice = Some(ConflictChoice::Overwrite);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Cancel").clicked() {
                        choice = Some(ConflictChoice::Cancel);
                    }
                });
            });
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(format!(
                    "A new name would be: {}",
                    conflict
                        .alternative
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_default()
                ))
                .small()
                .color(MUTED),
            );
        });

        if let Some(choice) = choice {
            self.export_conflict = None;
            match choice {
                ConflictChoice::Overwrite => {
                    self.output_path = Some(conflict.requested.clone());
                    self.spawn_export(ctx, conflict.requested);
                }
                ConflictChoice::UseNewName => {
                    info!("writing to {} instead", conflict.alternative.display());
                    self.output_path = Some(conflict.alternative.clone());
                    self.spawn_export(ctx, conflict.alternative);
                }
                ConflictChoice::Cancel => {
                    debug!("export cancelled at the overwrite prompt");
                    self.status = Status::info("Export cancelled — nothing was overwritten.");
                }
            }
        }
    }

    /// Render the page and write it, without any overwrite prompting.
    ///
    /// # What it does
    /// Snapshots the layout into [`render::TileJob`]s, then renders and saves on a worker thread.
    /// Because the snapshot is taken up front, changing the layout while the export runs cannot
    /// corrupt the file.
    ///
    /// # How to use
    /// Reached through [`Self::start_export_with`] once the destination is settled.
    ///
    /// # Output
    /// Sets `self.job` to an exporting job; completion updates the status bar and the log.
    fn spawn_export(&mut self, ctx: &egui::Context, path: PathBuf) {
        let jobs = render::jobs_for(&self.layout, &self.photo_refs());
        let total = jobs.len();
        let canvas = self.canvas_px();
        let dpi = self.dpi;
        let border = self.border;
        info!(
            "exporting {total} cells to {} at {dpi} PPI ({}×{} px, {} border)",
            path.display(),
            canvas.0,
            canvas.1,
            border.slug()
        );

        let (tx, rx) = channel();
        let worker_ctx = ctx.clone();
        let worker_path = path.clone();
        let spawn = std::thread::Builder::new()
            .name("collage-exporter".to_string())
            .spawn(move || {
                let started = Instant::now();
                // The progress closure only borrows `tx`/`worker_ctx`, so they stay usable after
                // the render call returns.
                let outcome = render::render_collage(&jobs, canvas, border, |done, total| {
                    let _ = tx.send(ExportMsg::Progress { done, total });
                    worker_ctx.request_repaint();
                });

                for failure in &outcome.failures {
                    warn!("{failure}");
                }

                match render::save_image(&outcome.canvas, &worker_path, dpi) {
                    Ok(bytes) => {
                        let _ = tx.send(ExportMsg::Finished {
                            bytes,
                            elapsed: started.elapsed(),
                            failures: outcome.failures,
                        });
                    }
                    Err(reason) => {
                        let _ = tx.send(ExportMsg::Failed { reason });
                    }
                }
                worker_ctx.request_repaint();
            });

        match spawn {
            Ok(_) => {
                self.job = Some(Job::Exporting {
                    rx,
                    done: 0,
                    total,
                    path,
                });
                self.status = Status::info(format!("Rendering {total} cells at {dpi} PPI …"))
                    .with_hint(
                        "The file appears next to its destination when rendering finishes; keep the window open.",
                    );
            }
            Err(err) => self.report_error("Cannot start the exporter", &err.to_string()),
        }
    }

    /// Drain whatever the worker threads have produced since the last frame.
    ///
    /// # What it does
    /// Pulls messages without blocking, applies them (creating textures, updating progress,
    /// reporting failures) and clears the job once the worker says it is done.
    ///
    /// # How to use
    /// Called once at the top of every frame from [`eframe::App::ui`].
    ///
    /// # Output
    /// Mutates `photos`, `layout`, `status`, `job` and the log; requests repaints as needed.
    fn poll_jobs(&mut self, ctx: &egui::Context) {
        let Some(mut job) = self.job.take() else {
            return;
        };
        let mut keep_running = true;

        match &mut job {
            Job::Loading {
                rx,
                done,
                failed,
                append,
                ..
            } => loop {
                match rx.try_recv() {
                    Ok(LoadMsg::Item {
                        index,
                        path,
                        aspect,
                        image,
                    }) => {
                        *done += 1;
                        self.add_photo(ctx, index, path, aspect, image);
                    }
                    Ok(LoadMsg::Failed { path, reason }) => {
                        *done += 1;
                        *failed += 1;
                        self.report_photo_failure(&path, &reason);
                    }
                    Ok(LoadMsg::Finished {
                        ok,
                        failed: failures,
                    }) => {
                        keep_running = false;
                        self.finish_loading(ok, failures, *append);
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        // Worker died mid-load (panic). Tell the user instead of hanging at 50%.
                        keep_running = false;
                        self.report_error(
                            "The photo reader stopped unexpectedly",
                            "a worker thread panicked",
                        );
                        break;
                    }
                }
            },
            Job::Exporting {
                rx,
                done,
                total,
                path,
            } => loop {
                match rx.try_recv() {
                    Ok(ExportMsg::Progress {
                        done: finished,
                        total: cells,
                    }) => {
                        *done = finished;
                        *total = cells;
                    }
                    Ok(ExportMsg::Finished {
                        bytes,
                        elapsed,
                        failures,
                    }) => {
                        keep_running = false;
                        self.finish_export(path, bytes, elapsed, failures);
                        break;
                    }
                    Ok(ExportMsg::Failed { reason }) => {
                        keep_running = false;
                        let target = path.display().to_string();
                        self.report_error(&format!("Cannot save {target}"), &reason);
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        keep_running = false;
                        self.report_error(
                            "The exporter stopped unexpectedly",
                            "a worker thread panicked",
                        );
                        break;
                    }
                }
            },
        }

        if keep_running {
            self.job = Some(job);
        }
    }

    /// Store one decoded photo as a texture and append it to the photo list.
    ///
    /// # What it does
    /// Textures must be created on the UI thread, which is why the worker sends raw
    /// [`egui::ColorImage`]s and this function turns them into GPU resources.
    ///
    /// # How to use
    /// Called for every [`LoadMsg::Item`] in [`Self::poll_jobs`].
    ///
    /// # Output
    /// Queues one [`PhotoItem`] in `incoming`, in argument order.
    fn add_photo(
        &mut self,
        ctx: &egui::Context,
        index: usize,
        path: PathBuf,
        aspect: f32,
        image: egui::ColorImage,
    ) {
        let name = format!("photo-{index}-{}", path.display());
        let texture = ctx.load_texture(name, image, egui::TextureOptions::LINEAR);
        debug!("prepared {} (aspect {aspect:.2})", path.display());
        // Collected out of order because decoding runs in parallel; sorted in `finish_loading`.
        self.incoming.push((
            index,
            PhotoItem {
                path,
                texture,
                aspect,
                // Freshly loaded: the EXIF orientation is already baked into `aspect`, so the photo
                // starts upright. Any later turn is the user's and travels with the photo.
                rotation: Rotation::UPRIGHT,
            },
        ));
    }

    /// Wrap up a finished load: build the first layout and report the outcome.
    ///
    /// # What it does
    /// Turns the raw ok/failed tally into a status message that says what happened *and* what to
    /// do next, opens the log panel when files were skipped, and generates the grid.
    ///
    /// # How to use
    /// Called once per load from [`Self::poll_jobs`] when the worker reports completion.
    ///
    /// # Output
    /// Fills `self.layout` (via [`Self::regenerate_layout`]) and sets the status bar.
    fn finish_loading(&mut self, ok: usize, failed: usize, append: bool) {
        self.job = None;

        // Restore argument order: `incoming` is filled in completion order, which would make the
        // same `--seed` produce different tie-breaks (and therefore a different collage) each run.
        self.incoming.sort_by_key(|(index, _)| *index);
        let loaded: Vec<PhotoItem> = self.incoming.drain(..).map(|(_, photo)| photo).collect();

        if append {
            self.finish_append(loaded, failed);
            return;
        }
        self.photos = loaded;

        if ok == 0 {
            self.status = Status::error(
                "None of the selected files could be read.",
                "check they are ordinary JPEG/PNG/WebP/TIFF photos (RAW files are not supported)",
            );
            self.show_log = true;
            error!("load finished with 0 usable photos ({failed} failed)");
            return;
        }

        self.regenerate_layout();

        if failed == 0 {
            info!("loaded {ok} photo(s)");
            self.status = Status::success(format!("Loaded {ok} photo(s).")).with_hint(
                "Hover a photo: ⇄ swaps it with another, the magnifier zooms, the arrows move it, ↻ turns it.",
            );
        } else {
            warn!("loaded {ok} photo(s), skipped {failed}");
            self.status = Status::warning(format!(
                "Loaded {ok} photo(s) and skipped {failed} unreadable file(s)."
            ))
            .with_hint("The activity log lists each skipped file and why.");
            self.show_log = true;
        }
    }

    /// Fold freshly loaded photos into an existing collage.
    ///
    /// # What it does
    /// Appends the photos and grows the grid by the same amount with [`Layout::add_cells`], which
    /// carves the new cells out of the biggest ones. Existing photos therefore keep their cells and
    /// their framing — dropping a file feels like adding to the collage, not restarting it. If the
    /// collage was empty, a fresh layout is generated instead.
    ///
    /// # How to use
    /// Called from [`Self::finish_loading`] when the load came from a file drop.
    ///
    /// # Output
    /// Grows `photos` and `layout`, re-flows the grid and reports the new count.
    fn finish_append(&mut self, loaded: Vec<PhotoItem>, failed: usize) {
        if loaded.is_empty() {
            self.status = Status::error(
                "None of the dropped files could be read.",
                "check they are ordinary JPEG/PNG/WebP/TIFF photos (RAW files are not supported)",
            );
            self.show_log = true;
            return;
        }

        let added = loaded.len();
        self.photos.extend(loaded);

        if self.layout.is_empty() || self.layout.len() + added != self.photos.len() {
            // Nothing was on the page yet (or the counts drifted): rebuild cleanly.
            self.regenerate_layout();
        } else {
            let (canvas_w, canvas_h) = self.canvas_px();
            self.layout.add_cells(
                added,
                (canvas_w, canvas_h),
                self.margin_px(),
                self.gutter_px(),
            );
            self.layout
                .reflow((canvas_w, canvas_h), self.margin_px(), self.gutter_px());
            info!(
                "appended {added} photo(s): {} cells now (new cells split the largest ones)",
                self.layout.len()
            );
        }

        if failed == 0 {
            self.status = Status::success(format!(
                "Added {added} photo(s) — {} in the collage.",
                self.photos.len()
            ))
            .with_hint("Drop more files any time, or drag a border to make room.");
        } else {
            self.status = Status::warning(format!(
                "Added {added} photo(s) and skipped {failed} unreadable file(s)."
            ))
            .with_hint("The activity log lists each skipped file and why.");
            self.show_log = true;
        }
    }

    /// Wrap up a finished export: log size/time and report the outcome.
    ///
    /// # What it does
    /// Converts the worker's byte count and duration into a readable success message, and turns
    /// per-cell failures into a warning that points at the log panel.
    ///
    /// # How to use
    /// Called once per export from [`Self::poll_jobs`].
    ///
    /// # Output
    /// Clears `self.job` and sets the status bar.
    fn finish_export(&mut self, path: &Path, bytes: u64, elapsed: Duration, failures: Vec<String>) {
        self.job = None;
        let kb = bytes as f64 / 1024.0;
        info!(
            "wrote {} ({kb:.0} KB) in {:.1} s using {} photo(s)",
            path.display(),
            elapsed.as_secs_f32(),
            self.photos.len()
        );

        if failures.is_empty() {
            self.status = Status::success(format!(
                "Saved {} — {kb:.0} KB at {} PPI.",
                path.display(),
                self.dpi
            ))
            .with_hint(
                "The file is tagged at the print resolution, so a print dialog sizes it as A4.",
            );
        } else {
            for failure in &failures {
                warn!("{failure}");
            }
            self.status = Status::warning(format!(
                "Saved {} but {} photo(s) could not be rendered.",
                path.display(),
                failures.len()
            ))
            .with_hint("Those cells are white; the activity log names the files.");
            self.show_log = true;
        }
    }

    /// Record a photo that could not be decoded.
    ///
    /// # What it does
    /// Logs one warning plus hints, and remembers the file so the end-of-load summary can mention
    /// how many were skipped.
    ///
    /// # How to use
    /// Called for every [`LoadMsg::Failed`] in [`Self::poll_jobs`].
    ///
    /// # Output
    /// Appends to `self.failed_photos`; the log gets a warning and (at debug level) the hints.
    fn report_photo_failure(&mut self, path: &Path, reason: &str) {
        warn!("skipping {}: {reason}", path.display());
        let hints = render::hints_for(reason);
        for hint in &hints {
            debug!("hint: {hint}");
        }
        self.failed_photos
            .push(format!("{} — {reason}", path.display()));
    }

    /// Report a hard failure: log it, colour the status bar red and open the log panel.
    ///
    /// # What it does
    /// The single funnel for "something went wrong", so the three feedback channels (stderr, status
    /// bar, log panel) never disagree about what happened.
    ///
    /// # How to use
    /// ```ignore
    /// self.report_error("Cannot save collage.jpg", &reason);
    /// ```
    ///
    /// # Output
    /// Sets the status bar to [`Severity::Error`] with the first available hint, and reveals the log.
    fn report_error(&mut self, what: &str, reason: &str) {
        error!("{what}: {reason}");
        let hints = render::hints_for(reason);
        for hint in &hints {
            info!("hint: {hint}");
        }
        let hint = hints
            .first()
            .cloned()
            .unwrap_or_else(|| "See the activity log for details.".to_string());
        self.status = Status::error(format!("{what}: {reason}"), hint);
        self.show_log = true;
        self.job = None;
    }

    // ---------------------------------------------------------------- layout actions

    /// (Re)generate the grid for the currently loaded photos.
    ///
    /// # What it does
    /// Uses `self.seed` if set (so `--seed` reproduces a grid) and *consumes* it, meaning a later
    /// "New Layout" picks a fresh random seed. Keeps the used seed in `last_seed` for display.
    ///
    /// # How to use
    /// Called after loading, after the "New Layout" button, and whenever margin, gap or
    /// orientation change. Manual swaps are intentionally discarded.
    ///
    /// # Output
    /// Replaces `self.layout`, clears any selection/drag and sets the status bar.
    fn regenerate_layout(&mut self) {
        if self.photos.is_empty() {
            self.layout = Layout::default();
            return;
        }

        let aspects: Vec<f32> = self.photos.iter().map(|photo| photo.aspect).collect();
        let (mut rng, used_seed) = grid::make_rng(self.seed.take());
        self.last_seed = Some(used_seed);

        let (canvas_w, canvas_h) = self.canvas_px();
        self.layout = grid::build_layout(
            &aspects,
            (canvas_w, canvas_h),
            self.margin_px(),
            self.gutter_px(),
            &mut rng,
        );

        self.selection = None;
        self.drag = None;
        // A resize is meaningless once the tree has been replaced.
        self.resize = None;
        info!(
            "new layout: {} cells, {}×{} px at {} ppi, seed {used_seed} (reproduce with --format {} -O {} --seed {used_seed})",
            self.layout.len(),
            canvas_w,
            canvas_h,
            self.dpi,
            self.format.slug(),
            self.orientation.slug()
        );
        // The seed reproduces the grid, not the sheet: a hand-dragged page has no CLI equivalent yet.
        if let Page::FreeForm {
            width_mm,
            height_mm,
        } = self.page()
        {
            info!(
                "page is a free-form {width_mm:.0}x{height_mm:.0} mm sheet (hand-sized; re-drag a page edge to reproduce it)"
            );
        }
        self.status = Status::info(format!(
            "{} photos arranged at {} ppi ({}×{} px). Hover a photo for its ⇄ / zoom / move / rotate buttons.",
            self.photos.len(),
            self.dpi,
            canvas_w,
            canvas_h
        ));
    }

    /// Randomize the photo order without changing the grid shape.
    ///
    /// # What it does
    /// Shuffles `layout.assignment` with a fresh random generator, which is the cheap "try another
    /// combination" action people reach for before rerolling the whole grid.
    ///
    /// # How to use
    /// The "Shuffle" toolbar button.
    ///
    /// # Output
    /// Permutes the assignment, clears selection/drag and confirms in the status bar.
    fn shuffle_photos(&mut self) {
        if self.layout.is_empty() {
            self.status = Status::warning("Nothing to shuffle yet — load some photos first.");
            return;
        }
        let (mut rng, _) = grid::make_rng(None);
        self.layout.shuffle(&mut rng);
        self.selection = None;
        self.drag = None;
        self.resize = None;
        info!("shuffled photo positions");
        self.status = Status::success("Shuffled the photos; the grid shape is unchanged.");
    }

    /// Handle a single left-click on a cell (click-to-swap, kept alongside drag-and-drop).
    ///
    /// # What it does
    /// First click selects, second click on another cell swaps, second click on the same cell
    /// clears. This is the accessible alternative to dragging, and it is what people on trackpads
    /// tend to use.
    ///
    /// # How to use
    /// ```ignore
    /// self.handle_click(3); // user clicked cell 4
    /// ```
    ///
    /// # Output
    /// Updates `selection`, may swap two photos, and reports what happened.
    fn handle_click(&mut self, slot: usize) {
        match self.selection {
            None => {
                self.selection = Some(slot);
                debug!("selected cell {}", slot + 1);
                self.status = Status::info(format!(
                    "Cell {} selected — click another cell to swap, or use its ⇄ button to drag it there.",
                    slot + 1
                ));
            }
            Some(selected) if selected == slot => {
                self.selection = None;
                debug!("selection cleared");
                self.status = Status::info("Selection cleared.");
            }
            Some(selected) => {
                self.layout.swap(selected, slot);
                self.selection = None;
                info!("swapped cells {} and {}", selected + 1, slot + 1);
                self.status =
                    Status::success(format!("Swapped cells {} and {}.", selected + 1, slot + 1));
            }
        }
    }

    /// Reset the framing of one cell back to centred and un-zoomed.
    ///
    /// # What it does
    /// Discards any zoom/pan the user applied to that cell, which is the "undo my framing fiddling"
    /// action available from the cell context menu. The photo's rotation is left alone: it belongs to
    /// the photo, not to the cell, so straightening a photo is the ↻ button's job (three more presses).
    ///
    /// # How to use
    /// Called by the "Reset zoom & pan" menu item in [`Self::handle_slot_interactions`].
    ///
    /// # Output
    /// Updates `layout.crop[slot]` and reports it in the status bar.
    fn reset_crop(&mut self, slot: usize) {
        if slot >= self.layout.crop.len() {
            return;
        }
        self.layout.reset_crop(slot);
        debug!("cell {} framing reset", slot + 1);
        self.status = Status::info(format!(
            "Cell {} is back to a centred, un-zoomed framing (its rotation is unchanged).",
            slot + 1
        ));
    }

    /// Remove the photo in `slot` from the collage.
    ///
    /// # What it does
    /// Deletes the photo from both the layout and the loaded set: the cell is pruned out of the
    /// split tree (its neighbour takes the space), the remaining photos are renumbered, and the
    /// grid is re-flowed so there is genuinely one photo fewer. Refuses when only one photo is
    /// left, because an empty collage has nothing to draw.
    ///
    /// # How to use
    /// Bound to the Delete key and to the "Delete photo" context-menu item.
    ///
    /// # Output
    /// Shrinks `self.photos` and `self.layout`, drops the texture, and reports the new count.
    fn delete_photo(&mut self, slot: usize) {
        if self.photos.len() <= 1 {
            self.status =
                Status::warning("This is the last photo — the collage needs at least one.")
                    .with_hint("Use 'Select Photos' to choose a different set.");
            return;
        }
        if slot >= self.layout.len() {
            return;
        }

        let removed = self.layout.remove_slot(slot);
        let Some(photo_index) = removed else {
            self.status = Status::warning("Could not remove that photo.");
            return;
        };

        // Drop the photo (and with it the texture) and clear any gesture that pointed into it.
        let path = self
            .photos
            .get(photo_index)
            .map(|photo| photo.path.clone())
            .unwrap_or_default();
        if photo_index < self.photos.len() {
            self.photos.remove(photo_index);
        }
        self.layout
            .reflow(self.canvas_px(), self.margin_px(), self.gutter_px());
        self.selection = None;
        self.drag = None;
        self.resize = None;
        self.crop_drag = None;

        info!(
            "removed {} from the collage: {} photos left",
            path.display(),
            self.photos.len()
        );
        self.status = Status::success(format!(
            "Removed {} — {} photos left.",
            path.file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| "photo".to_string()),
            self.photos.len()
        ))
        .with_hint("'New Layout' rerolls the grid; the remaining photos keep their cells.");
    }

    /// Start a drag from a cell.
    ///
    /// # What it does
    /// Records the source cell and clears any click-selection so the two interactions can't fight.
    ///
    /// # How to use
    /// Called when egui reports `drag_started` for a cell.
    ///
    /// # Output
    /// `self.drag` becomes `Some`, which switches rendering into "preview the swap" mode.
    fn begin_drag(&mut self, slot: usize) {
        self.selection = None;
        self.drag = Some(DragState {
            source: slot,
            target: None,
        });
        debug!("drag started from cell {}", slot + 1);
    }

    /// Accept photos dropped onto the window from a file manager.
    ///
    /// # What it does
    /// Reads egui's dropped-file list (Windows Explorer and the other native file managers hand us
    /// absolute paths), expands dropped *folders* one level deep to the images inside them, and
    /// hands the result to the loader in append mode. Nothing happens while another job is running.
    ///
    /// # How to use
    /// Called once per frame from [`eframe::App::ui`].
    ///
    /// # Output
    /// May start an append-load; otherwise explains in the status bar why nothing happened.
    fn handle_file_drops(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .collect()
        });
        if dropped.is_empty() {
            return;
        }

        info!("{} item(s) dropped on the window", dropped.len());
        if self.job.is_some() {
            warn!("ignoring the drop: a job is already running");
            self.status = Status::warning(
                "Still busy — the dropped files were ignored. Drop them again after.",
            );
            return;
        }

        // A dropped folder is a convenience: take the images directly inside it.
        let mut paths = Vec::new();
        for item in dropped {
            if item.is_dir() {
                match images_in_folder(&item) {
                    Ok(found) if found.is_empty() => {
                        warn!("no supported images in {}", item.display());
                    }
                    Ok(found) => {
                        debug!("{}: {} image(s) found", item.display(), found.len());
                        paths.extend(found);
                    }
                    Err(err) => warn!("cannot read {}: {err}", item.display()),
                }
            } else {
                paths.push(item);
            }
        }

        if paths.is_empty() {
            self.status = Status::warning("Nothing to add — no image files in what you dropped.")
                .with_hint("Drop jpg/png/webp/tiff files, or a folder that contains them.");
            return;
        }

        self.start_load(ctx, paths, true);
    }

    /// Show a hint while files are being dragged over the window.
    ///
    /// # What it does
    /// egui reports `hovered_files` while the OS drag is over the window. Painting the whole canvas
    /// area in a translucent accent colour with a short instruction makes the drop target obvious
    /// before the user lets go.
    ///
    /// # How to use
    /// Called from [`Self::canvas_ui`] with the canvas rectangle.
    ///
    /// # Output
    /// Draws an overlay (or nothing when no drag is in progress).
    fn paint_drop_overlay(&self, ui: &egui::Ui, rect: egui::Rect) {
        let hovered = ui.ctx().input(|input| {
            input
                .raw
                .hovered_files
                .iter()
                .filter_map(|file| file.path.as_ref())
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
        });
        if hovered.is_empty() {
            return;
        }

        let painter = ui.painter_at(rect);
        painter.rect_filled(
            rect,
            0.0,
            egui::Color32::from_rgba_unmultiplied(0, 168, 255, 28),
        );
        painter.rect_stroke(
            rect.shrink(3.0),
            6.0,
            egui::Stroke::new(3.0, ACCENT),
            egui::StrokeKind::Inside,
        );

        let count = hovered.len();
        let title = if count == 1 {
            "Drop to add this photo".to_string()
        } else {
            format!("Drop to add these {count} files")
        };
        painter.text(
            rect.center() - egui::vec2(0.0, 10.0),
            egui::Align2::CENTER_CENTER,
            title,
            egui::FontId::proportional(24.0),
            egui::Color32::WHITE,
        );
        painter.text(
            rect.center() + egui::vec2(0.0, 18.0),
            egui::Align2::CENTER_CENTER,
            hovered
                .first()
                .map(|path| truncate_left(path, 60))
                .unwrap_or_default(),
            egui::FontId::proportional(14.0),
            MUTED,
        );
    }

    /// Start dragging the divider (border) between two cells.
    ///
    /// # What it does
    /// Remembers which split is being moved, its geometry (which cannot change during the drag,
    /// since only this split's own ratio moves) and its current ratio so the drag can be undone.
    /// Also cancels any pending photo selection or photo drag, so the two gestures can't overlap.
    ///
    /// # How to use
    /// Called from [`Self::handle_divider_interactions`] when egui reports `drag_started` on a
    /// gutter strip.
    ///
    /// # Output
    /// `self.resize` becomes `Some`, which is what makes the gutter follow the cursor.
    fn begin_resize(&mut self, divider: &Divider, gutter_px: u32) {
        self.selection = None;
        self.drag = None;
        self.resize = Some(ResizeState {
            path: divider.path.clone(),
            axis: divider.axis,
            area: divider.area,
            gutter_px,
            original_ratio: divider.ratio,
            applied_ratio: divider.ratio,
        });
        debug!(
            "resize started on divider {:?} ({:?} split at ratio {:.2})",
            divider.path, divider.axis, divider.ratio
        );
    }

    /// Move the divider being dragged to follow the pointer, and finish on release.
    ///
    /// # What it does
    /// * While the button is held: converts the pointer position into a canvas coordinate, turns
    ///   that into a ratio for the split being dragged, stores it with [`Layout::set_divider_ratio`]
    ///   (which clamps so neither side can be crushed) and re-flows the grid. That is the "resize
    ///   the rest of the grid, with the smallest change possible" step: only the subtrees below
    ///   this split change size, and they do so proportionally.
    /// * On release: keeps the result and reports it (nothing else to commit — the layout was
    ///   already updated live, this is just the lock-in point).
    /// * On abort (Escape, focus loss): restores the original ratio and re-flows back.
    ///
    /// # How to use
    /// Called every frame from [`Self::canvas_ui`] while a layout is on screen; a no-op unless a
    /// divider drag is in progress.
    ///
    /// # Output
    /// Mutates `self.resize` and `self.layout` (ratios + slots).
    fn update_resize(&mut self, ui: &egui::Ui, page_min: egui::Pos2, scale: f32) {
        let Some(state) = self.resize.clone() else {
            return;
        };

        ui.ctx().set_cursor_icon(match state.axis {
            Axis::Vertical => egui::CursorIcon::ResizeHorizontal,
            Axis::Horizontal => egui::CursorIcon::ResizeVertical,
        });

        // Pointer -> canvas pixels for the axis this split runs along.
        if let Some(pointer) = ui.ctx().pointer_latest_pos() {
            let along = match state.axis {
                Axis::Vertical => (pointer.x - page_min.x) / scale,
                Axis::Horizontal => (pointer.y - page_min.y) / scale,
            };
            // `first_len` is what the ratio decides; centre the gutter on the cursor so the border
            // tracks the pointer instead of lagging half a gutter behind it.
            let ratio = ratio_for_pointer(
                state.axis,
                state.area,
                state.gutter_px,
                pointer,
                page_min,
                scale,
            );

            let applied = self.layout.set_divider_ratio(&state.path, ratio);
            self.layout
                .reflow(self.canvas_px(), self.margin_px(), self.gutter_px());
            if let Some(resize) = self.resize.as_mut() {
                resize.applied_ratio = applied;
            }
            trace!(
                "divider {:?} ratio -> {applied:.3} (pointer {:.0})",
                state.path,
                match state.axis {
                    Axis::Vertical => along,
                    Axis::Horizontal => along,
                }
            );
        }

        let released = ui
            .ctx()
            .input(|input| input.pointer.button_released(egui::PointerButton::Primary));
        let aborted = ui.ctx().input(|input| {
            !input.pointer.primary_down() || !input.focused || input.key_pressed(egui::Key::Escape)
        });

        if released {
            let finished = self.resize.take().expect("resize state was just read");
            // Read the ratio back from the tree: that is the value the export will use.
            let locked = self
                .layout
                .divider_ratio(&finished.path)
                .unwrap_or(finished.applied_ratio);
            let change = locked - finished.original_ratio;
            info!(
                "border resized: divider {:?} {:.2} -> {:.2} ({:+.0}% of the split)",
                finished.path,
                finished.original_ratio,
                locked,
                change * 100.0
            );
            self.status = Status::success("Border moved — the rest of the grid re-flowed to fit.");
        } else if aborted {
            // Put the split back where it was, so Escape really means "never mind".
            self.layout
                .set_divider_ratio(&state.path, state.original_ratio);
            self.layout
                .reflow(self.canvas_px(), self.margin_px(), self.gutter_px());
            self.resize = None;
            debug!("resize aborted, divider restored");
            self.status = Status::info("Resize cancelled — the grid was left as it was.");
        }
    }

    /// Handle hover and drag-start for the cell borders.
    ///
    /// # What it does
    /// Each divider gets a small interaction area around its gutter strip, inflated by
    /// [`DIVIDER_GRAB_PAD`] so a thin gap stays easy to grab when the page is scaled down — and so
    /// a *zero* gap still has a band to hit, since the strip itself would then have no area.
    /// Hovering fills the strip light blue via the returned index and shows a resize cursor;
    /// starting a drag there begins a resize.
    ///
    /// # How to use
    /// Called from [`Self::canvas_ui`] *after* the cell interactions, with the dividers and their
    /// screen-space strips for the current frame. egui gives overlapping widgets to the last one
    /// registered, and with a zero gap the cells tile the whole page, so a border registered first
    /// would never receive a hit.
    ///
    /// # Output
    /// `Some(index)` of the divider under the cursor (for the blue fill), and may set `self.resize`.
    fn handle_divider_interactions(
        &mut self,
        ui: &mut egui::Ui,
        dividers: &[Divider],
        screen_strips: &[egui::Rect],
    ) -> Option<usize> {
        // While a divider or a photo is being dragged, hovering must not steal the cursor back.
        if self.resize.is_some() {
            return None;
        }

        let mut hovered = None;
        let mut started = None;
        for (index, strip) in screen_strips.iter().enumerate() {
            let response = ui.interact(
                *strip,
                ui.scope_id().with(("divider", index)),
                egui::Sense::click_and_drag(),
            );
            if response.hovered() {
                hovered = Some(index);
                ui.ctx().set_cursor_icon(match dividers[index].axis {
                    Axis::Vertical => egui::CursorIcon::ResizeHorizontal,
                    Axis::Horizontal => egui::CursorIcon::ResizeVertical,
                });
            }
            if response.drag_started() {
                started = Some(index);
            }
        }

        if let Some(index) = started {
            let gutter_px = self.gutter_px();
            self.begin_resize(&dividers[index], gutter_px);
            return hovered;
        }

        hovered
    }

    /// Fill the hovered or dragged border with light blue.
    ///
    /// # What it does
    /// Paints the gutter strip in blue — light blue while merely hovered, a deeper blue while it is
    /// being dragged — so it is obvious which border will move. The strip is the real gap between
    /// two cells, so no photo pixels are covered. When the gap is zero there is no such strip, so
    /// the grab band is painted instead: a border you cannot see is a border you cannot find.
    ///
    /// # How to use
    /// Called from [`Self::canvas_ui`] after the photos are painted.
    ///
    /// # Output
    /// Draws at most one rectangle.
    fn paint_divider_fill(
        &self,
        painter: &egui::Painter,
        dividers: &[Divider],
        screen_strips: &[egui::Rect],
        hovered: Option<usize>,
    ) {
        let dragged = self
            .resize
            .as_ref()
            .and_then(|state| dividers.iter().position(|d| d.path == state.path));
        let Some(index) = dragged.or(hovered) else {
            return;
        };
        let Some(strip) = screen_strips.get(index) else {
            return;
        };

        let colour = if dragged.is_some() {
            DIVIDER_DRAG
        } else {
            DIVIDER_HOVER
        };
        // With a zero gap the real gutter has no area, so the hover highlight would be invisible.
        // Shrink the grab band back to the gutter and paint that when it still has thickness;
        // otherwise paint the band, which is the only footprint the border has.
        let gutter = match dividers[index].axis {
            Axis::Vertical => strip.shrink2(egui::vec2(DIVIDER_GRAB_PAD, 0.0)),
            Axis::Horizontal => strip.shrink2(egui::vec2(0.0, DIVIDER_GRAB_PAD)),
        };
        let fill = if gutter.width() > 0.5 && gutter.height() > 0.5 {
            gutter
        } else {
            *strip
        };
        painter.rect_filled(fill, 0.0, colour);
    }

    /// Track the dragged cell under the cursor and commit (or cancel) the swap on release.
    ///
    /// # What it does
    /// * While the button is held: finds which cell the cursor is over and stores it as the
    ///   prospective target. Painting reads that through [`Self::preview_photo_index`], so the
    ///   grid shows the swapped result live.
    /// * On release: swaps the assignment if a valid, different target is under the cursor.
    ///   Dropping on empty space (or back on the source) cancels and leaves the layout untouched.
    /// * On abort: cancels the same way when the gesture is taken away from us — Escape, or the
    ///   window losing focus while the button is still down. Without this the drag would live on
    ///   invisibly and the *next* mouse release would commit a stale swap.
    ///
    /// # How to use
    /// Called every frame from [`Self::handle_slot_interactions`] — it is a no-op unless a drag is
    /// in progress.
    ///
    /// # Output
    /// Updates `self.drag`, may permute `layout.assignment`, and reports the result.
    fn update_drag(&mut self, ui: &egui::Ui, slot_rects: &[egui::Rect]) {
        let Some(drag) = self.drag.as_mut() else {
            return;
        };

        // Which cell is under the cursor right now? Dropping onto the source itself is not a swap.
        let pointer = ui.ctx().pointer_latest_pos();
        drag.target = pointer
            .and_then(|position| slot_rects.iter().position(|rect| rect.contains(position)))
            .filter(|target| *target != drag.source);

        // A held mouse should look held.
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);

        // Only a primary-button release commits the swap: a right-click during a drag must not
        // swap anything (right-click is the crop-cycle gesture).
        let released = ui
            .ctx()
            .input(|input| input.pointer.button_released(egui::PointerButton::Primary));
        // Escape, focus loss, or a button that is no longer down all mean "gesture over".
        let aborted = ui.ctx().input(|input| {
            !input.pointer.primary_down() || !input.focused || input.key_pressed(egui::Key::Escape)
        });

        if released {
            let finished = self.drag.take().expect("drag state was just read");
            match finished.target {
                Some(target) => {
                    self.layout.swap(finished.source, target);
                    info!(
                        "drag-swapped cells {} and {}",
                        finished.source + 1,
                        target + 1
                    );
                    self.status = Status::success(format!(
                        "Swapped cells {} and {}.",
                        finished.source + 1,
                        target + 1
                    ));
                }
                None => {
                    debug!("drag cancelled, layout unchanged");
                    self.status = Status::info(
                        "Drag cancelled — drop a photo onto a different photo to swap them.",
                    );
                }
            }
        } else if aborted {
            // Covers Escape, focus loss (Alt-Tab with the button down) and a release we never saw.
            self.drag = None;
            debug!("drag aborted (escape or focus loss), layout unchanged");
            self.status = Status::info("Drag cancelled — the collage was left as it was.");
        }
    }

    // ---------------------------------------------------------------- dialogs

    /// Ask for photos with a native file dialog and load the choice.
    ///
    /// # What it does
    /// Opens the OS picker (starting in the folder of the first loaded photo), clears the current
    /// photos and starts a background load. Cancelling changes nothing.
    ///
    /// # How to use
    /// The "Select Photos" toolbar button.
    ///
    /// # Output
    /// Empties `photos`/`layout` and delegates to [`Self::start_load`], or reports the cancellation.
    fn pick_photos(&mut self, ctx: &egui::Context) {
        let mut dialog = rfd::FileDialog::new()
            .set_title("Select photos for the collage")
            .add_filter("Images", &["jpg", "jpeg", "png", "webp", "tif", "tiff"])
            .add_filter("All files", &["*"]);
        if let Some(directory) = self
            .photos
            .first()
            .and_then(|photo| photo.path.parent().map(Path::to_path_buf))
        {
            dialog = dialog.set_directory(directory);
        }

        match dialog.pick_files() {
            // Guard first so a cancelled, empty or busy selection never destroys the current collage.
            Some(paths) if paths.is_empty() => {
                self.status =
                    Status::info("No photos selected — the current collage is unchanged.");
            }
            Some(_) if self.job.is_some() => {
                self.status = Status::warning("Still busy — wait for the current job to finish.");
            }
            Some(paths) => {
                info!("{} file(s) chosen", paths.len());
                self.photos.clear();
                self.incoming.clear();
                self.layout = Layout::default();
                self.start_load(ctx, paths, false);
            }
            None => {
                debug!("photo selection cancelled");
                self.status =
                    Status::info("Selection cancelled — the current collage is unchanged.");
            }
        }
    }

    /// Write the collage where the user chooses.
    ///
    /// # What it does
    /// The single export entry point: it opens the native save dialog so the user picks the folder
    /// *and* the file name, then renders and writes there. The dialog opens in the last used folder
    /// with a name filled in, so accepting it takes one keystroke:
    ///
    /// * a name the user chose (`--output`, or a name typed in the dialog) is offered as-is;
    /// * a name the app generated is re-stamped with the *current* time, so the file records when
    ///   you exported rather than when you loaded the photos;
    /// * `_2`/`_3` is appended when the name already exists, so pressing Enter never clobbers a
    ///   file;
    /// * `Collage-<timestamp>.jpg` in the working directory when nothing is remembered.
    ///
    /// The folder is always remembered, so repeat exports still land where you left off.
    ///
    /// The dialog offers three formats: JPEG (print quality, carries the DPI tag), PNG (lossless)
    /// and AVIF (smallest, for sharing). The extension the user picks decides the encoder; see
    /// [`render::save_image`].
    ///
    /// The native picker already asks before replacing an existing file, so the in-app overwrite
    /// dialog is not repeated for this path.
    ///
    /// # How to use
    /// The "Export…" toolbar button.
    ///
    /// # Output
    /// Starts an export job, or leaves everything untouched when the dialog is cancelled.
    fn export_clicked(&mut self, ctx: &egui::Context) {
        let suggested = self.suggested_export_path();
        let file_name = suggested
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "Collage.jpg".to_string());
        debug!("export dialog pre-filled with {}", suggested.display());

        let mut dialog = rfd::FileDialog::new()
            .set_title("Export the collage")
            .set_file_name(&file_name)
            .add_filter("JPEG (print quality)", &["jpg", "jpeg"])
            .add_filter("PNG (lossless)", &["png"])
            .add_filter("AVIF (smallest)", &["avif"]);
        if let Some(directory) = suggested.parent() {
            dialog = dialog.set_directory(directory);
        }

        match dialog.save_file() {
            Some(path) => {
                let path = ensure_image_extension(path);
                self.output_path = Some(path.clone());
                self.start_export_with(ctx, path, false);
            }
            None => {
                debug!("export cancelled at the save dialog");
                self.status = Status::info("Export cancelled — nothing was written.");
            }
        }
    }

    /// The path to pre-fill in the export dialog.
    ///
    /// # What it does
    /// Keeps the remembered folder but re-stamps the timestamp on every call, so the default name
    /// reflects the moment the user pressed **Export…** rather than the moment the photos were
    /// loaded. A name the user chose (`--output`, or one typed in the dialog) is kept verbatim —
    /// only the generated `Collage-<timestamp>` names are refreshed. Either way the result never
    /// points at an existing file: it uses the suffixed sibling instead (the same `_2`, `_3` rule
    /// the overwrite dialog offers), so accepting the dialog can't silently replace an earlier
    /// export. Falls back to a timestamped name in the working directory when nothing is
    /// remembered.
    ///
    /// # How to use
    /// ```ignore
    /// let dialog = FileDialog::new().set_file_name(self.suggested_export_path().file_name()…);
    /// ```
    ///
    /// # Output
    /// An absolute-ish path whose parent is used as the dialog's starting folder.
    fn suggested_export_path(&self) -> PathBuf {
        // Read the clock here, not at load time: the default name should say when the export
        // happened. Called from `export_clicked`, so this is the button press.
        let stamp = logging::utc_compact_timestamp();
        match &self.output_path {
            Some(previous) => {
                let name = previous
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_default();
                // Only names this app generated are re-stamped; a name the user chose survives.
                if name.starts_with(GENERATED_NAME_PREFIX) {
                    let folder = previous.parent().unwrap_or_else(|| Path::new(""));
                    let extension = previous
                        .extension()
                        .map(|extension| extension.to_string_lossy().to_string())
                        .unwrap_or_else(|| "jpg".to_string());
                    unique_sibling(
                        &folder.join(format!("{GENERATED_NAME_PREFIX}{stamp}.{extension}")),
                    )
                } else if previous.exists() {
                    unique_sibling(previous)
                } else {
                    previous.clone()
                }
            }
            None => unique_sibling(&PathBuf::from(format!(
                "{GENERATED_NAME_PREFIX}{stamp}.jpg"
            ))),
        }
    }

    // ---------------------------------------------------------------- painting

    /// Copy the log buffer into the cached snapshot when new lines have arrived.
    ///
    /// # What it does
    /// The buffer is behind a mutex; cloning it every frame would be wasteful, so this compares the
    /// revision counter first.
    ///
    /// # How to use
    /// Called once per frame before painting the log panel.
    ///
    /// # Output
    /// Refreshes `log_snapshot`/`log_revision` when needed.
    fn refresh_log_snapshot(&mut self) {
        let revision = self.logs.revision();
        if revision != self.log_revision {
            self.log_snapshot = self.logs.entries();
            self.log_revision = revision;
        }
    }

    /// Paint the centred "no photos yet" state: a dashed drop target and a few hints.
    ///
    /// # What it does
    /// Draws the invitation to drop images — a rounded rectangle with a dotted border, a big plus
    /// and "Drop images here" — plus two short lines underneath for the other ways in (the Select
    /// Photos button and the per-photo action buttons). This is what a first-time user sees, so it
    /// carries the whole "you can drag files onto this window" message.
    ///
    /// # How to use
    /// Called from [`Self::canvas_ui`] when there is nothing to draw.
    ///
    /// # Output
    /// Painting only: dashed border, plus glyph and text.
    fn paint_empty_state(&self, painter: &egui::Painter, rect: egui::Rect) {
        let drop_zone = drop_zone_rect(rect);

        painter.text(
            egui::pos2(drop_zone.center().x, drop_zone.top() - 34.0),
            egui::Align2::CENTER_CENTER,
            "No photos yet",
            egui::FontId::proportional(28.0),
            egui::Color32::from_rgb(205, 205, 210),
        );

        // Drop target: faint fill, dotted rounded border, big plus, caption.
        painter.rect_filled(
            drop_zone,
            DROP_ZONE_RADIUS,
            egui::Color32::from_rgba_unmultiplied(255, 255, 255, 8),
        );
        paint_dashed_round_rect(
            painter,
            drop_zone,
            DROP_ZONE_RADIUS,
            egui::Stroke::new(2.0, egui::Color32::from_gray(120)),
            7.0,
            6.0,
        );

        // A plus made of two rounded bars, so it does not depend on font glyph coverage.
        let plus_centre = drop_zone.center() - egui::vec2(0.0, 14.0);
        let arm = 22.0;
        let thickness = 6.0;
        let ink = egui::Color32::from_gray(210);
        painter.rect_filled(
            egui::Rect::from_center_size(plus_centre, egui::vec2(arm * 2.0, thickness)),
            thickness / 2.0,
            ink,
        );
        painter.rect_filled(
            egui::Rect::from_center_size(plus_centre, egui::vec2(thickness, arm * 2.0)),
            thickness / 2.0,
            ink,
        );

        painter.text(
            egui::pos2(drop_zone.center().x, plus_centre.y + arm + 20.0),
            egui::Align2::CENTER_CENTER,
            "Drop images here",
            egui::FontId::proportional(16.0),
            egui::Color32::from_rgb(190, 190, 196),
        );

        for (index, line) in [
            "…or click 'Select Photos' (6–12 images work best)",
            "Hover a photo for its ⇄ / zoom / move / rotate buttons",
        ]
        .iter()
        .enumerate()
        {
            painter.text(
                egui::pos2(
                    drop_zone.center().x,
                    drop_zone.bottom() + 26.0 + index as f32 * 22.0,
                ),
                egui::Align2::CENTER_CENTER,
                *line,
                egui::FontId::proportional(14.0),
                MUTED,
            );
        }
    }

    /// Paint every photo into its cell, honouring the live drag preview.
    ///
    /// # What it does
    /// For each cell: ask [`Self::preview_photo_index`] which photo belongs there *right now*,
    /// compute the crop UVs that match what the exporter would do, and draw the texture. Then
    /// overlays selection and drop-target highlights.
    ///
    /// # How to use
    /// Called from [`Self::canvas_ui`] after interactions have been processed, so the preview
    /// always reflects the latest hover state.
    ///
    /// # Output
    /// Paints the grid plus 2 highlight outlines.
    fn paint_slots(&self, painter: &egui::Painter, slot_rects: &[egui::Rect]) {
        for (index, slot_rect) in slot_rects.iter().enumerate() {
            let Some(slot) = self.layout.slots.get(index).copied() else {
                continue;
            };
            let photo_index = self.preview_photo_index(index);
            let Some(photo) = self.photos.get(photo_index) else {
                continue;
            };

            // Crop to fill the cell without distorting the photo — identical maths to the export.
            // A mesh instead of `painter.image` so the crop can be rotated: the four corner UVs are
            // assigned in the order the rotation needs, which keeps the quad on the cell.
            let crop = self.layout.crop.get(index).copied().unwrap_or_default();
            paint_photo_quad(
                painter,
                photo.texture.id(),
                *slot_rect,
                render::crop_uv_quad(photo.aspect, slot.aspect(), crop, photo.rotation),
            );
        }

        // Click-selection outline.
        if let Some(selected) = self.selection
            && let Some(rect) = slot_rects.get(selected)
        {
            painter.rect_stroke(
                *rect,
                0.0,
                egui::Stroke::new(3.0, ACCENT),
                egui::StrokeKind::Inside,
            );
        }

        if let Some(drag) = &self.drag {
            if let Some(rect) = slot_rects.get(drag.source) {
                painter.rect_stroke(
                    *rect,
                    0.0,
                    egui::Stroke::new(3.0, ACCENT),
                    egui::StrokeKind::Inside,
                );
            }
            if let Some(target) = drag.target
                && let Some(rect) = slot_rects.get(target)
            {
                // Tint + thick outline so the destination is obvious at a glance.
                painter.rect_filled(
                    *rect,
                    0.0,
                    egui::Color32::from_rgba_unmultiplied(80, 220, 130, 40),
                );
                painter.rect_stroke(
                    *rect,
                    0.0,
                    egui::Stroke::new(5.0, DROP_GREEN),
                    egui::StrokeKind::Inside,
                );
            }
        }
    }

    /// Show a small floating hint next to the cursor while dragging.
    ///
    /// # What it does
    /// Tells the user what releasing will do ("Release to swap cell 2 ↔ cell 5") or why nothing
    /// will happen ("Drop onto another photo to swap").
    ///
    /// # How to use
    /// Called from [`Self::canvas_ui`]; no-op when no drag is active.
    ///
    /// # Output
    /// Draws one popup-styled area at the pointer.
    fn paint_drag_hint(&self, ui: &egui::Ui) {
        let Some(drag) = &self.drag else {
            return;
        };
        let Some(pointer) = ui.ctx().pointer_latest_pos() else {
            return;
        };
        let text = match drag.target {
            Some(target) => format!(
                "Release to swap cell {} ↔ cell {}",
                drag.source + 1,
                target + 1
            ),
            None => "Drop onto another photo to swap".to_string(),
        };

        egui::Area::new(egui::Id::unique("drag-hint"))
            .order(egui::Order::Tooltip)
            .interactable(false)
            .fixed_pos(pointer + egui::vec2(18.0, 18.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.label(egui::RichText::new(text).strong());
                });
            });
    }

    /// Show the spinner + progress bar card while a background job runs.
    ///
    /// # What it does
    /// Makes long operations legible: what is happening, how far along it is, and the destination.
    ///
    /// # How to use
    /// Called from [`Self::canvas_ui`] with the page rectangle so the card floats over the sheet.
    ///
    /// # Output
    /// Draws one foreground area; nothing when idle.
    fn paint_busy_overlay(&self, ui: &egui::Ui, page: egui::Rect) {
        let Some(job) = &self.job else {
            return;
        };
        let label = job.label();
        let detail = job.detail();
        let progress = job.progress();

        egui::Area::new(egui::Id::unique("busy-overlay"))
            .order(egui::Order::Foreground)
            .fixed_pos(page.center())
            .pivot(egui::Align2::CENTER_CENTER)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width(300.0);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(egui::RichText::new(label).strong());
                    });
                    ui.add(egui::ProgressBar::new(progress).show_percentage());
                    ui.label(egui::RichText::new(detail).small().color(MUTED));
                });
            });
    }

    // ---------------------------------------------------------------- panels

    /// Top toolbar: photo actions, paper options, export and log toggle.
    ///
    /// # What it does
    /// All the controls live here. Buttons that cannot run right now (busy, or no photos) are
    /// disabled rather than silently doing nothing, and every control carries a hover tooltip that
    /// explains what it does.
    ///
    /// # How to use
    /// Called once per frame from [`eframe::App::ui`], before the central panel.
    ///
    /// # Output
    /// May start loads/exports, reroll the layout, or change paper settings.
    fn toolbar_contents(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let busy = self.job.is_some();
        let has_photos = !self.photos.is_empty();

        ui.add_space(6.0);
        // Paper controls report "changed" through these so the grid can be rebuilt once, after the
        // rows, instead of in the middle of laying widgets out.
        let mut paper_changed = false;
        let previous_orientation = self.orientation;
        let previous_format = self.format;

        // Row 1 — photo actions on the left, export/log on the right. Keeping the two groups on
        // their own row means neither can be squeezed out when the window is narrow.
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!busy, egui::Button::new("Select Photos"))
                .on_hover_text(
                    "Choose 6–12 images (jpg, png, webp, tiff). Replaces the current set.",
                )
                .clicked()
            {
                self.pick_photos(ctx);
            }
            if ui
                .add_enabled(!busy && has_photos, egui::Button::new("New Layout"))
                .on_hover_text("Reroll the grid shape with a fresh random seed")
                .clicked()
            {
                self.regenerate_layout();
            }
            if ui
                .add_enabled(!busy && has_photos, egui::Button::new("Shuffle"))
                .on_hover_text("Keep the grid, move the photos around")
                .clicked()
            {
                self.shuffle_photos();
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(!busy && has_photos, egui::Button::new("Export…"))
                    .on_hover_text(match &self.output_path {
                        Some(path) => format!(
                            "Choose a folder and name, then write the page (suggested: {})",
                            path.display()
                        ),
                        None => "Choose a folder and file name, then write the page".to_string(),
                    })
                    .clicked()
                {
                    self.export_clicked(ctx);
                }
                let toggle = if self.show_log {
                    "Hide Log"
                } else {
                    "Show Log"
                };
                if ui
                    .button(toggle)
                    .on_hover_text("Everything the app did, with reasons for anything that failed")
                    .clicked()
                {
                    self.show_log = !self.show_log;
                }
            });
        });

        // Row 2 — the page itself: shape, colours, spacing, resolution, seed.
        ui.horizontal_wrapped(|ui| {
            ui.label("Format:");
            egui::ComboBox::from_id_salt("format-box")
                .selected_text(self.format.label())
                .width(110.0)
                .show_ui(ui, |ui| {
                    for format in PageFormat::ALL {
                        // Show the resulting page size so the choice is concrete, not abstract.
                        let (width, height) = self.orientation.arrange(format.portrait_mm());
                        ui.selectable_value(
                            &mut self.format,
                            format,
                            format!(
                                "{}  ({:.0}×{:.0} mm)",
                                format.label(),
                                width.round(),
                                height.round()
                            ),
                        );
                    }
                })
                .response
                .on_hover_text(
                    "Page shape: A4 and US Letter are print sizes; Square and 4:3 / 16:9 / 21:9 / 32:9 are screen/photo formats",
                );

            egui::ComboBox::from_id_salt("orientation-box")
                .selected_text(self.orientation.label())
                .width(96.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.orientation, Orientation::Portrait, "Portrait");
                    ui.selectable_value(
                        &mut self.orientation,
                        Orientation::Landscape,
                        "Landscape",
                    );
                })
                .response
                .on_hover_text(
                    "Portrait or landscape. Both apply to every format, so 16:9 landscape is 297×167 mm.",
                );

            // Free-form sheets have no preset to show in the two boxes above, so say so and offer
            // the one-click way back.
            if self.page().is_free_form() {
                let (width_mm, height_mm) = self.page().mm();
                ui.label(
                    egui::RichText::new(format!(
                        "free form {width_mm:.0}×{height_mm:.0} mm"
                    ))
                    .small()
                    .color(MUTED),
                )
                .on_hover_text(
                    "This page was resized by dragging its edge. Pick Format or Orientation to go back to a preset.",
                );
                if ui
                    .small_button("Use preset")
                    .on_hover_text("Drop the hand-dragged size and go back to the format above")
                    .clicked()
                {
                    self.free_form = None;
                    // Re-flow rather than re-roll: the tree and every photo's framing stay, exactly
                    // as they did when the page was dragged out of shape.
                    self.layout
                        .reflow(self.canvas_px(), self.margin_px(), self.gutter_px());
                    self.status = Status::info(format!(
                        "Back to {} — the grid re-flowed to fit.",
                        self.page().label()
                    ));
                }
            }

            // Border colour: the page behind the photos. Repainting it needs no re-layout.
            ui.label("Border:");
            egui::ComboBox::from_id_salt("border-box")
                .selected_text(self.border.label())
                .width(84.0)
                .show_ui(ui, |ui| {
                    for border in PageBorder::ALL {
                        ui.selectable_value(&mut self.border, border, border.label());
                    }
                })
                .response
                .on_hover_text("Colour of the page: shows through the gaps and around the photos");

            ui.label("Margin:");
            let margin_changed = ui
                .add_enabled(
                    !busy,
                    egui::DragValue::new(&mut self.margin_mm)
                        .range(0.0..=40.0)
                        .speed(0.5)
                        .suffix(" mm"),
                )
                .on_hover_text("Border around the photos")
                .changed();
            paper_changed |= margin_changed;

            ui.label("Gap:");
            let gap_changed = ui
                .add_enabled(
                    !busy,
                    egui::DragValue::new(&mut self.gap_mm)
                        .range(0.0..=20.0)
                        .speed(0.5)
                        .suffix(" mm"),
                )
                .on_hover_text("Space between photos")
                .changed();
            paper_changed |= gap_changed;

            // Export quality: drag (or click to type) any resolution between MIN_DPI and MAX_DPI.
            ui.label("PPI:");
            let dpi_changed = ui
                .add_enabled(
                    !busy,
                    egui::DragValue::new(&mut self.dpi)
                        .range(MIN_DPI..=MAX_DPI)
                        .speed(10)
                        .suffix(" ppi"),
                )
                .on_hover_text(format!(
                    "Export resolution in pixels per inch.\n\
                     The resulting page size is shown in the status bar.\n\
                     300 is print quality, 150 makes small files, 600–1200 is for large prints.\n\
                     Drag, or click and type a number ({MIN_DPI}–{MAX_DPI})."
                ))
                .changed();
            paper_changed |= dpi_changed;

            ui.separator();
            let seed_label = match self.last_seed {
                Some(seed) => format!("seed {seed}"),
                None => "seed –".to_string(),
            };
            ui.label(egui::RichText::new(seed_label).small().color(MUTED))
                .on_hover_text("Layouts are random. Reproduce this one with --seed <number> on the command line.");
        });

        // Paper changes invalidate the grid, so reroll it once the controls are settled.
        let preset_changed =
            self.orientation != previous_orientation || self.format != previous_format;
        if preset_changed {
            // Picking a preset is how you leave a hand-dragged page behind.
            self.free_form = None;
        }
        if paper_changed || preset_changed {
            if has_photos {
                debug!(
                    "paper settings changed ({} ppi), regenerating the grid",
                    self.dpi
                );
            }
            self.regenerate_layout();

            // Warn before the user waits minutes for a 1200 ppi export.
            if self.dpi > WARN_DPI {
                let (width, height) = self.canvas_px();
                self.status = Status::warning(format!(
                    "{} ppi means a {width}×{height} px page ({:.0} MB per page in memory).",
                    self.dpi,
                    page_memory_mb(width, height)
                ))
                .with_hint(
                    "300 ppi is print quality for A4; go higher only for large-format printing.",
                );
                self.show_log = true;
            }
        }
        ui.add_space(6.0);
    }
    /// Bottom status bar: severity-tagged message, hint and a summary of the current page.
    ///
    /// # What it does
    /// The fastest feedback channel: what just happened (left) and the current page setup (right),
    /// plus an explicit hint line for anything that went wrong.
    ///
    /// # How to use
    /// Called once per frame from [`eframe::App::ui`].
    ///
    /// # Output
    /// Two compact rows of text.
    fn status_contents(&mut self, ui: &mut egui::Ui) {
        let (tag, colour) = match self.status.severity {
            Severity::Info => ("info", MUTED),
            Severity::Success => ("ok", OK_GREEN),
            Severity::Warning => ("warn", WARN_YELLOW),
            Severity::Error => ("error", ERROR_RED),
        };

        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(tag).small().strong().color(colour));
            ui.label(&self.status.text);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(self.summary_text())
                        .small()
                        .color(MUTED),
                );
            });
        });

        if let Some(hint) = &self.status.hint {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(format!("→ {hint}"))
                        .small()
                        .color(MUTED),
                );
            });
        } else {
            // Keep the second row even when there is no hint: the panel's height decides how much
            // room the canvas gets, so a status change must not make the page jump around.
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(" ").small());
            });
        }
        ui.add_space(4.0);
    }

    /// One-line summary of the current page setup for the status bar.
    ///
    /// # What it does
    /// Reports photo count, orientation, DPI and pixel size so the print resolution is never a
    /// mystery.
    ///
    /// # Output
    /// A short string, or a "no photos" placeholder.
    fn summary_text(&self) -> String {
        if self.photos.is_empty() {
            return "no photos loaded".to_string();
        }
        let (width, height) = self.canvas_px();
        format!(
            "{} photos · {} · {} PPI · {width}×{height} px · margin {} mm · gap {} mm",
            self.photos.len(),
            self.page().label(),
            self.dpi,
            self.margin_mm,
            self.gap_mm
        )
    }

    /// Right-hand activity log panel.
    ///
    /// # What it does
    /// Shows the shared log buffer with colour-coded severities, a "errors only" filter and a
    /// clear button. This is where the "why did that fail" detail lives.
    ///
    /// # How to use
    /// Shown when `show_log` is true; opened automatically by [`Self::report_error`].
    ///
    /// # Output
    /// A resizable right panel with a scrollable, auto-scrolled list.
    fn log_contents(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Activity log").strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Clear").clicked() {
                    self.logs.clear();
                }
                let filter = if self.log_errors_only {
                    "Show all"
                } else {
                    "Problems only"
                };
                if ui
                    .small_button(filter)
                    .on_hover_text("Hide routine messages and keep warnings/errors")
                    .clicked()
                {
                    self.log_errors_only = !self.log_errors_only;
                }
            });
        });
        ui.separator();

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                if self.log_snapshot.is_empty() {
                    ui.label(
                        egui::RichText::new("Nothing logged yet.")
                            .small()
                            .color(MUTED),
                    );
                    return;
                }
                for entry in &self.log_snapshot {
                    // `Level` is ordered most-severe first, so Info+ are filtered by `> Warn`.
                    if self.log_errors_only && entry.level > log::Level::Warn {
                        continue;
                    }
                    let colour = match entry.level {
                        log::Level::Error => ERROR_RED,
                        log::Level::Warn => WARN_YELLOW,
                        log::Level::Info => OK_GREEN,
                        log::Level::Debug | log::Level::Trace => MUTED,
                    };
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(format!("{} {}", entry.stamp, entry.message))
                                .small()
                                .color(colour),
                        )
                        .wrap(),
                    );
                }
            });
    }

    /// Process clicks, right-clicks and drags for every visible cell.
    ///
    /// # What it does
    /// Allocates one interaction per cell, then routes the results to selection, the right-click
    /// menu, and the three action buttons that appear over the hovered cell
    /// (swap / zoom / move). The body of a photo no longer starts a gesture, so there is exactly one
    /// way to do each thing and the gestures can't be confused with each other.
    ///
    /// # How to use
    /// Called from [`Self::canvas_ui`] only while no background job or gesture is running.
    ///
    /// # Output
    /// May change `selection`, `drag`, `crop_drag` or the photo assignment, and returns the icon
    /// strip that should be painted on top of the photos.
    fn handle_slot_interactions(
        &mut self,
        ui: &mut egui::Ui,
        slot_rects: &[egui::Rect],
        canvas_rect: egui::Rect,
    ) -> Option<IconStrip> {
        let mut clicked = None;
        let mut hovered = None;

        for (index, slot_rect) in slot_rects.iter().enumerate() {
            let response = ui.interact(
                *slot_rect,
                ui.scope_id().with(("photo-cell", index)),
                egui::Sense::click_and_drag(),
            );

            if response.clicked() {
                clicked = Some(index);
            }
            if response.hovered() {
                hovered = Some(index);
            }

            if response.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }

            // Right-click menu: framing reset and removal.
            response.context_menu(|ui| {
                ui.label(egui::RichText::new(format!("Cell {}", index + 1)).strong());
                ui.separator();
                if ui
                    .button("Reset zoom & pan")
                    .on_hover_text(
                        "Centre and un-zoom the photo in this cell (its rotation is kept)",
                    )
                    .clicked()
                {
                    self.reset_crop(index);
                    ui.close();
                }
                if ui
                    .add_enabled(self.photos.len() > 1, egui::Button::new("Delete photo"))
                    .on_hover_text("Remove this photo from the collage (Delete key)")
                    .clicked()
                {
                    self.delete_photo(index);
                    ui.close();
                }
            });
        }

        // The buttons sit on top of the hovered photo, so a press there must not also select/reorder.
        let strip = hovered
            .and_then(|slot| slot_rects.get(slot).map(|rect| (slot, *rect)))
            .map(|(slot, rect)| self.icon_strip(slot, rect, canvas_rect));
        let pointer = ui.ctx().pointer_latest_pos();
        let over_icons = pointer.is_some_and(|position| {
            strip.is_some_and(|strip| strip.buttons.iter().any(|button| button.contains(position)))
        });

        if let Some(index) = clicked
            && !over_icons
        {
            self.handle_click(index);
        }

        let mut strip = strip?;

        // The buttons are handled from the pointer directly rather than as widgets: that keeps the
        // press away from the cell underneath (which only senses clicks) and makes "press and hold
        // the icon" exact regardless of hit-test ordering.
        if let Some(position) = pointer {
            strip.hovered = strip
                .buttons
                .iter()
                .position(|button| button.contains(position));
            if strip.hovered.is_some() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }

            let pressed = ui.ctx().input(|input| input.pointer.primary_pressed());
            if pressed
                && self.drag.is_none()
                && self.crop_drag.is_none()
                && let Some(index) = strip.hovered
            {
                match index {
                    // Swap: the photo drag-and-drop, started from the button.
                    0 => self.begin_drag(strip.slot),
                    // Zoom: up-right travel while the button is held.
                    1 => self.begin_icon_zoom(strip.slot, position),
                    // Move: pan the photo inside its frame.
                    2 => self.begin_pan(strip.slot, ui, slot_rects),
                    // Rotate: a single press turns the photo 90° clockwise (no drag).
                    _ => self.rotate_photo(strip.slot),
                }
            }
        }

        self.update_drag(ui, slot_rects);
        Some(strip)
    }

    /// Lay out the four action buttons over a cell.
    ///
    /// # What it does
    /// Builds a small strip (swap / zoom / move / rotate) centred on the cell and kept inside the
    /// canvas, so the buttons stay reachable even when the cell itself is small.
    ///
    /// # How to use
    /// ```ignore
    /// let strip = self.icon_strip(slot, cell_rect, canvas_rect);
    /// for button in strip.buttons { /* interact + paint */ }
    /// ```
    ///
    /// # Output
    /// The strip with its four button rectangles in screen space.
    fn icon_strip(&self, slot: usize, cell: egui::Rect, canvas: egui::Rect) -> IconStrip {
        let group = icon_group_rect(cell, canvas);
        let mut buttons = [egui::Rect::NOTHING; 4];
        for (index, button) in buttons.iter_mut().enumerate() {
            let left = group.left() + ICON_PAD + index as f32 * (ICON_SIZE + ICON_GAP);
            *button = egui::Rect::from_min_size(
                egui::pos2(left, group.top() + ICON_PAD),
                egui::vec2(ICON_SIZE, ICON_SIZE),
            );
        }
        IconStrip {
            slot,
            buttons,
            hovered: None,
        }
    }

    /// Start panning the photo inside the selected cell.
    ///
    /// # What it does
    /// Records where the pointer is, the current pan and how much slack the photo has on each axis
    /// (in screen pixels) so later pointer movement becomes a pan delta that can never slide the
    /// photo past its own edge.
    ///
    /// # How to use
    /// Called from [`Self::handle_slot_interactions`] when a drag starts on the *selected* cell.
    ///
    /// # Output
    /// `self.crop_drag` becomes `Some(Pan)`.
    fn begin_pan(&mut self, slot: usize, ui: &egui::Ui, slot_rects: &[egui::Rect]) {
        let Some(rect) = slot_rects.get(slot).copied() else {
            return;
        };
        let Some(pointer) = ui.ctx().pointer_latest_pos() else {
            return;
        };
        let crop = self.layout.crop.get(slot).copied().unwrap_or_default();
        let photo_index = self.preview_photo_index(slot);
        let Some(photo) = self.photos.get(photo_index) else {
            return;
        };
        let slot_geometry = self.layout.slots[slot];

        // Slack = how far the photo can still slide inside the cell at the current zoom.
        let (fit_u, fit_v) = render::crop_spans(photo.aspect, slot_geometry.aspect());
        let zoom = crop.zoom.clamp(1.0, Crop::MAX_ZOOM);
        let slack_x = (1.0 - (fit_u / zoom).clamp(0.01, 1.0)) * rect.width();
        let slack_y = (1.0 - (fit_v / zoom).clamp(0.01, 1.0)) * rect.height();

        self.selection = Some(slot);
        self.crop_drag = Some(CropDrag {
            slot,
            kind: CropDragKind::Pan {
                start_pointer: pointer,
                start_pan: crop.pan,
                slack_screen: (slack_x, slack_y),
                start_crop: crop,
            },
        });
        debug!(
            "pan started in cell {} (slack {slack_x:.0}×{slack_y:.0} px)",
            slot + 1
        );
    }

    /// Turn the photo in a cell 90° clockwise.
    ///
    /// # What it does
    /// Advances the *photo's* rotation by one quarter turn (wrapping at four), so it is drawn
    /// sideways. Rotation is stored on the photo rather than on the cell, which is what makes it
    /// survive everything else that happens to the collage: re-rolling the grid, resizing the page,
    /// swapping the photo into another cell, deleting a neighbour. Zoom and pan stay with the cell,
    /// so the grid never re-flows just because a photo was turned.
    ///
    /// # How to use
    /// Called from [`Self::handle_slot_interactions`] when the rotate icon is pressed. Each press
    /// turns once, so four presses return the photo to upright.
    ///
    /// # Output
    /// Updates the photo's [`Rotation`], selects the cell, and reports the new angle in the status bar.
    fn rotate_photo(&mut self, slot: usize) {
        let Some(&photo_index) = self.layout.assignment.get(slot) else {
            return;
        };
        let Some(photo) = self.photos.get_mut(photo_index) else {
            return;
        };
        photo.rotation = photo.rotation.cw();
        let rotation = photo.rotation;
        let name = photo
            .path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| format!("photo {}", photo_index + 1));
        self.selection = Some(slot);

        let degrees = rotation.degrees();
        info!(
            "photo {} ({name}) rotated to {degrees}° clockwise; the angle stays with the photo",
            photo_index + 1
        );
        self.status = if rotation.is_upright() {
            Status::info(format!("Cell {} is upright again.", slot + 1))
        } else {
            Status::info(format!("Cell {} rotated {degrees}° clockwise.", slot + 1)).with_hint(
                "The angle belongs to the photo: it survives New Layout, page resizes and moves.",
            )
        };
    }

    /// Start zooming the selected photo from the magnifier button.
    ///
    /// # What it does
    /// Records the zoom and the pointer position at the moment the button is pressed. While the
    /// button is held, vertical travel changes the zoom (up = closer, down = further away), which is
    /// far easier to hit than a corner handle on a narrow cell.
    ///
    /// # How to use
    /// Called from [`Self::handle_slot_interactions`] when the zoom icon is pressed.
    ///
    /// # Output
    /// `self.crop_drag` becomes `Some(IconZoom)`.
    fn begin_icon_zoom(&mut self, slot: usize, pointer: egui::Pos2) {
        let crop = self.layout.crop.get(slot).copied().unwrap_or_default();
        self.selection = Some(slot);
        self.crop_drag = Some(CropDrag {
            slot,
            kind: CropDragKind::IconZoom {
                start_zoom: crop.zoom,
                start_pointer: pointer,
                start_crop: crop,
            },
        });
        debug!(
            "zoom started from the icon in cell {} at {:.2}×",
            slot + 1,
            crop.zoom
        );
    }

    /// Apply the active pan/zoom gesture, then finish or revert it.
    ///
    /// # What it does
    /// * While dragging: pans or zooms the cell's [`Crop`] live, clamped by the cell's slack (pan)
    ///   or by `Crop::MAX_ZOOM` (zoom). Only the photo inside the cell changes; the grid does not.
    /// * On release: keeps the framing and reports the zoom.
    /// * On abort (Escape, focus loss): restores the framing from before the gesture.
    ///
    /// # How to use
    /// Called every frame from [`Self::canvas_ui`]; a no-op unless a framing gesture is running.
    ///
    /// # Output
    /// Mutates `layout.crop[slot]` and `self.crop_drag`.
    fn update_crop_drag(&mut self, ui: &egui::Ui) {
        let Some(drag) = self.crop_drag else {
            return;
        };
        let slot = drag.slot;

        match drag.kind {
            CropDragKind::IconZoom {
                start_zoom,
                start_pointer,
                ..
            } => {
                if let Some(pointer) = ui.ctx().pointer_latest_pos() {
                    let delta = pointer - start_pointer;
                    // Right and up both mean "bigger", so the cursor follows the same projection.
                    ui.ctx().set_cursor_icon(if diagonal_travel(delta) >= 0.0 {
                        egui::CursorIcon::ZoomIn
                    } else {
                        egui::CursorIcon::ZoomOut
                    });
                    let mut crop = self.layout.crop.get(slot).copied().unwrap_or_default();
                    crop.set_zoom(zoom_from_icon_drag(start_zoom, delta));
                    self.layout.set_crop(slot, crop);
                }
            }
            CropDragKind::Pan {
                start_pointer,
                start_pan,
                slack_screen,
                ..
            } => {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                if let Some(pointer) = ui.ctx().pointer_latest_pos() {
                    let delta = pointer - start_pointer;
                    let mut crop = self.layout.crop.get(slot).copied().unwrap_or_default();
                    crop.pan = pan_from_delta(start_pan, delta, slack_screen);
                    self.layout.set_crop(slot, crop);
                }
            }
        }

        let released = ui
            .ctx()
            .input(|input| input.pointer.button_released(egui::PointerButton::Primary));
        let aborted = ui.ctx().input(|input| {
            !input.pointer.primary_down() || !input.focused || input.key_pressed(egui::Key::Escape)
        });

        if released {
            self.crop_drag = None;
            let crop = self.layout.crop.get(slot).copied().unwrap_or_default();
            info!(
                "cell {} framing: {:.2}× zoom, pan ({:.2}, {:.2})",
                slot + 1,
                crop.zoom,
                crop.pan.0,
                crop.pan.1
            );
            self.status = Status::info(format!(
                "Cell {} framing: {:.1}× zoom (right-click → Reset zoom & pan to undo).",
                slot + 1,
                crop.zoom
            ));
        } else if aborted {
            let start_crop = match drag.kind {
                CropDragKind::IconZoom { start_crop, .. }
                | CropDragKind::Pan { start_crop, .. } => start_crop,
            };
            self.layout.set_crop(slot, start_crop);
            self.crop_drag = None;
            debug!("framing gesture aborted, restored");
            self.status = Status::info("Framing cancelled — the photo is back where it was.");
        }
    }

    /// Delete the selected photo when the user presses Delete or Backspace.
    ///
    /// # What it does
    /// Keyboard half of the "remove a photo" feature. Ignored while a text field (e.g. an editable
    /// DragValue) has focus, so typing a number never deletes anything.
    ///
    /// # How to use
    /// Called once per frame from [`Self::canvas_ui`].
    ///
    /// # Output
    /// May shrink the collage by one photo.
    fn handle_delete_key(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let pressed = ctx.input(|input| {
            input.key_pressed(egui::Key::Delete) || input.key_pressed(egui::Key::Backspace)
        });
        if !pressed {
            return;
        }
        if let Some(selected) = self.selection {
            debug!("delete key pressed for cell {}", selected + 1);
            self.delete_photo(selected);
        }
    }

    /// Screen-space geometry derived from the current layout: cell rects, dividers and their hit
    /// strips.
    ///
    /// # What it does
    /// Maps canvas pixels to screen pixels. It is a function rather than inline expressions because
    /// the layout can change *during* a frame (a photo deleted, a border dragged), and the painting
    /// that follows the interactions has to use the new geometry.
    ///
    /// # How to use
    /// ```ignore
    /// let (cells, dividers, strips) = self.screen_geometry(page, scale);
    /// ```
    ///
    /// # Output
    /// `(cell_rects, dividers, divider_hit_strips)` in screen coordinates.
    fn screen_geometry(
        &self,
        page: egui::Rect,
        scale: f32,
    ) -> (Vec<egui::Rect>, Vec<Divider>, Vec<egui::Rect>) {
        let slot_rects: Vec<egui::Rect> = self
            .layout
            .slots
            .iter()
            .map(|slot| {
                egui::Rect::from_min_size(
                    page.min + egui::vec2(slot.x as f32, slot.y as f32) * scale,
                    egui::vec2(slot.w as f32, slot.h as f32) * scale,
                )
            })
            .collect();

        let (canvas_w, canvas_h) = self.canvas_px();
        let dividers =
            self.layout
                .dividers((canvas_w, canvas_h), self.margin_px(), self.gutter_px());
        // Hit areas are inflated so a thin gap stays grabbable on a scaled-down page, and so a
        // zero gap still has a band to hit: `expand2` leaves `2 * DIVIDER_GRAB_PAD` points of width
        // even when the gutter itself is zero. The blue fill uses the real gutter when it has any.
        let divider_strips: Vec<egui::Rect> = dividers
            .iter()
            .map(|divider| {
                let strip = egui::Rect::from_min_size(
                    page.min + egui::vec2(divider.strip.x as f32, divider.strip.y as f32) * scale,
                    egui::vec2(divider.strip.w as f32, divider.strip.h as f32) * scale,
                );
                match divider.axis {
                    Axis::Vertical => strip.expand2(egui::vec2(DIVIDER_GRAB_PAD, 0.0)),
                    Axis::Horizontal => strip.expand2(egui::vec2(0.0, DIVIDER_GRAB_PAD)),
                }
            })
            .collect();

        (slot_rects, dividers, divider_strips)
    }

    /// Start resizing the sheet by dragging one of its edges.
    ///
    /// # What it does
    /// Remembers the edge, the anchor (the opposite edge, which stays put on screen), the display
    /// scale and the page as it was, so the drag can be measured against fixed geometry and undone
    /// with Escape. Cancels any cell selection or in-flight gesture so the two cannot overlap.
    ///
    /// # How to use
    /// Called from [`Self::canvas_ui`] when a press lands on a page edge.
    ///
    /// # Output
    /// `self.page_drag` becomes `Some`.
    fn begin_page_drag(&mut self, edge: PageEdge, page: egui::Rect, scale: f32) {
        self.selection = None;
        self.drag = None;
        self.resize = None;
        self.crop_drag = None;
        self.page_drag = Some(PageDrag {
            edge,
            anchor: match edge {
                PageEdge::Left => page.right(),
                PageEdge::Right => page.left(),
                PageEdge::Top => page.bottom(),
                PageEdge::Bottom => page.top(),
            },
            start_rect: page,
            scale,
            start_page: self.page(),
        });
        debug!(
            "page edge drag started on {:?} (page {})",
            edge,
            self.page().label()
        );
    }

    /// Follow the pointer with the page edge being dragged, and finish on release.
    ///
    /// # What it does
    /// * While the button is held: converts the pointer position into the length of that side in
    ///   millimetres (using the frozen scale, so the edge tracks the cursor exactly), stores it as a
    ///   free-form page — which is what makes the sheet stop being a preset — and re-flows the grid
    ///   into the new printable area.
    /// * On release: keeps the new size and reports it.
    /// * On abort (Escape, focus loss): restores the page exactly as it was.
    ///
    /// # How to use
    /// Called every frame from [`Self::canvas_ui`]; a no-op unless a page-edge drag is running.
    ///
    /// # Output
    /// Mutates `self.page_drag`, `self.free_form` and the layout's slots.
    fn update_page_drag(&mut self, ui: &egui::Ui) {
        let Some(drag) = self.page_drag else {
            return;
        };

        ui.ctx().set_cursor_icon(match drag.edge.axis() {
            Axis::Vertical => egui::CursorIcon::ResizeHorizontal,
            Axis::Horizontal => egui::CursorIcon::ResizeVertical,
        });

        if let Some(pointer) = ui.ctx().pointer_latest_pos() {
            // Screen pixels per millimetre: the canvas is `dpi / 25.4` px per mm, drawn at `scale`.
            let px_per_mm = drag.scale * self.dpi as f32 / 25.4;
            // Distance from the anchor (the opposite edge) to the cursor, measured outwards.
            let coordinate = match drag.edge.axis() {
                Axis::Vertical => pointer.x,
                Axis::Horizontal => pointer.y,
            };
            let extent_px = if drag.edge.is_leading() {
                drag.anchor - coordinate
            } else {
                coordinate - drag.anchor
            };
            let (width_mm, height_mm) = drag.start_page.mm();
            let start_side_mm = match drag.edge.axis() {
                Axis::Vertical => width_mm,
                Axis::Horizontal => height_mm,
            };
            let delta_mm = extent_px / px_per_mm - start_side_mm;
            let page = drag.start_page.moved_edge(drag.edge, delta_mm);
            self.free_form = Some(page.mm());
            self.layout
                .reflow(self.canvas_px(), self.margin_px(), self.gutter_px());
        }

        let (released, aborted) = ui.ctx().input(|input| {
            (
                input.pointer.button_released(egui::PointerButton::Primary),
                !input.pointer.primary_down()
                    || !input.focused
                    || input.key_pressed(egui::Key::Escape),
            )
        });

        if released {
            let finished = self.page_drag.take().expect("page drag was just read");
            let (width_mm, height_mm) = self.page().mm();
            info!(
                "page edge resized: {:?} -> free form {:.0} x {:.0} mm ({}x{} px at {} ppi)",
                finished.edge,
                width_mm,
                height_mm,
                self.canvas_px().0,
                self.canvas_px().1,
                self.dpi
            );
            self.status = Status::success(format!(
                "Free-form page: {width_mm:.0} × {height_mm:.0} mm — pick Format to go back to a preset."
            ))
            .with_hint("Drag any page edge again to change the ratio, or pick a preset format.");
        } else if aborted {
            let finished = self.page_drag.take().expect("page drag was just read");
            self.free_form = match finished.start_page {
                Page::FreeForm {
                    width_mm,
                    height_mm,
                } => Some((width_mm, height_mm)),
                Page::Standard(_) => None,
            };
            self.layout
                .reflow(self.canvas_px(), self.margin_px(), self.gutter_px());
            debug!("page edge drag aborted, page restored");
            self.status = Status::info("Resize cancelled — the page is back to its old size.");
        }
    }

    /// Where to draw the page while a page-edge drag is running.
    ///
    /// # What it does
    /// Anchors the page on the edge opposite the one being dragged and keeps its other axis
    /// centred where it was, so the dragged edge sits exactly under the cursor instead of the whole
    /// sheet re-fitting itself every frame.
    ///
    /// # How to use
    /// Called from [`Self::canvas_ui`] for as long as `self.page_drag` is `Some`.
    ///
    /// # Output
    /// The page rectangle in screen space.
    fn dragged_page_rect(&self, drag: PageDrag) -> egui::Rect {
        let (width_px, height_px) = self.canvas_px();
        let size = egui::vec2(width_px as f32, height_px as f32) * drag.scale;
        let centre = drag.start_rect.center();
        match drag.edge {
            PageEdge::Left => egui::Rect::from_min_max(
                egui::pos2(drag.anchor - size.x, centre.y - size.y / 2.0),
                egui::pos2(drag.anchor, centre.y + size.y / 2.0),
            ),
            PageEdge::Right => egui::Rect::from_min_max(
                egui::pos2(drag.anchor, centre.y - size.y / 2.0),
                egui::pos2(drag.anchor + size.x, centre.y + size.y / 2.0),
            ),
            PageEdge::Top => egui::Rect::from_min_max(
                egui::pos2(centre.x - size.x / 2.0, drag.anchor - size.y),
                egui::pos2(centre.x + size.x / 2.0, drag.anchor),
            ),
            PageEdge::Bottom => egui::Rect::from_min_max(
                egui::pos2(centre.x - size.x / 2.0, drag.anchor),
                egui::pos2(centre.x + size.x / 2.0, drag.anchor + size.y),
            ),
        }
    }

    /// Highlight the page edge that a drag would grab.
    ///
    /// # What it does
    /// Paints a thin band just inside the sheet edge — light blue while hovered, deeper blue while
    /// being dragged — matching how cell borders report themselves, so both kinds of resize read the
    /// same way.
    ///
    /// # How to use
    /// Called from [`Self::canvas_ui`] after the photos are painted.
    ///
    /// # Output
    /// Draws at most one band.
    fn paint_page_edge_fill(
        &self,
        painter: &egui::Painter,
        page: egui::Rect,
        hovered: Option<PageEdge>,
    ) {
        let Some(edge) = self.page_drag.map(|drag| drag.edge).or(hovered) else {
            return;
        };
        let colour = if self.page_drag.is_some() {
            DIVIDER_DRAG
        } else {
            DIVIDER_HOVER
        };
        let band = PAGE_EDGE_BAND
            .min(page.width() / 4.0)
            .min(page.height() / 4.0);
        let rect = match edge {
            PageEdge::Left => {
                egui::Rect::from_min_max(page.min, egui::pos2(page.left() + band, page.bottom()))
            }
            PageEdge::Right => {
                egui::Rect::from_min_max(egui::pos2(page.right() - band, page.top()), page.max)
            }
            PageEdge::Top => {
                egui::Rect::from_min_max(page.min, egui::pos2(page.right(), page.top() + band))
            }
            PageEdge::Bottom => {
                egui::Rect::from_min_max(egui::pos2(page.left(), page.bottom() - band), page.max)
            }
        };
        painter.rect_filled(rect, 0.0, colour);
    }

    /// Paint the page and handle its interactions.
    ///
    /// # What it does
    /// Fits the sheet into the available space, draws the page shadow, delegates the grid painting
    /// and then the overlays (drag hint, busy card).
    ///
    /// # How to use
    /// The body of the central panel; called once per frame.
    ///
    /// # Output
    /// Painting + interaction side effects.
    fn canvas_ui(&mut self, ui: &mut egui::Ui) {
        let available = ui.available_size();
        let (rect, _background_response) = ui.allocate_exact_size(available, egui::Sense::hover());
        let painter = ui.painter_at(rect);

        if self.photos.is_empty() || self.layout.is_empty() {
            self.paint_empty_state(&painter, rect);
            self.paint_busy_overlay(ui, rect);
            self.paint_drop_overlay(ui, rect);
            return;
        }

        let (canvas_w, canvas_h) = self.canvas_px();
        // Fit with a fixed 28 px breathing room so the page shadow is never clipped.
        let padding = 28.0;
        let mut scale = ((rect.width() - padding * 2.0) / canvas_w as f32)
            .min((rect.height() - padding * 2.0) / canvas_h as f32)
            .max(0.01);
        let mut page = egui::Rect::from_center_size(
            rect.center(),
            egui::vec2(canvas_w as f32 * scale, canvas_h as f32 * scale),
        );

        // The sheet's own edges are handles that turn a preset into a free-form page. They are
        // handled before anything is painted or measured, because moving one changes the page that
        // everything else is derived from. A running drag freezes the display scale, so the edge
        // stays glued to the cursor instead of the page re-fitting itself under the pointer.
        let mut hovered_edge = None;
        if self.job.is_none() {
            if self.page_drag.is_some() {
                self.update_page_drag(ui);
                if let Some(drag) = self.page_drag {
                    scale = drag.scale;
                    page = self.dragged_page_rect(drag);
                }
            } else if self.resize.is_none()
                && let Some(pointer) = ui.ctx().pointer_latest_pos()
            {
                hovered_edge = hovered_page_edge(page, pointer);
                if let Some(edge) = hovered_edge {
                    ui.ctx().set_cursor_icon(match edge.axis() {
                        Axis::Vertical => egui::CursorIcon::ResizeHorizontal,
                        Axis::Horizontal => egui::CursorIcon::ResizeVertical,
                    });
                    if ui.ctx().input(|input| input.pointer.primary_pressed()) {
                        self.begin_page_drag(edge, page, scale);
                    }
                }
            }
        }

        painter.rect_filled(
            page.translate(egui::vec2(0.0, 3.0)).expand(3.0),
            3.0,
            egui::Color32::from_black_alpha(140),
        );
        painter.rect_filled(page, 1.0, self.border_color());
        // A black page has no visible shadow, so give it a hairline outline instead.
        if self.border == PageBorder::Black {
            painter.rect_stroke(
                page,
                1.0,
                egui::Stroke::new(1.0, egui::Color32::from_gray(90)),
                egui::StrokeKind::Outside,
            );
        }

        // Report the on-screen page geometry whenever it changes: this is what "my collage is
        // scaled/cropped oddly" investigations need, and it keeps -vvv useful for debugging.
        if self.last_page_debug != Some((page, scale)) {
            self.last_page_debug = Some((page, scale));
            trace!(
                "page rect {:.1},{:.1} {:.1}x{:.1} (points) scale {scale:.4} px_per_point {:.2}",
                page.min.x,
                page.min.y,
                page.width(),
                page.height(),
                ui.ctx().pixels_per_point()
            );
        }

        // Cell rectangles, borders and their hit strips in screen space.
        let (slot_rects, dividers, divider_strips) = self.screen_geometry(page, scale);

        // Interaction is disabled while a job runs: swapping cells that are being exported would
        // be confusing even though the export uses a snapshot.
        let mut hovered_divider = None;
        let mut icon_strip = None;
        if self.job.is_none() {
            self.handle_delete_key(ui.ctx());
            // A live resize, swap-drag or framing gesture owns the pointer; cell clicks and corner
            // handles must not fight it.
            if self.resize.is_none() {
                self.update_crop_drag(ui);
                // The photo-swap drag has to be advanced every frame too — it is started from the
                // swap icon and finished on release, both outside the cell interaction block.
                self.update_drag(ui, &slot_rects);
                if self.drag.is_none() && self.crop_drag.is_none() {
                    let photos_before = self.photos.len();
                    icon_strip = self.handle_slot_interactions(ui, &slot_rects, rect);
                    // A delete during the frame invalidates the strip's geometry.
                    if self.photos.len() != photos_before {
                        icon_strip = None;
                    }
                }
            }
            // Borders are registered *after* the cells so their grab band sits on top. egui resolves
            // overlapping widgets in favour of the last one registered, and with a zero gap the
            // cells tile the whole page: registered first, the border band would lose every hit and
            // the border could not be grabbed at all.
            hovered_divider = self.handle_divider_interactions(ui, &dividers, &divider_strips);
            self.update_resize(ui, page.min, scale);
        }

        // Interactions can change the layout (a photo deleted, a border moved), so re-derive the
        // geometry before painting: painting stale lists would draw obsolete cells and panic on
        // the index when the cell count shrank.
        let (slot_rects, dividers, divider_strips) = self.screen_geometry(page, scale);

        self.paint_slots(&painter, &slot_rects);
        self.paint_divider_fill(&painter, &dividers, &divider_strips, hovered_divider);
        self.paint_page_edge_fill(&painter, page, hovered_edge);
        if let Some(strip) = icon_strip {
            paint_icon_strip(ui, &strip);
        }
        self.paint_drag_hint(ui);
        self.paint_busy_overlay(ui, page);
        self.paint_drop_overlay(ui, rect);
    }
}

impl eframe::App for CollageApp {
    /// Called every frame: poll the workers, then lay out the three panels.
    ///
    /// # What it does
    /// Order matters in egui — panels added first are outermost — so this is: toolbar (top),
    /// status bar (bottom), activity log (right), and finally the canvas, which takes the rest.
    ///
    /// # How to use
    /// Implemented for eframe; not called directly.
    ///
    /// # Output
    /// One full frame of UI, plus any side effects of the interactions.
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_jobs(&ctx);
        self.handle_file_drops(&ctx);
        self.export_conflict_modal(&ctx);
        self.refresh_log_snapshot();

        egui::Panel::top("toolbar").show(ui, |ui| self.toolbar_contents(ui, &ctx));

        egui::Panel::bottom("status-bar").show(ui, |ui| self.status_contents(ui));

        if self.show_log {
            egui::Panel::right("activity-log")
                .resizable(true)
                .default_size(340.0)
                .show(ui, |ui| {
                    ui.set_min_width(300.0);
                    self.log_contents(ui);
                });
        }

        egui::CentralPanel::no_frame()
            .frame(egui::Frame::NONE.fill(BACKDROP))
            .show(ui, |ui| self.canvas_ui(ui));
    }
}

/// Decode one photo into a preview-sized colour image.
///
/// # What it does
/// Runs on a worker thread: loads the file with EXIF orientation applied, records the true aspect
/// ratio (from the full-size image, so the grid is right) and downsizes to [`PREVIEW_MAX_EDGE`]
/// for the texture.
///
/// # How to use
/// ```ignore
/// match decode_preview(path) { Ok((aspect, image)) => { /* send to the UI */ } Err(reason) => { /* report */ } }
/// ```
///
/// # Output
/// `(aspect_ratio, ColorImage)` or a user-facing reason string.
fn decode_preview(path: &Path) -> Result<(f32, egui::ColorImage), String> {
    let image = render::load_oriented_image(path)?;
    let (width, height) = image.dimensions();
    let aspect = width as f32 / height.max(1) as f32;
    let thumbnail = image
        .thumbnail(PREVIEW_MAX_EDGE, PREVIEW_MAX_EDGE)
        .to_rgb8();
    let size = [thumbnail.width() as usize, thumbnail.height() as usize];
    Ok((aspect, egui::ColorImage::from_rgb(size, thumbnail.as_raw())))
}

/// Rough memory a page of this size needs as 8-bit RGB, in mebibytes.
///
/// # What it does
/// A4 holds 3 bytes per pixel; the export peaks around twice this because the finished page and
/// the tiles are alive at the same time. Used to explain why high resolutions are slow.
///
/// # How to use
/// `page_memory_mb(2480, 3508)` ≈ 25 MB, `page_memory_mb(9921, 14032)` ≈ 398 MB.
///
/// # Output
/// Megabytes (`1024²` bytes), for messages only.
fn page_memory_mb(width: u32, height: u32) -> f64 {
    (width as f64 * height as f64 * 3.0) / (1024.0 * 1024.0)
}

/// Turn a pointer position into a split ratio for a divider drag.
///
/// # What it does
/// Maps screen coordinates back into canvas pixels, subtracts the split's origin along the drag
/// axis, and centres the gutter under the cursor before dividing by the usable length. Centring
/// matters: without it the border would jump half a gutter as soon as the drag starts.
///
/// # How to use
/// ```ignore
/// let ratio = ratio_for_pointer(axis, divider.area, gutter_px, pointer, page.min, scale);
/// let applied = layout.set_divider_ratio(&divider.path, ratio); // clamps
/// ```
///
/// # Output
/// An unclamped ratio (may be negative or > 1); [`Layout::set_divider_ratio`] is what keeps it in
/// `MIN_RATIO..=MAX_RATIO`.
fn ratio_for_pointer(
    axis: Axis,
    area: grid::Slot,
    gutter_px: u32,
    pointer: egui::Pos2,
    page_min: egui::Pos2,
    scale: f32,
) -> f32 {
    let canvas = egui::pos2(
        (pointer.x - page_min.x) / scale,
        (pointer.y - page_min.y) / scale,
    );
    let (along, origin, length) = match axis {
        Axis::Vertical => (canvas.x, area.x as f32, area.w as f32),
        Axis::Horizontal => (canvas.y, area.y as f32, area.h as f32),
    };
    let available = (length - gutter_px as f32).max(1.0);
    (along - origin - gutter_px as f32 / 2.0) / available
}

/// Zoom implied by dragging the magnifier button.
///
/// # What it does
/// Projects the pointer movement onto the **up-right diagonal** and maps that to an exponential
/// zoom: 180 px of travel along the diagonal doubles the zoom. Moving up or moving right both push
/// along that diagonal (so either works), moving down or left pull back along it, and the two
/// perpendicular directions (↖ and ↘) leave the zoom alone.
///
/// This follows the convention used for resizing objects everywhere (Figma, PowerPoint, Photoshop):
/// dragging a corner *outward* makes the thing bigger, so the top-right outward direction is the
/// "bigger" direction. Zooming itself has no such convention — apps use wheel, pinch or keys — so
/// the corner rule is the most familiar thing to borrow.
///
/// # How to use
/// ```ignore
/// let zoom = zoom_from_icon_drag(start_zoom, pointer - start_pointer);
/// crop.set_zoom(zoom); // clamps to 1.0..=Crop::MAX_ZOOM
/// ```
///
/// # Output
/// The unclamped zoom factor; `Crop::set_zoom` applies the limits.
fn zoom_from_icon_drag(start_zoom: f32, delta: egui::Vec2) -> f32 {
    start_zoom * 2.0_f32.powf(diagonal_travel(delta) / 180.0)
}

/// Signed travel along the "bigger" diagonal (right and up are positive).
///
/// # What it does
/// `(dx - dy) / √2` — the length of `delta` projected onto the unit vector pointing up and to the
/// right. It is exposed separately so the caller can pick the `ZoomIn`/`ZoomOut` cursor from the
/// same number the zoom uses.
///
/// # Output
/// Positive for up/right movement, negative for down/left, ~0 for the perpendicular diagonals.
fn diagonal_travel(delta: egui::Vec2) -> f32 {
    (delta.x - delta.y) / std::f32::consts::SQRT_2
}

/// Pan implied by dragging the photo itself.
///
/// # What it does
/// Converts a pointer delta in screen pixels into a change of [`Crop::pan`], dividing by the slack
/// the photo has on each axis so dragging across the whole slack moves the framing exactly 0 → 1.
/// The sign is inverted because the crop window moves opposite to the photo: dragging the picture
/// right means showing more of its left side.
///
/// # How to use
/// ```ignore
/// crop.pan = pan_from_delta(start_pan, delta, slack_screen);
/// ```
///
/// # Output
/// A clamped `(x, y)` pan in `0.0..=1.0`.
fn pan_from_delta(
    start_pan: (f32, f32),
    delta: egui::Vec2,
    slack_screen: (f32, f32),
) -> (f32, f32) {
    let dx = if slack_screen.0 > 1.0 {
        -delta.x / slack_screen.0
    } else {
        0.0
    };
    let dy = if slack_screen.1 > 1.0 {
        -delta.y / slack_screen.1
    } else {
        0.0
    };
    (
        (start_pan.0 + dx).clamp(0.0, 1.0),
        (start_pan.1 + dy).clamp(0.0, 1.0),
    )
}

/// Collect the image files directly inside `folder`, sorted by name.
///
/// # What it does
/// Supports dropping a folder from Explorer: one level of `read_dir`, filtered by the extensions
/// the app can decode. Sorting keeps the load order (and therefore the photo numbering) stable.
///
/// # How to use
/// ```ignore
/// let paths = images_in_folder(Path::new("C:/Photos/Holiday"))?;
/// ```
///
/// # Output
/// The image paths (possibly empty) or the I/O error from reading the folder.
fn images_in_folder(folder: &Path) -> std::io::Result<Vec<PathBuf>> {
    const EXTENSIONS: [&str; 6] = ["jpg", "jpeg", "png", "webp", "tif", "tiff"];
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let supported = path
            .extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| {
                EXTENSIONS
                    .iter()
                    .any(|known| extension.eq_ignore_ascii_case(known))
            })
            .unwrap_or(false);
        if supported {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}

/// Shorten a long path for an on-screen label, keeping its tail (the file name) intact.
///
/// # What it does
/// `…/2024/Holiday/IMG_0042.jpg` instead of a string that runs off the window. Character counting
/// (not bytes) keeps it safe for non-ASCII paths.
///
/// # Output
/// The original string when it is short enough, otherwise an ellipsis plus its tail.
fn truncate_left(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let tail: String = text
        .chars()
        .skip(count - max_chars.saturating_sub(1))
        .collect();
    format!("…{tail}")
}

/// Where the icon strip for a cell goes: centred on the photo, kept inside the canvas.
///
/// # What it does
/// Centres the rounded group that holds the four buttons on the cell, on both axes, so the
/// buttons always sit over the picture they act on. Clamping to `canvas_rect` keeps them reachable
/// when a cell is smaller than the strip or hugs the page edge.
///
/// # How to use
/// ```ignore
/// let group = icon_group_rect(cell_rect, canvas_rect);
/// ```
///
/// # Output
/// The strip's outer rectangle (buttons are inset by `ICON_PAD`).
fn icon_group_rect(cell: egui::Rect, canvas: egui::Rect) -> egui::Rect {
    // Four buttons, three gaps between them, and padding on the outside: the group is sized for
    // every button so the strip stays centred on the cell instead of trailing off to one side.
    let width = 4.0 * ICON_SIZE + 3.0 * ICON_GAP + 2.0 * ICON_PAD;
    let height = ICON_SIZE + 2.0 * ICON_PAD;
    let desired = egui::Rect::from_center_size(cell.center(), egui::vec2(width, height));
    // Keep the strip on screen even for tiny cells or cells hugging the page edge.
    let x = desired.left().clamp(
        canvas.left() + 4.0,
        (canvas.right() - width - 4.0).max(canvas.left() + 4.0),
    );
    let y = desired.top().clamp(
        canvas.top() + 4.0,
        (canvas.bottom() - height - 4.0).max(canvas.top() + 4.0),
    );
    egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(width, height))
}

/// Draw one photo into a cell, honouring its crop and its rotation.
///
/// # What it does
/// Builds a textured quad whose corners sit on the cell rectangle and whose UVs come from
/// [`render::crop_uv_quad`]. Because the UVs are assigned per corner, the crop can be rotated a
/// quarter turn at a time without moving the quad — which is what `painter.image` cannot do.
///
/// # How to use
/// ```ignore
/// paint_photo_quad(painter, texture_id, cell_rect, render::crop_uv_quad(aspect, cell_aspect, crop));
/// ```
///
/// # Output
/// Adds one mesh to the painter; no state is changed.
fn paint_photo_quad(
    painter: &egui::Painter,
    texture: egui::TextureId,
    rect: egui::Rect,
    quad: [(f32, f32); 4],
) {
    let mut mesh = egui::Mesh::with_texture(texture);
    // Corners clockwise from the top-left, matching the order `crop_uv_quad` returns.
    let corners = [
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
    ];
    for (position, (u, v)) in corners.into_iter().zip(quad) {
        mesh.vertices.push(egui::epaint::Vertex {
            pos: position,
            uv: egui::pos2(u, v),
            color: egui::Color32::WHITE,
        });
    }
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    painter.add(egui::Shape::mesh(mesh));
}

/// The four action icons, drawn from the SVGs in `assets/icons`.
///
/// Bootstrap Icons (MIT — see `assets/icons/LICENSE`), with each file's fill pinned to white so the
/// icon can be tinted per button state.
const ICON_SWAP: &[u8] = include_bytes!("../assets/icons/swap.svg");
const ICON_ZOOM: &[u8] = include_bytes!("../assets/icons/zoom.svg");
const ICON_MOVE: &[u8] = include_bytes!("../assets/icons/move.svg");
const ICON_ROTATE: &[u8] = include_bytes!("../assets/icons/rotate-cw.svg");

/// The caption shown under each button while it is hovered.
const ICON_CAPTIONS: [&str; 4] = [
    "hold + drag: swap",
    "hold + drag ↗ bigger, ↙ smaller",
    "hold + drag: move photo",
    "click: rotate 90° clockwise",
];

/// Draw the four action buttons and their icons.
///
/// # What it does
/// Paints the strip background, one rounded button per action (highlighted under the cursor) and the
/// matching SVG icon on top. While a button is hovered its caption is drawn below the strip on a
/// black pill, so it stays readable whatever photo happens to be behind it.
///
/// # How to use
/// Called from [`CollageApp::canvas_ui`] after the photos are painted. The SVG loader must be
/// installed (see [`CollageApp::new`]).
///
/// # Output
/// Draws the strip and, on hover, one caption; no state is changed.
fn paint_icon_strip(ui: &egui::Ui, strip: &IconStrip) {
    let painter = ui.painter();
    let bounds = strip
        .buttons
        .iter()
        .fold(egui::Rect::NOTHING, |rect, button| rect.union(*button))
        .expand(ICON_PAD);
    painter.rect_filled(
        bounds,
        6.0,
        egui::Color32::from_rgba_unmultiplied(20, 20, 24, 225),
    );
    painter.rect_stroke(
        bounds,
        6.0,
        egui::Stroke::new(1.0, egui::Color32::from_gray(90)),
        egui::StrokeKind::Inside,
    );

    for (index, button) in strip.buttons.iter().enumerate() {
        let active = strip.hovered == Some(index);
        painter.rect_filled(
            *button,
            4.0,
            if active {
                ACCENT
            } else {
                egui::Color32::from_gray(48)
            },
        );
        // Black ink on the accent highlight, near-white otherwise.
        let ink = if active {
            egui::Color32::BLACK
        } else {
            egui::Color32::from_gray(235)
        };
        let (uri, bytes) = match index {
            0 => ("bytes://icon-swap.svg", ICON_SWAP),
            1 => ("bytes://icon-zoom.svg", ICON_ZOOM),
            2 => ("bytes://icon-move.svg", ICON_MOVE),
            _ => ("bytes://icon-rotate.svg", ICON_ROTATE),
        };
        egui::Image::from_bytes(uri, bytes)
            .tint(ink)
            .paint_at(ui, button.shrink(3.0));
    }

    if let Some(index) = strip.hovered {
        let caption = ICON_CAPTIONS[index.min(ICON_CAPTIONS.len() - 1)];
        let button = strip.buttons[index];
        let colour = egui::Color32::from_gray(235);
        let galley =
            painter.layout_no_wrap(caption.to_owned(), egui::FontId::proportional(11.0), colour);
        let size = galley.size();
        let top_left = egui::pos2(button.center().x - size.x / 2.0, bounds.bottom() + 4.0);
        // Opaque pill behind the text: the photos underneath are otherwise too busy to read against.
        painter.rect_filled(
            egui::Rect::from_min_size(top_left, size).expand2(egui::vec2(5.0, 3.0)),
            4.0,
            egui::Color32::from_rgba_unmultiplied(0, 0, 0, 225),
        );
        painter.galley(top_left, galley, colour);
    }
}

/// Find a free file name next to `path` by appending `_2`, `_3`, … before the extension.
///
/// # What it does
/// `collage.jpg` → `collage_2.jpg` when `collage.jpg` exists, then `collage_3.jpg`, and so on. The
/// suffix goes before the extension so the file type is preserved, and the longer left-to-right
/// numbering keeps names sortable.
///
/// # How to use
/// ```ignore
/// let free = unique_sibling(Path::new("out/collage.jpg"));
/// ```
///
/// # Output
/// A path that does not currently exist (or, after 999 attempts, `path` itself).
fn unique_sibling(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_else(|| "collage".to_string());
    let extension = path.extension().map(|ext| ext.to_os_string());

    for suffix in 2..1000 {
        let mut name = format!("{stem}_{suffix}");
        if let Some(extension) = &extension {
            name.push('.');
            name.push_str(&extension.to_string_lossy());
        }
        let candidate = path.with_file_name(name);
        if !candidate.exists() {
            return candidate;
        }
    }
    path.to_path_buf()
}

/// Shorten a path for display in a dialog: keep the tail, drop redundant middle folders.
///
/// # What it does
/// Uses the file name when the full path is long, so the dialog stays readable on 300-character
/// Windows paths while still identifying the file.
///
/// # Output
/// The full path when it is short, otherwise `…/<parent>/<file>`.
fn format_path(path: &Path) -> String {
    let full = path.display().to_string();
    if full.chars().count() <= 64 {
        return full;
    }
    let file = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    let parent = path
        .parent()
        .and_then(|parent| parent.file_name())
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    format!("…/{parent}/{file}")
}

/// Normalize a path returned by the native save dialog to a format the writer supports.
///
/// # What it does
/// The save dialog lets the user type anything, but [`render::save_image`] only writes JPEG, PNG
/// and AVIF (it picks the encoder from the extension). Keeping, say, `collage.webp` would silently
/// write JPEG bytes under a misleading name, so anything unrecognised becomes `.jpg` — the same
/// rule the CLI applies.
///
/// # How to use
/// ```ignore
/// let path = ensure_image_extension(chosen_path); // collage -> collage.jpg, collage.webp -> collage.jpg
/// ```
///
/// # Output
/// The original path when it ends in `.jpg`/`.jpeg`/`.png`/`.avif`, otherwise the same path with
/// its extension replaced by `jpg` (a warning is logged when the name had to change).
fn ensure_image_extension(path: PathBuf) -> PathBuf {
    let supported = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "jpg" | "jpeg" | "png" | "avif"
            )
        })
        .unwrap_or(false);

    if supported {
        path
    } else {
        let normalized = path.with_extension("jpg");
        warn!(
            "{} is not a JPEG, PNG or AVIF name; exporting as {}",
            path.display(),
            normalized.display()
        );
        normalized
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::{MAX_RATIO, MIN_RATIO, Orientation, PageFormat, PageSize, make_rng};
    use std::sync::Arc;

    /// The default page used by most of these tests.
    fn a4() -> PageSize {
        PageSize::new(PageFormat::A4, Orientation::Portrait)
    }

    /// Build an app state with `count` dummy photos and a real layout, without opening a window.
    ///
    /// Textures are created through a headless egui context, which is enough for the bookkeeping
    /// these tests exercise (they never paint).
    fn test_app(count: usize) -> (egui::Context, CollageApp) {
        let ctx = egui::Context::default();
        let photos: Vec<PhotoItem> = (0..count)
            .map(|index| {
                let image = egui::ColorImage::filled([4, 4], egui::Color32::from_rgb(10, 20, 30));
                PhotoItem {
                    path: PathBuf::from(format!("photo-{index}.jpg")),
                    texture: ctx.load_texture(format!("t{index}"), image, Default::default()),
                    aspect: 1.0,
                    rotation: Rotation::UPRIGHT,
                }
            })
            .collect();
        let (mut rng, _) = make_rng(Some(9));
        let layout = grid::build_layout(&vec![1.0; count], a4().canvas_px(300), 118, 47, &mut rng);

        let app = CollageApp {
            photos,
            incoming: Vec::new(),
            layout,
            format: PageFormat::A4,
            free_form: None,
            border: PageBorder::White,
            orientation: Orientation::Portrait,
            margin_mm: 4.0,
            gap_mm: 4.0,
            dpi: 300,
            seed: None,
            last_seed: None,
            selection: Some(2),
            drag: None,
            resize: None,
            page_drag: None,
            crop_drag: None,
            export_conflict: None,
            status: Status::info("test"),
            job: None,
            output_path: None,
            failed_photos: Vec::new(),
            logs: Arc::new(LogStore::default()),
            log_revision: 0,
            log_snapshot: Vec::new(),
            last_page_debug: None,
            show_log: false,
            log_errors_only: false,
        };
        (ctx, app)
    }

    /// Deleting a photo must shrink both the photo list and the grid, and renumber cleanly.
    #[test]
    fn deleting_a_photo_keeps_photos_and_layout_in_step() {
        let (_ctx, mut app) = test_app(6);
        let removed_index = app.layout.photo_for_slot(2);
        app.selection = Some(2);

        app.delete_photo(2);

        assert_eq!(app.photos.len(), 5, "one photo fewer");
        assert_eq!(app.layout.len(), 5, "one cell fewer");
        assert_eq!(app.layout.assignment.len(), 5);
        assert_eq!(app.layout.crop.len(), 5);
        assert_eq!(app.selection, None, "selection is cleared");

        // The removed photo is gone and the rest are still referenced exactly once.
        let mut photos = app.layout.assignment.clone();
        photos.sort_unstable();
        assert_eq!(photos, (0..5).collect::<Vec<_>>());

        // The photo list shifted down exactly like the numbering did: everything after the removed
        // index moved up by one, nothing was lost.
        for (index, item) in app.photos.iter().enumerate() {
            let expected = if index < removed_index {
                index
            } else {
                index + 1
            };
            assert_eq!(item.path, PathBuf::from(format!("photo-{expected}.jpg")));
        }

        // Still tiled after the re-flow.
        let canvas = app.canvas_px();
        for (index, slot) in app.layout.slots.iter().enumerate() {
            assert!(slot.w >= 1 && slot.h >= 1);
            assert!(slot.x + slot.w <= canvas.0 && slot.y + slot.h <= canvas.1);
            for other in &app.layout.slots[index + 1..] {
                let overlap = slot.x < other.x + other.w
                    && other.x < slot.x + slot.w
                    && slot.y < other.y + other.h
                    && other.y < slot.y + slot.h;
                assert!(!overlap);
            }
        }
    }

    /// Rotation belongs to the photo, so it must survive a re-roll, a swap and a page resize.
    #[test]
    fn rotation_follows_the_photo_not_the_cell() {
        let (_ctx, mut app) = test_app(6);

        // Turn the photo in cell 0 twice: it is upside down now.
        app.rotate_photo(0);
        app.rotate_photo(0);
        let photo = app.layout.assignment[0];
        assert_eq!(app.photos[photo].rotation.quarter_turns(), 2);

        // Re-rolling the grid puts photos in new cells, but the angle stays with the photo...
        app.regenerate_layout();
        let slot = app
            .layout
            .assignment
            .iter()
            .position(|&candidate| candidate == photo)
            .expect("the photo is still in the collage");
        assert_eq!(app.photos[photo].rotation.quarter_turns(), 2);
        // ...while zoom and pan start fresh, because they belong to the cell.
        assert_eq!(app.layout.crop[slot], Crop::centred());

        // Swapping two photos leaves the angle on the photo, not on either cell.
        let neighbour_slot = (slot + 1) % app.layout.len();
        let neighbour = app.layout.assignment[neighbour_slot];
        app.layout.swap(slot, neighbour_slot);
        assert_eq!(app.layout.assignment[neighbour_slot], photo);
        assert_eq!(app.photos[photo].rotation.quarter_turns(), 2);
        assert!(app.photos[neighbour].rotation.is_upright());

        // Resizing the page re-flows the grid and leaves the rotation alone.
        app.free_form = Some((260.0, 297.0));
        app.layout
            .reflow(app.canvas_px(), app.margin_px(), app.gutter_px());
        assert_eq!(app.photos[photo].rotation.quarter_turns(), 2);

        // Two more presses (four in total) bring the photo back upright.
        app.rotate_photo(neighbour_slot);
        app.rotate_photo(neighbour_slot);
        assert!(app.photos[photo].rotation.is_upright());
    }

    /// The last remaining photo must not be deletable.
    #[test]
    fn deleting_the_last_photo_is_refused() {
        let (_ctx, mut app) = test_app(1);
        app.selection = Some(0);
        app.delete_photo(0);
        assert_eq!(app.photos.len(), 1);
        assert_eq!(app.layout.len(), 1);
        assert_eq!(app.status.severity, Severity::Warning);
    }

    /// Zoom must respond to up *and* right, and shrink for down or left.
    #[test]
    fn zoom_from_icon_drag_follows_the_up_right_diagonal() {
        let up = zoom_from_icon_drag(1.0, egui::vec2(0.0, -90.0));
        let right = zoom_from_icon_drag(1.0, egui::vec2(90.0, 0.0));
        let down = zoom_from_icon_drag(1.0, egui::vec2(0.0, 90.0));
        let left = zoom_from_icon_drag(1.0, egui::vec2(-90.0, 0.0));

        // Either axis on its own zooms in to exactly the same amount...
        assert!(up > 1.0 && right > 1.0);
        assert!((up - right).abs() < 1e-6, "up = {up}, right = {right}");
        // ...and down or left mirror it.
        assert!(down < 1.0 && left < 1.0);
        assert!((down - left).abs() < 1e-6, "down = {down}, left = {left}");
        assert!((up * down - 1.0).abs() < 1e-6, "symmetric around 1×");

        // The up-right diagonal is the fastest way in: 180 px of travel doubles the zoom.
        let diagonal = zoom_from_icon_drag(1.0, egui::vec2(127.28, -127.28));
        assert!((diagonal - 2.0).abs() < 1e-3, "diagonal = {diagonal}");

        // The perpendicular diagonals (↖ and ↘) are neutral.
        assert!((zoom_from_icon_drag(1.5, egui::vec2(-90.0, -90.0)) - 1.5).abs() < 1e-6);
        assert!((zoom_from_icon_drag(1.5, egui::vec2(90.0, 90.0)) - 1.5).abs() < 1e-6);
        // No movement at all is neutral too.
        assert!((zoom_from_icon_drag(3.0, egui::Vec2::ZERO) - 3.0).abs() < 1e-6);

        // Clamping still applies through Crop.
        let mut crop = Crop::centred();
        crop.set_zoom(zoom_from_icon_drag(1.0, egui::vec2(10_000.0, -10_000.0)));
        assert!((crop.zoom - Crop::MAX_ZOOM).abs() < 1e-6);
        crop.set_zoom(zoom_from_icon_drag(1.0, egui::vec2(-10_000.0, 10_000.0)));
        assert!((crop.zoom - 1.0).abs() < 1e-6);
    }

    /// Panning must follow the pointer, stop at the photo edges, and ignore axes with no slack.
    #[test]
    fn pan_from_delta_respects_slack_and_limits() {
        // Dragging right shows more of the left side: pan decreases.
        let pan = pan_from_delta((0.5, 0.5), egui::vec2(40.0, 0.0), (80.0, 0.0));
        assert!((pan.0 - 0.0).abs() < 1e-6, "pan = {pan:?}");
        // The other axis has no slack, so it must not move.
        assert!((pan.1 - 0.5).abs() < 1e-6);

        // Halfway across the slack is halfway through the framing.
        let pan = pan_from_delta((0.5, 0.5), egui::vec2(20.0, 0.0), (80.0, 80.0));
        assert!((pan.0 - 0.25).abs() < 1e-6, "pan = {pan:?}");

        // Dragging far past the edge clamps instead of running away.
        let pan = pan_from_delta((0.5, 0.5), egui::vec2(-999.0, 999.0), (80.0, 80.0));
        assert_eq!(pan, (1.0, 0.0));
    }

    /// Dropping photos must grow the collage instead of replacing it.
    #[test]
    fn appending_photos_grows_the_collage() {
        let (ctx, mut app) = test_app(4);
        let before_cells = app.layout.len();
        let before_photos = app.photos.len();
        let before_framing = app.layout.crop.clone();

        // Simulate two decoded photos arriving from a drop.
        for index in 0..2 {
            let image = egui::ColorImage::filled([4, 4], egui::Color32::from_rgb(1, 2, 3));
            let texture = ctx.load_texture(format!("drop{index}"), image, Default::default());
            app.incoming.push((
                index,
                PhotoItem {
                    path: PathBuf::from(format!("dropped-{index}.jpg")),
                    texture,
                    aspect: 1.0,
                    rotation: Rotation::UPRIGHT,
                },
            ));
        }

        app.finish_loading(2, 0, true);

        assert_eq!(app.photos.len(), before_photos + 2);
        assert_eq!(app.layout.len(), before_cells + 2);
        assert_eq!(app.layout.assignment.len(), app.photos.len());
        // Existing cells kept their framing: the drop added to the collage, it did not restart it.
        assert_eq!(&app.layout.crop[..before_cells], &before_framing[..]);
        // Every photo is referenced once, and the new ones are at the end.
        let mut photos = app.layout.assignment.clone();
        photos.sort_unstable();
        assert_eq!(photos, (0..app.photos.len()).collect::<Vec<_>>());
        assert_eq!(app.status.severity, Severity::Success);
    }

    /// A drop of unreadable files must not damage the collage.
    #[test]
    fn appending_nothing_reports_an_error_and_keeps_the_grid() {
        let (_ctx, mut app) = test_app(3);
        let cells = app.layout.len();
        app.finish_loading(0, 2, true);
        assert_eq!(app.layout.len(), cells);
        assert_eq!(app.photos.len(), 3);
        assert_eq!(app.status.severity, Severity::Error);
    }

    /// Folder drops must pick up the image files inside, and nothing else.
    #[test]
    fn folders_are_scanned_for_images() {
        let dir = std::env::temp_dir().join("pcs-folder-drop");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["b.JPG", "a.png", "notes.txt", "c.webp"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        std::fs::create_dir_all(dir.join("nested")).unwrap();

        let found = images_in_folder(&dir).unwrap();
        let names: Vec<String> = found
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(
            names,
            vec!["a.png", "b.JPG", "c.webp"],
            "sorted, images only"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Long paths must be shortened without cutting the file name off.
    #[test]
    fn long_paths_are_truncated_on_the_left() {
        let long = "C:/Users/someone/Pictures/2024/Holiday/IMG_0042.jpg";
        let short = truncate_left(long, 20);
        assert!(short.starts_with('…'));
        assert!(short.ends_with("IMG_0042.jpg"));
        assert_eq!(short.chars().count(), 20);
        assert_eq!(truncate_left("a.jpg", 20), "a.jpg");
    }

    /// A real dropped-file event must reach the loader and grow the collage.
    ///
    /// This drives the same path Explorer does: an egui `dropped_files` event → `handle_file_drops`
    /// → the worker thread → `finish_loading` → the grid grows.
    #[test]
    fn dropped_files_are_loaded_and_appended() {
        use std::sync::Arc;

        #[derive(Debug)]
        struct Dropped(PathBuf);
        impl egui::DroppedFile for Dropped {
            fn path(&self) -> &Path {
                &self.0
            }
            fn bytes(&self) -> Result<Vec<u8>, String> {
                std::fs::read(&self.0).map_err(|err| err.to_string())
            }
        }

        // A real, decodable image on disk.
        let dir = std::env::temp_dir().join("pcs-drop-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let photo_path = dir.join("dropped.png");
        image::RgbImage::from_pixel(120, 90, image::Rgb([9, 9, 9]))
            .save(&photo_path)
            .unwrap();

        let (ctx, mut app) = test_app(3);
        let before_photos = app.photos.len();
        let before_cells = app.layout.len();

        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 900.0),
            )),
            dropped_files: vec![
                Arc::new(Dropped(photo_path)) as Arc<dyn egui::DroppedFile + Send + Sync>
            ],
            ..Default::default()
        };
        let mut output = ctx.run_pass(raw, |ctx| app.handle_file_drops(ctx));
        // egui panics if a frame's texture deltas are dropped unhandled; nothing in a test paints.
        output.textures_delta.clear();

        // The loader is a real worker thread: pump frames until it reports back.
        for _ in 0..500 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            let mut output = ctx.run_pass(egui::RawInput::default(), |_| {});
            output.textures_delta.clear();
            app.poll_jobs(&ctx);
            if app.job.is_none() {
                break;
            }
        }

        assert!(app.job.is_none(), "the drop should have finished loading");
        assert_eq!(app.photos.len(), before_photos + 1, "one photo added");
        assert_eq!(app.layout.len(), before_cells + 1, "one cell added");
        assert!(app.photos.last().unwrap().path.ends_with("dropped.png"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With room to spare, the strip must sit exactly in the middle of the photo.
    #[test]
    fn icon_strip_is_centred_on_the_cell() {
        let canvas = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let cell = egui::Rect::from_min_size(egui::pos2(100.0, 80.0), egui::vec2(400.0, 300.0));
        let group = icon_group_rect(cell, canvas);
        assert!((group.center().x - cell.center().x).abs() < 0.01);
        assert!((group.center().y - cell.center().y).abs() < 0.01);
    }

    /// The empty-state drop zone must be centred and stay inside the canvas.
    #[test]
    fn drop_zone_is_centred_and_fits() {
        for (w, h) in [(1180.0, 800.0), (600.0, 400.0), (2400.0, 1500.0)] {
            let canvas = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(w, h));
            let zone = drop_zone_rect(canvas);
            assert!((zone.center().x - canvas.center().x).abs() < 0.01);
            assert!((zone.center().y - canvas.center().y).abs() < 0.01);
            assert!(
                canvas.contains_rect(zone),
                "{zone:?} does not fit {canvas:?}"
            );
        }
    }

    /// The dotted-border path must be a closed loop that stays inside the rectangle.
    #[test]
    fn rounded_perimeter_is_closed_and_bounded() {
        let rect = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(200.0, 120.0));
        let path = rounded_perimeter(rect, 18.0, 8);
        assert_eq!(path.len(), 4 * 9 + 1);
        assert_eq!(path.first(), path.last());
        for point in &path {
            assert!(
                rect.expand(0.5).contains(*point),
                "{point:?} outside {rect:?}"
            );
        }
    }

    /// The icon strip must stay on screen and inside the canvas for any cell position or size.
    #[test]
    fn icon_strip_stays_on_the_canvas() {
        let canvas = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let cases = [
            // A cell hugging the top-left corner.
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(300.0, 120.0)),
            // A cell hugging the bottom-right corner.
            egui::Rect::from_min_size(egui::pos2(700.0, 560.0), egui::vec2(100.0, 40.0)),
            // A cell smaller than the strip itself.
            egui::Rect::from_min_size(egui::pos2(400.0, 300.0), egui::vec2(20.0, 16.0)),
        ];
        for cell in cases {
            let group = icon_group_rect(cell, canvas);
            assert!(group.left() >= canvas.left(), "{group:?} off the left edge");
            assert!(group.top() >= canvas.top(), "{group:?} off the top edge");
            assert!(
                group.right() <= canvas.right(),
                "{group:?} off the right edge"
            );
            assert!(
                group.bottom() <= canvas.bottom(),
                "{group:?} off the bottom edge"
            );
        }
    }

    /// The four buttons must not overlap, and they must be inside their strip.
    #[test]
    fn icon_buttons_are_laid_out_inside_the_strip() {
        let ctx = egui::Context::default();
        let (_ctx, app) = test_app(2);
        let cell = egui::Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(400.0, 300.0));
        let canvas = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let strip = app.icon_strip(0, cell, canvas);
        drop(ctx);

        assert_eq!(strip.slot, 0);
        assert_eq!(strip.buttons.len(), 4);
        for pair in strip.buttons.windows(2) {
            assert!(
                pair[0].right() <= pair[1].left(),
                "buttons overlap: {pair:?}"
            );
        }
        for button in strip.buttons {
            assert!((button.width() - ICON_SIZE).abs() < 1e-3);
            assert!(canvas.contains_rect(button));
        }
    }

    /// The suggested export name must never point at a file that already exists.
    #[test]
    fn suggested_export_path_avoids_existing_files() {
        let dir = std::env::temp_dir().join("pcs-suggest-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Nothing remembered: a timestamped name in the working directory.
        let (_ctx, mut app) = test_app(2);
        let suggested = app.suggested_export_path();
        let name = suggested.file_name().unwrap().to_string_lossy().to_string();
        assert!(name.starts_with("Collage-"), "{name}");
        assert!(name.ends_with(".jpg"), "{name}");

        // A remembered path that is free is offered as-is.
        let free = dir.join("collage.jpg");
        app.output_path = Some(free.clone());
        assert_eq!(app.suggested_export_path(), free);

        // Once it exists, the suffixed sibling is offered instead.
        std::fs::write(&free, b"x").unwrap();
        assert_eq!(app.suggested_export_path(), dir.join("collage_2.jpg"));
        std::fs::write(dir.join("collage_2.jpg"), b"x").unwrap();
        assert_eq!(app.suggested_export_path(), dir.join("collage_3.jpg"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A name the app generated is re-stamped on every click; a name the user chose is not.
    #[test]
    fn suggested_export_path_restamps_generated_names() {
        let dir = std::env::temp_dir().join("pcs-restamp-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // A name this app generated (an old timestamp): the stamp must be refreshed, the folder and
        // extension kept. Otherwise the dialog would keep proposing the time of the *first* export.
        let (_ctx, mut app) = test_app(2);
        app.output_path = Some(dir.join("Collage-20200101-000000.png"));
        let suggested = app.suggested_export_path();
        assert_eq!(suggested.parent(), Some(dir.as_path()));
        let name = suggested.file_name().unwrap().to_string_lossy().to_string();
        assert!(name.starts_with("Collage-"), "{name}");
        assert!(name.ends_with(".png"), "{name}");
        assert_ne!(
            name, "Collage-20200101-000000.png",
            "the stale stamp must be replaced"
        );
        assert!(!suggested.exists(), "{name} must not exist yet");

        // A name the user chose is offered back unchanged, so a deliberate name survives.
        let chosen = dir.join("my-wall.jpg");
        app.output_path = Some(chosen.clone());
        assert_eq!(app.suggested_export_path(), chosen);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An existing file must produce a suffixed alternative for the overwrite dialog.
    #[test]
    fn unique_sibling_appends_increasing_numbers() {
        let dir = std::env::temp_dir().join("pcs-unique-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let base = dir.join("collage.jpg");

        // Nothing there yet: the requested name is free.
        assert_eq!(unique_sibling(&base), base);

        std::fs::write(&base, b"x").unwrap();
        assert_eq!(unique_sibling(&base), dir.join("collage_2.jpg"));

        std::fs::write(dir.join("collage_2.jpg"), b"x").unwrap();
        assert_eq!(unique_sibling(&base), dir.join("collage_3.jpg"));

        // The extension is preserved (including PNG), and a name without one still works.
        std::fs::write(dir.join("page.png"), b"x").unwrap();
        assert_eq!(
            unique_sibling(&dir.join("page.png")),
            dir.join("page_2.png")
        );
        std::fs::write(dir.join("noext"), b"x").unwrap();
        assert_eq!(unique_sibling(&dir.join("noext")), dir.join("noext_2"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Exporting onto an existing preset must wait for the user instead of overwriting.
    #[test]
    fn export_to_an_existing_file_asks_first() {
        let dir = std::env::temp_dir().join("pcs-export-conflict");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("collage.jpg");
        std::fs::write(&target, b"old collage").unwrap();

        let (ctx, mut app) = test_app(3);
        app.start_export_with(&ctx, target.clone(), true);

        // No job started; the dialog is pending with a sensible alternative.
        assert!(app.job.is_none(), "must not export before the user chooses");
        let conflict = app
            .export_conflict
            .clone()
            .expect("conflict should be queued");
        assert_eq!(conflict.requested, target);
        assert_eq!(conflict.alternative, dir.join("collage_2.jpg"));
        assert_eq!(app.status.severity, Severity::Warning);

        // A fresh name needs no question at all.
        let (_ctx2, mut app2) = test_app(3);
        app2.start_export_with(&ctx, dir.join("fresh.jpg"), true);
        assert!(app2.export_conflict.is_none());
        assert!(app2.job.is_some(), "a free name exports straight away");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Long paths must be shortened for the dialog without losing the file name.
    #[test]
    fn dialog_paths_keep_the_file_name() {
        let long =
            Path::new("C:/Users/somebody/Pictures/2024/Holiday/very long folder name/collage.jpg");
        let shown = format_path(long);
        assert!(shown.ends_with("collage.jpg"), "{shown}");
        assert!(shown.chars().count() <= 64, "{shown}");
        assert_eq!(format_path(Path::new("a.jpg")), "a.jpg");
    }

    /// The border must sit under the cursor, not half a gutter away from it.
    #[test]
    fn ratio_for_pointer_centres_the_gutter_on_the_cursor() {
        let area = grid::Slot {
            x: 100,
            y: 0,
            w: 1000,
            h: 500,
        };
        let page_min = egui::Pos2::ZERO;

        // Middle of the split: available = 1000 - 40 = 960, so the 40 px gutter spans 480..520.
        let ratio = ratio_for_pointer(
            Axis::Vertical,
            area,
            40,
            egui::pos2(100.0 + 480.0 + 20.0, 0.0),
            page_min,
            1.0,
        );
        assert!((ratio - 0.5).abs() < 1e-5, "ratio = {ratio}");

        // Hovering the very start of the split means "first side as small as possible".
        let ratio = ratio_for_pointer(
            Axis::Vertical,
            area,
            40,
            egui::pos2(100.0 + 20.0, 0.0),
            page_min,
            1.0,
        );
        assert!(ratio.abs() < 1e-5, "ratio = {ratio}");

        // The same maths has to work vertically, and through a scaled-down preview:
        // available = 500 - 40 = 460, so the middle of the gutter is at y = 230 + 20 = 250.
        let ratio = ratio_for_pointer(
            Axis::Horizontal,
            area,
            40,
            egui::pos2(0.0, 250.0 * 0.5),
            page_min,
            0.5,
        );
        assert!((ratio - 0.5).abs() < 1e-5, "ratio = {ratio}");
    }

    /// Only the thin band along the sheet's outline may be grabbed, and the nearest edge wins.
    #[test]
    fn page_edge_hit_testing_prefers_the_nearest_edge() {
        let page = egui::Rect::from_min_size(egui::pos2(100.0, 50.0), egui::vec2(400.0, 600.0));
        let at = |x: f32, y: f32| hovered_page_edge(page, egui::pos2(x, y));

        assert_eq!(at(101.0, 300.0), Some(PageEdge::Left));
        assert_eq!(at(499.0, 300.0), Some(PageEdge::Right));
        assert_eq!(at(300.0, 51.0), Some(PageEdge::Top));
        assert_eq!(at(300.0, 649.0), Some(PageEdge::Bottom));
        // Just outside the sheet still counts, so the handle is as easy to hit as a window border.
        assert_eq!(at(95.0, 300.0), Some(PageEdge::Left));
        // The middle of the page — and anything further away — is not a handle.
        assert_eq!(at(300.0, 300.0), None);
        assert_eq!(at(60.0, 300.0), None);
    }

    /// While an edge is dragged the opposite edge must stay put, so the edge tracks the cursor.
    #[test]
    fn dragging_a_page_edge_anchors_the_opposite_edge() {
        let (_ctx, mut app) = test_app(6);
        app.free_form = Some((300.0, 200.0));
        let start = egui::Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(400.0, 300.0));
        let drag = |edge| PageDrag {
            edge,
            anchor: match edge {
                PageEdge::Left => start.right(),
                PageEdge::Right => start.left(),
                PageEdge::Top => start.bottom(),
                _ => start.top(),
            },
            start_rect: start,
            scale: 0.5,
            start_page: Page::free_form(300.0, 200.0),
        };
        let (canvas_w, canvas_h) = app.canvas_px();

        let right = app.dragged_page_rect(drag(PageEdge::Right));
        assert!((right.left() - start.left()).abs() < 0.01);
        assert!((right.width() - canvas_w as f32 * 0.5).abs() < 0.01);
        // The other axis stays centred on where it was, so the page never drifts sideways.
        assert!((right.center().y - start.center().y).abs() < 0.01);

        let top = app.dragged_page_rect(drag(PageEdge::Top));
        assert!((top.bottom() - start.bottom()).abs() < 0.01);
        assert!((top.height() - canvas_h as f32 * 0.5).abs() < 0.01);
    }

    /// Sweeping a border across the page must never break the tiling or leave the page.
    #[test]
    fn dragging_a_border_keeps_the_page_tiled() {
        let canvas = PageSize::new(PageFormat::A4, Orientation::Portrait).canvas_px(300);
        let (mut rng, _) = make_rng(Some(1234));
        let mut layout = grid::build_layout(&[1.0; 6], canvas, 118, 47, &mut rng);
        let divider = layout.dividers(canvas, 118, 47).remove(0);

        let scale = 0.2;
        for step in 0..=20 {
            // Drag from the start of the split to its end, the way a mouse would.
            let along = divider.area.x as f32 + divider.area.w as f32 * step as f32 / 20.0;
            let pointer = egui::pos2(along * scale, 0.0);
            let ratio = ratio_for_pointer(
                divider.axis,
                divider.area,
                47,
                pointer,
                egui::Pos2::ZERO,
                scale,
            );

            let applied = layout.set_divider_ratio(&divider.path, ratio);
            layout.reflow(canvas, 118, 47);
            assert!((MIN_RATIO..=MAX_RATIO).contains(&applied));

            // Inside the printable area, never degenerate...
            for slot in &layout.slots {
                assert!(slot.w >= 1 && slot.h >= 1, "degenerate cell {slot:?}");
                assert!(slot.x >= 118 && slot.y >= 118);
                assert!(
                    slot.x + slot.w <= canvas.0 - 118,
                    "{slot:?} leaves the page"
                );
                assert!(
                    slot.y + slot.h <= canvas.1 - 118,
                    "{slot:?} leaves the page"
                );
            }
            // ...and never overlapping.
            for (index, slot) in layout.slots.iter().enumerate() {
                for other in &layout.slots[index + 1..] {
                    let overlap = slot.x < other.x + other.w
                        && other.x < slot.x + slot.w
                        && slot.y < other.y + other.h
                        && other.y < slot.y + slot.h;
                    assert!(!overlap, "{slot:?} overlaps {other:?} at step {step}");
                }
            }
        }
    }
}
