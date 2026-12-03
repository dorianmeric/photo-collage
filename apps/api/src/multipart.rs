//! Reading the `multipart/form-data` request that `POST /api/collage` accepts.
//!
//! Every field is checked here, with the same vocabulary as the CLI and JSON: formats are the
//! CLI slugs (`a4`, `16x9`, …), colours are `white`/`black`, and numbers are validated by
//! [`CollageOptions::validate`] afterwards. Unknown field names are refused rather than ignored, so
//! a typo (`dip=600`) cannot silently render at 300 PPI.

use actix_multipart::Multipart;
use actix_web::http::StatusCode;
use collage_core::layout::{Layout, Orientation, PageFormat, Rotation};
use collage_core::options::{CollageOptions, PageMm};
use collage_core::render::OutputFormat;
use futures_util::StreamExt;

use crate::gate::UploadReservation;
use crate::routes::ApiError;

/// Everything a collage request carries, before any pixels are decoded.
#[derive(Debug)]
pub struct UploadedCollage {
    /// One compressed image per uploaded part, in request order.
    pub photos: Vec<Vec<u8>>,
    /// Page, border, margin, gap, PPI and seed.
    pub options: CollageOptions,
    /// Container to encode the response with.
    pub output: OutputFormat,
    /// True when the form explicitly chose `output`, so `Accept` must not override it.
    pub output_explicit: bool,
    /// Optional per-photo quarter turns (empty = everything upright).
    pub rotations: Vec<Rotation>,
    /// Optional pre-edited layout (slots, assignment, framing and split tree).
    pub layout: Option<Layout>,
    /// The server-wide share of buffered upload this request holds; released when it is dropped.
    pub reservation: UploadReservation,
}

impl Default for UploadedCollage {
    fn default() -> Self {
        Self {
            photos: Vec::new(),
            options: CollageOptions::default(),
            output: OutputFormat::Jpeg,
            output_explicit: false,
            rotations: Vec::new(),
            layout: None,
            reservation: UploadReservation::default(),
        }
    }
}

/// Caps applied while reading an upload.
///
/// # Why
/// `actix_multipart::Multipart` is a bare stream: it does **not** consult `web::PayloadConfig`, and
/// nothing else in actix-web limits a request body by default. A server that reads parts into
/// memory therefore has to count the bytes itself, or a single chunked request can fill all of RAM.
///
/// # How to use
/// ```ignore
/// let limits = UploadLimits::from(&config);
/// let request = multipart::parse(payload, limits).await?;
/// ```
#[derive(Clone, Copy, Debug)]
pub struct UploadLimits {
    /// Largest number of photos in one collage.
    pub max_photos: usize,
    /// Largest total body, in bytes (all parts, headers included).
    pub max_body_bytes: usize,
    /// Largest single photo part, in bytes.
    pub max_part_bytes: usize,
    /// Largest text field, in bytes. A layout JSON is a few kilobytes; 256 KB is generous.
    pub max_field_bytes: usize,
    /// Largest number of parts, so a request cannot spend its budget on headers alone.
    pub max_parts: usize,
}

impl Default for UploadLimits {
    fn default() -> Self {
        Self {
            max_photos: 40,
            max_body_bytes: 64 * 1024 * 1024,
            max_part_bytes: 64 * 1024 * 1024,
            max_field_bytes: 256 * 1024,
            max_parts: 40 + 32,
        }
    }
}

impl UploadLimits {
    /// The limits a running server uses.
    pub fn from(config: &crate::ApiConfig) -> Self {
        Self {
            max_photos: config.max_photos,
            max_body_bytes: config.max_upload_bytes,
            max_part_bytes: config.max_upload_bytes,
            max_field_bytes: 256 * 1024,
            max_parts: config.max_photos + 32,
        }
    }
}

/// Read and validate a multipart collage request.
///
/// # What it does
/// Streams each part, collecting photos as bytes and text fields into [`UploadedCollage`]. The
/// defaults are the engine's defaults (A4 portrait, white, 4 mm/4 mm, 300 PPI, random seed), so an
/// empty form still renders a usable page.
///
/// Every byte is counted as it arrives: the total of all part payloads, each photo part and each
/// text field are all capped, and the number of parts is capped too (multipart framing is bounded by
/// the part limit rather than by the byte counter). Exceeding any of them fails the request before
/// more memory is committed, which is what keeps an untrusted upload from exhausting the server.
///
/// # How to use
/// ```ignore
/// let request = multipart::parse(payload, UploadLimits::default(), budget.clone()).await?;
/// ```
///
/// # Output
/// The parsed request, or an [`ApiError`] naming the offending field (400), a body or field that is
/// too large (413), a body that carries more photos than allowed (422) or a server that is already
/// holding as much upload as it will (503).
pub async fn parse(
    mut payload: Multipart,
    limits: UploadLimits,
    budget: std::sync::Arc<crate::gate::UploadBudget>,
) -> Result<UploadedCollage, ApiError> {
    let mut request = UploadedCollage {
        reservation: UploadReservation::new(budget),
        ..UploadedCollage::default()
    };
    let mut page_width: Option<f32> = None;
    let mut page_height: Option<f32> = None;
    let mut total_bytes = 0usize;
    let mut parts = 0usize;

    while let Some(part) = payload.next().await {
        parts += 1;
        if parts > limits.max_parts {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("the request has more than {} parts", limits.max_parts),
            )
            .with_hint("send one `photo` part per photo plus the settings fields"));
        }

        let mut field = part.map_err(|err| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("cannot read the multipart body ({err})"),
            )
            .with_hint("send a multipart/form-data body with `photo` parts and text fields")
        })?;
        let name = field.name().unwrap_or_default().to_string();
        let is_photo = matches!(name.as_str(), "photo" | "photos" | "image" | "images");
        let part_cap = if is_photo {
            limits.max_part_bytes
        } else {
            limits.max_field_bytes
        };

        let mut bytes = Vec::new();
        while let Some(chunk) = field.next().await {
            let chunk = chunk.map_err(|err| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!("cannot read the `{name}` part ({err})"),
                )
            })?;
            total_bytes = total_bytes.saturating_add(chunk.len());
            if total_bytes > limits.max_body_bytes {
                return Err(body_too_large(limits));
            }
            if bytes.len().saturating_add(chunk.len()) > part_cap {
                return Err(if is_photo {
                    body_too_large(limits)
                } else {
                    field_too_large(&name, limits)
                });
            }
            // Ask the server-wide budget before committing the memory: a flood of uploads must not
            // each buffer their photos while waiting for a render slot.
            if !request.reservation.grow(chunk.len() as u64) {
                return Err(ApiError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "the server is already holding as many uploads as it will",
                )
                .with_hint("retry in a moment; an operator can raise COLLAGE_MAX_BUFFERED_MB"));
            }
            bytes.extend_from_slice(&chunk);
        }

        // Photos stay binary; everything else is a small UTF-8 text field.
        if is_photo {
            if request.photos.len() >= limits.max_photos {
                return Err(ApiError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("too many photos (the limit is {})", limits.max_photos),
                )
                .with_hint("split the request into several collages, or render locally"));
            }
            if !bytes.is_empty() {
                request.photos.push(bytes);
            }
            continue;
        }

        let text = String::from_utf8(bytes).map_err(|_| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("`{name}` must be text, not binary"),
            )
        })?;
        let text = text.trim();

        match name.as_str() {
            "format" => {
                request.options.format = PageFormat::from_slug(text).ok_or_else(|| {
                    ApiError::new(StatusCode::BAD_REQUEST, format!("unknown format `{text}`"))
                        .with_hint("use a4, letter, square, 4x3, 16x9, 21x9 or 32x9")
                })?;
            }
            "orientation" => {
                request.options.orientation = Orientation::from_slug(text).ok_or_else(|| {
                    ApiError::new(
                        StatusCode::BAD_REQUEST,
                        format!("unknown orientation `{text}`"),
                    )
                    .with_hint("use portrait or landscape")
                })?;
            }
            "border" => {
                request.options.border = collage_core::render::PageBorder::from_slug(text)
                    .ok_or_else(|| {
                        ApiError::new(StatusCode::BAD_REQUEST, format!("unknown border `{text}`"))
                            .with_hint("use white or black")
                    })?;
            }
            "margin_mm" => request.options.margin_mm = parse_number(text, "margin_mm")?,
            "gap_mm" => request.options.gap_mm = parse_number(text, "gap_mm")?,
            "dpi" | "ppi" => request.options.dpi = parse_number(text, "dpi")?,
            "seed" => {
                request.options.seed = if text.is_empty() {
                    None
                } else {
                    Some(text.parse::<u64>().map_err(|_| {
                        ApiError::new(
                            StatusCode::BAD_REQUEST,
                            format!("`seed` must be a whole number (got `{text}`)"),
                        )
                        .with_hint("leave it out for a fresh layout; the seed used is returned")
                    })?)
                };
            }
            "page_width_mm" => page_width = Some(parse_number(text, name.as_str())?),
            "page_height_mm" => page_height = Some(parse_number(text, name.as_str())?),
            "output" => {
                request.output = OutputFormat::from_slug(text).ok_or_else(|| {
                    ApiError::new(StatusCode::BAD_REQUEST, format!("unknown output `{text}`"))
                        .with_hint("use jpeg, png or avif")
                })?;
                request.output_explicit = true;
            }
            "rotations" => {
                let turns: Vec<u8> = serde_json::from_str(text).map_err(|err| {
                    ApiError::new(
                        StatusCode::BAD_REQUEST,
                        format!("`rotations` must be a JSON array of 0-3 (got `{text}`): {err}"),
                    )
                })?;
                request.rotations = turns
                    .into_iter()
                    .map(Rotation::from_quarter_turns)
                    .collect();
            }
            "layout" => {
                request.layout = Some(serde_json::from_str(text).map_err(|err| {
                    ApiError::new(
                        StatusCode::BAD_REQUEST,
                        format!("`layout` is not a valid layout JSON document: {err}"),
                    )
                    .with_hint("POST /api/layout returns a layout this endpoint accepts")
                })?);
            }
            other => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!("unknown field `{other}`"),
                )
                .with_hint(
                    "fields are photo, format, orientation, border, margin_mm, gap_mm, dpi, seed, \
                     page_width_mm, page_height_mm, output, rotations and layout",
                ));
            }
        }
    }

    // A free-form page needs both sides; one alone is almost certainly a client bug.
    match (page_width, page_height) {
        (Some(width_mm), Some(height_mm)) => {
            request.options.page_mm = Some(PageMm {
                width_mm,
                height_mm,
            });
        }
        (None, None) => {}
        _ => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "page_width_mm and page_height_mm must be sent together",
            )
            .with_hint("omit both to use the named `format`, or send both for a free-form page"));
        }
    }

    if request.photos.is_empty() {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "a collage needs at least one photo",
        )
        .with_hint("add one or more `photo` parts (JPEG, PNG, WebP or TIFF)"));
    }

    Ok(request)
}

/// Parse a single number field, naming it in the error.
fn parse_number<T>(text: &str, field: &str) -> Result<T, ApiError>
where
    T: std::str::FromStr,
{
    text.parse().map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("`{field}` must be a number (got `{text}`)"),
        )
    })
}

/// The body (or one of its photos) is over the server's limit.
fn body_too_large(limits: UploadLimits) -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        format!(
            "the upload is larger than the {} MB this server accepts",
            limits.max_body_bytes / (1024 * 1024)
        ),
    )
    .with_hint("send fewer or smaller photos; an operator can raise COLLAGE_MAX_UPLOAD_MB")
}

/// A text field is over the server's limit.
fn field_too_large(name: &str, limits: UploadLimits) -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        format!(
            "the `{name}` field is larger than the {} KB this server accepts",
            limits.max_field_bytes / 1024
        ),
    )
    .with_hint(
        "fields are a few characters each; only `layout` is bigger, and it is a few kilobytes",
    )
}
