/**
 * The WASM implementation of the editor's `Engine` contract.
 *
 * Every layout mutation lives in Rust (`collage-web-wasm`); this file only
 * - loads the module and the preview bitmaps,
 * - converts between JSON snapshots and TypeScript objects,
 * - and turns a rendered page into a download.
 *
 * Exports are handed to a Web Worker (`export-worker.ts`), which renders the same geometry from a
 * second wasm instance while the editor keeps painting. The session's own `render` remains as the
 * fallback for browsers that cannot run one.
 *
 * Keeping the logic on the Rust side is what makes the browser, the desktop and the REST API agree
 * on geometry, cropping and rotation.
 */

import init, {
  Session,
  crop_quad,
  options_catalogue,
  version as engineVersion,
} from "./wasm/collage_web_wasm.js";
import wasmUrl from "./wasm/collage_web_wasm_bg.wasm?url";
import { ExportWorkerClient, type ExportStage } from "./export-client";
import type {
  Catalogue,
  Engine,
  ExportProgress,
  ExportResult,
  Options,
  OutputSlug,
  PhotoLoadResult,
  Snapshot,
} from "@photo-collage/ui";

/** Extract a readable message from a thrown value (wasm throws JS `Error`s). */
function errorMessage(error: unknown): string {
  if (error instanceof Error) return error.message;
  if (typeof error === "string") return error;
  try {
    return JSON.stringify(error);
  } catch {
    return String(error);
  }
}

/**
 * Decode a preview bitmap with its EXIF orientation applied.
 *
 * The engine computes crop UVs against the EXIF-oriented image, so the preview must be oriented the
 * same way or a portrait phone shot would be cropped sideways on screen. Browsers without
 * `imageOrientation` fall back to the default decode.
 */
async function decodePreview(file: File): Promise<ImageBitmap> {
  try {
    return await createImageBitmap(file, { imageOrientation: "from-image" });
  } catch {
    return await createImageBitmap(file);
  }
}

/** Load the wasm module and return a ready engine. */
export async function createWasmEngine(): Promise<Engine> {
  await init({ module_or_path: wasmUrl });
  return new WasmEngine();
}

/**
 * The JSON geometry document the export worker renders from.
 *
 * This is the whole contract between the editor's layout and the worker's encoder: the pixel
 * rectangle of every cell, which photo it shows, and its framing. It mirrors `TileJob` in
 * `collage-core`, and `Exporter::compose` re-renders the page from it alone — so the worker never
 * needs the split tree, the divider handles or any other editable state.
 */
function exportRequest(snapshot: Snapshot): string {
  return JSON.stringify({
    canvas: { width: snapshot.canvas.width, height: snapshot.canvas.height },
    dpi: snapshot.options.dpi,
    border: snapshot.options.border,
    jobs: snapshot.slots.map((slot) => ({
      photo: slot.photo,
      x: slot.rect.x,
      y: slot.rect.y,
      w: slot.rect.w,
      h: slot.rect.h,
      zoom: slot.crop.zoom,
      pan_x: slot.crop.pan[0],
      pan_y: slot.crop.pan[1],
      rotation: slot.rotation,
    })),
  });
}

/**
 * Turn an engine stage into the lines the editor shows.
 *
 * The wording lives here because the engine knows what is being written and how the browser is
 * likely to behave: AVIF is the slow one, and the reason it is slow is worth saying out loud.
 * `blocking` marks the fallback path, where the encode really does freeze the page — the overlay
 * should not promise otherwise.
 */
function progressFor(
  stage: ExportStage,
  snapshot: Snapshot,
  output: OutputSlug,
  blocking = false,
): ExportProgress {
  const frozen = blocking
    ? " This browser cannot export in a worker, so the page will not repaint until the file is ready."
    : "";
  if (stage === "compose") {
    return {
      stage,
      message: `Compositing ${snapshot.canvas.width} × ${snapshot.canvas.height} px…`,
      detail: `Decoding the photos and resampling them into their cells.${frozen}`,
    };
  }
  return {
    stage,
    message: `Encoding ${output.toUpperCase()}…`,
    detail:
      output === "avif"
        ? `AVIF compresses in software on one core, which is why it takes seconds rather than tenths.${blocking ? frozen : " The page stays usable while it runs."}`
        : blocking
          ? frozen.trim()
          : undefined,
  };
}

/**
 * Resolve after the browser has had a chance to paint.
 *
 * `requestAnimationFrame` fires *before* its frame is drawn, so the callback hands over to a timer:
 * by the time that timer runs, the frame carrying the update has been composed. Used immediately
 * before a call that blocks the main thread for seconds — the one case where a React state update
 * would otherwise be committed but never drawn.
 */
function nextPaint(): Promise<void> {
  return new Promise((resolve) => {
    const settle = () => setTimeout(resolve, 0);
    if (typeof requestAnimationFrame === "function") requestAnimationFrame(settle);
    else settle();
  });
}

class WasmEngine implements Engine {
  readonly catalogue: Catalogue;
  readonly version: string;
  photosVersion = 0;

  private readonly session: Session;
  private readonly bitmaps: (ImageBitmap | null)[] = [];
  /**
   * The compressed bytes of each photo, in session order.
   *
   * The wasm session keeps its own copy to re-render the page; this one exists so the export worker
   * can be given the photos without reaching into wasm memory. It is kept in step with the
   * session's numbering, because a cell refers to a photo by index.
   */
  private readonly photoBytes: Uint8Array[] = [];
  /** Renders exports off the main thread; `null` (or dead) means the in-page encoder is used. */
  private readonly exportWorker = ExportWorkerClient.create();
  private current: Snapshot;

  constructor() {
    this.session = new Session("{}");
    this.catalogue = JSON.parse(options_catalogue()) as Catalogue;
    this.version = engineVersion();
    this.current = this.parse(this.session.snapshot());
  }

  snapshot(): Snapshot {
    return this.current;
  }

  async addPhotos(files: File[]): Promise<PhotoLoadResult> {
    const skipped: PhotoLoadResult["skipped"] = [];
    let added = 0;

    for (const file of files) {
      let bitmap: ImageBitmap | null = null;
      try {
        const bytes = new Uint8Array(await file.arrayBuffer());
        bitmap = await decodePreview(file);
        // The engine probes the header (EXIF-aware) and keeps the compressed bytes for export.
        this.apply(this.session.add_photo(bytes));
        this.bitmaps.push(bitmap);
        this.photoBytes.push(bytes);
        added += 1;
      } catch (error) {
        bitmap?.close();
        skipped.push({ name: file.name, reason: errorMessage(error) });
      }
    }

    if (added > 0) {
      this.photosVersion += 1;
      // Hand the new set to the worker now: this warms its engine up, so the first export starts
      // encoding immediately instead of waiting for the .wasm to load.
      this.exportWorker?.sendPhotos(this.photosVersion, this.photoBytes);
    }
    return { added, skipped };
  }

  setOptions(patch: Partial<Options>): void {
    this.apply(this.session.set_options(JSON.stringify(patch)));
  }

  newLayout(seed?: string | number | null): void {
    this.apply(this.session.new_layout(seed === undefined || seed === null ? "null" : String(seed)));
  }

  shuffle(): void {
    this.apply(this.session.shuffle());
  }

  swap(a: number, b: number): void {
    this.apply(this.session.swap(a, b));
  }

  rotate(slot: number): void {
    this.apply(this.session.rotate(slot));
  }

  resetCrop(slot: number): void {
    this.apply(this.session.reset_crop(slot));
  }

  setCrop(slot: number, zoom: number, panX: number, panY: number): void {
    this.apply(this.session.set_crop(slot, zoom, panX, panY));
  }

  removeSlot(slot: number): void {
    const removedPhoto = this.current.slots[slot]?.photo;
    this.apply(this.session.remove_slot(slot));
    if (removedPhoto !== undefined && removedPhoto < this.bitmaps.length) {
      this.bitmaps.splice(removedPhoto, 1)[0]?.close();
      this.photoBytes.splice(removedPhoto, 1);
      this.photosVersion += 1;
      this.exportWorker?.sendPhotos(this.photosVersion, this.photoBytes);
    }
  }

  setDividerRatio(path: boolean[], ratio: number): void {
    try {
      this.apply(this.session.set_divider_ratio(JSON.stringify(path), ratio));
    } catch (error) {
      // A stale path (the grid was rerolled mid-gesture) cannot be applied; the next snapshot wins.
      console.warn("divider ratio ignored:", errorMessage(error));
    }
  }

  setPageMm(widthMm: number, heightMm: number): void {
    this.apply(this.session.set_page_mm(widthMm, heightMm));
  }

  usePreset(): void {
    this.apply(this.session.use_preset());
  }

  async render(
    output: OutputSlug,
    onProgress?: (progress: ExportProgress) => void,
  ): Promise<ExportResult> {
    const info = this.catalogue.outputs.find((candidate) => candidate.slug === output);
    if (!info) throw new Error(`this build cannot write ${output}`);
    const bytes = await this.renderBytes(output, onProgress);
    return {
      blob: new Blob([bytes as BlobPart], { type: info.mime }),
      filename: `collage-${this.current.seed}.${info.extension}`,
    };
  }

  /**
   * Encode the page, in the worker when there is one and on this thread when there is not.
   *
   * The fallback keeps the editor working where module workers are unavailable, but it blocks the
   * page for the whole encode — which is exactly why the worker is tried first. The snapshot is read
   * once so the request and the progress lines can never describe two different pages.
   */
  private async renderBytes(
    output: OutputSlug,
    onProgress?: (progress: ExportProgress) => void,
  ): Promise<Uint8Array> {
    const snapshot = this.current;
    const worker = this.exportWorker;
    if (worker && !worker.isDead) {
      worker.sendPhotos(this.photosVersion, this.photoBytes);
      try {
        return await worker.render(exportRequest(snapshot), output, (stage) => {
          onProgress?.(progressFor(stage, snapshot, output));
        });
      } catch (error) {
        // A failed encode is a real error and belongs to the user; only a broken worker falls back.
        if (!worker.isDead) throw error;
        console.warn("the export worker failed; rendering in the page instead", error);
      }
    }

    onProgress?.(progressFor("encode", snapshot, output, true));
    // Let that line reach the screen before the encode takes the thread away: without waiting for a
    // frame, React would commit the new text and the browser would never get to paint it, so the
    // overlay would still be showing "compositing" for the whole fallback export.
    await nextPaint();
    return this.session.render(output);
  }

  photoImage(index: number): CanvasImageSource | null {
    return this.bitmaps[index] ?? null;
  }

  cropQuad(
    aspect: number,
    slotAspect: number,
    zoom: number,
    panX: number,
    panY: number,
    rotation: number,
  ): [number, number][] {
    const flat = crop_quad(aspect, slotAspect, zoom, panX, panY, rotation);
    const quad: [number, number][] = [];
    for (let index = 0; index < flat.length; index += 2) {
      quad.push([flat[index], flat[index + 1]]);
    }
    return quad;
  }

  private apply(json: string): void {
    this.current = this.parse(json);
  }

  private parse(json: string): Snapshot {
    return JSON.parse(json) as Snapshot;
  }
}
