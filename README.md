# photo-collage-script

Turn a handful of photos into a print-ready collage — interactively in a window, or straight
from the command line.

The grid is generated with a randomised binary space partition, so the result is an asymmetric
"editorial" layout instead of an even table of cells: a few photos get the bigger slots, the rest
fill in around them, and every photo is *cropped* (never squashed) to fit. Export renders at true
print resolution — A4 at 300 PPI by default. Pick the page shape and turn it either way: **A4**,
**US Letter**, **16:9** and **Square**, portrait or landscape.

```
+---------------------------+            Drag one photo onto another to swap them.
|  +-------+  +------+      |            The grid shows the result while you hold,
|  |  hero |  |      |  +--+|            and only commits when you release.
|  |       |  +------+  |  ||
|  |       |  +------+  +--+|
|  +-------+  |      |      |
|  +-------------+  +--+    |
|  |             |  |  |    |
|  +-------------+  +--+    |
+---------------------------+
```

## Features

- **Randomised asymmetric grids** — recursive BSP splitting with jittered split points and
  weighted areas, so hero photos get more space. Reproducible with `--seed`.
- **Aspect-aware matching** — slots and photos are both sorted by aspect ratio and paired, so
  portrait shots land in tall cells and landscape shots in wide ones.
- **Add photos by dragging them in** — drop files (or a whole folder) from Explorer/Finder onto the
  window. They are *added* to the collage: each new photo takes half of the largest cell, so the
  photos already placed keep their cells and their framing.
- **Frame each photo freely** — click a photo to select it, then drag its four white corner handles
  to zoom (up to 8×) and drag the photo itself to pan it inside its frame. Only the photo inside the
  frame changes; the grid never does. Escape cancels a framing gesture mid-drag, and
  right-click → *Reset framing* puts the photo back to centred.
- **Remove a photo** — select it and press **Delete** (or right-click → *Delete photo*). That cell is
  pruned out of the layout and its neighbour takes the space, so the collage becomes one photo
  smaller without being re-randomised.
- **Swap by drag-and-drop or click** — drag a photo onto another one to see the swap previewed
  live under the cursor and applied on release; or click two photos in turn. Dropping on empty
  space cancels cleanly.
- **Resize the borders** — hover a border between two photos and it fills in grey with a resize
  cursor; drag it and the rest of the grid re-flows live (the two sides grow/shrink, everything
  still tiles, no cell can be crushed below 8%), then it locks in on release. Escape cancels.
- **Four page formats, both orientations** — A4 (210 × 297 mm), US Letter (8.5 × 11 in),
  16:9 (297 mm long edge) and Square (210 × 210 mm), each in portrait or landscape. The toolbar
  lists the millimetre size next to every format and the resulting pixel size next to the PPI
  control, so the output is never a guess.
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

## Requirements

- [Rust](https://rustup.rs/) 1.88+ (edition 2024; the code uses let-chains)
- A GPU/desktop environment supported by [eframe](https://crates.io/crates/eframe) for the
  interactive mode (Windows, macOS, Linux). `--export` needs no window at all.

## Build

```bash
cargo build --release
# binary: target/release/photo-collage-script
```

`--release` is strongly recommended: debug builds resize export tiles with unoptimized image code
and are several times slower.

## Usage — interactive

```bash
photo-collage-script photos/*.jpg
```

1. **Select Photos** — pick 6–12 images (jpg, jpeg, png, webp, tif, tiff); a grid appears
   immediately. You can also **drop files or folders onto the window** at any time to add more
   photos without losing the current grid.
2. **Drag** one photo onto another: the target cell lights up green, both cells preview the
   swapped result while you hold the button, and the swap is committed on release. Dropping on
   empty space cancels.
3. Prefer clicking? Click one photo, then another; click the same one again to clear.
4. **Right-click** any photo to cycle its crop anchor.
5. **Resize a border** — hover the gap between two photos: it turns grey and the cursor becomes a
   resize arrow. Drag it to move that border; the photos on both sides and the rest of the grid
   re-flow while you hold the button, and the new geometry is locked in when you release.
   Escape (or losing focus) puts the border back.
6. **New Layout** rerolls the grid shape, **Shuffle** keeps the shape but moves the photos, and
   changing **Format** / orientation / Margin / Gap / PPI rerolls the grid.
7. **Format** picks A4, US Letter, 16:9 or Square (each entry shows its millimetre size) and the
   combo beside it turns that page **Portrait** or **Landscape**.
8. **PPI** sets the export resolution: drag it, or click and type any value from 72 to 1200. The
   muted label beside it (`2480×3508 px` at the default 300) shows the page size you will get.
9. **Export** writes to the preset path (from `--output`); **Save as…** picks a new one.
   **Show Log** reveals the activity log with the reason for anything that failed.

The toolbar also shows the seed of the layout on screen, so a grid you like can be reproduced with
`--seed`.

## Usage — command line

```
Usage: photo-collage-script [OPTIONS] [PHOTOS]...

Arguments:
  [PHOTOS]...  Photo files to open in the editor (jpg, jpeg, png, webp, tif, tiff)
Options:
  -o, --output <PATH>          Where to write the collage; skips the save dialog
      --export                 Render and save immediately instead of opening a window
      --format <FORMAT>        a4 | letter | 16x9 | square          [default: a4]
  -O, --orientation <O>        portrait | landscape            [default: portrait]
      --margin-mm <MM>         White page margin in millimetres; must leave a printable area [default: 10]
      --gap-mm <MM>            Gap between photos in millimetres  [default: 4]
      --dpi <DPI>              Print resolution, 72-1200        [default: 300]
  -s, --seed <N>               Seed for the randomised layout
  -v, --verbose...             Print what the app is doing (repeat for more detail)
  -q, --quiet                  Only print this tool's errors
  -h, --help                   Full help with examples
```

Examples:

```bash
# Editor, landscape paper, no margin fuss
photo-collage-script -O landscape --margin-mm 6 photos/*.jpg

# Headless render, verbose, reproducible grid
photo-collage-script -v --export --seed 4212 -o collage.jpg photos/*.jpg

# Square post, or a 16:9 screen background
photo-collage-script --format square photos/*.jpg
photo-collage-script --format 16x9 -O landscape --dpi 150 -o wallpaper.jpg photos/*.jpg

# Large print: A4 landscape at 600 PPI, lossless
photo-collage-script -v --export -O landscape --dpi 600 -o collage.png photos/*.jpg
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

## Page formats

| Format | Portrait | Landscape | Pixels @ 300 PPI (portrait / landscape) |
| --- | --- | --- | --- |
| A4 | 210 × 297 mm | 297 × 210 mm | 2480 × 3508 / 3508 × 2480 |
| US Letter | 215.9 × 279.4 mm | 279.4 × 215.9 mm | 2550 × 3300 / 3300 × 2550 |
| 16:9 | 167.1 × 297 mm | 297 × 167.1 mm | 1973 × 3508 / 3508 × 1973 |
| Square | 210 × 210 mm | (same) | 2480 × 2480 |

A4 and US Letter use their real print dimensions. 16:9 and Square are screen/photo formats, so they
borrow the A4 long edge and width respectively — that keeps millimetre margins and PPI meaningful
for every format.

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
smaller, 16:9 portrait ~20% smaller). The page alone is ~25 MB of RAM at 300 PPI and ~400 MB at
1200 PPI, which is why the GUI warns above 600.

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
3. Each cut is a draggable `Divider`: hovering its gutter strip fills it grey, and dragging writes a
   new `ratio` into that split and calls `Layout::reflow`, which re-derives every rectangle from the
   tree (only the subtrees below the dragged split change, and the page stays tiled).
4. The preview draws textures through UV bounds from `render::compute_crop_uv` — the same maths
   the exporter uses, which is why what you see is what you get.
5. Export re-reads each source file, renders tiles in parallel, composites them onto a white page
   and writes JPEG (quality 95, density tagged) or PNG.

## Development

```bash
cargo test        # 52 unit tests: geometry, framing, deletion, drag-and-drop, page formats, CLI validation, saving
cargo clippy      # clean
cargo fmt
```

The drag-and-drop preview is deliberately implemented as "don't touch the layout until release"
(`CollageApp::preview_photo_index` pretends the swap has happened), which keeps the commit path a
single `Layout::swap` call.

## Notes and limitations

- Cropping is free-form but limited to zoom + pan: no rotation and no aspect override. Zoom is
  capped at 8× (beyond that source pixels look soft on paper).
- Framing belongs to the *cell*, not the photo: swapping two photos keeps each cell's framing.
- Dropped folders are scanned one level deep for images; dropping while a load/export is running is
  refused with a message, so drop again once it finishes.
- Gestures, in one place: drag a cell = swap (pan when that cell is selected), drag a border =
  resize, drag a corner handle of the selected cell = zoom, Delete = remove the selected photo.
- Changing paper settings (format, orientation, margin, gap, PPI) or rerolling the grid discards
  manual swaps *and* manual border resizes.
- A dragged border can shrink a side to 8% of its split but no further, so a grid can't be
  collapsed into slivers.
- Resizing overrides the automatic photo/slot aspect matching: cells keep their photo, so a border
  that makes a cell tall can leave a landscape photo in it (it is cropped, never stretched).
- The layout is tuned for 6–12 photos; anything outside that range prints a warning (13+ already
  looks cramped, and very large sets produce thin slivers).
- Export disables the export button (not the window) while it runs. The page is encoded next to
  the destination and renamed into place, so a failed export never truncates an existing file.

## License

MIT — see [LICENSE](LICENSE).
