//! `collage-api` — the PhotoCollage REST API.
//!
//! One endpoint does the work: `POST /api/collage` takes photos as multipart form data plus every
//! setting the desktop exposes, and answers with the rendered image. `POST /api/layout` returns the
//! geometry only, for clients that want to preview a grid before spending time on pixels, and
//! `GET /api/options` describes the vocabulary so a form never has to hard-code it.
//!
//! The server is stateless: photos are decoded in memory, rendered, and dropped when the request
//! ends. Nothing is written to disk, which keeps the "no upload, no retention" promise true for
//! self-hosters.

pub mod multipart;
pub mod routes;

use std::path::PathBuf;

use actix_cors::Cors;
use actix_files::Files;
use actix_web::body::{BoxBody, EitherBody};
use actix_web::dev::{ServiceFactory, ServiceRequest, ServiceResponse};
use actix_web::{App, web};

/// Server settings, read from the environment once at start-up.
#[derive(Clone, Debug)]
pub struct ApiConfig {
    /// Address to listen on (`COLLAGE_BIND`, default `127.0.0.1:8080`).
    pub bind: String,
    /// Largest request body accepted, in bytes (`COLLAGE_MAX_UPLOAD_MB`, default 64).
    pub max_upload_bytes: usize,
    /// Largest number of photos per request (`COLLAGE_MAX_PHOTOS`, default 40).
    pub max_photos: usize,
    /// Optional directory with the web build to serve at `/` (`COLLAGE_STATIC_DIR`).
    pub static_dir: Option<PathBuf>,
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:8080".to_string(),
            max_upload_bytes: 64 * 1024 * 1024,
            max_photos: 40,
            static_dir: None,
        }
    }
}

impl ApiConfig {
    /// Read the settings from the environment, falling back to the defaults above.
    pub fn from_env() -> Self {
        Self {
            bind: std::env::var("COLLAGE_BIND").unwrap_or_else(|_| Self::default().bind),
            max_upload_bytes: megabytes_from_env("COLLAGE_MAX_UPLOAD_MB", 64) * 1024 * 1024,
            max_photos: std::env::var("COLLAGE_MAX_PHOTOS")
                .ok()
                .and_then(|value| value.parse().ok())
                .filter(|value| *value > 0)
                .unwrap_or(40),
            static_dir: std::env::var_os("COLLAGE_STATIC_DIR").map(PathBuf::from),
        }
    }
}

/// Parse a megabyte count from `name`, clamped to something a server can actually buffer.
fn megabytes_from_env(name: &str, fallback: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| (1..=1024).contains(value))
        .unwrap_or(fallback)
}

/// Build the application (routes, middleware, limits).
///
/// # What it does
/// Registers the four endpoints, a permissive CORS policy (the browser app may call the API from a
/// different origin), a request logger, the multipart body limit and — when
/// `COLLAGE_STATIC_DIR` is set — the static web build at `/`.
///
/// # How to use
/// ```ignore
/// HttpServer::new(move || build_app(config.clone())).bind(&config.bind)?.run().await
/// ```
///
/// # Output
/// A configured [`App`], ready for `HttpServer` or `actix_web::test::init_service`.
pub fn build_app(
    config: ApiConfig,
) -> App<
    impl ServiceFactory<
        ServiceRequest,
        Config = (),
        Response = ServiceResponse<EitherBody<BoxBody>>,
        Error = actix_web::Error,
        InitError = (),
    >,
> {
    let max_upload = config.max_upload_bytes;
    let static_dir = config.static_dir.clone();

    let app = App::new()
        .app_data(web::Data::new(config))
        // Multipart streams are read chunk by chunk; this caps the total body size.
        .app_data(web::PayloadConfig::new(max_upload))
        .wrap(Cors::permissive())
        .service(
            web::resource("/healthz")
                .route(web::get().to(routes::health))
                .route(web::head().to(routes::health)),
        )
        .service(web::resource("/api/options").route(web::get().to(routes::options)))
        .service(web::resource("/api/layout").route(web::post().to(routes::layout)))
        .service(web::resource("/api/collage").route(web::post().to(routes::collage)));

    match static_dir {
        Some(dir) => app.service(Files::new("/", dir).index_file("index.html")),
        None => app,
    }
}
