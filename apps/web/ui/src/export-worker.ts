/**
 * The export worker: composites and encodes a page off the main thread.
 *
 * A 300 PPI A4 page is a 2913 × 3508 px encode, and AVIF takes several seconds of raw CPU on the
 * single core a browser gives WebAssembly. Run on the main thread, that is a frozen tab: no
 * repaint, no spinner, and no way to tell a slow export from a hung page. The heavy half of an
 * export therefore happens here, in a worker, while the editor keeps painting and the export
 * overlay keeps counting.
 *
 * The worker holds its own WASM instance and an `Exporter` — the layout-free half of the engine
 * (see `collage-web-wasm`). The editor sends only what an export needs: the compressed photos, and
 * the pixel geometry of the page it already has on screen. Nothing about the layout tree, the
 * gestures or the crop handles crosses this boundary.
 */

import init, { Exporter } from "./wasm/collage_web_wasm.js";
import wasmUrl from "./wasm/collage_web_wasm_bg.wasm?url";

/** A message from the editor to this worker. */
export type WorkerRequest =
  /** Replace the whole photo set (session order); `version` identifies the batch. */
  | { type: "photos"; version: number; photos: Uint8Array[] }
  /** Composite and encode one page. `request` is the exporter's JSON geometry document. */
  | { type: "render"; id: number; request: string; output: string };

/** A message from this worker back to the editor. */
export type WorkerResponse =
  /** The photo set was stored (sent after `photos`, in order, so the editor may ignore it). */
  | { type: "photos"; version: number }
  /** The export named `id` moved on to a new phase. */
  | { type: "stage"; id: number; stage: "compose" | "encode" }
  /** The export finished: the file bytes, transferred rather than copied. */
  | { type: "done"; id: number; bytes: Uint8Array }
  /** The export failed; `fatal` means the worker itself is unusable (fall back on the main thread). */
  | { type: "failed"; id: number; message: string; fatal: boolean };

/**
 * The parts of `DedicatedWorkerGlobalScope` this file uses.
 *
 * The app's TypeScript lib is `DOM`, not `WebWorker`, so the worker global is described here
 * instead of pulling a second lib into the editor's types.
 */
interface WorkerScope {
  onmessage: ((event: MessageEvent<WorkerRequest>) => void) | null;
  postMessage(message: WorkerResponse, transfer?: Transferable[]): void;
}

const scope = globalThis as unknown as WorkerScope;

/**
 * The worker's engine, created once on first use.
 *
 * `init()` fetches and instantiates the same `.wasm` the page itself loaded (the browser serves it
 * from cache), so only the first export pays a start-up cost. Every later export reuses the
 * instance and the photos it already holds.
 */
let engine: Promise<Exporter> | null = null;

function exporter(): Promise<Exporter> {
  engine ??= init({ module_or_path: wasmUrl }).then(() => new Exporter());
  return engine;
}

/** Readable text for whatever the engine threw (wasm throws plain strings as often as `Error`s). */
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
 * Store a photo set, replacing whatever was there.
 *
 * The editor resends the whole set whenever it changes (add, remove, reorder), because photos are
 * indexed by position and a partial update could silently render the wrong picture in a cell.
 */
function storePhotos(instance: Exporter, photos: Uint8Array[]): void {
  instance.clear_photos();
  for (const bytes of photos) instance.add_photo(bytes);
}

scope.onmessage = (event: MessageEvent<WorkerRequest>) => {
  const message = event.data;
  if (message.type === "photos") {
    // Photo batches never fail on their own: storing bytes is all that happens here.
    void exporter()
      .then((instance) => {
        storePhotos(instance, message.photos);
        scope.postMessage({ type: "photos", version: message.version });
      })
      .catch((error: unknown) => {
        scope.postMessage({
          type: "failed",
          id: 0,
          message: `the export worker could not start (${errorMessage(error)})`,
          fatal: true,
        });
      });
    return;
  }

  void render(message.id, message.request, message.output);
};

/** Composite then encode one export, reporting each phase as it starts. */
async function render(id: number, request: string, output: string): Promise<void> {
  let instance: Exporter;
  try {
    instance = await exporter();
  } catch (error) {
    scope.postMessage({
      type: "failed",
      id,
      message: `the export worker could not start (${errorMessage(error)})`,
      fatal: true,
    });
    return;
  }

  try {
    scope.postMessage({ type: "stage", id, stage: "compose" });
    const failures: string[] = JSON.parse(instance.compose(request)) as string[];
    if (failures.length > 0) {
      // Not fatal: the page still exports, with holes where a photo could not be decoded.
      console.warn(`export: ${failures.join("; ")}`);
    }

    scope.postMessage({ type: "stage", id, stage: "encode" });
    const bytes = instance.encode(output);
    scope.postMessage({ type: "done", id, bytes }, [bytes.buffer as ArrayBuffer]);
  } catch (error) {
    // A plain string is one of the engine's own refusals (a picture it cannot decode, a request it
    // will not accept): the module is fine and the next export works. Anything else — a wasm trap,
    // an allocation abort, a malformed reply — leaves it in an unknown state, so the editor is told
    // to stop sending work here and to finish on the main thread instead.
    const fatal = typeof error !== "string";
    scope.postMessage({ type: "failed", id, message: errorMessage(error), fatal });
  }
}
