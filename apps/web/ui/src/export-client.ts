/**
 * The main-thread handle on {@link file://./export-worker.ts}.
 *
 * The worker is optional on purpose: a browser without module workers (or one where the worker
 * fails to start) keeps the old in-page encoder, which works but freezes the tab for the duration.
 * The editor asks {@link ExportWorkerClient.create} for a client, and treats `null` or a `dead`
 * client as "export on the main thread".
 *
 * Every render is a promise keyed by an id, so a stale answer from a cancelled export cannot be
 * mistaken for the current one.
 */

import type { OutputSlug } from "@photo-collage/ui";

import type { WorkerRequest, WorkerResponse } from "./export-worker";

/** Which half of an export is running. */
export type ExportStage = "compose" | "encode";

interface PendingRender {
  resolve: (bytes: Uint8Array) => void;
  reject: (error: Error) => void;
  onStage?: (stage: ExportStage) => void;
}

export class ExportWorkerClient {
  private readonly worker: Worker;
  private readonly pending = new Map<number, PendingRender>();
  private nextId = 1;
  private sentPhotos: number | null = null;
  private dead = false;

  private constructor(worker: Worker) {
    this.worker = worker;
    this.worker.onmessage = (event: MessageEvent<WorkerResponse>) => this.receive(event.data);
    this.worker.onerror = (event) => {
      // A module worker that cannot load (missing .wasm, blocked by a CSP, ...) lands here.
      this.fail(new Error(event.message || "the export worker stopped unexpectedly"));
    };
  }

  /**
   * Start a worker, or return `null` when this browser cannot run one.
   *
   * Nothing is downloaded yet: the worker script only starts fetching the engine when the first
   * photo set arrives, so an editor that is never exported from costs nothing.
   */
  static create(): ExportWorkerClient | null {
    if (typeof Worker === "undefined") return null;
    try {
      const worker = new Worker(new URL("./export-worker.ts", import.meta.url), {
        type: "module",
        name: "photo-collage-export",
      });
      return new ExportWorkerClient(worker);
    } catch (error) {
      console.warn("no export worker; exports will block the page:", error);
      return null;
    }
  }

  /** True once the worker cannot be used again — the caller should fall back to the main thread. */
  get isDead(): boolean {
    return this.dead;
  }

  /**
   * Send the whole photo set when `version` is newer than what the worker holds.
   *
   * Photos are copied (structured clone), which is cheap next to encoding them and keeps the page's
   * own copy for the preview. Sending the set eagerly — when photos are added or removed, not when
   * Export is pressed — also warms the worker's engine up, so the first export does not pay for
   * loading the .wasm.
   */
  sendPhotos(version: number, photos: Uint8Array[]): void {
    if (this.dead || this.sentPhotos === version) return;
    this.sentPhotos = version;
    this.post({ type: "photos", version, photos });
  }

  /**
   * Composite and encode one page.
   *
   * # Output
   * The encoded file bytes, or a reason the export failed. `onStage` is called as the worker moves
   * from compositing to encoding, so the UI can say what is taking the time.
   */
  async render(
    request: string,
    output: OutputSlug,
    onStage?: (stage: ExportStage) => void,
  ): Promise<Uint8Array> {
    if (this.dead) throw new Error("the export worker is not available");
    const id = this.nextId++;
    const result = new Promise<Uint8Array>((resolve, reject) => {
      this.pending.set(id, { resolve, reject, onStage });
    });
    this.post({ type: "render", id, request, output });
    return result;
  }

  /** Stop the worker and reject anything still in flight. */
  terminate(): void {
    this.fail(new Error("the export worker was stopped"));
    this.worker.terminate();
  }

  private post(message: WorkerRequest): void {
    try {
      this.worker.postMessage(message);
    } catch (error) {
      // Structured clone can fail (a detached buffer); treat it as the worker going away.
      this.fail(error instanceof Error ? error : new Error(String(error)));
    }
  }

  private receive(message: WorkerResponse): void {
    if (message.type === "photos") return;

    if (message.type === "stage") {
      this.pending.get(message.id)?.onStage?.(message.stage);
      return;
    }

    // A fatal failure can arrive for a message no render is waiting on (a start-up failure is
    // reported with id 0), so it is handled before the lookup: the worker is unusable either way,
    // and the editor should fall back now instead of paying for one dead round-trip per export.
    if (message.type === "failed" && message.fatal) {
      this.fail(new Error(message.message));
      return;
    }

    const pending = this.pending.get(message.id);
    if (!pending) return;
    this.pending.delete(message.id);

    if (message.type === "done") {
      pending.resolve(message.bytes);
      return;
    }
    pending.reject(new Error(message.message));
  }

  /** Mark the worker unusable and settle every promise waiting on it. */
  private fail(error: Error): void {
    this.dead = true;
    for (const pending of this.pending.values()) pending.reject(error);
    this.pending.clear();
  }
}
