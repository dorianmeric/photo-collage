/**
 * The WASM implementation of the editor's `Engine` contract.
 *
 * Every layout mutation lives in Rust (`collage-web-wasm`); this file only
 * - loads the module and the preview bitmaps,
 * - converts between JSON snapshots and TypeScript objects,
 * - and turns a rendered page into a download.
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
import type {
  Catalogue,
  Engine,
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

class WasmEngine implements Engine {
  readonly catalogue: Catalogue;
  readonly version: string;
  photosVersion = 0;

  private readonly session: Session;
  private readonly bitmaps: (ImageBitmap | null)[] = [];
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
        added += 1;
      } catch (error) {
        bitmap?.close();
        skipped.push({ name: file.name, reason: errorMessage(error) });
      }
    }

    if (added > 0) this.photosVersion += 1;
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
      this.photosVersion += 1;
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

  async render(output: OutputSlug): Promise<ExportResult> {
    const info = this.catalogue.outputs.find((candidate) => candidate.slug === output);
    if (!info) throw new Error(`this build cannot write ${output}`);
    const bytes = this.session.render(output);
    return {
      blob: new Blob([bytes as BlobPart], { type: info.mime }),
      filename: `collage-${this.current.seed}.${info.extension}`,
    };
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
