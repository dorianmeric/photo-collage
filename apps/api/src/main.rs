//! `collage-api` — start the PhotoCollage REST API server.
//!
//! ```text
//! COLLAGE_BIND=0.0.0.0:8080 collage-api
//! curl -F photo=@a.jpg -F photo=@b.jpg -F format=16x9 -F orientation=landscape \
//!      http://localhost:8080/api/collage -o collage.jpg
//! ```

use collage_api::{ApiConfig, build_app};
use collage_utils::logging;
use log::info;

#[actix_web::main]
async fn main() -> std::io::Result<()> {
    let config = ApiConfig::from_env();
    let (verbose, quiet) = verbosity_from_env();
    let _store = logging::init(verbose, quiet, false);

    let bind = config.bind.clone();
    info!(
        "collage-api {} starting on http://{bind}",
        env!("CARGO_PKG_VERSION")
    );
    info!(
        "limits: {} MB per request, {} photos per collage{}",
        config.max_upload_bytes / (1024 * 1024),
        config.max_photos,
        match &config.static_dir {
            Some(dir) => format!(", serving the web build from {}", dir.display()),
            None => String::new(),
        }
    );
    info!("endpoints: GET /healthz, GET /api/options, POST /api/layout, POST /api/collage");

    let server = actix_web::HttpServer::new(move || build_app(config.clone())).bind(&bind)?;
    server.run().await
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
