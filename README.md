# PhotoCollage

[![MIT licensed](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Runs on Windows, macOS and Linux](https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux-3ddc84.svg)](#requirements)
[![Rust](https://img.shields.io/badge/rust-1.88%2B-orange.svg)](https://rustup.rs/)
[![Latest release](https://img.shields.io/github/v/release/dorianmeric/photo-collage.svg)](https://github.com/dorianmeric/photo-collage/releases)

**A free, open-source collage maker that turns 6–12 photos into a print-ready photo collage, photo
grid or mood board.** Point it at a folder, drag the layout until it looks right, export a JPEG at
true print resolution. No account, no subscription, no watermark, no upload — it is one small Rust
desktop app that runs offline on Windows, macOS and Linux, and the source is MIT licensed.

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

```
+---------------------------+            Hover a photo for its four buttons:
|  +-------+  +------+      |              ⇄  swap with another photo
|  |  hero |  |      |  +--+|              🔍 zoom inside the frame
|  |       |  +------+  |  ||              ✥  move inside the frame
|  |       |  +------+  +--+|              ↻  turn 90° clockwise
|  +-------+  |      |      |
|  +-------------+  +--+    |            Press and hold a button, drag, release.
|  |             |  |  |    |            (The rotate button is a single click.)
|  +-------------+  +--+    |
+---------------------------+
```

## What can you make with it?

| You searched for… | What to do in PhotoCollage |
| --- | --- |
| **photo collage**, **photomontage**, **composite** | The default: drop 6–12 photos, press *New Layout* until the shape pleases you, export. |
| **mosaic** / **assemblage** of photos | Same grid, but resize borders and drag photos inward to build a dense, tiled look. |
| **photo grid** for a post or a frame | Square at 2480 × 2480 px, or 4:3 / 16:9 to match your screen or print size. |
| **gallery wall** layout | One wide page (16:9, 21:9 or a hand-dragged free-form sheet) with mixed portrait and landscape shots. |
| **mood board** | Black borders, 6 photos, lots of margin — the quiet editorial look. |
| **contact sheet** of a shoot | 12 photos on A4 landscape at 150–300 PPI, `--seed` fixed so the sheet is reproducible. |
| **photo spread** / magazine-style double page | 21:9 or a free-form 3:2 page, white borders, 300 PPI. |
| **scrapbook** page | Square or A4 portrait with a generous margin; rotate any photo 90° with its ↻ button. |
| **photo dump** / **Pinterest-style wall** | 8–12 photos on a tall page, ready to post as one image instead of a carousel. |

## Screenshots & demos

The app with ten photos on an A4 portrait page:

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

## Features

- **Randomised asymmetric grids** — recursive BSP splitting with jittered split points and
  weighted areas, so hero photos get more space. Reproducible with `--seed`.
- **Aspect-aware matching** — slots and photos are both sorted by aspect ratio and paired, so
  portrait shots land in tall cells and landscape shots in wide ones.
- **Add photos by dragging them in** — drop files (or a whole folder) from Explorer/Finder onto the
  window. On an empty window a dashed "Drop images here" zone shows where; dropping while photos are
  already placed *adds* to the collage (each new photo takes half of the largest cell) so nothing
  already placed is lost.
- **A visible button for every gesture** — hovering a photo shows four buttons in the middle of it:
  **⇄** to swap it with another photo, a **magnifier** to zoom it inside its frame, a **four-way
  arrow** to move it inside its frame, and a **circular arrow** to turn it 90° clockwise. Press and
  hold the first three, drag, release; the rotate button acts on a single click. Nothing is started
  by dragging on a photo body, so the actions can't be confused with each other.
- **Zoom, pan and rotate inside the frame** — the magnifier zooms up to 8× and the arrows slide the
  photo within its frame (limited to the photo's own edges). Zoom follows the diagonal you drag: **up
  or right** (towards the top-right, like pulling a corner outward) zooms in, **down or left** zooms
  out; ~180 px along that diagonal doubles the zoom. The **↻** button turns the photo 90° clockwise
  on each press (four presses bring it back upright), so a portrait shot can fill a landscape cell
  without a letterbox. Only the picture inside the cell changes; the grid never does. Escape cancels
  a gesture mid-drag, and right-click → *Reset zoom & pan* puts the framing back to centred and 1×
  (the photo's rotation is untouched — that belongs to the photo).
- **Rotation sticks to the photo, not to the cell** — a photo you turned stays turned: press *New
  Layout*, drag the page edges, delete a neighbour or swap the photo into another cell, and it is
  still sideways. Zoom and pan work the other way round — they belong to the cell, so swapping two
  photos keeps each cell's framing exactly where you left it.
- **Remove a photo** — select it and press **Delete** (or right-click → *Delete photo*). That cell is
  pruned out of the layout and its neighbour takes the space, so the collage becomes one photo
  smaller without being re-randomised.
- **Swap two photos** — hover one, press the **⇄** button and drag onto the other: the grid previews
  the swap under the cursor and applies it on release. Clicking one photo and then another also
  works, and dropping on empty space cancels cleanly.
- **Resize the borders** — hover a border between two photos and it fills in light blue with a resize
  cursor; drag it and the rest of the grid re-flows live (the two sides grow/shrink, everything
  still tiles, no cell can be crushed below 8%), then it locks in on release. Escape cancels.
- **Drag the page edges into a free-form sheet** — hover the outside of the paper (the margin band),
  and that edge lights up light blue with a resize cursor. Drag it outward or inward and the whole
  sheet grows or shrinks: the format switches to **free form** in millimetres (60–594 mm per side,
  shown next to the Format box with a **Use preset** button), and the grid re-flows into the new
  shape. That is how you get a ratio no preset offers — a 3:2 spread, an extra-tall poster, a
  narrow strip for a phone frame — without editing anything. **Use preset** or picking a
  format/orientation puts the paper back to a preset; the grid keeps its photos and framing.
- **White or black borders** — the page behind the photos (the gutters and the margin) is a solid
  colour you choose with the **Border** control or `--border`: **White** for print, **Black** for a
  dark editorial look. It is baked into the exported file, not just the preview.
- **One export button, no accidents** — **Export…** asks where to write (folder and file name) and
  writes there. The suggested name is never an existing file: it falls back to `collage_2.jpg`,
  `collage_3.jpg`, … so accepting the dialog can't overwrite an earlier collage; the native picker
  still asks if you deliberately type over an existing file.
- **Seven page formats, both orientations** — A4 (210 × 297 mm), US Letter (8.5 × 11 in),
  Square (210 × 210 mm), and the screen/photo ratios 4:3, 16:9, 21:9 and 32:9 (all 297 mm on the
  long edge), each in portrait or landscape — or drag a page edge for any size in between (see
  above). The toolbar lists the millimetre size next to every format and the resulting pixel size
  next to the PPI control, so the output is never a guess.
- **Choose the export quality** — the PPI control in the toolbar (or `--dpi` on the command line)
  takes any value from 72 to 1200. 300 PPI is the default and gives a true print-quality page;
  150 makes small files, 600–1200 is for large-format printing. Anything above 600 PPI warns
  about the memory and time before you export.
- **EXIF orientation respected** — phone photos are rotated upright before cropping.
- **Scriptable** — `--export` renders and exits without opening a window; same pipeline, same
  pixels, non-zero exit code on failure. Both modes read the EXIF orientation, so a portrait phone
  shot gets a portrait cell either way.
- **Tells you what it is doing** — a status bar that says what happened and how to fix problems,
  an in-app activity log, and leveled stderr output (`-v`, `-vv`).
- **Fast** — parallel decode with [rayon](https://crates.io/crates/rayon); exports resample
  Lanczos3 from the original files, not from previews.

## Free and open source — what that actually means here

PhotoCollage is MIT licensed, so you can use it at work, bundle it, fork it or ship it in your own
product. There is no "pro" tier, no photo-count limit, no watermark, no sign-up, no telemetry and no
network access at all: the binary reads your files, writes your JPEG and exits. That is the whole
deal — the same build works as a window you click in and as a `--export` one-liner in a script.

Download a prebuilt binary from the [releases](https://github.com/dorianmeric/photo-collage/releases)
(Windows 64-bit and 32-bit, macOS Intel and Apple Silicon, Linux — `.zip`/`.tar.gz`/`.deb`/
`.pkg.tar.zst`, SHA-256 checksums included) or build it with `cargo build --release` in about a
minute.

On Windows, `windows-x64.zip` is for 64-bit Windows and `windows-x86.zip` for 32-bit Windows; both
are ordinary `.zip` files containing `photo-collage.exe`. The only `.zst` in a release is the Arch
Linux package (`-linux-x86_64.pkg.tar.zst`).

## Requirements

- [Rust](https://rustup.rs/) 1.88+ (edition 2024; the code uses let-chains)
- A GPU/desktop environment supported by [eframe](https://crates.io/crates/eframe) for the
  interactive mode (Windows, macOS, Linux). `--export` needs no window at all.

## Build

```bash
cargo build --release
# binary: target/release/photo-collage
```

`--release` is strongly recommended: debug builds resize export tiles with unoptimized image code
and are several times slower.

## Usage — interactive

```bash
photo-collage photos/*.jpg
```

1. **Select Photos** — pick 6–12 images (jpg, jpeg, png, webp, tif, tiff); a grid appears
   immediately. You can also **drop files or folders onto the window** at any time to add more
   photos without losing the current grid.
2. **Hover a photo** and four buttons appear over it. Press and hold the one you want, then drag:
   **⇄** swaps it with the photo you drop it on (the target lights up green and both cells preview
   the result), the **magnifier** zooms (drag up or right = closer, down or left = further), the
   **four-way arrow** moves the photo inside its frame, and the **circular arrow** turns it 90°
   clockwise on each click. The status bar names the result; releasing locks it in and Escape
   cancels. A rotation belongs to the photo, so it is still there after *New Layout*, a page
   resize or a move to another cell.
3. Prefer clicking to swap? Click one photo, then another; click the same one again to clear.
4. **Right-click** a photo for *Reset zoom & pan* and *Delete photo*; **Delete** on the keyboard
   removes the selected photo.
5. **Resize a border** — hover the gap between two photos: it turns light blue and the cursor becomes a
   resize arrow. Drag it to move that border; the photos on both sides and the rest of the grid
   re-flow while you hold the button, and the new geometry is locked in when you release.
   Escape (or losing focus) puts the border back.
6. **Resize the page itself** — hover the outer edge of the paper (in the margin band): that edge
   lights up light blue. Drag it and the whole sheet grows or shrinks to a **free-form** size in
   millimetres, which is how you get a ratio none of the presets offer. The new size appears next to
   the Format box — **Use preset** returns to the format above without disturbing the grid.
6. **New Layout** rerolls the grid shape, **Shuffle** keeps the shape but moves the photos, and
   changing **Format** / orientation / Margin / Gap / PPI rerolls the grid.
7. **Format** picks A4, US Letter, Square, or a 4:3 / 16:9 / 21:9 / 32:9 screen ratio (each entry
   shows its millimetre size) and the combo beside it turns that page **Portrait** or **Landscape**.
   Picking either one also returns a hand-dragged free-form page to that preset. **Border** switches
   the page behind the photos between white and black.
8. **PPI** sets the export resolution: drag it, or click and type any value from 72 to 1200. The
   resulting page size is shown in the status bar (`· 300 PPI · 2480×3508 px`).
9. **Export…** opens the save dialog so you choose the folder *and* the name, then writes the page
   there. The dialog opens in the last used folder with a name already filled in — the previous
   export's name, or its `_2`/`_3` sibling when that file exists, so pressing Enter never replaces an
   earlier collage. **Show Log** reveals the activity log with the reason for anything that failed.

The toolbar also shows the seed of the layout on screen, so a grid you like can be reproduced with
`--seed`.

## Usage — command line

```
Usage: photo-collage [OPTIONS] [PHOTOS]...

Arguments:
  [PHOTOS]...  Photo files to open in the editor (jpg, jpeg, png, webp, tif, tiff)
Options:
  -o, --output <PATH>          Pre-fills the export dialog (and is the target for --export)
      --export                 Render and save immediately instead of opening a window
      --format <FORMAT>        a4 | letter | square | 4x3 | 16x9 | 21x9 | 32x9   [default: a4]
  -O, --orientation <O>        portrait | landscape            [default: portrait]
      --border <COLOUR>        white | black                    [default: white]
      --margin-mm <MM>         White page margin in millimetres; must leave a printable area [default: 4]
      --gap-mm <MM>            Gap between photos in millimetres  [default: 4]
      --dpi <DPI>              Print resolution, 72-1200        [default: 300]
  -s, --seed <N>               Seed for the randomised layout
  -v, --verbose...             Print what the app is doing (repeat for more detail)
      --debug                  Attach to the launching console and log at debug level
  -q, --quiet                  Only print this tool's errors
  -h, --help                   Full help with examples
```

Examples:

```bash
# Editor, landscape paper, no margin fuss
photo-collage -O landscape --margin-mm 6 photos/*.jpg

# Headless render, verbose, reproducible grid
photo-collage -v --export --seed 4212 -o collage.jpg photos/*.jpg

# Square post, or a 16:9 screen background
photo-collage --format square photos/*.jpg
photo-collage --format 16x9 -O landscape --dpi 150 -o wallpaper.jpg photos/*.jpg

# Ultrawide and super-ultrawide monitors
photo-collage --format 21x9 -O landscape --dpi 150 -o ultrawide.jpg photos/*.jpg
photo-collage --format 32x9 -O landscape --dpi 150 -o superwide.jpg photos/*.jpg

# Large print: A4 landscape at 600 PPI, lossless
photo-collage -v --export -O landscape --dpi 600 -o collage.png photos/*.jpg
```

Exit codes: `0` success, `1` render/save failure, `2` bad command line.

## Feedback you get

| Channel | What it shows |
| --- | --- |
| Status bar | One line: what just happened plus a `→` hint for what to do next |
| Activity log (`Show Log`) | Timestamped history, colour-coded, "problems only" filter. Opens automatically for failures and for high-PPI advisories |
| Overlay card | Spinner + progress bar while photos are read or the page is rendered |
| stderr | The same messages at `-v` / `-vv` (warnings and errors always; `-q` silences everything but this tool's errors). Third-party chatter from winit/wgpu is filtered out |

Typical failures are explained rather than just reported, e.g. an unreadable file yields
`skipping <file>: cannot decode pixels (…)` and the hint that RAW files are not supported.

## Terminal behaviour

On Windows the app is built as a **windowless** binary: it never opens a terminal window, so
launching it from Explorer (or the Start menu) shows only the collage window — and no terminal can be
closed to take the GUI down with it.

A windowless process starts without stdout/stderr, so the modes that print — `--debug`, `--export`,
`--help`, `--version` — attach to the console you started them **from**:

```bash
# logs appear in this terminal (debug level thanks to --debug)
photo-collage --debug --export -o collage.jpg photos/*.jpg

# started from Explorer: the same command runs, its output simply goes nowhere
```

Redirection and pipes are always respected (`> log.txt`, `| Tee-Object`, `2>&1`). The app never
creates a console, so there is nothing to see when no console exists. Because Windows treats a
windowless binary as a GUI app, PowerShell returns before it finishes; for scripted exports use
`Start-Process -Wait` (or `cmd /c`, which waits).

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
PPI meaningful for every format. A 21:9 or 32:9 page in portrait is a tall narrow strip; landscape
is the usual way to use those ratios.

Any other size is one drag away: grab the outer edge of the paper in the app and the page becomes a
**free-form** sheet (60–594 mm per side, any ratio). It returns to a preset with **Use preset**, or by
picking a Format or Orientation. Free-form pages export at the same PPI as any preset, so the
millimetres in the toolbar are what comes out of the printer.

## Presets

| Preset | Pixels |
| --- | --- |
| A4 portrait @ 150 PPI | 1240 × 1754 |
| A4 portrait @ 300 PPI | 2480 × 3508 |
| A4 portrait @ 600 PPI | 4961 × 7016 |
| A4 portrait @ 1200 PPI | 9921 × 14031 |

Any value in `72..=1200` works, not just these, and any format can be turned to landscape. Page
shapes live in `src/grid.rs` (`PageFormat::portrait_mm`); adding another format is a local change.

Rough cost per export (6-photo page, release build): 150 PPI ≈ 0.5 s / 130 KB, 300 PPI ≈ 1 s /
370 KB, 600 PPI ≈ 2.5 s / 1.2 MB, 1200 PPI ≈ 10 s / 4 MB (A4 portrait; a square page is ~30%
smaller, 16:9 portrait ~20% smaller, 21:9 ~40% smaller, 32:9 ~60% smaller). The page alone is
~25 MB of RAM at 300 PPI and ~400 MB at 1200 PPI, which is why the GUI warns above 600.

## How it works

```
src/main.rs     CLI dispatch: --export → run_headless, otherwise run_gui
src/cli.rs      clap definitions, validation, hints, Config
src/grid.rs     page geometry: weights, BSP split, aspect matching, seeds
src/render.rs   decode + EXIF, crop UVs, Lanczos3 tiles, composite, save JPEG/PNG
src/logging.rs  leveled logger mirrored into an in-app log ring buffer
src/app.rs      eframe/egui front-end: preview, interactions, export, panels
```

1. `grid::build_node` recursively cuts the printable area, alternating direction by aspect and
   jittering the cut point for 4+ photos, and keeps every cut as a `Node` tree.
2. Slots and photos are sorted by aspect ratio and zipped, producing `assignment[slot] = photo`.
3. Each cut is a draggable `Divider`: hovering its gutter strip fills it light blue, and dragging writes a
   new `ratio` into that split and calls `Layout::reflow`, which re-derives every rectangle from the
   tree (only the subtrees below the dragged split change, and the page stays tiled).
4. The preview draws textures through UV bounds from `render::compute_crop_uv` — the same maths
   the exporter uses, which is why what you see is what you get.
5. Export re-reads each source file, renders tiles in parallel, composites them onto a white page
   and writes JPEG (quality 95, density tagged) or PNG.

## Development

```bash
cargo test        # 71 unit tests: geometry, framing, rotation, deletion, borders, page edges, export naming, icon strip, drop zone, page formats, saving
cargo clippy      # clean
cargo fmt
```

The drag-and-drop preview is deliberately implemented as "don't touch the layout until release"
(`CollageApp::preview_photo_index` pretends the swap has happened), which keeps the commit path a
single `Layout::swap` call.

## Notes and limitations

- Cropping is free-form but limited to zoom, pan and quarter turns: no aspect override. Zoom is
  capped at 8× (beyond that source pixels look soft on paper).
- Framing (zoom and pan) belongs to the *cell*: swapping two photos keeps each cell's framing.
  Rotation is different — it belongs to the *photo*, so it survives re-rolling the grid, resizing
  the page and moving the photo to another cell.
- Dropped folders are scanned one level deep for images; dropping while a load/export is running is
  refused with a message, so drop again once it finishes.
- Gestures, in one place: hover a photo and press its **⇄** button to swap, its **magnifier** to zoom,
  its **four-way arrow** to move the photo inside its frame or its **circular arrow** to turn it 90°;
  drag a border to resize the grid, drag the outer edge of the paper to resize the sheet; click to
  select; Delete to remove. Dragging on a photo body does nothing, by design.
- Rotation is a property of the photo and is stored with it until you re-pick the files: reloading
  the photo set (or restarting the app) starts upright again. It is a GUI-only gesture — `--export`
  has no rotation flag, so scripted exports use upright photos.
- Free-form page sizes are a GUI gesture too: there is no `--page-size` flag yet, so a scripted
  export uses one of the seven presets. Drag a page edge, export, and the millimetre size is logged
  if you want to reproduce the ratio by hand.
- Exporting always goes through the save dialog in the GUI (folder and name), so nothing is replaced
  unless you type an existing name and confirm the native "replace?" prompt. `--export` on the command
  line replaces without asking, as CLIs normally do.
- Changing paper settings (format, orientation, margin, gap, PPI) or rerolling the grid discards
  manual swaps *and* manual border resizes. Resizing the page with a page edge does not: it re-flows
  the same grid into the new shape.
- A dragged border can shrink a side to 8% of its split but no further, so a grid can't be
  collapsed into slivers.
- Resizing overrides the automatic photo/slot aspect matching: cells keep their photo, so a border
  that makes a cell tall can leave a landscape photo in it (it is cropped, never stretched).
- The layout is tuned for 6–12 photos; anything outside that range prints a warning (13+ already
  looks cramped, and very large sets produce thin slivers).
- Export disables the export button (not the window) while it runs. The page is encoded next to
  the destination and renamed into place, so a failed export never truncates an existing file.

## FAQ

**How do I make a photo collage for free?**
Install PhotoCollage, press *Select Photos*, pick 6–12 images and press *New Layout* until you like
the arrangement. *Export…* writes a print-ready JPEG. Nothing to sign up for, no watermark, no limit
on how many collages you make.

**Do I need Photoshop, Canva or an online collage maker?**
No. This is a local, offline alternative for the narrow job of laying photos out on one page: no
account, no uploads of personal photos to someone else's server, no subscription.

**What resolution should I export?**
300 PPI is print quality (A4 becomes 2480 × 3508 px). 150 makes small files for screens and 600–1200
is for large-format printing; the toolbar shows the resulting pixel size next to the control.

**Can I get exactly the ratio I want?**
Yes — drag the outer edge of the paper to any size between 60 and 594 mm per side. The format switches
to *free form* and the grid re-flows into the new shape.

**Does it crop my photos?**
It crops, never stretches: each cell shows the part of the photo that fits, and you can zoom (up to
8×), pan and rotate 90° inside the frame before exporting.

**Is my data sent anywhere?**
No. The app has no networking code at all.

**Can I script it?**
Yes: `photo-collage --export --output page.jpg --format a4 --dpi 300 --seed 42 photos/*.jpg` renders
without opening a window, which makes it usable from a Makefile, a cron job or a CI pipeline.

**What if the automatic grid isn't right?**
Nothing in it is fixed: reroll the layout, swap two photos with the ⇄ button, drag any border, drag
the page edges, delete a photo and let its neighbour absorb the space.

## License

MIT — see [LICENSE](LICENSE).

The four action icons in `assets/icons/` are [Bootstrap Icons](https://icons.getbootstrap.com/),
MIT licensed — see [assets/icons/LICENSE](assets/icons/LICENSE).
