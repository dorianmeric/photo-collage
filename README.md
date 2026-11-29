# photo-collage-script

A small desktop tool that turns 6–12 photos into a printable A4 collage.

The grid is generated with a randomized binary space partition, so the result is an
asymmetric "editorial" layout instead of an even grid: a few photos get bigger slots,
the rest fill in around them, and each photo is cropped (not squashed) to fit its slot.
Export renders the collage at true print resolution — A4 at 300 PPI.

## Features

- **Randomized asymmetric grids** — recursive BSP splitting with jittered split points
  and weighted slot areas, so hero photos get more space.
- **Smart photo/slot pairing** — slots and photos are both sorted by aspect ratio and
  matched, so portrait photos land in portrait slots.
- **Non-destructive cropping** — each photo is center-cropped to its slot; right-click a
  photo to cycle the focal anchor (center / top / bottom / left / right), which is handy
  for keeping heads in frame.
- **Manual arrangement** — left-click one photo then another to swap them, or shuffle
  the whole layout.
- **A4 print output** — portrait or landscape, configurable page margin and gutter in
  millimeters, exported at 300 PPI (2480 × 3508 or 3508 × 2480).
- **EXIF orientation respected** — photos taken on a phone are rotated upright before
  cropping.
- **Fast** — images are decoded in parallel with [rayon](https://crates.io/crates/rayon);
  exports use Lanczos3 resampling from the original files, not from previews.

## Requirements

- [Rust](https://rustup.rs/) 1.85+ (the crate uses edition 2024)
- A GPU/desktop environment supported by [eframe](https://crates.io/crates/eframe)
  (Windows, macOS, Linux)

## Build and run

```bash
git clone <repo-url>
cd photo-collage-script
cargo run --release
```

`--release` is strongly recommended: debug builds resize export tiles with unoptimized
image code and are substantially slower.

## Usage

1. **Select Photos** — pick 6–12 images (jpg, jpeg, png, webp, tif, tiff). A grid is
   generated immediately.
2. **New Asymmetric Grid** — reroll the layout for the same photos.
3. **Shuffle Photos** — keep the layout, reposition the photos.
4. **Left-click** a photo to select it, then left-click another to swap them.
   **Right-click** a photo to cycle its crop anchor.
5. Adjust **A4** orientation, **Margin**, and **Gap** as needed with the toolbar controls.
6. **Export A4 (300 PPI)** — save as JPEG (quality 95, tagged 300 DPI) or PNG.

## Export formats

| Format | Notes |
| ------ | ----- |
| JPEG   | Quality 95, pixel density tagged as 300 DPI. Small files, print-ready. |
| PNG    | Lossless, larger files. |

The page is white-filled, so files can be sent straight to a print shop.

## Presets

| Preset | Pixels |
| ------ | ------ |
| A4 portrait @ 300 PPI | 2480 × 3508 |
| A4 landscape @ 300 PPI | 3508 × 2480 |

Both are defined as constants at the top of `src/main.rs` (`A4_PORTRAIT`,
`A4_LANDSCAPE`, `MM_TO_PX`), so other page sizes are a small edit away.

## How it works

1. `split_bsp` recursively splits the printable area, alternating split direction based
   on the region's aspect ratio and jittering the split point for 4+ photos.
2. Slot and photo lists are sorted by aspect ratio and zipped together, producing
   `slot_assignment`.
3. The preview draws each photo through a texture with UV bounds computed by
   `compute_crop_uv`, matching what the export will produce.
4. Export re-reads each source file, crops/resizes it in parallel, then composites the
   tiles onto the white page.

## Notes and limitations

- Photos are stretched to fill slots with a normalized center-anchored crop; there is no
  per-photo zoom control (only the five crop anchors).
- The grid is regenerated from scratch when margin, gap, or orientation changes, so
  manual swaps are lost.
- Very large photo sets (>15) produce thin slots; the layout is tuned for 6–12 photos.
- Export blocks the UI thread while rendering.

## License

MIT — see [LICENSE](LICENSE).
