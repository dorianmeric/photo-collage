/**
 * The editor root: owns the app-level state (status, log, busy flag, drop target) and wires the
 * toolbar, canvas and status bar to an {@link Engine}.
 *
 * The component is engine-agnostic by design: `apps/web` passes a WASM-backed engine today, and an
 * API-backed engine could replace it without touching this file.
 */

import { useCallback, useEffect, useRef, useState, type DragEvent as ReactDragEvent } from "react";

import { CanvasStage, type Status } from "./CanvasStage";
import { ExportOverlay } from "./ExportOverlay";
import { StatusBar, type LogEntry } from "./StatusBar";
import { Toolbar } from "./Toolbar";
import type { Engine, ExportProgress, Options, OutputSlug, Snapshot } from "./types";
import "./editor.css";

/** Props for {@link CollageEditor}. */
export interface CollageEditorProps {
  engine: Engine;
  /** Optional REST endpoint, shown in the footer for people who prefer the API. */
  apiEndpoint?: string;
  /** Name shown in the toolbar's top-left corner. */
  title?: string;
  /** Source repository, linked next to the version in the footer. */
  repoUrl?: string;
}

/** Where the footer's link points unless a host application says otherwise. */
const DEFAULT_REPO_URL = "https://github.com/dorianmeric/photo-collage";

/** Image extensions the editor offers to the engine (folders can contain anything). */
const IMAGE_EXTENSIONS = ["jpg", "jpeg", "png", "webp", "tif", "tiff"];

/** A 64-bit seed from the browser's crypto RNG, as a decimal string (wasm wants u64). */
function randomSeed(): string {
  const words = new Uint32Array(2);
  crypto.getRandomValues(words);
  const seed = (BigInt(words[0]) << 32n) | BigInt(words[1]);
  return seed.toString();
}

function isImageFile(file: File): boolean {
  if (file.type.startsWith("image/")) return true;
  const extension = file.name.split(".").pop()?.toLowerCase() ?? "";
  return IMAGE_EXTENSIONS.includes(extension);
}

/** Human-readable file size. */
function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(0)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/**
 * Every file in a drop, including the contents of dropped folders.
 *
 * `DataTransfer.files` flattens folders to nothing, so the entry API is used when it is available;
 * plain file drops (and browsers without it) fall back to `files`.
 */
async function filesFromDataTransfer(data: DataTransfer | null): Promise<File[]> {
  if (!data) return [];
  const items = Array.from(data.items ?? []).filter((item) => item.kind === "file");
  const entries = items
    .map((item) => item.webkitGetAsEntry?.() ?? null)
    .filter((entry): entry is FileSystemEntry => entry !== null);

  if (entries.length === 0) {
    return Array.from(data.files);
  }

  const files: File[] = [];
  const readFile = (entry: FileSystemFileEntry) =>
    new Promise<File>((resolve, reject) => entry.file(resolve, reject));

  const walk = async (entry: FileSystemEntry): Promise<void> => {
    if (entry.isFile) {
      files.push(await readFile(entry as FileSystemFileEntry));
      return;
    }
    if (!entry.isDirectory) return;
    const reader = (entry as FileSystemDirectoryEntry).createReader();
    // `readEntries` returns at most ~100 entries per call; a folder is read until an empty batch.
    for (;;) {
      const batch = await new Promise<FileSystemEntry[]>((resolve, reject) =>
        reader.readEntries(resolve, reject),
      );
      if (batch.length === 0) break;
      for (const child of batch) await walk(child);
    }
  };

  for (const entry of entries) {
    try {
      await walk(entry);
    } catch {
      // A folder that cannot be read should not lose the files that could.
    }
  }
  return files;
}

/** Start the browser download for a rendered page. */
function download(blob: Blob, filename: string): void {
  const url = URL.createObjectURL(blob);
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = filename;
  anchor.rel = "noopener";
  document.body.appendChild(anchor);
  anchor.click();
  anchor.remove();
  // Give the browser a moment to start the download before invalidating the URL.
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}

/** The message the editor opens with. */
function welcomeStatus(): Status {
  return {
    kind: "info",
    text: "Select 2–12 photos to begin, then hover or tap a photo for its action buttons.",
    hint: "⇄ swaps two photos, the magnifier zooms, the arrows move the photo, ↻ turns it 90°.",
  };
}

export function CollageEditor({
  engine,
  apiEndpoint,
  title = "PhotoCollage",
  repoUrl = DEFAULT_REPO_URL,
}: CollageEditorProps) {
  const [snapshot, setSnapshot] = useState<Snapshot>(() => engine.snapshot());
  const [selected, setSelected] = useState<number | null>(null);
  const [status, setStatus] = useState<Status>(welcomeStatus);
  const [log, setLog] = useState<LogEntry[]>([]);
  const [busy, setBusy] = useState<string | null>(null);
  const [exportProgress, setExportProgress] = useState<ExportProgress | null>(null);
  const [exportStartedAt, setExportStartedAt] = useState(0);
  const [dropping, setDropping] = useState(false);
  const [outputFormat, setOutputFormat] = useState<OutputSlug>("jpeg");
  const [logOpen, setLogOpen] = useState(false);

  const fileInputRef = useRef<HTMLInputElement>(null);
  const dragDepth = useRef(0);

  const logLine = useCallback((level: LogEntry["level"], text: string) => {
    setLog((previous) => [
      ...previous.slice(-199),
      { level, time: new Date().toLocaleTimeString(), text },
    ]);
  }, []);

  const refresh = useCallback(() => {
    setSnapshot(engine.snapshot());
  }, [engine]);

  /** Show a status line and mirror it into the log. */
  const report = useCallback(
    (next: Status) => {
      setStatus(next);
      const level: LogEntry["level"] =
        next.kind === "error" ? "error" : next.kind === "warning" ? "warn" : "info";
      logLine(level, next.hint ? `${next.text} → ${next.hint}` : next.text);
    },
    [logLine],
  );

  // The first status line is also the first log line, so the log is never mysteriously empty.
  useEffect(() => {
    const welcome = welcomeStatus();
    logLine("info", `${welcome.text} ${welcome.hint ?? ""}`.trim());
  }, [logLine]);

  const addFiles = useCallback(
    async (candidates: File[]) => {
      if (busy) return;
      const files = candidates.filter(isImageFile);
      const ignored = candidates.length - files.length;
      if (files.length === 0) {
        report({
          kind: "warning",
          text:
            ignored > 0
              ? "Those files are not photos — use JPEG, PNG, WebP or TIFF."
              : "No files were dropped.",
        });
        return;
      }

      setBusy("Reading photos…");
      logLine("info", `Adding ${files.length} photo(s)${ignored > 0 ? ` (${ignored} non-image file(s) ignored)` : ""}…`);
      try {
        const wasEmpty = engine.snapshot().slots.length === 0;
        const result = await engine.addPhotos(files);
        for (const skipped of result.skipped) {
          logLine("warn", `skipped ${skipped.name}: ${skipped.reason}`);
        }
        if (result.added === 0) {
          report({
            kind: "error",
            text: "None of those files could be read as a photo.",
            hint: result.skipped[0]?.reason ?? "RAW files (.cr2, .nef, …) are not supported.",
          });
          return;
        }
        if (wasEmpty) {
          engine.newLayout(randomSeed());
        }
        refresh();
        const next = engine.snapshot();
        report({
          kind: next.warnings.length > 0 ? "warning" : "success",
          text: `${result.added} photo(s) added — ${next.slots.length} cells, seed ${next.seed}.`,
          hint: next.warnings[0],
        });
      } catch (error) {
        report({
          kind: "error",
          text: "Those photos could not be added.",
          hint: String(error),
        });
      } finally {
        setBusy(null);
        refresh();
      }
    },
    [busy, engine, logLine, refresh, report],
  );

  const changeOptions = useCallback(
    (patch: Partial<Options>, reroll: boolean) => {
      try {
        engine.setOptions(patch);
        if (reroll && engine.snapshot().photos.length > 0) {
          engine.newLayout(randomSeed());
        }
        refresh();
        const next = engine.snapshot();
        report({
          kind: next.warnings.length > 0 ? "warning" : "info",
          text: `${next.page.label} · ${next.canvas.width} × ${next.canvas.height} px at ${next.options.dpi} PPI.`,
          hint: next.warnings[0],
        });
      } catch (error) {
        refresh();
        report({
          kind: "error",
          text: "Those settings cannot produce a page.",
          hint: String(error),
        });
      }
    },
    [engine, refresh, report],
  );

  const newLayout = useCallback(() => {
    engine.newLayout(randomSeed());
    refresh();
    const seed = engine.snapshot().seed;
    report({
      kind: "info",
      text: `New layout — seed ${seed}.`,
      hint: "Same photos, new grid. Shuffle keeps the shape instead.",
    });
  }, [engine, refresh, report]);

  const shuffle = useCallback(() => {
    engine.shuffle();
    refresh();
    report({ kind: "success", text: "Photos shuffled — the grid is unchanged." });
  }, [engine, refresh, report]);

  const exportPage = useCallback(async () => {
    if (busy) return;
    const current = engine.snapshot();
    const startedAt = performance.now();
    setBusy("Exporting the page…");
    setExportStartedAt(startedAt);
    setExportProgress({
      stage: "compose",
      message: `Compositing ${current.canvas.width} × ${current.canvas.height} px…`,
      detail: "Decoding the photos and resampling them into their cells.",
    });
    logLine(
      "info",
      `Rendering ${current.canvas.width} × ${current.canvas.height} px at ${current.options.dpi} PPI (${outputFormat.toUpperCase()})…`,
    );
    // Let the busy state paint before the render starts: an engine without a worker blocks here.
    await new Promise((resolve) => setTimeout(resolve, 30));

    // The engine reports the phase it enters; log each new one so the log explains a long export.
    // Compositing was already announced above, so the first line it reports is the one after it.
    let reported: ExportProgress["stage"] | null = "compose";
    const onProgress = (progress: ExportProgress) => {
      setExportProgress(progress);
      if (progress.stage !== reported) {
        reported = progress.stage;
        logLine("info", progress.message);
      }
    };

    try {
      const { blob, filename } = await engine.render(outputFormat, onProgress);
      download(blob, filename);
      report({
        kind: "success",
        text: `Exported ${filename} (${formatBytes(blob.size)}) in ${((performance.now() - startedAt) / 1000).toFixed(1)} s.`,
        hint: "The file is in your downloads folder.",
      });
    } catch (error) {
      report({
        kind: "error",
        text: "The export could not be rendered.",
        hint: String(error),
      });
    } finally {
      setExportProgress(null);
      setBusy(null);
    }
  }, [busy, engine, logLine, outputFormat, report]);

  const usePreset = useCallback(() => {
    engine.usePreset();
    refresh();
    report({
      kind: "success",
      text: `Back to ${engine.snapshot().page.label} — the grid kept its photos and framing.`,
    });
  }, [engine, refresh, report]);

  const openPicker = useCallback(() => fileInputRef.current?.click(), []);

  // ---------------------------------------------------------------- drag & drop

  const onDragEnter = (event: ReactDragEvent) => {
    event.preventDefault();
    if (event.dataTransfer?.types.includes("Files")) {
      dragDepth.current += 1;
      setDropping(true);
    }
  };
  const onDragOver = (event: ReactDragEvent) => {
    event.preventDefault();
    if (event.dataTransfer) event.dataTransfer.dropEffect = "copy";
  };
  const onDragLeave = (event: ReactDragEvent) => {
    event.preventDefault();
    dragDepth.current = Math.max(0, dragDepth.current - 1);
    if (dragDepth.current === 0) setDropping(false);
  };
  const onDrop = async (event: ReactDragEvent) => {
    event.preventDefault();
    dragDepth.current = 0;
    setDropping(false);
    if (busy) return;
    const files = await filesFromDataTransfer(event.dataTransfer);
    await addFiles(files);
  };

  const disabled = busy !== null;

  return (
    <div
      className="pc-app"
      onDragEnter={onDragEnter}
      onDragOver={onDragOver}
      onDragLeave={onDragLeave}
      onDrop={onDrop}
    >
      <Toolbar
        appName={title}
        catalogue={engine.catalogue}
        snapshot={snapshot}
        photoCount={snapshot.photos.length}
        busy={disabled}
        outputFormat={outputFormat}
        logOpen={logOpen}
        onOutputFormat={setOutputFormat}
        onOptions={changeOptions}
        onNewLayout={newLayout}
        onShuffle={shuffle}
        onPickPhotos={openPicker}
        onExport={exportPage}
        onUsePreset={usePreset}
        onToggleLog={() => setLogOpen((open) => !open)}
      />

      <CanvasStage
        engine={engine}
        snapshot={snapshot}
        selected={selected}
        disabled={disabled}
        dropping={dropping}
        onSelect={setSelected}
        onRefresh={refresh}
        onStatus={report}
        onOpenPicker={openPicker}
      />

      {busy && <div className="pc-statusbar pc-busy">{busy}</div>}

      {exportProgress && (
        <ExportOverlay progress={exportProgress} startedAt={exportStartedAt} />
      )}

      <StatusBar
        status={status}
        snapshot={snapshot}
        photoCount={snapshot.photos.length}
        log={log}
        logOpen={logOpen}
      />

      <div className="pc-footer">
        PhotoCollage {engine.version} ·{" "}
        <a href={repoUrl} target="_blank" rel="noreferrer noopener" title="Source code on GitHub">
          GitHub
        </a>{" "}
        · photos stay on your machine · in-browser engine
        {apiEndpoint ? (
          <>
            {" "}
            · REST API: <a href={apiEndpoint}>{apiEndpoint}</a>
          </>
        ) : null}
      </div>

      <input
        ref={fileInputRef}
        type="file"
        accept="image/jpeg,image/png,image/webp,image/tiff"
        multiple
        hidden
        onChange={(event) => {
          const files = Array.from(event.target.files ?? []);
          event.target.value = "";
          void addFiles(files);
        }}
      />
    </div>
  );
}
