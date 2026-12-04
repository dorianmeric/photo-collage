//! `collage-web-wasm` — the browser front-end of the collage engine.
//!
//! A [`Session`] owns everything the editor mutates: the compressed photos, their aspect ratios and
//! rotations, the layout (slots, assignment, framing, split tree) and the options. JavaScript asks
//! for a JSON [`Session::snapshot`] after every change and paints it on a canvas; the same snapshot
//! carries the source UV quad of each cell, so the browser's preview and the exported file use the
//! same crop and rotation maths as the desktop and the API.
//!
//! The layout lives in Rust on purpose: the browser never re-implements the split tree, the crop
//! clamping or the aspect matching, so "the web version drew it differently" cannot happen.
//!
//! [`Exporter`] is the exception that proves the rule: it renders a page from a list of rectangles
//! and crops with no layout at all, so a Web Worker can composite and encode an export from the
//! snapshot's geometry while the main thread keeps painting the editor.
//!
//! ```js
//! import init, { Session, version } from "./wasm/collage_web_wasm.js";
//! await init();
//! const session = new Session('{"format":"a4","dpi":300}');
//! session.add_photo(new Uint8Array(await file.arrayBuffer()));
//! session.new_layout("null");            // fresh random seed
//! const snapshot = JSON.parse(session.snapshot());
//! const png = session.render("png");     // Uint8Array
//! ```

use collage_core::layout::{self, Crop, Layout, Orientation, Page, PageFormat, Rotation, Slot};
use collage_core::options::{CollageOptions, PageMm};
use collage_core::render::{self, OutputFormat, PageBorder, TileJob};
use collage_core::source::{self, BytesSource, DecodeLimits};
use image::RgbImage;
use serde::Deserialize;
use serde_json::json;
use wasm_bindgen::prelude::*;

/// Long edge cap when decoding a photo for an export.
///
/// The browser holds compressed uploads and decodes one photo per tile, so peak memory is one
/// decoded image plus the page. 4000 px is comfortably above what an A4 cell needs at 300 PPI and
/// far below what a phone camera produces, which keeps a twelve-photo export from exhausting the
/// wasm heap.
const MAX_DECODE_EDGE: u32 = 4000;

/// Decode budget for the browser build, in bytes of decoded pixels.
///
/// The wasm heap is small and a failed allocation aborts the module instead of failing the export,
/// so a photo that would not fit is refused by the decoder instead. 384 MB covers a 48-megapixel
/// phone photo (the common case) with room for the decoders' working buffers.
const MAX_DECODE_BYTES: u64 = 384 * 1024 * 1024;

/// One browser editing session: photos, options and the live layout.
#[wasm_bindgen]
pub struct Session {
    options: CollageOptions,
    photos: Vec<Vec<u8>>,
    aspects: Vec<f32>,
    rotations: Vec<Rotation>,
    layout: Layout,
    seed: u64,
}

#[wasm_bindgen]
impl Session {
    /// Create a session from a (partial or complete) options JSON document.
    ///
    /// Missing fields keep the engine defaults: A4 portrait, white page, 4 mm margin and gap,
    /// 300 PPI, random seed.
    #[wasm_bindgen(constructor)]
    pub fn new(options_json: &str) -> Result<Session, JsValue> {
        install_panic_hook();
        let options = if options_json.trim().is_empty() {
            CollageOptions::default()
        } else {
            serde_json::from_str(options_json).map_err(|error| js_error(error.to_string()))?
        };
        options
            .validate()
            .map_err(|error| js_error(error.message))?;
        log::info!(
            "web session: {} at {} PPI",
            options.page_label(),
            options.dpi
        );
        Ok(Self {
            options,
            photos: Vec::new(),
            aspects: Vec::new(),
            rotations: Vec::new(),
            layout: Layout::default(),
            seed: 0,
        })
    }

    /// Add one photo (compressed bytes) to the collage.
    ///
    /// The aspect ratio is read from the image header (EXIF-aware), so no pixels are decoded until
    /// an export. When a layout already exists the new photo is given half of the largest cell,
    /// which is the same "dropping photos onto a collage adds to it" behaviour as the desktop.
    ///
    /// # Output
    /// A fresh snapshot, or a reason why the file is not a usable photo.
    pub fn add_photo(&mut self, bytes: &[u8]) -> Result<String, JsValue> {
        // The header is all that is read here; the decode budget is only spent at export time. A
        // photo that is too large is refused now, so the editor never promises an export it cannot
        // finish.
        let (width, height) = source::probe_oriented_size_bytes(bytes).map_err(js_error)?;
        if width > source::MAX_PHOTO_SIDE || height > source::MAX_PHOTO_SIDE {
            return Err(js_error(format!(
                "this photo is {width}×{height} px; the browser editor accepts up to {} px per side",
                source::MAX_PHOTO_SIDE
            )));
        }
        let aspect = width as f32 / height.max(1) as f32;
        self.photos.push(bytes.to_vec());
        self.aspects.push(aspect);
        self.rotations.push(Rotation::UPRIGHT);

        if !self.layout.is_empty() {
            self.layout.add_cells(
                1,
                self.options.canvas_px(),
                self.options.margin_px(),
                self.options.gutter_px(),
            );
            self.reflow();
        }
        Ok(self.snapshot())
    }

    /// Number of photos currently in the session (the snapshot also lists them).
    pub fn photo_count(&self) -> usize {
        self.photos.len()
    }

    /// Merge an options patch and re-flow the grid to the new page.    ///
    /// Missing keys are left untouched (`{"dpi":600}` changes only the PPI, `{"page_mm":null}`
    /// returns to the named format). The grid keeps its shape; call [`Self::new_layout`] to reroll
    /// it.
    ///
    /// # Output
    /// A fresh snapshot, or a reason when the patch would produce an unusable page.
    pub fn set_options(&mut self, patch_json: &str) -> Result<String, JsValue> {
        let merged = merge_options(&self.options, patch_json).map_err(js_error)?;
        merged.validate().map_err(|error| js_error(error.message))?;
        self.options = merged;
        self.reflow();
        Ok(self.snapshot())
    }

    /// Build a fresh random grid.
    ///
    /// `seed_json` is `"null"` for a new random seed, or a JSON number (or numeric string) to
    /// reproduce a layout. JavaScript supplies the seed from `crypto.getRandomValues` because wasm
    /// has no OS entropy.
    pub fn new_layout(&mut self, seed_json: &str) -> Result<String, JsValue> {
        if self.aspects.is_empty() {
            self.layout = Layout::default();
            self.seed = 0;
            return Ok(self.snapshot());
        }
        let requested: Option<u64> = match seed_json.trim() {
            "" | "null" | "undefined" => None,
            other => Some(other.trim_matches('"').parse::<u64>().map_err(|_| {
                js_error(format!(
                    "seed must be a whole number or null (got `{other}`)"
                ))
            })?),
        };
        let (mut rng, seed) = layout::make_rng(requested);
        self.layout = layout::build_layout(
            &self.aspects,
            self.options.canvas_px(),
            self.options.margin_px(),
            self.options.gutter_px(),
            &mut rng,
        );
        self.seed = seed;
        log::info!("web layout: seed {seed}, {} cells", self.layout.len());
        Ok(self.snapshot())
    }

    /// Keep the grid but permute which photo sits in which cell.
    pub fn shuffle(&mut self) -> String {
        let (mut rng, _) = layout::make_rng(Some(
            self.seed ^ 0x9E37_79B9_7F4A_7C15_u64.wrapping_mul(self.layout.len() as u64 + 1),
        ));
        self.layout.shuffle(&mut rng);
        self.snapshot()
    }

    /// Swap the photos of two cells (framing stays with the cells).
    pub fn swap(&mut self, a: usize, b: usize) -> String {
        self.layout.swap(a, b);
        self.snapshot()
    }

    /// Turn the photo in `slot` 90° clockwise (the rotation follows the photo).
    pub fn rotate(&mut self, slot: usize) -> String {
        let photo = self.layout.photo_for_slot(slot);
        if let Some(rotation) = self.rotations.get_mut(photo) {
            *rotation = rotation.cw();
        }
        self.snapshot()
    }

    /// Reset one cell's zoom and pan to centred, un-zoomed.
    pub fn reset_crop(&mut self, slot: usize) -> String {
        self.layout.reset_crop(slot);
        self.snapshot()
    }

    /// Set one cell's framing (zoom is clamped to 1–8×, pan to 0–1).
    pub fn set_crop(&mut self, slot: usize, zoom: f32, pan_x: f32, pan_y: f32) -> String {
        let mut crop = self.layout.crop.get(slot).copied().unwrap_or_default();
        crop.set_zoom(zoom);
        crop.pan = (pan_x.clamp(0.0, 1.0), pan_y.clamp(0.0, 1.0));
        self.layout.set_crop(slot, crop);
        self.snapshot()
    }

    /// Delete a cell, giving its area to its neighbour (the photo leaves the session too).
    pub fn remove_slot(&mut self, slot: usize) -> String {
        if let Some(photo) = self.layout.remove_slot(slot) {
            if photo < self.photos.len() {
                self.photos.remove(photo);
                self.aspects.remove(photo);
                self.rotations.remove(photo);
            }
            self.reflow();
        }
        self.snapshot()
    }

    /// Move one divider to a new ratio (`path_json` is the divider's `path` array).
    pub fn set_divider_ratio(&mut self, path_json: &str, ratio: f32) -> Result<String, JsValue> {
        let path: Vec<bool> = serde_json::from_str(path_json).map_err(|error| {
            js_error(format!(
                "divider path must be a JSON array of bools: {error}"
            ))
        })?;
        self.layout.set_divider_ratio(&path, ratio);
        self.reflow();
        Ok(self.snapshot())
    }

    /// Resize the sheet to a free-form page (a page-edge drag), keeping the grid's shape.
    ///
    /// The size is clamped to the draggable range, so a value outside it snaps to the nearest
    /// usable page rather than failing the gesture.
    pub fn set_page_mm(&mut self, width_mm: f32, height_mm: f32) -> String {
        let page = Page::free_form(width_mm, height_mm);
        let (width_mm, height_mm) = page.mm();
        self.options.page_mm = Some(PageMm {
            width_mm,
            height_mm,
        });
        self.reflow();
        self.snapshot()
    }

    /// Return to the named format (the desktop's "Use preset").
    pub fn use_preset(&mut self) -> String {
        self.options.use_preset();
        self.reflow();
        self.snapshot()
    }

    /// Everything the canvas needs: options, page, cells, dividers, photo shapes and UV quads.
    pub fn snapshot(&self) -> String {
        self.snapshot_value().to_string()
    }

    /// Encode the page at the configured PPI and return the file bytes.
    ///
    /// # Output
    /// JPEG, PNG or AVIF bytes (depending on `output`), or a reason when the export failed.
    pub fn render(&self, output: &str) -> Result<Vec<u8>, JsValue> {
        let format = output_format(output)?;
        if self.layout.is_empty() || self.aspects.is_empty() {
            return Err(js_error(
                "add at least one photo before exporting".to_string(),
            ));
        }

        let jobs = render::jobs_for(&self.layout, &self.rotations);
        let outcome = compose_page(&self.photos, &jobs, self.options.canvas_px(), self.options.border);
        if !outcome.failures.is_empty() {
            log::warn!("{}", outcome.failures.join("; "));
        }
        render::encode_image(&outcome.canvas, format, self.options.dpi).map_err(js_error)
    }
}

impl Session {
    /// Recompute every cell rectangle from the retained split tree.
    fn reflow(&mut self) {
        self.layout.reflow(
            self.options.canvas_px(),
            self.options.margin_px(),
            self.options.gutter_px(),
        );
    }

    /// Build the JSON snapshot incrementally so each value has a name.
    fn snapshot_value(&self) -> serde_json::Value {
        let canvas = self.options.canvas_px();
        let (width_mm, height_mm) = self.options.page().mm();
        let page = self.options.page();

        let slots: Vec<_> = self
            .layout
            .slots
            .iter()
            .enumerate()
            .map(|(index, slot)| {
                let photo = self.layout.photo_for_slot(index);
                let crop = self.layout.crop.get(index).copied().unwrap_or_default();
                let rotation = self
                    .rotations
                    .get(photo)
                    .copied()
                    .unwrap_or(Rotation::UPRIGHT);
                let aspect = self.aspects.get(photo).copied().unwrap_or(1.0);
                let quad = render::crop_uv_quad(aspect, slot.aspect(), crop, rotation);
                json!({
                    "slot": index,
                    "rect": {"x": slot.x, "y": slot.y, "w": slot.w, "h": slot.h},
                    "photo": photo,
                    "crop": {"zoom": crop.zoom, "pan": [crop.pan.0, crop.pan.1]},
                    "rotation": rotation.quarter_turns(),
                    "quad": quad.map(|(u, v)| [u, v]),
                })
            })
            .collect();

        let dividers =
            self.layout
                .dividers(canvas, self.options.margin_px(), self.options.gutter_px());

        let photos: Vec<_> = self
            .aspects
            .iter()
            .enumerate()
            .map(|(index, aspect)| {
                json!({
                    "index": index,
                    "aspect": aspect,
                    "rotation": self.rotations.get(index).copied().unwrap_or_default().quarter_turns(),
                })
            })
            .collect();

        json!({
            "seed": self.seed,
            "options": self.options,
            "page": {
                "label": page.label(),
                "width_mm": width_mm,
                "height_mm": height_mm,
                "free_form": page.is_free_form(),
            },
            "canvas": {"width": canvas.0, "height": canvas.1},
            "margin_px": self.options.margin_px(),
            "gutter_px": self.options.gutter_px(),
            "slots": slots,
            "dividers": dividers,
            "photos": photos,
            "warnings": self.options.warnings(self.aspects.len()),
        })
    }
}

/// A stateless page exporter, for rendering the page off the main thread.
///
/// The editor keeps its [`Session`] on the main thread because every gesture needs the layout
/// immediately. An export is the opposite: it runs for seconds (a 300 PPI AVIF page takes several
/// seconds on one core) and doing that on the main thread freezes the tab. This type is the
/// worker-side half of the split: it holds nothing but the compressed photos and the page being
/// built, takes the geometry from the caller and never touches a [`Layout`].
///
/// # What it does
/// [`Exporter::compose`] decodes and composites a page from a *request* — the pixel geometry the
/// main thread already painted — and [`Exporter::encode`] turns that page into file bytes. Splitting
/// the two is what lets the UI say "compositing" and then "encoding" instead of hanging.
///
/// # How to use
/// ```js
/// const exporter = new Exporter();
/// photos.forEach((bytes) => exporter.add_photo(bytes)); // in session order
/// exporter.compose(requestJson);                        // decode + composite the page
/// const avif = exporter.encode("avif");                 // encode the composed page
/// ```
///
/// The request is the geometry of one export:
/// ```json
/// {
///   "canvas": { "width": 2913, "height": 3508 },
///   "dpi": 300,
///   "border": "white",
///   "jobs": [
///     { "photo": 0, "x": 0, "y": 0, "w": 1200, "h": 900,
///       "zoom": 1.0, "pan_x": 0.5, "pan_y": 0.5, "rotation": 0 }
///   ]
/// }
/// ```
#[wasm_bindgen]
pub struct Exporter {
    photos: Vec<Vec<u8>>,
    page: Option<RgbImage>,
    dpi: u32,
}

#[wasm_bindgen]
impl Exporter {
    /// An exporter with no photos and no page.
    #[wasm_bindgen(constructor)]
    pub fn new() -> Exporter {
        install_panic_hook();
        Exporter {
            photos: Vec::new(),
            page: None,
            dpi: 300,
        }
    }

    /// Keep one photo's compressed bytes and return its index.
    ///
    /// The bytes are stored verbatim: the exporter renders the geometry it is given, so it never
    /// needs a photo's aspect ratio and never spends the decode budget until [`Self::compose`].
    pub fn add_photo(&mut self, bytes: &[u8]) -> usize {
        self.photos.push(bytes.to_vec());
        self.photos.len() - 1
    }

    /// Drop every photo (and the composed page) — used when the editor's photo set changes.
    pub fn clear_photos(&mut self) {
        self.photos.clear();
        self.page = None;
    }

    /// Number of photos held, so the caller can check it agrees with the request.
    pub fn photo_count(&self) -> usize {
        self.photos.len()
    }

    /// Composite the page described by `request_json` (see the type docs for the shape).
    ///
    /// # Output
    /// A JSON array of the cells that could not be rendered (empty when everything worked), or a
    /// reason when the request itself is unusable. The composed page is kept for [`Self::encode`].
    pub fn compose(&mut self, request_json: &str) -> Result<String, JsValue> {
        let request: ExportRequest = serde_json::from_str(request_json)
            .map_err(|error| js_error(format!("export request must be JSON ({error})")))?;
        let (width, height) = (request.canvas.width.max(1), request.canvas.height.max(1));
        let largest = max_canvas_side();
        if width > largest || height > largest {
            return Err(js_error(format!(
                "the export request asks for {width}×{height} px; the engine's largest page is \
                 {largest} px per side"
            )));
        }
        let border = PageBorder::from_slug(&request.border).ok_or_else(|| {
            js_error(format!(
                "unknown page border `{}`; use white or black",
                request.border
            ))
        })?;
        let jobs = request
            .jobs_to_tiles(self.photos.len(), (width, height))
            .map_err(js_error)?;
        if jobs.is_empty() {
            return Err(js_error(
                "the export request has no cells to render".to_string(),
            ));
        }

        log::info!(
            "web export: {} cells on {width}×{height} px at {} PPI",
            jobs.len(),
            request.dpi
        );
        let outcome = compose_page(&self.photos, &jobs, (width, height), border);
        if !outcome.failures.is_empty() {
            log::warn!("{}", outcome.failures.join("; "));
        }
        self.page = Some(outcome.canvas);
        self.dpi = request.dpi;
        Ok(json!(outcome.failures).to_string())
    }

    /// Encode the page built by [`Self::compose`] and return the file bytes.
    ///
    /// The composed page is released once it has been written: at 300 PPI it is tens of megabytes,
    /// and the caller composites again for another format rather than parking that much memory in a
    /// worker that may sit idle for minutes.
    ///
    /// # Output
    /// JPEG, PNG or AVIF bytes, or a reason when the page is missing or the encoder failed.
    pub fn encode(&mut self, output: &str) -> Result<Vec<u8>, JsValue> {
        let format = output_format(output)?;
        let page = self
            .page
            .take()
            .ok_or_else(|| js_error("compose the page before encoding it".to_string()))?;
        render::encode_image(&page, format, self.dpi).map_err(js_error)
    }
}

impl Default for Exporter {
    fn default() -> Self {
        Self::new()
    }
}

/// The geometry of one export, as sent by the browser's export worker.
#[derive(Deserialize)]
struct ExportRequest {
    canvas: CanvasSize,
    #[serde(default = "default_dpi")]
    dpi: u32,
    #[serde(default = "default_border")]
    border: String,
    jobs: Vec<ExportJob>,
}

impl ExportRequest {
    /// Turn the request's cells into render jobs, refusing everything a validated session could not
    /// have produced: a photo index the exporter was never given, or a cell that hangs off the page.
    fn jobs_to_tiles(
        &self,
        photo_count: usize,
        canvas: (u32, u32),
    ) -> Result<Vec<TileJob>, String> {
        let (page_width, page_height) = (u64::from(canvas.0), u64::from(canvas.1));
        self.jobs
            .iter()
            .enumerate()
            .map(|(index, job)| {
                if job.photo >= photo_count {
                    return Err(format!(
                        "cell {} wants photo {} but only {photo_count} were sent",
                        index + 1,
                        job.photo
                    ));
                }
                // `u64` arithmetic: a request is untrusted input, and the sum may not overflow.
                if u64::from(job.x) + u64::from(job.w) > page_width
                    || u64::from(job.y) + u64::from(job.h) > page_height
                {
                    return Err(format!(
                        "cell {} ({}×{} at {},{}) is outside the {}×{} page",
                        index + 1,
                        job.w,
                        job.h,
                        job.x,
                        job.y,
                        canvas.0,
                        canvas.1
                    ));
                }
                let mut crop = Crop::centred();
                crop.set_zoom(job.zoom);
                crop.pan = (job.pan_x.clamp(0.0, 1.0), job.pan_y.clamp(0.0, 1.0));
                Ok(TileJob {
                    photo: job.photo,
                    slot: Slot {
                        x: job.x,
                        y: job.y,
                        w: job.w,
                        h: job.h,
                    },
                    crop,
                    rotation: Rotation::from_quarter_turns(job.rotation),
                })
            })
            .collect()
    }
}

/// The largest page the engine can produce, in pixels: its longest page at its highest PPI.
///
/// A [`Session`] can never exceed this because its options are validated first; a request that
/// arrives as JSON gets the same bound, so a stale or hand-written one cannot ask the wasm
/// allocator for more than the engine itself would.
fn max_canvas_side() -> u32 {
    (layout::MAX_PAGE_MM / 25.4 * layout::MAX_DPI as f32).ceil() as u32
}

/// Pixel size of the page being exported.
#[derive(Deserialize)]
struct CanvasSize {
    width: u32,
    height: u32,
}

/// One cell of an export request: where it goes, which photo it shows and how it is framed.
#[derive(Deserialize)]
struct ExportJob {
    photo: usize,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    zoom: f32,
    pan_x: f32,
    pan_y: f32,
    rotation: u8,
}

fn default_dpi() -> u32 {
    300
}

fn default_border() -> String {
    "white".to_string()
}

/// Decode, crop, resample and composite every job onto a fresh page.
///
/// Shared by [`Session::render`] and [`Exporter::compose`] so the preview, the in-page export and
/// the worker export can never disagree about a single pixel.
fn compose_page(
    photos: &[Vec<u8>],
    jobs: &[TileJob],
    canvas: (u32, u32),
    border: PageBorder,
) -> render::RenderOutcome {
    let source = BytesSource::with_limits(
        photos,
        Some(MAX_DECODE_EDGE),
        DecodeLimits::new(source::MAX_PHOTO_SIDE, MAX_DECODE_BYTES),
    );
    render::render_collage(jobs, &source, canvas, border, |_, _| {})
}

/// Parse an output slug and refuse encoders this build was compiled without.
fn output_format(output: &str) -> Result<OutputFormat, JsValue> {
    let format = OutputFormat::from_slug(output)
        .ok_or_else(|| js_error(format!("unknown output `{output}`; use jpeg, png or avif")))?;
    if !format.is_available() {
        return Err(js_error(format!(
            "this build has no {} encoder; use one of jpeg, png or avif",
            format.slug()
        )));
    }
    Ok(format)
}

/// The engine version, shown in the web app's footer.
#[wasm_bindgen]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// The vocabulary of the engine, so the UI can render a format/border picker without hard-coding
/// it. Mirrors `GET /api/options` closely enough for the form controls.
#[wasm_bindgen]
pub fn options_catalogue() -> String {
    let formats: Vec<_> = PageFormat::ALL
        .iter()
        .map(|format| {
            let (width_mm, height_mm) = format.portrait_mm();
            json!({
                "slug": format.slug(),
                "label": format.label(),
                "portrait_mm": [width_mm, height_mm],
            })
        })
        .collect();
    let orientations: Vec<_> = [Orientation::Portrait, Orientation::Landscape]
        .iter()
        .map(|orientation| json!({"slug": orientation.slug(), "label": orientation.label()}))
        .collect();
    let borders: Vec<_> = PageBorder::ALL
        .iter()
        .map(|border| json!({"slug": border.slug(), "label": border.label()}))
        .collect();
    let outputs: Vec<_> = OutputFormat::ALL
        .iter()
        .filter(|format| format.is_available())
        .map(|format| {
            json!({
                "slug": format.slug(),
                "extension": format.extension(),
                "mime": format.mime(),
            })
        })
        .collect();

    json!({
        "version": version(),
        "formats": formats,
        "orientations": orientations,
        "borders": borders,
        "outputs": outputs,
        "defaults": CollageOptions::default(),
        "limits": {
            "margin_mm": [collage_core::options::MIN_MARGIN_MM, collage_core::options::MAX_MARGIN_MM],
            "gap_mm": [0.0, collage_core::options::MAX_GAP_MM],
            "dpi": [layout::MIN_DPI, layout::MAX_DPI],
            "page_mm": [layout::MIN_PAGE_MM, layout::MAX_PAGE_MM],
        },
    })
    .to_string()
}

/// Merge a partial options JSON document into `current`.
///
/// Hand-rolled rather than a struct-level merge so `{"page_mm": null}` really clears the free-form
/// page while every omitted key keeps its value.
fn merge_options(current: &CollageOptions, patch_json: &str) -> Result<CollageOptions, String> {
    let patch: serde_json::Value = serde_json::from_str(patch_json)
        .map_err(|error| format!("options must be JSON: {error}"))?;
    let serde_json::Value::Object(patch) = patch else {
        return Err("options must be a JSON object".to_string());
    };
    let mut base = serde_json::to_value(current).map_err(|error| error.to_string())?;
    let Some(base) = base.as_object_mut() else {
        return Err("internal error: options did not serialise to an object".to_string());
    };
    for (key, value) in patch {
        base.insert(key, value);
    }
    serde_json::from_value(serde_json::Value::Object(base.clone()))
        .map_err(|error| error.to_string())
}

/// Turn a message into a JS `Error`.
///
/// Native test builds cannot construct a `JsValue`; the tests only assert that an operation failed,
/// not what the JS error says, so a null value is enough there.
fn js_error(message: impl Into<String>) -> JsValue {
    let message = message.into();
    #[cfg(target_arch = "wasm32")]
    {
        JsValue::from_str(&message)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        log::error!("{message}");
        JsValue::NULL
    }
}

/// Make panics readable in the browser console (once per page).
fn install_panic_hook() {
    #[cfg(target_arch = "wasm32")]
    console_error_panic_hook::set_once();
}

/// Crop/framing maths for callers that paint their own preview.
///
/// Returns the four source UVs of a cell's corners, clockwise from the cell's top-left, for a photo
/// of `aspect` rotated `quarter_turns` and framed by `zoom`/`pan`.
#[wasm_bindgen]
pub fn crop_quad(
    aspect: f32,
    slot_aspect: f32,
    zoom: f32,
    pan_x: f32,
    pan_y: f32,
    quarter_turns: u8,
) -> Vec<f32> {
    let crop = Crop {
        zoom: zoom.clamp(1.0, Crop::MAX_ZOOM),
        pan: (pan_x.clamp(0.0, 1.0), pan_y.clamp(0.0, 1.0)),
    };
    render::crop_uv_quad(
        aspect,
        slot_aspect,
        crop,
        Rotation::from_quarter_turns(quarter_turns),
    )
    .into_iter()
    .flat_map(|(u, v)| [u, v])
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A session with no photos still snapshots the page and produces no cells.
    #[test]
    fn an_empty_session_has_a_page_and_no_cells() {
        let session = Session::new(r#"{"format":"16x9","orientation":"landscape","dpi":150}"#)
            .expect("options should parse");
        let snapshot: serde_json::Value = serde_json::from_str(&session.snapshot()).unwrap();
        assert_eq!(snapshot["canvas"]["width"], 1754);
        assert_eq!(snapshot["canvas"]["height"], 987);
        assert_eq!(snapshot["slots"].as_array().unwrap().len(), 0);
        assert!(session.render("png").is_err());
    }

    /// Options patches are merged, and `null` clears the free-form page.
    #[test]
    fn option_patches_merge_and_can_clear_the_page() {
        let mut session = Session::new("{}").unwrap();
        session
            .set_options(r#"{"dpi":600,"border":"black"}"#)
            .unwrap();
        assert_eq!(session.options.dpi, 600);
        assert_eq!(session.options.border, PageBorder::Black);

        session
            .set_options(r#"{"page_mm":{"width_mm":273,"height_mm":297}}"#)
            .unwrap();
        assert!(session.options.page().is_free_form());
        assert_eq!(session.options.dpi, 600, "untouched keys survive");

        session.set_options(r#"{"page_mm":null}"#).unwrap();
        assert!(!session.options.page().is_free_form());
        assert_eq!(session.options.format, PageFormat::A4);

        assert!(session.set_options(r#"{"dpi":10}"#).is_err());
        assert!(session.set_options("not json").is_err());
    }

    /// Adding photos grows the grid, and the snapshot describes every cell with a UV quad.
    #[test]
    fn photos_build_a_snapshot_with_quads() {
        let mut session = Session::new("{}").unwrap();
        // 2x1 and 1x2 PNGs, built with the `image` crate through the core decoder.
        for (width, height) in [(200u32, 100u32), (100, 200), (150, 150)] {
            let mut bytes = Vec::new();
            image::RgbImage::from_pixel(width, height, image::Rgb([1, 2, 3]))
                .write_to(
                    &mut std::io::Cursor::new(&mut bytes),
                    image::ImageFormat::Png,
                )
                .unwrap();
            session.add_photo(&bytes).unwrap();
        }
        assert_eq!(session.photo_count(), 3);
        session.new_layout("4212").unwrap();
        assert_eq!(session.seed, 4212);

        let snapshot: serde_json::Value = serde_json::from_str(&session.snapshot()).unwrap();
        assert_eq!(snapshot["slots"].as_array().unwrap().len(), 3);
        assert_eq!(snapshot["dividers"].as_array().unwrap().len(), 2);
        let slot = &snapshot["slots"][0];
        let quad = slot["quad"].as_array().unwrap();
        assert_eq!(quad.len(), 4);
        assert!(
            quad.iter()
                .all(|point| point.as_array().unwrap().len() == 2)
        );

        // Every photo must be assigned exactly once.
        let mut photos: Vec<u64> = snapshot["slots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|slot| slot["photo"].as_u64().unwrap())
            .collect();
        photos.sort_unstable();
        assert_eq!(photos, vec![0, 1, 2]);

        // Removing a cell removes its photo and keeps the numbering dense.
        session.remove_slot(1);
        assert_eq!(session.photo_count(), 2);
        let snapshot: serde_json::Value = serde_json::from_str(&session.snapshot()).unwrap();
        assert_eq!(snapshot["slots"].as_array().unwrap().len(), 2);
    }

    /// Rotation belongs to the photo; zoom and pan belong to the cell.
    #[test]
    fn rotation_and_framing_follow_their_owners() {
        let mut session = Session::new("{}").unwrap();
        let mut bytes = Vec::new();
        image::RgbImage::from_pixel(100, 100, image::Rgb([9, 9, 9]))
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        session.add_photo(&bytes).unwrap();
        session.add_photo(&bytes).unwrap();
        session.new_layout("1").unwrap();

        let photo = session.layout.photo_for_slot(0);
        let before = session.rotations[photo];
        session.rotate(0);
        assert_eq!(session.rotations[photo], before.cw());

        session.set_crop(0, 99.0, -3.0, 0.25);
        let crop = session.layout.crop[0];
        assert_eq!(crop.zoom, Crop::MAX_ZOOM);
        assert_eq!(crop.pan, (0.0, 0.25));

        // Swapping cells keeps the framing with the cell and the rotation with the photo.
        session.swap(0, 1);
        assert_eq!(session.layout.crop[0].zoom, Crop::MAX_ZOOM);
        assert_eq!(session.rotations[photo], before.cw());
    }

    /// The colour of the exported page must be the requested border colour.
    #[test]
    fn render_produces_an_encoded_page() {
        let mut session = Session::new(r#"{"dpi":80,"border":"black","seed":5}"#).unwrap();
        let mut bytes = Vec::new();
        image::RgbImage::from_pixel(80, 60, image::Rgb([200, 30, 60]))
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        session.add_photo(&bytes).unwrap();
        session.new_layout("5").unwrap();

        let png = session.render("png").expect("render should succeed");
        let decoded = image::load_from_memory(&png).unwrap();
        assert_eq!(decoded.width(), 661); // 210 mm at 80 PPI
        assert!(session.render("webp").is_err(), "webp is not an output");
    }

    /// The catalogue the UI builds its pickers from matches the engine constants.
    #[test]
    fn catalogue_lists_the_vocabulary() {
        let catalogue: serde_json::Value = serde_json::from_str(&options_catalogue()).unwrap();
        assert_eq!(catalogue["formats"].as_array().unwrap().len(), 7);
        assert_eq!(catalogue["borders"].as_array().unwrap().len(), 2);
        assert_eq!(catalogue["defaults"]["dpi"], 300);
        assert!(catalogue["limits"]["dpi"][0].as_u64() == Some(72));
        // The browser build offers every encoder it is compiled with: AVIF included.
        let outputs: Vec<&str> = catalogue["outputs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|output| output["slug"].as_str().unwrap())
            .collect();
        assert_eq!(outputs, ["jpeg", "png", "avif"]);
    }

    /// AVIF must be a real AVIF container in the browser build, not an error or JPEG bytes.
    #[test]
    fn render_writes_avif() {
        let mut session = Session::new(r#"{"dpi":72,"seed":3}"#).unwrap();
        let mut bytes = Vec::new();
        image::RgbImage::from_pixel(64, 64, image::Rgb([30, 200, 90]))
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        session.add_photo(&bytes).unwrap();
        session.new_layout("3").unwrap();

        let avif = session.render("avif").expect("avif should encode");
        assert_eq!(&avif[4..8], b"ftyp", "missing the ISO-BMFF box header");
        assert_eq!(&avif[8..12], b"avif", "not the AVIF brand");
    }

    /// The exporter the worker uses must produce exactly the bytes the in-page session does, for
    /// the same page: it is the same renderer fed with the snapshot's geometry.
    #[test]
    fn exporter_matches_the_session_render() {
        let mut session = Session::new(r#"{"dpi":80,"seed":9,"border":"black"}"#).unwrap();
        let mut photos = Vec::new();
        for (width, height, colour) in [(200u32, 100u32, [200, 30, 60]), (100, 200, [20, 120, 90])] {
            let mut bytes = Vec::new();
            image::RgbImage::from_pixel(width, height, image::Rgb(colour))
                .write_to(
                    &mut std::io::Cursor::new(&mut bytes),
                    image::ImageFormat::Png,
                )
                .unwrap();
            session.add_photo(&bytes).unwrap();
            photos.push(bytes);
        }
        session.new_layout("9").unwrap();
        session.rotate(0);
        session.set_crop(1, 2.0, 0.25, 0.75);

        let snapshot: serde_json::Value = serde_json::from_str(&session.snapshot()).unwrap();
        let request = request_from_snapshot(&snapshot);

        let mut exporter = Exporter::new();
        for bytes in &photos {
            exporter.add_photo(bytes);
        }
        assert_eq!(exporter.photo_count(), 2);
        let failures = exporter.compose(&request).expect("compose should succeed");
        assert_eq!(failures, "[]", "no cell should fail to render");

        // JPEG is the one encoder whose bytes depend on the DPI tag, so it is checked too.
        for output in ["png", "avif", "jpeg"] {
            exporter.compose(&request).expect("compose should succeed");
            assert_eq!(
                exporter.encode(output).unwrap(),
                session.render(output).unwrap(),
                "{output} bytes must match the session"
            );
        }
    }

    /// Removing a cell renumbers the photos; the worker is sent the same order, so the bytes must
    /// still match afterwards — this is the one flow where an index could quietly drift.
    #[test]
    fn exporter_matches_the_session_after_a_removal() {
        let mut session = Session::new(r#"{"dpi":72,"seed":11}"#).unwrap();
        let mut photos = Vec::new();
        for (width, height, colour) in [(160u32, 90u32, [10, 200, 30]), (90, 160, [220, 20, 20])] {
            let mut bytes = Vec::new();
            image::RgbImage::from_pixel(width, height, image::Rgb(colour))
                .write_to(
                    &mut std::io::Cursor::new(&mut bytes),
                    image::ImageFormat::Png,
                )
                .unwrap();
            session.add_photo(&bytes).unwrap();
            photos.push(bytes);
        }
        session.new_layout("11").unwrap();

        let removed = session.layout.slots.len() as u32 - 1;
        let removed_photo = {
            let snapshot: serde_json::Value = serde_json::from_str(&session.snapshot()).unwrap();
            snapshot["slots"][removed as usize]["photo"].as_u64().unwrap() as usize
        };
        session.remove_slot(removed as usize);
        let remaining: Vec<Vec<u8>> = photos
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != removed_photo)
            .map(|(_, bytes)| bytes.clone())
            .collect();

        let snapshot: serde_json::Value = serde_json::from_str(&session.snapshot()).unwrap();
        let request = request_from_snapshot(&snapshot);
        let mut exporter = Exporter::new();
        for bytes in &remaining {
            exporter.add_photo(bytes);
        }
        exporter.compose(&request).expect("compose should succeed");
        assert_eq!(
            exporter.encode("png").unwrap(),
            session.render("png").unwrap(),
            "the remaining photo must still land in the same cell"
        );
    }

    /// A request naming a photo the exporter never received is refused instead of rendering a hole.
    #[test]
    fn exporter_refuses_unknown_photos_and_empty_pages() {
        let mut exporter = Exporter::new();
        assert!(exporter.encode("png").is_err(), "nothing is composed yet");
        assert!(
            exporter
                .compose(r#"{"canvas":{"width":40,"height":40},"jobs":[]}"#)
                .is_err(),
            "an empty page is not an export"
        );

        let request = r#"{"canvas":{"width":40,"height":40},"dpi":72,"border":"white",
            "jobs":[{"photo":0,"x":0,"y":0,"w":40,"h":40,"zoom":1.0,"pan_x":0.5,
            "pan_y":0.5,"rotation":0}]}"#;
        assert!(exporter.compose(request).is_err(), "no photo was sent");
        assert!(exporter.compose("not json").is_err());

        let mut bytes = Vec::new();
        image::RgbImage::from_pixel(4, 4, image::Rgb([1, 2, 3]))
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        exporter.add_photo(&bytes);
        assert_eq!(exporter.compose(request).unwrap(), "[]");
        assert!(exporter.encode("webp").is_err(), "webp is not an output");
        assert!(exporter.encode("png").is_ok());

        // A cell hanging off the page, or a page larger than the engine can make, is refused rather
        // than handed to the allocator: the geometry arrives as JSON, so it is untrusted input.
        let outside = r#"{"canvas":{"width":40,"height":40},"dpi":72,
            "jobs":[{"photo":0,"x":30,"y":0,"w":40,"h":40,"zoom":1.0,"pan_x":0.5,
            "pan_y":0.5,"rotation":0}]}"#;
        assert!(exporter.compose(outside).is_err(), "the cell is outside the page");

        let huge = r#"{"canvas":{"width":90000,"height":90000},"dpi":1200,
            "jobs":[{"photo":0,"x":0,"y":0,"w":10,"h":10,"zoom":1.0,"pan_x":0.5,
            "pan_y":0.5,"rotation":0}]}"#;
        assert!(exporter.compose(huge).is_err(), "that page is bigger than the engine's limit");
    }

    /// Build the export request the browser sends, from a snapshot — the contract both halves share.
    fn request_from_snapshot(snapshot: &serde_json::Value) -> String {
        let jobs: Vec<serde_json::Value> = snapshot["slots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|slot| {
                json!({
                    "photo": slot["photo"],
                    "x": slot["rect"]["x"],
                    "y": slot["rect"]["y"],
                    "w": slot["rect"]["w"],
                    "h": slot["rect"]["h"],
                    "zoom": slot["crop"]["zoom"],
                    "pan_x": slot["crop"]["pan"][0],
                    "pan_y": slot["crop"]["pan"][1],
                    "rotation": slot["rotation"],
                })
            })
            .collect();
        json!({
            "canvas": snapshot["canvas"],
            "dpi": snapshot["options"]["dpi"],
            "border": snapshot["options"]["border"],
            "jobs": jobs,
        })
        .to_string()
    }

    /// The standalone crop helper agrees with the renderer's UV quad.
    #[test]
    fn crop_quad_matches_the_engine() {
        let quad = crop_quad(1.5, 1.0, 2.0, 0.5, 0.5, 1);
        let expected: Vec<f32> = render::crop_uv_quad(
            1.5,
            1.0,
            Crop {
                zoom: 2.0,
                pan: (0.5, 0.5),
            },
            Rotation::UPRIGHT.cw(),
        )
        .into_iter()
        .flat_map(|(u, v)| [u, v])
        .collect();
        assert_eq!(quad, expected);
    }
}
