//! `cargo run` at the repository root.
//!
//! Starts the actix-web server, which serves
//!
//! * the REST API under `/api/*` and `/healthz`, and
//! * the browser (WASM) editor from `apps/web/ui/dist` at `/`, when that build exists.
//!
//! ```text
//! npm install && npm run build   # once, to produce apps/web/ui/dist
//! cargo run                      # http://127.0.0.1:8080
//! ```
//!
//! The desktop editor (`photo-collage`) and the headless exporter (`photo-collage-cli`) are separate
//! binaries: `cargo run -p collage-gui` / `cargo run -p collage-cli`.
//!
//! Without the web build the server still starts and explains how to build it instead of showing a
//! 404 at `/`; set `COLLAGE_STATIC_DIR` to serve a build from somewhere else.

use std::process::ExitCode;

fn main() -> ExitCode {
    match collage_api::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: the server could not start: {error}");
            eprintln!(
                "  hint: is another process using the port? set COLLAGE_BIND=127.0.0.1:8081 to move it"
            );
            ExitCode::FAILURE
        }
    }
}
