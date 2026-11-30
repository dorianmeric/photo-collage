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
/// # How to use
/// ```ignore
/// let request = multipart::parse(payload, 40).await?;
/// ```
///
/// # Output
/// The parsed request, or an [`ApiError`] naming the offending field (400) or a body that carries
/// more photos than allowed (422).
pub async fn parse(mut payload: Multipart, max_photos: usize) -> Result<UploadedCollage, ApiError> {
    let mut request = UploadedCollage::default();
    let mut page_width: Option<f32> = None;
    let mut page_height: Option<f32> = None;

    while let Some(part) = payload.next().await {
        let mut field = part.map_err(|err| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("cannot read the multipart body ({err})"),
            )
            .with_hint("send a multipart/form-data body with `photo` parts and text fields")
        })?;
        let name = field.name().unwrap_or_default().to_string();
        let mut bytes = Vec::new();
        while let Some(chunk) = field.next().await {
            let chunk = chunk.map_err(|err| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!("cannot read the `{name}` part ({err})"),
                )
            })?;
            bytes.extend_from_slice(&chunk);
        }

        // Photos stay binary; everything else is a small UTF-8 text field.
        if matches!(name.as_str(), "photo" | "photos" | "image" | "images") {
            if request.photos.len() >= max_photos {
                return Err(ApiError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("too many photos (the limit is {max_photos})"),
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
