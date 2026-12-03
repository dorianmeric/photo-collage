# PhotoCollage

[![MIT licensed](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Runs on Windows, macOS and Linux](https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux-3ddc84.svg)](#requirements)
[![Rust](https://img.shields.io/badge/rust-1.88%2B-orange.svg)](https://rustup.rs/)
[![Latest release](https://img.shields.io/github/v/release/dorianmeric/photo-collage.svg)](https://github.com/dorianmeric/photo-collage/releases)
[![Live demo](https://img.shields.io/badge/demo-live-3ddc84.svg)](https://dorianmeric.github.io/photo-collage/)

**A free, open-source collage maker that turns 2–12 photos into a print-ready photo collage, photo
grid or mood board.** One engine, four ways to use it:

| Front-end | What it is | Binary / output |
| --- | --- | --- |
| **Desktop** | The full editor: drag photos in, drag borders, zoom, rotate, export | `photo-collage` |
| **CLI** | Headless, scriptable render — same options, same pixels | `photo-collage-cli` |
| **Web (WASM)** | The same editor in a browser, rendering locally, no upload | [live demo](https://dorianmeric.github.io/photo-collage/), static site, or served by `cargo run` |
| **REST API** | `POST` photos + parameters, get the image back | `collage-api` / `cargo run` |

No account, no subscription, no watermark, no upload. The desktop app runs offline on Windows, macOS
and Linux; the web app never sends your photos anywhere; the API is something you self-host if you
want automation.

Also known as: **photomontage, composite, mosaic, assemblage, photo grid, gallery wall, mood board,
contact sheet, photo spread, scrapbook page, photo dump, Pinterest-style wall** — call it what you
like, it is the same job: fit a set of photos into one page so the arrangement looks deliberate
instead of like a table of thumbnails.

The grid is generated with a randomised binary space partition, so the result is an asymmetric
"editorial" layout instead of an even table of cells: a few photos get the bigger slots, the rest
fill in around them, and every photo is *cropped* (never squashed) to fit. Export renders at true
print resolution — A4 at 300 PPI by default. Pick the page shape and turn it either way: **A4**,
**US Letter**, **Square**, or the screen/photo ratios **4:3**, **16:9**, **21:9** and **32:9** —
portrait or landscape — or drag the edge of the paper to any size you like.

## Screenshots & demos

### Web (WASM)
**Live in the browser:** **[dorianmeric.github.io/photo-collage](https://dorianmeric.github.io/photo-collage/)**
— the same editor compiled to WebAssembly (WASM). Nothing to install, and nothing is uploaded: the wasm
module lays the page out and renders it inside the tab.

### Desktop (GUI)
The desktop app with ten photos on an A4 portrait page:

![PhotoCollage showing ten photos arranged in an A4 portrait collage](assets/screenshot.png)

**Dragging a border.** Hovering a gutter fills it light blue; dragging re-flows the two sides while you
hold the button, and the new split locks in on release. ([full-quality webm](assets/border-resize.webm))

![Dragging the border between two photos](assets/border-resize.gif)

**Dragging the page edge into a free-form sheet.** The outer edge of the paper is a handle too: dragging
it resizes the whole sheet (here A4 becomes 273 × 297 mm) and the grid re-flows into the new ratio.
*Use preset* puts it back. ([full-quality webm](assets/page-resize.webm))

![Dragging the page edge to a free-form size, then returning to A4](assets/page-resize.gif)

**Rotating, zooming and moving a photo inside its frame.** A single click on the ↻ button turns the photo
90° clockwise; press and hold the magnifier to zoom (drag up-right to zoom in, down-left to zoom out) or
the four-way arrow to pan. Each button's caption appears on a black pill while it is hovered.
([full-quality webm](assets/zoom-pan.webm))

![Rotating, zooming and panning a photo inside its cell](assets/zoom-pan.gif)

**Rerolling the layout.** Each press of *New Layout* picks a fresh seed and reshapes the whole grid,
keeping the photos you already placed. ([full-quality webm](assets/new-layout.webm))

![Pressing New Layout four times](assets/new-layout.gif)

## Download

Prebuilt binaries are on the [releases page](https://github.com/dorianmeric/photo-collage/releases/latest):
every release carries the desktop editor, the CLI, the API server and the deployable web app. Pick the
one file you need.

| You want | File | Contains |
| --- | --- | --- |
| **Desktop editor** on Windows 64-bit | `photo-collage-<version>-windows-x64.zip` | `photo-collage.exe` + `photo-collage-cli.exe` |
| **Desktop editor** on Windows 32-bit | `photo-collage-<version>-windows-x86.zip` | the same two, 32-bit |
| **Desktop editor** on macOS, Apple Silicon | `photo-collage-<version>-macos-arm64.tar.gz` | `photo-collage` + `photo-collage-cli` |
| **Desktop editor** on macOS, Intel | `photo-collage-<version>-macos-x64.tar.gz` | the same two, x86_64 |
| **Desktop editor** on Linux | `photo-collage-<version>-linux-x64.tar.gz` | the same two, glibc |
| Debian / Ubuntu package | `photo-collage_<version>_amd64.deb` | both binaries in `/usr/bin` |
| Arch package | `photo-collage-<version>-linux-x86_64.pkg.tar.zst` | the same, as a pacman package |
| **Self-hosted web app** | `photo-collage-web-<version>.zip` | the static site: `index.html` + `assets/` |
| API server | `collage-api-<version>-linux-x64.tar.gz` | `collage-api` |

Every desktop archive holds the GUI (`photo-collage`) **and** the headless CLI
(`photo-collage-cli`) — they share one engine, so the archive is the whole product. Unpack it
anywhere and run the binary; on Linux the usual X11/Wayland and GL libraries are needed at runtime
and the `.deb` and `.pkg.tar.zst` are what declares them for you.

**Self-hosting the web app.** `photo-collage-web-<version>.zip` is the browser editor itself, not an
installer: unzip it into any webroot (nginx, Apache, S3, GitHub Pages) and open `index.html`. The
site files sit at the root of the zip and every asset URL is relative, so it works at a domain root
and under a subpath such as `https://example.com/collage/`. Nothing else is required — no Node
runtime, no server, no rewrite rules — and no photo ever leaves the visitor's machine, because the
wasm module renders the page in their browser. Only nginx older than 1.21 needs `.wasm` mapped to
`application/wasm`; see
[Deploying to a static web server](#deploying-to-a-static-web-server). If you just want to *use* the
editor, skip the download: the [live demo](https://dorianmeric.github.io/photo-collage/) is the same
build.

The builds are not code-signed or notarised, so the first launch may need a nudge: on macOS
right-click the binary → *Open* (or `xattr -d com.apple.quarantine photo-collage`), on Windows
*More info* → *Run anyway* in the SmartScreen prompt. Check a download against the `SHA256SUMS.txt`
attached to the same release.

## Features

- **Randomised asymmetric grids** — recursive BSP splitting with jittered split points and
  weighted areas, so hero photos get more space. Reproducible with a seed.
- **Aspect-aware matching** — slots and photos are both sorted by aspect ratio and paired, so
  portrait shots land in tall cells and landscape shots in wide ones.
- **Add photos by dragging them in** — drop files (or a whole folder) from Explorer/Finder, or drop
  them onto the browser page. On an empty page a dashed "Drop images here" zone shows where;
  dropping while photos are already placed *adds* to the collage (each new photo takes half of the
  largest cell) so nothing already placed is lost.
- **A visible button for every gesture** — hovering a photo shows four buttons in the middle of it:
  **⇄** to swap it with another photo, a **magnifier** to zoom it inside its frame, a **four-way
  arrow** to move it inside its frame, and a **circular arrow** to turn 90° clockwise.
- **Zoom, pan and rotate inside the frame** — the magnifier zooms up to 8× and the arrows slide the
  photo within its frame; the **↻** button turns the photo 90° clockwise on each press. Only the
  picture inside the cell changes; the grid never does. Escape cancels a gesture mid-drag, and
  right-click → *Reset zoom & pan* puts the framing back to centred and 1×.
- **Rotation sticks to the photo, not to the cell** — a photo you turned stays turned across *New
  Layout*, page resizes, deletions and swaps. Zoom and pan belong to the cell, so swapping two photos
  keeps each cell's framing exactly where you left it.
- **Remove a photo** — select it and press **Delete** (or right-click → *Delete photo*). That cell is
  pruned out of the layout and its neighbour takes the space, without re-randomising the grid.
- **Swap two photos** — hover one, press **⇄** and drag onto the other: the grid previews the swap
  under the cursor and applies it on release. Clicking one photo and then another also works.
- **Resize the borders** — hover a border between two photos; it fills in light blue with a resize
  cursor. Drag and the grid re-flows live (both sides change, everything still tiles, no cell can be
  crushed below 8%), then locks in on release. Escape cancels. Still grabbable at gap 0.
- **Drag the page edges into a free-form sheet** — hover the outside of the paper, and that edge
  lights up. Drag to grow or shrink the sheet (60–594 mm per side); the format switches to **free
  form** in millimetres with a **Use preset** button. This is also available through the API and the
  web build.
- **White or black borders** — the page behind the photos (gutters and margin) is a solid colour,
  baked into the exported file.
- **One export button, no accidents** — the desktop asks where to write and suggests a name that is
  never an existing file (`collage_2.jpg`, `collage_3.jpg`, …). The browser downloads the file
  directly. The API streams it back.
- **Seven page formats, both orientations** — A4 (210 × 297 mm), US Letter (8.5 × 11 in), Square
  (210 × 210 mm), and the screen/photo ratios 4:3, 16:9, 21:9 and 32:9 (all 297 mm on the long edge),
  each portrait or landscape — or a free-form page in between.
- **Choose the export quality** — 72–1200 PPI. 300 PPI is print quality; 150 makes small files;
  600–1200 is for large-format printing. Anything above 600 warns about the memory and time.
- **EXIF orientation respected** — phone photos are rotated upright before cropping, on every target.
- **JPEG, PNG and AVIF** — JPEG carries the DPI tag printers use; PNG is lossless; AVIF is the
  smallest by far. Every front-end writes all three, including the browser build.
- **Tells you what it is doing** — a status bar, an activity log, and leveled stderr output on the
  CLI.
- **Fast** — parallel decode on native targets; exports resample Lanczos3 from the original pixels,
  not from previews.


## Usage — desktop

```bash
photo-collage photos/*.jpg
```

1. **Select Photos** — pick 2–12 images (jpg, jpeg, png, webp, tif, tiff); a grid appears
   immediately. You can also **drop files or folders onto the window** at any time.
2. **Hover a photo** for the four buttons: **⇄** swap, **magnifier** zoom, **four-way arrow** pan,
   **↻** rotate 90°. The status bar names the result; Escape cancels; a rotation stays with the photo.
3. Prefer clicking to swap? Click one photo, then another; click the same one again to clear.
4. **Right-click** a photo for *Reset zoom & pan* and *Delete photo*; **Delete** on the keyboard
   removes the selected photo.
5. **Resize a border** — hover the gap between two photos and drag.
6. **Resize the page** — hover the outer edge of the paper and drag into a free-form size.
7. **New Layout** rerolls the grid shape, **Shuffle** keeps the shape but moves the photos, and
   changing **Format** / orientation / Margin / Gap / PPI rerolls the grid.
8. **Export…** opens the save dialog, suggests a name that does not exist, and writes the page.

The desktop binary takes photo paths plus `-h/--help`, `-V/--version` and `-o/--output` (which
pre-fills the save dialog). Every other option belongs to the CLI, so a typo cannot silently export
at the wrong resolution.

## Usage — command line

`photo-collage-cli` is the headless exporter: it always renders and exits. `--export` is accepted for
compatibility with older scripts.

```
Usage: photo-collage-cli [OPTIONS] [PHOTOS]...

Arguments:
  [PHOTOS]...  Photo files to render (jpg, jpeg, png, webp, tif, tiff)
Options:
  -o, --output <PATH>          Output file (default: collage-<timestamp>.jpg)
      --export                 Accepted for compatibility; the CLI always exports
      --format <FORMAT>        a4 | letter | square | 4x3 | 16x9 | 21x9 | 32x9   [default: a4]
  -O, --orientation <O>        portrait | landscape            [default: portrait]
      --border <COLOUR>        white | black                    [default: white]
      --margin-mm <MM>         Page margin in millimetres         [default: 4]
      --gap-mm <MM>            Gap between photos in millimetres  [default: 4]
      --dpi <DPI>              Print resolution, 72-1200          [default: 300]
  -s, --seed <N>               Seed for the randomised layout
  -v, --verbose...             Print what the app is doing (repeat for more detail)
      --debug                  Log at debug level
  -q, --quiet                  Only print errors
  -h, --help                   Full help with examples
```

Examples:

```bash
# Headless render, verbose, reproducible grid
photo-collage-cli -v --seed 4212 -o collage.jpg photos/*.jpg

# Square post, or a 16:9 screen background
photo-collage-cli --format square photos/*.jpg
photo-collage-cli --format 16x9 -O landscape --dpi 150 -o wallpaper.jpg photos/*.jpg

# Ultrawide, super-ultrawide, and a large lossless print
photo-collage-cli --format 21x9 -O landscape --dpi 150 -o ultrawide.jpg photos/*.jpg
photo-collage-cli --format 32x9 -O landscape --dpi 150 -o superwide.jpg photos/*.jpg
photo-collage-cli -v --export -O landscape --dpi 600 -o collage.png photos/*.jpg
```

Exit codes: `0` success, `1` render/save failure, `2` bad command line.

## Usage — web (WASM)

```bash
npm install
npm run dev        # rebuild the wasm, then start Vite on http://localhost:5173
npm run build      # static site in apps/web/ui/dist
npm run preview    # serve the built site locally
```

The web editor has the same gestures as the desktop: drop photos or folders, New Layout, Shuffle,
format / orientation / border / margin / gap / PPI, the four photo buttons, click-to-swap, Delete,
border drags, page-edge drags into a free-form sheet, and Export (a direct download at the chosen
PPI, as JPEG, PNG or AVIF). The preview scales to fill the window (whichever axis is the limit), the
toolbar carries the PhotoCollage brand, and the photo buttons stay put while you use them.
Everything runs in the browser: the wasm module renders the page locally and nothing is uploaded.

On a touch screen there is no hover, so **tapping a photo selects it and its four buttons appear on
that photo** (with larger targets to suit a finger); tapping another photo selects that one, and
swapping stays on the ⇄ button. The footer links the version to the source on GitHub.

The browser editor never uploads anything, but it is still careful with what it is handed: a photo
above 20 000 px per side is refused when it is added, and the decoder is capped at 384 MB of decoded
pixels so a decompression bomb fails the export with a message instead of aborting the wasm module.

`apps/web/ui/dist` is a plain static folder — host it anywhere. The quickest local try is
`run-web.ps1`, which builds it and serves it with `vite preview` (static only, no API):

```bash
npm install && npm run build
powershell -ExecutionPolicy Bypass -File .\run-web.ps1   # http://127.0.0.1:8080, wasm only
```

If you also want the REST API, let the API serve the same folder:

```bash
cargo run        # API + editor on http://127.0.0.1:8080
```

or point `COLLAGE_STATIC_DIR` at the folder when running `collage-api` from somewhere else.

### Deploying to a static web server

Every build also writes a deployment archive:

```bash
npm run build
# site:     apps/web/ui/dist/
# archive:  apps/web/ui/photo-collage-web-<version>.zip   (index.html at the zip root)

# nginx/Apache: unzip it into the webroot and open the site
sudo mkdir -p /var/www/photo-collage
sudo unzip apps/web/ui/photo-collage-web-0.6.0.zip -d /var/www/photo-collage
```

All asset URLs are relative (`base: "./"`), so the archive works at a domain root and under a
subpath such as `https://example.com/collage/`. A minimal nginx server block:

```nginx
server {
    listen 80;
    root /var/www/photo-collage;
    index index.html;

    # Only needed on nginx < 1.21 (newer versions map .wasm already); the browser
    # stream-compiles the module when it is served as application/wasm.
    location ~ \.wasm$ {
        default_type application/wasm;
    }
}
```

Nothing else is required: no rewrite rules, no API, no Node runtime. The page renders locally in the
browser and photos never leave the machine.

## Usage — REST API

```bash
cargo run                    # repository root: REST API + browser editor on :8080
cargo run -p collage-api     # the API package alone (same server)
# collage-api 0.6.0 starting on http://127.0.0.1:8080
```

| Endpoint | What it does |
| --- | --- |
| `GET /healthz` | liveness plus engine version |
| `GET /api/options` | formats, orientations, borders, outputs, defaults and limits |
| `POST /api/layout` | compute the grid from aspect ratios (no pixels, returns JSON) |
| `POST /api/collage` | render a page from uploaded photos and parameters |

```bash
# Render an A4 portrait collage from six photos
curl -F photo=@a.jpg -F photo=@b.jpg -F photo=@c.jpg \
     -F photo=@d.jpg -F photo=@e.jpg -F photo=@f.jpg \
     -F seed=4212 -F margin_mm=6 -F gap_mm=3 -F output=png \
     http://localhost:8080/api/collage -o collage.png

# 16:9 landscape at 150 PPI, JPEG (the default), seeded
curl -F photo=@a.jpg -F photo=@b.jpg -F format=16x9 -F orientation=landscape \
     -F dpi=150 -F seed=42 \
     http://localhost:8080/api/collage -o wallpaper.jpg

# Geometry only
curl -H 'Content-Type: application/json' \
     -d '{"aspects":[1.5,0.75,1.0,1.2,0.8,1.0],"options":{"format":"a4","seed":4212}}' \
     http://localhost:8080/api/layout
```

`POST /api/collage` takes `multipart/form-data`:

| Field | Repeatable | Meaning |
| --- | --- | --- |
| `photo` (or `photos`) | yes | one image per part (JPEG/PNG/WebP/TIFF) |
| `format` | no | `a4` (default), `letter`, `square`, `4x3`, `16x9`, `21x9`, `32x9` |
| `orientation` | no | `portrait` (default) / `landscape` |
| `border` | no | `white` (default) / `black` |
| `margin_mm` | no | default `4` |
| `gap_mm` | no | default `4` |
| `dpi` / `ppi` | no | default `300` |
| `seed` | no | layout seed; omitted = random (returned in a header) |
| `page_width_mm`, `page_height_mm` | no | free-form page (send both) |
| `output` | no | `jpeg` (default) / `png` / `avif` |
| `rotations` | no | JSON array of quarter turns (0–3) per photo |
| `layout` | no | JSON layout to reuse an edited grid (from `/api/layout`) |

The response is the image itself with `Content-Type: image/jpeg|png|avif`, a
`Content-Disposition: inline; filename="collage-<seed>.<ext>"` header, and diagnostics:
`X-Collage-Seed`, `X-Collage-Width`, `X-Collage-Height`, `X-Collage-Dpi`, `X-Collage-Photos` and
`X-Collage-Skipped` (cells that could not be drawn). The `Accept` header picks the container when the
form does not send `output`.

Errors are always JSON:

```json
{ "error": "margin 110 mm leaves no printable area on the 210 mm side of an A4 page",
  "hints": ["use a margin below 104 mm (default is 4)"] }
```

`400` malformed field or layout, `408` upload did not arrive in time, `413` body or field too
large, `422` unusable settings or photos, `503` the server is busy rendering and the wait budget ran
out, `500` render/encode failure.

Server configuration:

| Variable | Default | Meaning |
| --- | --- | --- |
| `COLLAGE_BIND` | `127.0.0.1:8080` | listen address |
| `COLLAGE_MAX_UPLOAD_MB` | `64` | total request size limit |
| `COLLAGE_MAX_PHOTOS` | `40` | photos accepted per request |
| `COLLAGE_MAX_CANVAS_MB` | `256` | largest page, in MB of RGB pixels (A4 @ 300 PPI ≈ 26 MB, @ 600 ≈ 104 MB) |
| `COLLAGE_MAX_DECODED_MB` | `512` | budget for all decoded photos of one request |
| `COLLAGE_MAX_BUFFERED_MB` | `256` | upload bytes buffered across all in-flight requests |
| `COLLAGE_MAX_RENDERS` | one per CPU | collages rendered at the same time (further requests queue) |
| `COLLAGE_RENDER_WAIT` | `60` | seconds a request may wait for a render slot before `503` |
| `COLLAGE_UPLOAD_TIMEOUT` | `120` | seconds a client has to send the whole body |
| `COLLAGE_MAX_CONNECTIONS` | `1024` | simultaneous connections per worker |
| `COLLAGE_CORS_ORIGINS` | *(any)* | comma-separated origins allowed to call the API from a browser |
| `COLLAGE_STATIC_DIR` | `apps/web/ui/dist` when built | directory with the web build to serve at `/` |
| `COLLAGE_LOG` | `info` | `off`/`error`/`warn`/`info`/`debug`/`trace` |

The API is stateless: photos are decoded in memory, rendered and dropped when the request ends.
Nothing is written to disk, and there is no session to expire.

### Security

Uploads are the only untrusted input a front-end takes, and a photo is the ideal shape for a denial
of service: the file is tiny and the decoded pixels are enormous. Every such path is bounded:

- **Upload size** — the multipart stream is counted as it arrives (total, per photo, per text field,
  and part count). `actix-multipart` does *not* consult `web::PayloadConfig`, so the server enforces
  this itself and answers `413` before it buffers another byte.
- **Decompression bombs** — `image`'s header is checked *before* any pixel buffer exists: at most
  20 000 px per side and `COLLAGE_MAX_DECODED_MB` per request, with `image::Limits` passed to the
  decoder as a second line of defence. A 40 KB file claiming 50 000 × 50 000 is refused, not decoded.
- **Page size** — `dpi` and `page_mm` are user-controlled, so the canvas is capped at
  `COLLAGE_MAX_CANVAS_MB` (A4 at 1200 PPI needs ~420 MB; a 594 mm page at 1200 PPI would need
  ~2.4 GB and is refused).
- **Client-supplied layouts** — `layout=` can name cell rectangles directly, so every cell is checked
  against the page and the photo list (positive size, inside the canvas, ≤ 200 cells, zoom/pan in
  range) before the renderer allocates a tile.
- **Concurrency** — at most `COLLAGE_MAX_RENDERS` renders run at once; the rest wait up to
  `COLLAGE_RENDER_WAIT` seconds and then get `503` with a hint. Slow clients are cut off after
  `COLLAGE_UPLOAD_TIMEOUT`, request headers after 10 s, idle keep-alive after 30 s.
- **Buffered uploads** — a request buffers its photos before any of the checks above can run, so the
  bytes are counted against a server-wide budget (`COLLAGE_MAX_BUFFERED_MB`, 256 MB) as they arrive
  and released when the request is finished. A hundred simultaneous uploads therefore cannot add up
  to more memory than the budget, however many connections the socket layer accepts.
- **Headers** — every response carries `X-Content-Type-Options: nosniff`, `X-Frame-Options:
  SAMEORIGIN`, `Referrer-Policy: no-referrer`, `Cross-Origin-Opener-Policy: same-origin`, a
  `Permissions-Policy` with camera/microphone/geolocation off, and a CSP that only allows
  same-origin scripts (`'wasm-unsafe-eval'` is required to instantiate the browser engine). Rendered
  pages and errors are `Cache-Control: no-store`, so a shared cache never keeps someone's photos.
- **CORS** — any origin by default (the editor may be hosted anywhere and the API has no cookies);
  set `COLLAGE_CORS_ORIGINS` to the editor's own origin to lock it down. The server logs a warning at
  start-up while it is wide open.
- **Errors** — always JSON with a message and hints; internal failures do not echo file paths, and
  uploaded filenames are ignored entirely (a photo part is only ever read as bytes).

Two operational notes: run the API behind a reverse proxy that terminates TLS, and add a rate limit
there if the instance is public — the render gate bounds *how much* work runs at once, not how often
a caller may ask. Nothing is written to disk, so there is no upload directory to protect.

## Build

### Requirements

- [Rust](https://rustup.rs/) 1.88+ (edition 2024; the code uses let-chains)
- A GPU/desktop environment supported by [eframe](https://crates.io/crates/eframe) for the desktop
  editor (Windows, macOS, Linux). The CLI, the API and the web build need no window at all.
- For the web build: [Node.js](https://nodejs.org/) 20.19+ or 22.12+, and `wasm-pack` (installed by
  `npm install` from the `wasm-pack` npm package).

### Build commands
```bash
# Desktop editor + CLI (release)
cargo build --release -p collage-gui -p collage-cli
# binaries: target/release/photo-collage, target/release/photo-collage-cli

# REST API
cargo build --release -p collage-api
# binary: target/release/collage-api

# Web app (static site + deployment archive)
cargo install wasm-pack      # or rely on the npm-installed wasm-pack
npm install
npm run build                # wasm + Vite → apps/web/ui/dist, then a zip next to it
```

`npm run build` leaves two things behind:

- `apps/web/ui/dist/` — the site itself (`index.html`, `assets/*.js`, `assets/*.css`, `assets/*.wasm`);
- `apps/web/ui/photo-collage-web-<version>.zip` — the same files at the root of one archive, ready to
  unzip into a webroot. `npm run build:site` builds without zipping, and `npm run package:web` zips an
  existing `dist/`.

`--release` is strongly recommended: debug builds resize export tiles with unoptimized image code
and are several times slower. Adding `-p <package>` to `cargo build` matters now that the root is a
workspace — a bare `cargo build --release` builds every target.

### Run everything with one command

```bash
npm install && npm run build   # once: apps/web/ui/dist + the deployment zip
cargo run                      # http://127.0.0.1:8080
```

`cargo run` starts the actix-web server from the root package. It serves the REST API under
`/api/*` **and** the browser editor at `/`, so one process gives you both. If the web build is
missing it still starts and shows a page explaining `npm run build`; `COLLAGE_STATIC_DIR` can point
at a build elsewhere. `cargo run -p collage-api` runs exactly the same server while building only the
API package.

### Windows run scripts

Four PowerShell scripts in the repository root wrap the commands above. Each one builds the release
binary when it is missing and forwards any extra arguments:

| Script | What it runs |
| --- | --- |
| `.\run-desktop-gui.ps1` | the desktop editor, `cargo run --release -p collage-gui`; arguments are photo paths |
| `.\run-cli.ps1` | the headless exporter, `cargo run --release -p collage-cli`; arguments go to the CLI (`--help`, `-o`, `--seed`, …) |
| `.\run-web.ps1` | builds `apps/web/ui/dist` when it is missing or older than its sources, then serves the static wasm editor at `http://127.0.0.1:8080` with `vite preview` — no server, no API. Switches: `-Rebuild`, `-BuildOnly`, `-NoBrowser`, `-Host`, `-Port` |
| `.\run-api.ps1` | the REST API server, `cargo run --release -p collage-api` |

```powershell
.\run-desktop-gui.ps1 .\photos
.\run-cli.ps1 -v --seed 4212 -o .\collage.jpg .\photos
.\run-web.ps1
.\run-api.ps1
```

`run-web.ps1` reuses an up-to-date `dist/` and rebuilds it (wasm + Vite) when a source file is
newer, so editing the React editor and re-running it is enough. It only serves the static build:
the collage is laid out and rendered in the page by the wasm engine, so nothing is uploaded and no
REST API is started. `run-api.ps1` serves that same web build next to `/api/*` whenever
`apps/web/ui/dist` exists — that is the server's normal behaviour — so set `COLLAGE_STATIC_DIR`
elsewhere if you want the API on its own.

If Windows refuses to run them ("running scripts is disabled on this system"), call them through
`powershell -ExecutionPolicy Bypass -File .\run-web.ps1`, or allow local scripts once with
`Set-ExecutionPolicy -Scope CurrentUser RemoteSigned`.

## Repository layout

The repo is a Rust workspace plus an npm workspace, and the root package is the server entry point
(so a bare `cargo run` starts the API and the browser editor together):

```
src/main.rs                  umbrella package: `cargo run` → API + web editor
run-desktop-gui.ps1          Windows: run the desktop editor (release)
run-cli.ps1                  Windows: run the headless exporter (release)
run-web.ps1                  Windows: build + serve the browser editor (wasm, static)
run-api.ps1                  Windows: run the REST API server (release)
scripts/package-web.mjs      `npm run build` → deployment zip for the web app
packages/
  core/      collage-core       the engine: layout, options, crop maths, rendering, encoding
  utils/     collage-utils      logging, filename and path helpers (native front-ends only)
  ui/        @photo-collage/ui  React + TypeScript editor components (engine-agnostic)
apps/
  gui/       collage-gui        desktop editor      → binary `photo-collage`
  cli/       collage-cli        headless exporter   → binary `photo-collage-cli`
  api/       collage-api        actix-web REST API  → binary `collage-api`
  web/
    web-wasm/  collage-web-wasm wasm-bindgen bindings around the engine
    ui/        @photo-collage/web  Vite app that loads the wasm and renders <CollageEditor/>
```

`packages/core` has no knowledge of windows, dialogs, HTTP or JavaScript, and compiles for native
targets and `wasm32-unknown-unknown`. Photos reach the renderer through a `PhotoSource` (files,
decoded uploads, or compressed browser bytes), which is what lets four front-ends share one
pipeline. See [PLAN.md](PLAN.md) for the full design.

## Page formats

| Format | Portrait | Landscape | Pixels @ 300 PPI (portrait / landscape) |
| --- | --- | --- | --- |
| A4 | 210 × 297 mm | 297 × 210 mm | 2480 × 3508 / 3508 × 2480 |
| US Letter | 215.9 × 279.4 mm | 279.4 × 215.9 mm | 2550 × 3300 / 3300 × 2550 |
| Square | 210 × 210 mm | (same) | 2480 × 2480 |
| 4:3 | 222.75 × 297 mm | 297 × 222.75 mm | 2631 × 3508 / 3508 × 2631 |
| 16:9 | 167.1 × 297 mm | 297 × 167.1 mm | 1973 × 3508 / 3508 × 1973 |
| 21:9 | 127.3 × 297 mm | 297 × 127.3 mm | 1503 × 3508 / 3508 × 1503 |
| 32:9 | 83.5 × 297 mm | 297 × 83.5 mm | 987 × 3508 / 3508 × 987 |

A4 and US Letter use their real print dimensions. Square and the wide ratios are screen/photo
formats, so they borrow the A4 width or long edge respectively — that keeps millimetre margins and
PPI meaningful for every format. Any other size is one drag away (or one `page_width_mm` /
`page_height_mm` pair in the API): a **free-form** sheet from 60 to 594 mm per side. **Use preset**
returns to a named format without disturbing the grid.

Rough cost per export (6-photo page, release build): 150 PPI ≈ 0.5 s / 130 KB, 300 PPI ≈ 1 s /
370 KB, 600 PPI ≈ 2.5 s / 1.2 MB, 1200 PPI ≈ 10 s / 4 MB (A4 portrait). The page alone is ~25 MB of
RAM at 300 PPI and ~400 MB at 1200 PPI, which is why every front-end warns above 600.

## How it works

```
packages/core/src/layout.rs    page geometry: weights, BSP split, aspect matching, seeds, dividers
packages/core/src/options.rs   CollageOptions: defaults, limits, validation, JSON vocabulary
packages/core/src/render.rs    decode + EXIF, crop UVs, Lanczos3 tiles, composite, encode
packages/core/src/source.rs    FileSource / MemorySource / BytesSource: where pixels come from
packages/core/src/lib.rs       render_page(): validate → layout → jobs → render
packages/utils/src/logging.rs  leveled logger mirrored into an in-app ring buffer
packages/utils/src/paths.rs    export filenames, extension rules, folder scanning
apps/gui/src/app.rs            eframe/egui front-end: preview, interactions, export, panels
apps/cli/src/main.rs           headless export: probe headers, render, write
apps/api/src/routes.rs         actix-web handlers: options, layout, collage
apps/web/web-wasm/src/lib.rs   Session: layout + gestures + export, JSON snapshots
packages/ui/src/CanvasStage.tsx  canvas painting and every browser gesture
```

1. `layout::build_node` recursively cuts the printable area, alternating direction by aspect and
   jittering the cut point for 4+ photos, and keeps every cut as a `Node` tree.
2. Slots and photos are sorted by aspect ratio and zipped, producing `assignment[slot] = photo`.
3. Each cut is a draggable `Divider`: dragging writes a new `ratio` into that split and calls
   `Layout::reflow`, which re-derives every rectangle from the tree.
4. Preview and export share `render::crop_uv_quad`: the browser maps those UVs onto the cell with an
   affine transform, the exporter crops the source pixels and resamples them — same framing, same
   rotation, same zoom.
5. Export re-reads each source (or reuses the decoded upload), renders tiles in parallel on native
   targets, composites them onto the border colour and encodes JPEG/PNG/AVIF.

## Development

```bash
cargo test --workspace     # engine, options, CLI, GUI, API integration, wasm session
cargo clippy --workspace   # clean
cargo fmt

npm run typecheck          # React components + web app
npm run build              # wasm + static site
```

The drag-and-drop preview is deliberately "don't touch the layout until release" in both editors,
which keeps the commit path a single `Layout::swap` call.

## Notes and limitations

- Cropping is limited to zoom, pan and quarter turns: no aspect override. Zoom is capped at 8×
  (beyond that source pixels look soft on paper).
- Framing (zoom and pan) belongs to the *cell*: swapping two photos keeps each cell's framing.
  Rotation belongs to the *photo*, so it survives re-rolling the grid, resizing the page and moving
  the photo to another cell.
- Rotation and free-form pages are editor gestures, not CLI flags. The API can encode both
  (`rotations`, `page_width_mm`/`page_height_mm`) and the browser supports both, but
  `photo-collage-cli --export` has no flags for them yet, so scripted exports use upright photos and
  named formats. (The seed is logged so the grid can be reproduced.)
- Dropped folders are scanned recursively in the browser and one level deep on the desktop.
- A dragged border can shrink a side to 8% of its split but no further, so a grid can't be collapsed
  into slivers.
- Resizing overrides the automatic photo/slot aspect matching: cells keep their photo, so a border
  that makes a cell tall can leave a landscape photo in it (it is cropped, never stretched).
- The layout is tuned for 2–12 photos; anything outside that range prints a warning.
- The web build ships the same three encoders as the native builds (JPEG, PNG and AVIF). AVIF is an
  *output* format only: `image` encodes it with a pure Rust encoder but decoding AVIF inputs would
  need a C decoder, which this project deliberately does not pull in. Dropping the AVIF encoder out
  of a custom wasm build is a `default-features = false` away in `apps/web/web-wasm/Cargo.toml`.
- The web build decodes photos at a maximum long edge of 4000 px per export tile to keep wasm memory
  bounded; the desktop and the API use the original pixels.
- Exporting from the desktop always goes through the save dialog; `photo-collage-cli` replaces
  without asking, as CLIs normally do. The page is encoded next to the destination and renamed into
  place, so a failed export never truncates an existing file.
- Changing paper settings (format, orientation, margin, gap, PPI) or rerolling the grid discards
  manual swaps *and* manual border resizes. Resizing the page with a page edge does not: it re-flows
  the same grid into the new shape.
- The API rejects a request if any uploaded photo cannot be decoded (422 with the reason), rather
  than silently dropping it, so an edited `layout` can never point at the wrong photo.

## FAQ

**How do I make a photo collage for free?**
Run the desktop app or open the web build, press *Select Photos*, pick 2–12 images and press *New
Layout* until you like the arrangement. *Export…* writes a print-ready JPEG. No sign-up, no
watermark, no limit.

**Do I need Photoshop, Canva or an online collage maker?**
No. This is a local alternative for the narrow job of laying photos out on one page: no account, no
subscription, no photos uploaded to someone else's server.

**What resolution should I export?**
300 PPI is print quality (A4 becomes 2480 × 3508 px). 150 makes small files for screens and
600–1200 is for large-format printing; the toolbar shows the resulting pixel size.

**Can I get exactly the ratio I want?**
Yes — drag the outer edge of the paper (or send `page_width_mm`/`page_height_mm` to the API) for any
size between 60 and 594 mm per side.

**Does it crop my photos?**
It crops, never stretches: each cell shows the part of the photo that fits, and you can zoom (up to
8×), pan and rotate 90° inside the frame before exporting.

**Is my data sent anywhere?**
The desktop app has no networking code at all, and the web app renders in your browser — photos never
leave the machine. Only the REST API receives uploads, and only when you call it (self-hosted; it
keeps nothing).

**Can I script it?**
Yes: `photo-collage-cli --output page.jpg --format a4 --dpi 300 --seed 42 photos/*.jpg` renders
without a window. For a service, `POST /api/collage` does the same over HTTP.

**What if the automatic grid isn't right?**
Nothing in it is fixed: reroll the layout, swap two photos with the ⇄ button, drag any border, drag
the page edges, delete a photo and let its neighbour absorb the space.

## License

MIT — see [LICENSE](LICENSE).

The four action icons in `assets/icons/` are [Bootstrap Icons](https://icons.getbootstrap.com/),
MIT licensed — see [assets/icons/LICENSE](assets/icons/LICENSE).
