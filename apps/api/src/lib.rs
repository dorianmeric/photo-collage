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

use std::path::{Path, PathBuf};

use actix_cors::Cors;
use actix_files::Files;
use actix_web::body::{BoxBody, EitherBody};
use actix_web::dev::{ServiceFactory, ServiceRequest, ServiceResponse};
use actix_web::{App, web};
use log::{info, warn};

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
    ///
    /// `COLLAGE_STATIC_DIR` wins; without it the browser build that ships in this repository
    /// (`apps/web/ui/dist`) is served when it exists, so `cargo run` at the root is enough.
    pub fn from_env() -> Self {
        Self {
            bind: std::env::var("COLLAGE_BIND").unwrap_or_else(|_| Self::default().bind),
            max_upload_bytes: megabytes_from_env("COLLAGE_MAX_UPLOAD_MB", 64) * 1024 * 1024,
            max_photos: std::env::var("COLLAGE_MAX_PHOTOS")
                .ok()
                .and_then(|value| value.parse().ok())
                .filter(|value| *value > 0)
                .unwrap_or(40),
            static_dir: match std::env::var_os("COLLAGE_STATIC_DIR") {
                Some(dir) => Some(PathBuf::from(dir)),
                None => default_static_dir(),
            },
        }
    }
}

/// The browser build that ships in this repository, if it has been built.
///
/// # What it does
/// Looks for `apps/web/ui/dist` relative to this crate (the normal case) and relative to the
/// current directory (a binary run from somewhere else), and returns it only when it actually
/// contains an `index.html` — an empty or half-removed folder must not shadow the landing page.
///
/// # How to use
/// ```ignore
/// let dir = collage_api::default_static_dir();
/// ```
pub fn default_static_dir() -> Option<PathBuf> {
    // `apps/api` → `apps` → repository root, so the path has no `..` in it and logs stay readable.
    let from_manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|apps| apps.parent())
        .map(|root| root.join("apps/web/ui/dist"));
    let from_cwd = Some(PathBuf::from("apps/web/ui/dist"));
    from_manifest
        .into_iter()
        .chain(from_cwd)
        .find(|dir| is_web_build(dir))
}

/// True when `dir` holds a built browser editor (`index.html` at its root).
pub fn is_web_build(dir: &Path) -> bool {
    dir.join("index.html").is_file()
}

/// Start the HTTP server and block until it is stopped.
///
/// # What it does
/// 1. Reads [`ApiConfig`] from the environment and installs the shared logger (`COLLAGE_LOG`).
/// 2. Reports the limits, the API endpoints and whether the browser editor is available.
/// 3. Runs actix-web on `COLLAGE_BIND` (default `127.0.0.1:8080`).
///
/// Both entry points use this: `cargo run` at the repository root (the umbrella package) and
/// `cargo run -p collage-api` (or the released `collage-api` binary).
///
/// # How to use
/// ```ignore
/// fn main() -> std::io::Result<()> { collage_api::run() }
/// ```
///
/// # Output
/// `Ok(())` when the server shuts down cleanly, or the bind error (port in use, bad address).
pub fn run() -> std::io::Result<()> {
    let config = ApiConfig::from_env();
    let (verbose, quiet) = verbosity_from_env();
    let _store = collage_utils::logging::init(verbose, quiet, false);

    let bind = config.bind.clone();
    info!(
        "collage-api {} starting on http://{bind}",
        env!("CARGO_PKG_VERSION")
    );
    info!(
        "limits: {} MB per request, {} photos per collage",
        config.max_upload_bytes / (1024 * 1024),
        config.max_photos
    );
    match config.static_dir.as_deref() {
        Some(dir) if is_web_build(dir) => {
            info!("browser editor: http://{bind}/ (from {})", dir.display());
        }
        Some(dir) => warn!(
            "no web build at {} (missing index.html); run `npm install && npm run build` to serve the browser editor",
            dir.display()
        ),
        None => warn!(
            "no web build found; run `npm install && npm run build` to serve the browser editor"
        ),
    }
    info!("endpoints: GET /healthz, GET /api/options, POST /api/layout, POST /api/collage");

    actix_web::rt::System::new().block_on(async move {
        actix_web::HttpServer::new(move || build_app(config.clone()))
            .bind(&bind)?
            .run()
            .await
    })
}

/// Map `COLLAGE_LOG` to the shared logger's verbosity flags.
///
/// Accepts `trace`, `debug`, `info` (default), `warn`, `error`, `off`.
fn verbosity_from_env() -> (u8, bool) {
    match std::env::var("COLLAGE_LOG")
        .unwrap_or_else(|_| "info".to_string())
        .to_ascii_lowercase()
        .as_str()
    {
        "trace" => (3, false),
        "debug" => (2, false),
        "info" => (1, false),
        "warn" | "warning" => (0, false),
        "error" | "off" | "none" => (0, true),
        other => {
            eprintln!("warning: unknown COLLAGE_LOG value `{other}`; using info");
            (1, false)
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
/// Registers the four API endpoints, a permissive CORS policy (the browser app may call the API from
/// a different origin), the multipart body limit and the browser editor at `/`.
///
/// The web build is served from [`ApiConfig::static_dir`] when it contains an `index.html`.
/// Otherwise `/` returns a short instructions page, so a `cargo run` before `npm run build` explains
/// itself instead of answering 404.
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
    let web_build = static_dir.as_deref().filter(|dir| is_web_build(dir));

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

    match web_build {
        Some(dir) => app.service(Files::new("/", dir).index_file("index.html")),
        None => app.route("/", web::get().to(routes::landing)),
    }
}
