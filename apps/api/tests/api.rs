//! Integration tests over the actix test runtime: real multipart bodies, real rendering.
//!
//! Each test builds the same `App` the server runs (including its limits), so a regression in route
//! registration or field parsing fails here rather than in production.

use actix_web::http::StatusCode;
use actix_web::test;
use collage_api::{ApiConfig, build_app};
use image::{Rgb, RgbImage};

/// A small in-memory PNG (one solid colour) usable as an upload.
fn png(width: u32, height: u32, colour: [u8; 3]) -> Vec<u8> {
    let mut bytes = Vec::new();
    RgbImage::from_pixel(width, height, Rgb(colour))
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    bytes
}

/// Build a `multipart/form-data` body with repeated `photo` parts and any text fields.
fn multipart_body(photos: &[Vec<u8>], fields: &[(&str, &str)]) -> (String, Vec<u8>) {
    const BOUNDARY: &str = "----collage-test-boundary";
    let mut body = Vec::new();
    for (name, value) in fields {
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    for (index, photo) in photos.iter().enumerate() {
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"photo\"; filename=\"p{index}.png\"\r\nContent-Type: image/png\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(photo);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={BOUNDARY}"), body)
}

fn test_config() -> ApiConfig {
    ApiConfig {
        bind: "127.0.0.1:0".to_string(),
        max_upload_bytes: 32 * 1024 * 1024,
        max_photos: 12,
        static_dir: None,
    }
}

/// `GET /healthz` reports the engine and version.
#[actix_web::test]
async fn health_reports_the_engine() {
    let app = test::init_service(build_app(test_config())).await;
    let request = test::TestRequest::get().uri("/healthz").to_request();
    let response = test::call_service(&app, request).await;
    assert_eq!(response.status(), StatusCode::OK);

    let body: serde_json::Value = test::read_body_json(response).await;
    assert_eq!(body["status"], "ok");
    assert_eq!(body["engine"], "collage-core");
    assert!(body["version"].is_string());
}

/// `GET /api/options` lists the same vocabulary the CLI accepts.
#[actix_web::test]
async fn options_describes_the_vocabulary() {
    let app = test::init_service(build_app(test_config())).await;
    let request = test::TestRequest::get().uri("/api/options").to_request();
    let response = test::call_service(&app, request).await;
    assert_eq!(response.status(), StatusCode::OK);

    let body: serde_json::Value = test::read_body_json(response).await;
    let formats: Vec<&str> = body["formats"]
        .as_array()
        .expect("formats array")
        .iter()
        .map(|format| format["slug"].as_str().unwrap())
        .collect();
    assert_eq!(
        formats,
        ["a4", "letter", "square", "4x3", "16x9", "21x9", "32x9"]
    );
    assert_eq!(body["defaults"]["dpi"], 300);
    assert_eq!(body["limits"]["dpi"][0], 72);
    assert_eq!(body["server"]["max_photos"], 12);
}

/// `POST /api/layout` returns geometry matching the requested number of photos.
#[actix_web::test]
async fn layout_returns_geometry_without_pixels() {
    let app = test::init_service(build_app(test_config())).await;
    let request = test::TestRequest::post()
        .uri("/api/layout")
        .set_json(serde_json::json!({
            "aspects": [1.5, 1.0, 0.75, 1.2, 0.8, 1.0],
            "options": {"format": "16x9", "orientation": "landscape", "dpi": 150, "seed": 4212}
        }))
        .to_request();
    let response = test::call_service(&app, request).await;
    assert_eq!(response.status(), StatusCode::OK);

    let body: serde_json::Value = test::read_body_json(response).await;
    assert_eq!(body["seed"], 4212);
    assert_eq!(body["layout"]["slots"].as_array().unwrap().len(), 6);
    assert_eq!(body["layout"]["assignment"].as_array().unwrap().len(), 6);
    assert_eq!(body["layout"]["crop"].as_array().unwrap().len(), 6);
    assert_eq!(body["dividers"].as_array().unwrap().len(), 5);
    assert_eq!(body["canvas"]["width"], 1754);
    assert_eq!(body["canvas"]["height"], 987);
}

/// A multipart request with photos and settings returns a decodable image plus diagnostic headers.
#[actix_web::test]
async fn collage_renders_an_image() {
    let app = test::init_service(build_app(test_config())).await;
    let photos = vec![
        png(120, 80, [200, 30, 60]),
        png(80, 120, [30, 200, 60]),
        png(100, 100, [30, 60, 200]),
        png(160, 90, [240, 200, 40]),
        png(90, 160, [40, 240, 200]),
        png(120, 120, [120, 120, 120]),
    ];
    let (content_type, body) = multipart_body(
        &photos,
        &[
            ("format", "a4"),
            ("orientation", "portrait"),
            ("border", "black"),
            ("margin_mm", "6"),
            ("gap_mm", "3"),
            ("dpi", "110"),
            ("seed", "4212"),
            ("output", "png"),
        ],
    );
    let request = test::TestRequest::post()
        .uri("/api/collage")
        .insert_header(("Content-Type", content_type))
        .set_payload(body)
        .to_request();
    let response = test::call_service(&app, request).await;

    assert_eq!(response.status(), StatusCode::OK);
    let headers = response.headers();
    assert_eq!(headers.get("content-type").unwrap(), "image/png");
    assert_eq!(headers.get("x-collage-seed").unwrap(), "4212");
    assert_eq!(headers.get("x-collage-dpi").unwrap(), "110");
    assert_eq!(headers.get("x-collage-photos").unwrap(), "6");
    assert_eq!(
        headers.get("x-collage-width").unwrap(),
        "909" // 210 mm at 110 PPI
    );
    assert!(
        headers
            .get("content-disposition")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("collage-4212.png")
    );

    let bytes = test::read_body(response).await;
    let decoded = image::load_from_memory(&bytes).expect("the response must be a real image");
    assert_eq!(decoded.width(), 909);
    assert_eq!(decoded.height(), 1286);
    // The black page must actually be black at the margin.
    assert_eq!(
        decoded.to_rgb8().get_pixel(2, 2),
        &Rgb([0, 0, 0]),
        "the requested border colour must be baked in"
    );
}

/// `Accept: image/png` chooses PNG when the form does not set `output`.
#[actix_web::test]
async fn accept_header_negotiates_the_container() {
    let app = test::init_service(build_app(test_config())).await;
    let (content_type, body) = multipart_body(&[png(60, 40, [10, 20, 30])], &[("dpi", "80")]);
    let request = test::TestRequest::post()
        .uri("/api/collage")
        .insert_header(("Content-Type", content_type))
        .insert_header(("Accept", "image/png"))
        .set_payload(body)
        .to_request();
    let response = test::call_service(&app, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers().get("content-type").unwrap(), "image/png");
    let bytes = test::read_body(response).await;
    assert_eq!(&bytes[1..4], b"PNG", "not a PNG stream");
}

/// Impossible settings are a 422 with hints, not a 500.
#[actix_web::test]
async fn bad_options_are_unprocessable_with_hints() {
    let app = test::init_service(build_app(test_config())).await;
    let (content_type, body) =
        multipart_body(&[png(60, 40, [10, 20, 30])], &[("margin_mm", "200")]);
    let request = test::TestRequest::post()
        .uri("/api/collage")
        .insert_header(("Content-Type", content_type))
        .set_payload(body)
        .to_request();
    let response = test::call_service(&app, request).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let body: serde_json::Value = test::read_body_json(response).await;
    assert!(body["error"].as_str().unwrap().contains("margin"), "{body}");
    assert!(!body["hints"].as_array().unwrap().is_empty(), "{body}");
}

/// A misspelled field is refused instead of silently rendering at the default.
#[actix_web::test]
async fn unknown_fields_are_rejected() {
    let app = test::init_service(build_app(test_config())).await;
    let (content_type, body) = multipart_body(&[png(60, 40, [10, 20, 30])], &[("dip", "600")]);
    let request = test::TestRequest::post()
        .uri("/api/collage")
        .insert_header(("Content-Type", content_type))
        .set_payload(body)
        .to_request();
    let response = test::call_service(&app, request).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body: serde_json::Value = test::read_body_json(response).await;
    assert!(body["error"].as_str().unwrap().contains("dip"), "{body}");
}

/// A request with no photos cannot produce a collage.
#[actix_web::test]
async fn a_request_without_photos_is_unprocessable() {
    let app = test::init_service(build_app(test_config())).await;
    let (content_type, body) = multipart_body(&[], &[("dpi", "80")]);
    let request = test::TestRequest::post()
        .uri("/api/collage")
        .insert_header(("Content-Type", content_type))
        .set_payload(body)
        .to_request();
    let response = test::call_service(&app, request).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

/// Uploading more photos than the server allows is refused before rendering.
#[actix_web::test]
async fn too_many_photos_are_refused() {
    let mut config = test_config();
    config.max_photos = 2;
    let app = test::init_service(build_app(config)).await;
    let (content_type, body) = multipart_body(
        &[
            png(40, 40, [1, 2, 3]),
            png(40, 40, [4, 5, 6]),
            png(40, 40, [7, 8, 9]),
        ],
        &[("dpi", "80")],
    );
    let request = test::TestRequest::post()
        .uri("/api/collage")
        .insert_header(("Content-Type", content_type))
        .set_payload(body)
        .to_request();
    let response = test::call_service(&app, request).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

/// The layout returned by `/api/layout` can be sent back to `/api/collage`.
#[actix_web::test]
async fn a_layout_can_be_round_tripped_into_a_render() {
    let app = test::init_service(build_app(test_config())).await;
    let layout_request = test::TestRequest::post()
        .uri("/api/layout")
        .set_json(serde_json::json!({
            "aspects": [1.0, 1.0, 1.0],
            "options": {"dpi": 80, "seed": 7}
        }))
        .to_request();
    let layout_response = test::call_service(&app, layout_request).await;
    assert_eq!(layout_response.status(), StatusCode::OK);
    let layout_body: serde_json::Value = test::read_body_json(layout_response).await;
    let layout_json = layout_body["layout"].to_string();

    let (content_type, body) = multipart_body(
        &[
            png(40, 40, [200, 0, 0]),
            png(40, 40, [0, 200, 0]),
            png(40, 40, [0, 0, 200]),
        ],
        &[
            ("dpi", "80"),
            ("output", "png"),
            ("seed", "7"),
            ("layout", &layout_json),
        ],
    );
    let request = test::TestRequest::post()
        .uri("/api/collage")
        .insert_header(("Content-Type", content_type))
        .set_payload(body)
        .to_request();
    let response = test::call_service(&app, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers().get("x-collage-seed").unwrap(), "7");
    let bytes = test::read_body(response).await;
    let decoded = image::load_from_memory(&bytes).expect("the response must be an image");
    assert_eq!(decoded.width(), 661); // 210 mm at 80 PPI
}

/// The web build can be served next to the API when it exists on disk.
#[actix_web::test]
async fn static_files_are_served_when_configured() {
    let dir = std::env::temp_dir().join("pcs-api-static");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("index.html"),
        b"<!doctype html><title>collage</title>",
    )
    .unwrap();

    let mut config = test_config();
    config.static_dir = Some(dir.clone());
    let app = test::init_service(build_app(config)).await;
    let request = test::TestRequest::get().uri("/").to_request();
    let response = test::call_service(&app, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = test::read_body(response).await;
    assert!(String::from_utf8_lossy(&body).contains("collage"));

    // The API still answers on its own paths.
    let health = test::TestRequest::get().uri("/healthz").to_request();
    let response = test::call_service(&app, health).await;
    assert_eq!(response.status(), StatusCode::OK);

    let _ = std::fs::remove_dir_all(&dir);
}

/// Without a web build, `/` explains how to produce one instead of answering 404.
#[actix_web::test]
async fn landing_explains_the_missing_web_build() {
    let mut config = test_config();
    config.static_dir = None;
    let app = test::init_service(build_app(config)).await;

    let request = test::TestRequest::get().uri("/").to_request();
    let response = test::call_service(&app, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get("content-type").unwrap(),
        "text/html; charset=utf-8"
    );
    let body = test::read_body(response).await;
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("npm run build"), "{html}");
    assert!(html.contains(env!("CARGO_PKG_VERSION")), "{html}");

    // The API is unaffected.
    let health = test::TestRequest::get().uri("/healthz").to_request();
    let response = test::call_service(&app, health).await;
    assert_eq!(response.status(), StatusCode::OK);
}

/// A directory is only treated as a web build when it actually contains `index.html`.
#[actix_web::test]
async fn a_half_removed_build_is_not_served() {
    let dir = std::env::temp_dir().join("pcs-api-empty-static");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    assert!(!collage_api::is_web_build(&dir));

    let mut config = test_config();
    config.static_dir = Some(dir.clone());
    let app = test::init_service(build_app(config)).await;
    let request = test::TestRequest::get().uri("/").to_request();
    let response = test::call_service(&app, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = test::read_body(response).await;
    assert!(String::from_utf8_lossy(&body).contains("npm run build"));

    let _ = std::fs::remove_dir_all(&dir);
}
