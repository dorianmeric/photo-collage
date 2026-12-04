/**
 * The card shown while an export runs.
 *
 * Encoding a page is seconds of solid CPU — AVIF at 300 PPI is the slow one — and the export has
 * nothing to show for it until the file is ready. Without this, a long export looks exactly like a
 * broken page. The card names the phase the engine is in, explains what is taking the time, and
 * counts the elapsed seconds; the ticking clock is the proof that the page is alive, which is why
 * exports are encoded in a worker (see `apps/web/ui/src/export-worker.ts`) rather than on the
 * thread that paints this card.
 */

import { useEffect, useState } from "react";

import type { ExportProgress } from "./types";

/** Props for {@link ExportOverlay}. */
export interface ExportOverlayProps {
  /** The phase the engine most recently reported. */
  progress: ExportProgress;
  /** `performance.now()` when the export started, so the clock covers the whole export. */
  startedAt: number;
}

/**
 * Seconds since `startedAt`, refreshed ten times a second.
 *
 * A timer that only re-renders on phase changes would look frozen during the long phase, which is
 * precisely what this component exists to avoid.
 */
function useElapsedSeconds(startedAt: number): number {
  const [elapsed, setElapsed] = useState(() => (performance.now() - startedAt) / 1000);

  useEffect(() => {
    const tick = () => setElapsed((performance.now() - startedAt) / 1000);
    tick();
    const timer = window.setInterval(tick, 100);
    return () => window.clearInterval(timer);
  }, [startedAt]);

  return elapsed;
}

export function ExportOverlay({ progress, startedAt }: ExportOverlayProps) {
  const elapsed = useElapsedSeconds(startedAt);

  return (
    <div className="pc-export-overlay">
      <div className="pc-export-card">
        <div className="pc-export-title">Exporting the collage…</div>
        {/* The live region is the phase line only: the clock below changes ten times a second and
            would otherwise be read out on every tick. */}
        <div className="pc-export-stage" role="status" aria-live="polite">
          {progress.message}
        </div>
        {progress.detail && <p className="pc-export-detail">{progress.detail}</p>}
        {/* An indeterminate bar: the encoder has no checkpoints to report a percentage from, and a
            bar that lies is worse than a bar that only moves. */}
        <div className="pc-export-bar" data-stage={progress.stage} aria-hidden>
          <span />
        </div>
        <div className="pc-export-meta" aria-hidden>
          {elapsed.toFixed(1)} s elapsed
        </div>
      </div>
    </div>
  );
}
