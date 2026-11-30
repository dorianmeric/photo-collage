//! `collage-api` — the standalone server binary.
//!
//! Identical to `cargo run` at the repository root (both call [`collage_api::run`]): it serves the
//! REST API and, when it has been built, the browser editor from `apps/web/ui/dist`.
//!
//! ```text
//! COLLAGE_BIND=0.0.0.0:8080 collage-api
//! curl -F photo=@a.jpg -F photo=@b.jpg -F format=16x9 -F orientation=landscape \
//!      http://localhost:8080/api/collage -o collage.jpg
//! ```

fn main() -> std::io::Result<()> {
    collage_api::run()
}
