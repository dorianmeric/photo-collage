/**
 * The vocabulary and data shapes shared by the React components and any engine.
 *
 * `packages/ui` never imports the WASM module directly: it talks to an {@link Engine}. The Vite app
 * in `apps/web` implements that interface with `collage-web-wasm`; an API-backed engine could
 * implement the same interface without the UI noticing.
 */

/** Page formats the engine knows, in the order a menu should list them. */
export type FormatSlug =
  | "a4"
  | "letter"
  | "square"
  | "4x3"
  | "16x9"
  | "21x9"
  | "32x9";

/** Which way the sheet is turned. */
export type OrientationSlug = "portrait" | "landscape";

/** Colour of the page behind the photos. */
export type BorderSlug = "white" | "black";

/** Container the finished page is written as. */
export type OutputSlug = "jpeg" | "png" | "avif";

/** One edge of the sheet, draggable to make a free-form page. */
export type PageEdge = "left" | "right" | "top" | "bottom";

/** Everything a user can choose. Mirrors `collage_core::options::CollageOptions`. */
export interface Options {
  format: FormatSlug;
  orientation: OrientationSlug;
  border: BorderSlug;
  margin_mm: number;
  gap_mm: number;
  dpi: number;
  seed: number | null;
  page_mm: { width_mm: number; height_mm: number } | null;
}

/** A rectangle in canvas pixels. */
export interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** How a photo is framed inside its cell (zoom 1 = fit, pan 0..1 across the slack). */
export interface Crop {
  zoom: number;
  pan: [number, number];
}

/** One cell, ready to paint. */
export interface SlotView {
  slot: number;
  rect: Rect;
  photo: number;
  crop: Crop;
  /** Clockwise quarter turns of the *photo* (0-3). */
  rotation: number;
  /**
   * Source-image UVs for the cell's four corners, clockwise from the cell's top-left.
   *
   * Painting is then an ordinary affine map from these points onto the cell rectangle, which is the
   * same mapping the exporter uses — so a rotated or zoomed photo looks identical on screen and in
   * the saved file.
   */
  quad: [number, number][];
}

/** A draggable border between two cells. */
export interface DividerView {
  /** Position of the split in the layout tree; pass it back to `setDividerRatio`. */
  path: boolean[];
  axis: "vertical" | "horizontal";
  /** The gutter itself (zero-width when the gap is zero). */
  strip: Rect;
  /** The rectangle the split divides, used to turn a pointer position into a ratio. */
  area: Rect;
  ratio: number;
}

/** One photo in the session. */
export interface PhotoView {
  index: number;
  /** Display aspect ratio (width / height, EXIF already applied). */
  aspect: number;
  rotation: number;
}

/** Everything the canvas needs, as returned by the engine after each change. */
export interface Snapshot {
  seed: number;
  options: Options;
  page: {
    label: string;
    width_mm: number;
    height_mm: number;
    free_form: boolean;
  };
  canvas: { width: number; height: number };
  margin_px: number;
  gutter_px: number;
  slots: SlotView[];
  dividers: DividerView[];
  photos: PhotoView[];
  /** Non-fatal advisories (odd photo count, thin printable strip, very high PPI). */
  warnings: string[];
}

/** A format a client can offer, with its physical size. */
export interface FormatInfo {
  slug: FormatSlug;
  label: string;
  portrait_mm: [number, number];
}

/** An output container a client can offer. */
export interface OutputInfo {
  slug: OutputSlug;
  extension: string;
  mime: string;
}

/** The engine's supported vocabulary and limits, used to build the toolbar. */
export interface Catalogue {
  version: string;
  formats: FormatInfo[];
  orientations: { slug: OrientationSlug; label: string }[];
  borders: { slug: BorderSlug; label: string }[];
  outputs: OutputInfo[];
  defaults: Options;
  limits: {
    margin_mm: [number, number];
    gap_mm: [number, number];
    dpi: [number, number];
    page_mm: [number, number];
  };
}

/** What happened when files were dropped or picked. */
export interface PhotoLoadResult {
  added: number;
  skipped: { name: string; reason: string }[];
}

/** The bytes of a finished export, ready to download. */
export interface ExportResult {
  blob: Blob;
  filename: string;
}

/**
 * What an export is doing right now, so the UI can report progress instead of appearing frozen.
 *
 * An engine reports the phase it entered; it does not have to measure anything. Encoding is one
 * call into a native encoder with no checkpoints, so the phases — not percentages — are what a
 * caller can honestly display, and the UI animates an indeterminate bar inside each of them.
 */
export interface ExportProgress {
  /** Which phase this is, in order: the page is composited, then the file is encoded. */
  stage: "compose" | "encode";
  /** One line for the user, e.g. `Encoding AVIF…`. */
  message: string;
  /** Optional second line: why this phase takes as long as it does. */
  detail?: string;
}

/**
 * Everything the UI needs from a collage engine.
 *
 * All mutating methods are synchronous and return the new state through {@link Engine.snapshot},
 * except `addPhotos`/`render` which touch the filesystem/blob layer and may take a while.
 */
export interface Engine {
  readonly catalogue: Catalogue;
  readonly version: string;
  /** Bumped whenever the set of decoded preview bitmaps changes (so the canvas repaints). */
  readonly photosVersion: number;

  addPhotos(files: File[]): Promise<PhotoLoadResult>;
  setOptions(patch: Partial<Options>): void;
  newLayout(seed?: string | number | null): void;
  shuffle(): void;
  snapshot(): Snapshot;

  swap(a: number, b: number): void;
  rotate(slot: number): void;
  resetCrop(slot: number): void;
  setCrop(slot: number, zoom: number, panX: number, panY: number): void;
  removeSlot(slot: number): void;
  setDividerRatio(path: boolean[], ratio: number): void;
  setPageMm(widthMm: number, heightMm: number): void;
  usePreset(): void;

  /**
   * Render and encode the page for download.
   *
   * `onProgress` is called as the export enters each phase, so a caller can show that the page is
   * working rather than frozen. It must be cheap: an engine that renders on the main thread calls
   * it before the blocking encode starts, not during it.
   */
  render(output: OutputSlug, onProgress?: (progress: ExportProgress) => void): Promise<ExportResult>;

  /** The decoded preview for photo `index`, or `null` while it is still loading. */
  photoImage(index: number): CanvasImageSource | null;
  /** Source UVs for a photo placed in a cell, used to preview a pending swap. */
  cropQuad(
    aspect: number,
    slotAspect: number,
    zoom: number,
    panX: number,
    panY: number,
    rotation: number,
  ): [number, number][];
}
