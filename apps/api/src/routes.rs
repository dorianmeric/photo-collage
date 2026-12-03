//! HTTP handlers: health, capability discovery, layout-only rendering and full collage rendering.
//!
//! Every error leaves the server as JSON — `{ "error": "...", "hints": ["..."] }` — with the status
//! that matches the problem: 400 for a malformed field, 413 for an oversized body, 422 for
//! settings or photos that cannot produce a page, 500 for an encoder failure.

use std::fmt;
use std::time::Instant;

use actix_multipart::Multipart;
use actix_web::http::StatusCode;
use actix_web::{HttpRequest, HttpResponse, ResponseError, web};
use collage_core::layout::{
    self, MAX_DPI, MAX_PAGE_MM, MIN_DPI, MIN_PAGE_MM, Orientation, PageFormat, Rotation,
};
use collage_core::options::{
    CollageOptions, MAX_GAP_MM, MAX_MARGIN_MM, MIN_MARGIN_MM, OptionsError,
};
use collage_core::render::{self, OutputFormat, PageBorder};
use collage_core::source::{self, DecodeLimits, MemorySource};
use log::{info, warn};
use serde::Deserialize;
use serde_json::json;

use crate::ApiConfig;
use crate::multipart::{self, UploadLimits, UploadedCollage};

/// An HTTP problem with a status, a message and (usually) a way out.
#[derive(Debug)]
pub struct ApiError {
    /// Response status.
    pub status: StatusCode,
    /// One sentence naming what went wrong, without jargon.
    pub message: String,
    /// Concrete next steps ("use a margin below 104", "post /api/options lists the ranges", …).
    pub hints: Vec<String>,
}

impl ApiError {
    /// Build an error with a status.
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            hints: Vec::new(),
        }
    }

    /// Add one "how to fix it" line.
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hints.push(hint.into());
        self
    }

    /// A failure the client cannot fix (encoder error, worker panic).
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, message)
            .with_hint("retry with fewer photos or a lower dpi; report it if it keeps happening")
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.message)
    }
}

impl ResponseError for ApiError {
    fn status_code(&self) -> StatusCode {
        self.status
    }

    fn error_response(&self) -> HttpResponse {
        HttpResponse::build(self.status)
            // An error repeats the caller's settings and a rendered page is made of their photos:
            // neither belongs in a shared cache.
            .insert_header(("Cache-Control", "no-store"))
            .json(json!({
                "error": self.message,
                "hints": self.hints,
            }))
    }
}

impl From<OptionsError> for ApiError {
    fn from(error: OptionsError) -> Self {
        Self {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            message: error.message,
            hints: error.hints,
        }
    }
}

impl From<String> for ApiError {
    fn from(message: String) -> Self {
        Self::internal(message)
    }
}

/// `GET /healthz` — liveness probe plus the engine version.
pub async fn health() -> HttpResponse {
    HttpResponse::Ok().json(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "engine": "collage-core",
    }))
}

/// `GET /` — the browser editor when it has been built, instructions when it has not.
pub async fn landing() -> HttpResponse {
    HttpResponse::Ok()
        .content_type("text/html; charset=utf-8")
        .body(LANDING_HTML.replace("__VERSION__", env!("CARGO_PKG_VERSION")))
}

/// Shown at `/` until `apps/web/ui/dist` exists, so `cargo run` never answers 404 at the root.
const LANDING_HTML: &str = r#"<!doctype html>
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
    <title>PhotoCollage server</title>
    <style>
      body { margin: 0; min-height: 100vh; display: flex; align-items: center; justify-content: center;
             background: #1c1c1e; color: #ececf1; font: 15px/1.6 "Segoe UI", system-ui, sans-serif; }
      main { max-width: 660px; padding: 32px; }
      h1 { margin: 0 0 8px; font-size: 24px; }
      h2 { margin: 28px 0 6px; font-size: 16px; text-transform: uppercase; letter-spacing: .04em; color: #9b9ba2; }
      p { color: #b9b9c0; }
      code, pre { background: #232326; border: 1px solid #3a3a40; border-radius: 6px; }
      code { padding: 2px 6px; }
      pre { padding: 12px 14px; overflow: auto; }
      a { color: #00a8ff; }
    </style>
  </head>
  <body>
    <main>
      <h1>PhotoCollage server</h1>
      <p>Version __VERSION__. The REST API is running, but the browser editor has not been built yet.</p>
      <pre><code>npm install
npm run build</code></pre>
      <p>Then restart this server. It serves <code>apps/web/ui/dist</code> automatically, or set
         <code>COLLAGE_STATIC_DIR</code> to point at another build.</p>
      <h2>API</h2>
      <p><a href="/healthz">GET /healthz</a> · <a href="/api/options">GET /api/options</a> ·
         POST /api/layout · POST /api/collage</p>
    </main>
  </body>
</html>
"#;

/// `GET /api/options` — the vocabulary a client needs to build a form.
pub async fn options(state: web::Data<ApiConfig>) -> HttpResponse {
    let defaults = CollageOptions::default();
    let formats: Vec<_> = PageFormat::ALL
        .iter()
        .map(|format| {
            let (width_mm, height_mm) = format.portrait_mm();
            json!({
                "slug": format.slug(),
                "label": format.label(),
                "portrait_mm": [width_mm, height_mm],
                "canvas_px": {
                    "portrait": pixel_size(PageFormat::portrait_mm(*format), Orientation::Portrait, defaults.dpi),
                    "landscape": pixel_size(PageFormat::portrait_mm(*format), Orientation::Landscape, defaults.dpi),
                },
            })
        })
        .collect();
    let orientations: Vec<_> = [Orientation::Portrait, Orientation::Landscape]
        .iter()
        .map(|orientation| json!({"slug": orientation.slug(), "label": orientation.label()}))
        .collect();
    let borders: Vec<_> = PageBorder::ALL
        .iter()
        .map(|border| json!({"slug": border.slug(), "label": border.label(), "rgb": border.rgb()}))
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

    HttpResponse::Ok().json(json!({
        "engine": {"name": "collage-core", "version": env!("CARGO_PKG_VERSION")},
        "formats": formats,
        "orientations": orientations,
        "borders": borders,
        "outputs": outputs,
        "defaults": defaults,
        "limits": {
            "margin_mm": [MIN_MARGIN_MM, MAX_MARGIN_MM],
            "gap_mm": [0.0, MAX_GAP_MM],
            "dpi": [MIN_DPI, MAX_DPI],
            "page_mm": [MIN_PAGE_MM, MAX_PAGE_MM],
        },
        "server": {
            "max_upload_mb": state.max_upload_bytes / (1024 * 1024),
            "max_photos": state.max_photos,
            "max_canvas_mb": state.max_canvas_bytes / (1024 * 1024),
            "max_decoded_mb": state.max_decoded_bytes / (1024 * 1024),
            "max_buffered_mb": state.upload_budget.limit() / (1024 * 1024),
        },
    }))
}

/// Portrait/landscape pixel size for a format at a given PPI.
fn pixel_size(portrait_mm: (f32, f32), orientation: Orientation, dpi: u32) -> [u32; 2] {
    let (width_mm, height_mm) = orientation.arrange(portrait_mm);
    [
        layout::mm_to_px(width_mm, dpi),
        layout::mm_to_px(height_mm, dpi),
    ]
}

/// Body of `POST /api/layout`.
#[derive(Debug, Deserialize)]
pub struct LayoutRequest {
    /// Display aspect ratio (`width / height`) of each photo, in layout order.
    pub aspects: Vec<f32>,
    /// Page and quality settings.
    #[serde(default)]
    pub options: CollageOptions,
}

/// `POST /api/layout` — compute the grid without rendering pixels.
///
/// Useful for clients that paint their own preview, and for round-tripping an edited grid back into
/// `POST /api/collage` (the `layout` field accepts the `layout` object returned here).
pub async fn layout(
    body: web::Json<LayoutRequest>,
    state: web::Data<ApiConfig>,
) -> Result<HttpResponse, ApiError> {
    let body = body.into_inner();
    if body.aspects.len() > state.max_photos {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("too many aspects (the limit is {})", state.max_photos),
        ));
    }
    for (index, aspect) in body.aspects.iter().enumerate() {
        if !aspect.is_finite() || *aspect <= 0.0 {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("aspect {} is not a positive number ({aspect})", index + 1),
            )
            .with_hint("send width / height, e.g. 1.5 for a landscape photo"));
        }
    }

    let (layout, seed) = collage_core::compute_layout(&body.options, &body.aspects)?;
    let canvas = body.options.canvas_px();
    let dividers = layout.dividers(canvas, body.options.margin_px(), body.options.gutter_px());
    let (width_mm, height_mm) = body.options.page().mm();

    Ok(HttpResponse::Ok().json(json!({
        "seed": seed,
        "options": body.options,
        "page": {
            "label": body.options.page().label(),
            "width_mm": width_mm,
            "height_mm": height_mm,
            "free_form": body.options.page().is_free_form(),
        },
        "canvas": {"width": canvas.0, "height": canvas.1},
        "margin_px": body.options.margin_px(),
        "gutter_px": body.options.gutter_px(),
        "layout": layout,
        "dividers": dividers,
    })))
}

/// `POST /api/collage` — render the page and return it as an image.
pub async fn collage(
    payload: Multipart,
    request: HttpRequest,
    state: web::Data<ApiConfig>,
) -> Result<HttpResponse, ApiError> {
    let started = Instant::now();
    let config = state.get_ref().clone();

    // Reading the body is bounded by a deadline as well as by size: a client that sends a `photo`
    // part one byte at a time must not keep a worker busy indefinitely.
    let mut upload = match actix_web::rt::time::timeout(
        config.upload_timeout,
        multipart::parse(
            payload,
            UploadLimits::from(&config),
            config.upload_budget.clone(),
        ),
    )
    .await
    {
        Ok(parsed) => parsed?,
        Err(_) => {
            return Err(ApiError::new(
                StatusCode::REQUEST_TIMEOUT,
                format!(
                    "the upload did not arrive within {} s",
                    config.upload_timeout.as_secs()
                ),
            )
            .with_hint(
                "send smaller photos, or ask the operator to raise COLLAGE_UPLOAD_TIMEOUT",
            ));
        }
    };

    // `Accept: image/png` picks the container when the form did not say `output=…`.
    if !upload.output_explicit {
        let accept = request
            .headers()
            .get(actix_web::http::header::ACCEPT)
            .and_then(|value| value.to_str().ok());
        upload.output = output_from_accept(accept, upload.output);
    }
    let photo_count = upload.photos.len();
    let seed_requested = upload.options.seed;

    let rendered = actix_web::rt::task::spawn_blocking(move || render_request(upload, &config))
        .await
        .map_err(|error| ApiError::internal(format!("the render task failed ({error})")))??;
    for failure in &rendered.failures {
        warn!("{failure}");
    }
    info!(
        "rendered {photo_count} photo(s) into {}×{} px at {} PPI, seed {} ({}{}) in {:.2} s",
        rendered.width,
        rendered.height,
        rendered.dpi,
        rendered.seed,
        rendered.format.slug(),
        if seed_requested.is_some() {
            ""
        } else {
            ", random"
        },
        started.elapsed().as_secs_f32()
    );
    if !rendered.warnings.is_empty() {
        for warning in &rendered.warnings {
            warn!("{warning}");
        }
    }

    let filename = format!("collage-{}.{}", rendered.seed, rendered.format.extension());
    let mut response = HttpResponse::Ok();
    response.content_type(rendered.format.mime());
    response.insert_header((
        "Content-Disposition",
        format!("inline; filename=\"{filename}\""),
    ));
    response.insert_header(("X-Collage-Seed", rendered.seed.to_string()));
    response.insert_header(("X-Collage-Width", rendered.width.to_string()));
    response.insert_header(("X-Collage-Height", rendered.height.to_string()));
    response.insert_header(("X-Collage-Dpi", rendered.dpi.to_string()));
    response.insert_header(("X-Collage-Photos", photo_count.to_string()));
    response.insert_header(("X-Collage-Skipped", rendered.failures.len().to_string()));
    // The response is a rendered page made of the caller's photos: never cache it anywhere shared.
    response.insert_header(("Cache-Control", "no-store"));
    Ok(response.body(rendered.bytes))
}

/// The result of a successful render, in the shape the handler needs.
struct Rendered {
    bytes: Vec<u8>,
    seed: u64,
    width: u32,
    height: u32,
    dpi: u32,
    format: OutputFormat,
    /// Cells that could not be drawn (white holes); only possible with an edited layout that
    /// references photos which decoded but failed mid-render.
    failures: Vec<String>,
    /// Non-fatal advisories (odd photo count, very high PPI).
    warnings: Vec<String>,
}

/// Decode, lay out, render and encode — everything that costs CPU, off the async runtime.
fn render_request(upload: UploadedCollage, config: &ApiConfig) -> Result<Rendered, ApiError> {
    upload.options.validate()?;

    // Cheap checks first: a request that cannot be rendered must not take a render slot.
    let canvas = upload.options.canvas_px();
    let page_bytes = ApiConfig::canvas_bytes(canvas);
    if page_bytes > config.max_canvas_bytes {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!(
                "a {}×{} px page needs {} MB of pixels; this server renders at most {} MB",
                canvas.0,
                canvas.1,
                page_bytes / (1024 * 1024),
                config.max_canvas_bytes / (1024 * 1024)
            ),
        )
        .with_hint(
            "lower the dpi or pick a smaller format; an operator can raise COLLAGE_MAX_CANVAS_MB",
        ));
    }

    // One render at a time (per CPU, by default): the page buffer, the decoder and the encoder all
    // scale with the request, so unbounded parallelism is a memory bomb of its own.
    let _slot = config
        .render_gate
        .acquire(config.render_wait)
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "the server is busy rendering other collages",
            )
            .with_hint("retry in a moment; an operator can raise COLLAGE_MAX_RENDERS")
        })?;

    // Decode every upload once (EXIF applied). A photo that cannot be read fails the request: the
    // layout indices must keep matching the photo list, otherwise an edited `layout` would silently
    // paint the wrong photos into the wrong cells.
    //
    // The decoder is bounded twice over: per photo by `photo_limits`, and across the request by the
    // running total, so neither a decompression bomb nor forty large photos can exhaust memory.
    let photo_limits = DecodeLimits::new(source::MAX_PHOTO_SIDE, config.max_decoded_bytes);
    let mut images = Vec::with_capacity(upload.photos.len());
    let mut aspects = Vec::with_capacity(upload.photos.len());
    let mut decoded_bytes = 0u64;
    for (index, bytes) in upload.photos.iter().enumerate() {
        match source::decode_bytes_with_limits(bytes, None, photo_limits) {
            Ok(image) => {
                decoded_bytes = decoded_bytes.saturating_add(source::decoded_bytes(&image));
                if decoded_bytes > config.max_decoded_bytes {
                    return Err(ApiError::new(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        format!(
                            "the photos decode to more than the {} MB this server holds in memory",
                            config.max_decoded_bytes / (1024 * 1024)
                        ),
                    )
                    .with_hint(
                        "send fewer or smaller photos; an operator can raise COLLAGE_MAX_DECODED_MB",
                    ));
                }
                aspects.push(source::aspect_of(&image));
                images.push(image);
            }
            Err(reason) => {
                return Err(ApiError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("photo {} could not be read: {reason}", index + 1),
                )
                .with_hint(
                    "use ordinary JPEG/PNG/WebP/TIFF files up to 20000 px per side; RAW files such as .cr2/.nef are not supported",
                ));
            }
        }
    }
    if images.len() > config.max_photos {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("too many photos (the limit is {})", config.max_photos),
        ));
    }

    let rotations = if upload.rotations.is_empty() {
        vec![Rotation::UPRIGHT; aspects.len()]
    } else {
        if upload.rotations.len() != aspects.len() {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!(
                    "{} rotation(s) were given for {} photo(s)",
                    upload.rotations.len(),
                    aspects.len()
                ),
            )
            .with_hint("send one rotation per photo, or no rotations at all"));
        }
        upload.rotations.clone()
    };

    // Either reuse an edited grid or build one from the seed.
    let (layout, seed) = match &upload.layout {
        Some(layout) => {
            // A layout is the one place where a client can name buffer sizes directly, so it is
            // checked against the page and the photo list before anything is allocated.
            layout
                .validate_against(canvas, aspects.len())
                .map_err(|reason| {
                    ApiError::new(StatusCode::BAD_REQUEST, reason)
                        .with_hint("POST /api/layout returns a layout this endpoint accepts")
                })?;
            (layout.clone(), upload.options.seed.unwrap_or_default())
        }
        None => collage_core::compute_layout(&upload.options, &aspects)?,
    };

    let source = MemorySource::new(images);
    let jobs = render::jobs_for(&layout, &rotations);
    let outcome = render::render_collage(
        &jobs,
        &source,
        upload.options.canvas_px(),
        upload.options.border,
        |_, _| {},
    );
    let bytes = render::encode_image(&outcome.canvas, upload.output, upload.options.dpi)
        .map_err(ApiError::internal)?;

    let (width, height) = upload.options.canvas_px();
    Ok(Rendered {
        bytes,
        seed,
        width,
        height,
        dpi: upload.options.dpi,
        format: upload.output,
        failures: outcome.failures,
        warnings: upload.options.warnings(aspects.len()),
    })
}

/// Pick the output container from an `Accept` header, keeping `current` when nothing matches.
fn output_from_accept(accept: Option<&str>, current: OutputFormat) -> OutputFormat {
    let Some(accept) = accept else {
        return current;
    };
    for candidate in accept.split(',') {
        let mime = candidate.split(';').next().unwrap_or_default().trim();
        if let Some(format) = OutputFormat::ALL
            .iter()
            .find(|format| format.is_available() && format.mime() == mime)
        {
            return *format;
        }
    }
    current
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `Accept` header only overrides the default, and only with something we can write.
    #[test]
    fn accept_negotiation_is_conservative() {
        assert_eq!(
            output_from_accept(Some("image/png,image/*;q=0.8"), OutputFormat::Jpeg),
            OutputFormat::Png
        );
        assert_eq!(
            output_from_accept(Some("text/html"), OutputFormat::Jpeg),
            OutputFormat::Jpeg
        );
        assert_eq!(
            output_from_accept(None, OutputFormat::Png),
            OutputFormat::Png
        );
    }

    /// The canvas cap is what a page has to fit into: RGB, no channel padding.
    #[test]
    fn canvas_bytes_counts_rgb_pixels() {
        assert_eq!(ApiConfig::canvas_bytes((2480, 3508)), 2480 * 3508 * 3);
        assert_eq!(
            ApiConfig::canvas_bytes((2480, 3508)),
            26_099_520,
            "A4 at 300 PPI is ~26 MB of pixels"
        );
    }
}
