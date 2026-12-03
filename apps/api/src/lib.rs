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

pub mod gate;
pub mod multipart;
pub mod routes;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use actix_cors::Cors;
use actix_files::Files;
use actix_web::body::{BoxBody, EitherBody};
use actix_web::dev::{ServiceFactory, ServiceRequest, ServiceResponse};
use actix_web::middleware::DefaultHeaders;
use actix_web::{App, web};
use log::{info, warn};

use crate::gate::{RenderGate, UploadBudget};

/// Content-Security-Policy for the editor and the landing page.
///
/// Everything the app needs is same-origin: the bundle, the wasm module and the inline styles React
/// writes. `blob:` is allowed for images because the exporter hands the browser a blob URL, and
/// `'wasm-unsafe-eval'` is what every modern engine requires before it will instantiate WebAssembly.
const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; \
     img-src 'self' data: blob:; \
     style-src 'self' 'unsafe-inline'; \
     script-src 'self' 'wasm-unsafe-eval'; \
     connect-src 'self'; \
     object-src 'none'; \
     base-uri 'none'; \
     form-action 'self'; \
     frame-ancestors 'self'";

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
    /// Largest page the server will render, in bytes of RGB pixels (`COLLAGE_MAX_CANVAS_MB`, 256).
    ///
    /// A4 at 300 PPI is 26 MB, at 600 PPI 104 MB; the cap is what stops `dpi=1200` on a free-form
    /// 594 × 594 mm page from asking for a 2.4 GB buffer.
    pub max_canvas_bytes: u64,
    /// Budget for all decoded photos of one request, in bytes (`COLLAGE_MAX_DECODED_MB`, 512).
    pub max_decoded_bytes: u64,
    /// How long a client may take to send the whole body (`COLLAGE_UPLOAD_TIMEOUT`, seconds, 120).
    pub upload_timeout: Duration,
    /// How long a request waits for a free render slot (`COLLAGE_RENDER_WAIT`, seconds, 60).
    pub render_wait: Duration,
    /// Per-worker cap on simultaneous connections (`COLLAGE_MAX_CONNECTIONS`, default 1024).
    pub max_connections: usize,
    /// Origins a browser may call the API from (`COLLAGE_CORS_ORIGINS`, comma-separated).
    ///
    /// Empty means "any origin", which is the historical behaviour and fine for a stateless API
    /// with no cookies; set it when the server is reachable from the public internet.
    pub cors_origins: Vec<String>,
    /// Shared by every worker, so the cap counts renders, not renders-per-worker
    /// (`COLLAGE_MAX_RENDERS`, default: one per CPU).
    pub render_gate: Arc<RenderGate>,
    /// Shared by every worker: how many bytes of not-yet-rendered upload may be buffered at once
    /// (`COLLAGE_MAX_BUFFERED_MB`, default 256).
    pub upload_budget: Arc<UploadBudget>,
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:8080".to_string(),
            max_upload_bytes: 64 * 1024 * 1024,
            max_photos: 40,
            static_dir: None,
            max_canvas_bytes: 256 * 1024 * 1024,
            max_decoded_bytes: 512 * 1024 * 1024,
            upload_timeout: Duration::from_secs(120),
            render_wait: Duration::from_secs(60),
            max_connections: 1024,
            cors_origins: Vec::new(),
            render_gate: Arc::new(RenderGate::new(default_renders())),
            upload_budget: Arc::new(UploadBudget::new(256 * 1024 * 1024)),
        }
    }
}

impl ApiConfig {
    /// Read the settings from the environment, falling back to the defaults above.
    ///
    /// `COLLAGE_STATIC_DIR` wins; without it the browser build that ships in this repository
    /// (`apps/web/ui/dist`) is served when it exists, so `cargo run` at the root is enough.
    pub fn from_env() -> Self {
        let defaults = Self::default();
        Self {
            bind: std::env::var("COLLAGE_BIND").unwrap_or(defaults.bind),
            max_upload_bytes: megabytes_from_env("COLLAGE_MAX_UPLOAD_MB", 64) * 1024 * 1024,
            max_photos: count_from_env("COLLAGE_MAX_PHOTOS", 1, 1_000, 40),
            static_dir: match std::env::var_os("COLLAGE_STATIC_DIR") {
                Some(dir) => Some(PathBuf::from(dir)),
                None => default_static_dir(),
            },
            max_canvas_bytes: megabytes_from_env("COLLAGE_MAX_CANVAS_MB", 256) as u64 * 1024 * 1024,
            max_decoded_bytes: megabytes_from_env("COLLAGE_MAX_DECODED_MB", 512) as u64
                * 1024
                * 1024,
            upload_timeout: Duration::from_secs(count_from_env(
                "COLLAGE_UPLOAD_TIMEOUT",
                1,
                3_600,
                120,
            ) as u64),
            render_wait: Duration::from_secs(
                count_from_env("COLLAGE_RENDER_WAIT", 0, 3_600, 60) as u64
            ),
            max_connections: count_from_env("COLLAGE_MAX_CONNECTIONS", 8, 250_000, 1024),
            cors_origins: origins_from_env(),
            render_gate: Arc::new(RenderGate::new(count_from_env(
                "COLLAGE_MAX_RENDERS",
                1,
                1_024,
                default_renders(),
            ))),
            upload_budget: Arc::new(UploadBudget::new(
                megabytes_from_env("COLLAGE_MAX_BUFFERED_MB", 256) as u64 * 1024 * 1024,
            )),
        }
    }

    /// The page size a request asked for, in bytes of RGB pixels.
    pub fn canvas_bytes(canvas: (u32, u32)) -> u64 {
        u64::from(canvas.0) * u64::from(canvas.1) * 3
    }
}

/// One render per CPU by default: the renderer already uses every core for its tiles.
fn default_renders() -> usize {
    std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(2)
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
    let max_connections = config.max_connections;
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
    info!(
        "render limits: {} MB canvas, {} MB decoded photos, {} concurrent render(s), {} MB buffered uploads, {} s upload timeout",
        config.max_canvas_bytes / (1024 * 1024),
        config.max_decoded_bytes / (1024 * 1024),
        config.render_gate.limit(),
        config.upload_budget.limit() / (1024 * 1024),
        config.upload_timeout.as_secs()
    );
    if config.cors_origins.is_empty() {
        warn!(
            "CORS: any origin may call the API; set COLLAGE_CORS_ORIGINS to restrict it to the editor's own origin"
        );
    } else {
        info!("CORS: {} allowed origin(s)", config.cors_origins.len());
    }

    let server = actix_web::HttpServer::new(move || build_app(config.clone()))
        .bind(&bind)?
        // A body that never arrives must not hold a worker forever.
        .client_request_timeout(Duration::from_secs(10))
        .client_disconnect_timeout(Duration::from_secs(5))
        .keep_alive(Duration::from_secs(30))
        .max_connections(max_connections);
    actix_web::rt::System::new().block_on(async move { server.run().await })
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

/// Parse a positive count from `name`, clamped to `min..=max`.
fn count_from_env(name: &str, min: usize, max: usize, fallback: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|value| (min..=max).contains(value))
        .unwrap_or(fallback)
}

/// The CORS allow-list, or an empty vector for "any origin".
///
/// Origins are compared literally, so a typo fails closed (the editor reports a CORS error) rather
/// than opening the API to everyone.
fn origins_from_env() -> Vec<String> {
    std::env::var("COLLAGE_CORS_ORIGINS")
        .unwrap_or_default()
        .split(',')
        .map(|origin| origin.trim().trim_end_matches('/').to_string())
        .filter(|origin| !origin.is_empty())
        .collect()
}

/// Build the CORS middleware: permissive unless an allow-list was configured.
fn cors_middleware(origins: &[String]) -> Cors {
    let base = Cors::default()
        .allow_any_method()
        .allow_any_header()
        .expose_any_header()
        .max_age(3600);
    if origins.is_empty() {
        return base.allow_any_origin();
    }
    let allowed = origins.to_vec();
    base.allowed_origin_fn(move |origin, _request| {
        allowed
            .iter()
            .any(|candidate| origin.as_bytes() == candidate.as_bytes())
    })
}

/// Build the application (routes, middleware, limits).
///
/// # What it does
/// Registers the four API endpoints, the CORS policy (`COLLAGE_CORS_ORIGINS`, permissive when
/// unset), the hardening headers (nosniff, frame options, referrer policy, CSP), the JSON and
/// multipart body limits, and the browser editor at `/`.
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
    let cors_origins = config.cors_origins.clone();
    let static_dir = config.static_dir.clone();
    let web_build = static_dir.as_deref().filter(|dir| is_web_build(dir));

    let app = App::new()
        .app_data(web::Data::new(config))
        // Multipart streams are read chunk by chunk; this caps the total body size.
        .app_data(web::PayloadConfig::new(max_upload))
        // `/api/layout` is the only JSON body, and a layout is a few kilobytes at most.
        .app_data(web::JsonConfig::default().limit(256 * 1024))
        .wrap(cors_middleware(&cors_origins))
        // Hardening headers. `DefaultHeaders` only fills in what a handler did not set.
        .wrap(
            DefaultHeaders::new()
                .add(("X-Content-Type-Options", "nosniff"))
                .add(("X-Frame-Options", "SAMEORIGIN"))
                .add(("Referrer-Policy", "no-referrer"))
                .add(("Cross-Origin-Opener-Policy", "same-origin"))
                .add((
                    "Permissions-Policy",
                    "geolocation=(), microphone=(), camera=()",
                ))
                .add(("Content-Security-Policy", CONTENT_SECURITY_POLICY)),
        )
        .service(
            web::resource("/healthz")
                .route(web::get().to(routes::health))
                .route(web::head().to(routes::health)),
        )
        .service(web::resource("/api/options").route(web::get().to(routes::options)))
        .service(web::resource("/api/layout").route(web::post().to(routes::layout)))
        .service(web::resource("/api/collage").route(web::post().to(routes::collage)));

    match web_build {
        // `Files` already refuses dotfiles and never lists a directory by default; both are spelled
        // out so a future default cannot quietly change it.
        Some(dir) => app.service(
            Files::new("/", dir)
                .index_file("index.html")
                .prefer_utf8(true),
        ),
        None => app.route("/", web::get().to(routes::landing)),
    }
}
