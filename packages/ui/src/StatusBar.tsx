/**
 * The status bar and the activity log.
 *
 * One line says what just happened (plus a hint for what to do next); the log keeps the history,
 * including warnings about high PPI and unreadable files. Same idea as the desktop window.
 */

import type { Snapshot } from "./types";
import type { Status } from "./CanvasStage";

/** One line in the activity log. */
export interface LogEntry {
  level: "info" | "warn" | "error" | "debug";
  time: string;
  text: string;
}

/** Props for {@link StatusBar}. */
export interface StatusBarProps {
  status: Status;
  snapshot: Snapshot;
  photoCount: number;
  log: LogEntry[];
  logOpen: boolean;
}

export function StatusBar(props: StatusBarProps) {
  const { status, snapshot, photoCount, log, logOpen } = props;
  const { width, height } = snapshot.canvas;

  return (
    <>
      <div className="pc-statusbar">
        <span className="pc-status-text" data-kind={status.kind} role="status" aria-live="polite">
          {status.text}
          {status.hint && <span className="pc-status-hint"> → {status.hint}</span>}
        </span>
        <span className="pc-status-meta">
          {photoCount} photo{photoCount === 1 ? "" : "s"} · {snapshot.page.label} · {width} ×{" "}
          {height} px · {snapshot.options.dpi} PPI
        </span>
      </div>

      {logOpen && (
        <div className="pc-log" role="log" aria-label="Activity log">
          {log.length === 0 ? (
            <div data-level="debug">Nothing yet — actions are logged here as you work.</div>
          ) : (
            log.map((entry, index) => (
              <div key={`${entry.time}-${index}`} data-level={entry.level}>
                {entry.time} {entry.text}
              </div>
            ))
          )}
        </div>
      )}
    </>
  );
}
