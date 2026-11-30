/**
 * The toolbar: the same controls as the desktop window, in the browser.
 *
 * Page/quality changes reroll the grid (the same rule the desktop follows); changing the border
 * colour does not, because it cannot invalidate the geometry.
 */

import { useEffect, useId, useState } from "react";

import type {
  BorderSlug,
  Catalogue,
  FormatSlug,
  Options,
  OrientationSlug,
  OutputSlug,
  Snapshot,
} from "./types";

/** Props for {@link Toolbar}. */
export interface ToolbarProps {
  /** App name shown in the top-left corner. */
  appName: string;
  catalogue: Catalogue;
  snapshot: Snapshot;
  photoCount: number;
  busy: boolean;
  outputFormat: OutputSlug;
  logOpen: boolean;
  onOutputFormat: (format: OutputSlug) => void;
  /** Apply a patch; `reroll` rebuilds the grid (page, margin, gap and PPI changes do). */
  onOptions: (patch: Partial<Options>, reroll: boolean) => void;
  onNewLayout: () => void;
  onShuffle: () => void;
  onPickPhotos: () => void;
  onExport: () => void;
  onUsePreset: () => void;
  onToggleLog: () => void;
}

/** The app mark: four photos on an accent tile, matching the favicon. */
function BrandMark() {
  return (
    <svg className="pc-brand-mark" viewBox="0 0 24 24" aria-hidden>
      <rect x="1" y="1" width="22" height="22" rx="5" fill="#00a8ff" />
      <rect x="5" y="5" width="7" height="8" rx="1" fill="#0c1317" />
      <rect x="14" y="5" width="5" height="4" rx="1" fill="#0c1317" />
      <rect x="14" y="11" width="5" height="8" rx="1" fill="#0c1317" />
      <rect x="5" y="15" width="7" height="4" rx="1" fill="#0c1317" />
    </svg>
  );
}

/**
 * A number input that only commits a valid, clamped value (on blur or Enter).
 *
 * Typing "3" on the way to "300" must not reroll the grid three times, and an empty box must not
 * send `NaN` to the engine.
 */
function NumberField(props: {
  label: string;
  value: number;
  min: number;
  max: number;
  step?: number;
  suffix?: string;
  disabled?: boolean;
  onCommit: (value: number) => void;
}) {
  const { label, value, min, max, step = 1, disabled, onCommit } = props;
  const id = useId();
  const [text, setText] = useState(String(value));

  // Follow the engine when it changes the value (format switch, preset, layout reroll).
  useEffect(() => setText(String(value)), [value]);

  const commit = () => {
    const parsed = Number(text);
    if (!Number.isFinite(parsed)) {
      setText(String(value));
      return;
    }
    const clamped = Math.min(max, Math.max(min, parsed));
    setText(String(clamped));
    if (clamped !== value) onCommit(clamped);
  };

  return (
    <label className="pc-field" htmlFor={id}>
      <span>{label}</span>
      <input
        id={id}
        type="number"
        value={text}
        min={min}
        max={max}
        step={step}
        disabled={disabled}
        onChange={(event) => setText(event.target.value)}
        onBlur={commit}
        onKeyDown={(event) => {
          if (event.key === "Enter") {
            commit();
            (event.target as HTMLInputElement).blur();
          }
          if (event.key === "Escape") {
            setText(String(value));
            (event.target as HTMLInputElement).blur();
          }
        }}
        title={`${min}–${max}${props.suffix ? ` ${props.suffix}` : ""}`}
      />
    </label>
  );
}

export function Toolbar(props: ToolbarProps) {
  const {
    appName,
    catalogue,
    snapshot,
    photoCount,
    busy,
    outputFormat,
    logOpen,
    onOutputFormat,
    onOptions,
    onNewLayout,
    onShuffle,
    onPickPhotos,
    onExport,
    onUsePreset,
    onToggleLog,
  } = props;

  const hasPhotos = photoCount > 0;
  const [marginMin, marginMax] = catalogue.limits.margin_mm;
  const [gapMin, gapMax] = catalogue.limits.gap_mm;
  const [dpiMin, dpiMax] = catalogue.limits.dpi;

  return (
    <div className="pc-toolbar">
      <div className="pc-brand" title={`${appName} — free photo collage maker`}>
        <BrandMark />
        <span className="pc-brand-name">{appName}</span>
      </div>

      <div className="pc-row">
        <button type="button" className="pc-btn" onClick={onPickPhotos} disabled={busy}>
          Select Photos
        </button>
        <button
          type="button"
          className="pc-btn"
          onClick={onNewLayout}
          disabled={busy || !hasPhotos}
          title="Reroll the grid shape with a fresh random seed"
        >
          New Layout
        </button>
        <button
          type="button"
          className="pc-btn"
          onClick={onShuffle}
          disabled={busy || !hasPhotos}
          title="Keep the grid, move the photos around"
        >
          Shuffle
        </button>
        <span className="pc-chip pc-seed" title="Reproduce this grid by using this seed">
          seed {snapshot.seed || "–"}
        </span>
      </div>

      <div className="pc-field">
        <span>Format</span>
        <select
          value={snapshot.options.format}
          disabled={busy}
          onChange={(event) =>
            onOptions(
              { format: event.target.value as FormatSlug, page_mm: null },
              true,
            )
          }
        >
          {catalogue.formats.map((format) => (
            <option key={format.slug} value={format.slug}>
              {format.label} · {format.portrait_mm[0].toFixed(0)} ×{" "}
              {format.portrait_mm[1].toFixed(0)} mm
            </option>
          ))}
        </select>
      </div>

      <div className="pc-field">
        <span>Orientation</span>
        <select
          value={snapshot.options.orientation}
          disabled={busy}
          onChange={(event) =>
            onOptions(
              { orientation: event.target.value as OrientationSlug, page_mm: null },
              true,
            )
          }
        >
          {catalogue.orientations.map((orientation) => (
            <option key={orientation.slug} value={orientation.slug}>
              {orientation.label}
            </option>
          ))}
        </select>
      </div>

      <div className="pc-field">
        <span>Border</span>
        <select
          value={snapshot.options.border}
          disabled={busy}
          onChange={(event) =>
            onOptions({ border: event.target.value as BorderSlug }, false)
          }
        >
          {catalogue.borders.map((border) => (
            <option key={border.slug} value={border.slug}>
              {border.label}
            </option>
          ))}
        </select>
      </div>

      <NumberField
        label="Margin mm"
        value={snapshot.options.margin_mm}
        min={marginMin}
        max={marginMax}
        suffix="mm"
        disabled={busy}
        onCommit={(value) => onOptions({ margin_mm: value }, true)}
      />
      <NumberField
        label="Gap mm"
        value={snapshot.options.gap_mm}
        min={gapMin}
        max={gapMax}
        step={0.5}
        suffix="mm"
        disabled={busy}
        onCommit={(value) => onOptions({ gap_mm: value }, true)}
      />
      <NumberField
        label="PPI"
        value={snapshot.options.dpi}
        min={dpiMin}
        max={dpiMax}
        step={10}
        suffix="PPI"
        disabled={busy}
        onCommit={(value) => onOptions({ dpi: value }, true)}
      />

      {snapshot.page.free_form && (
        <button
          type="button"
          className="pc-btn"
          onClick={onUsePreset}
          disabled={busy}
          title="Put the paper back to the chosen format without changing the grid"
        >
          Use preset
        </button>
      )}

      <span className="pc-spacer" />

      <div className="pc-field">
        <span>Output</span>
        <select
          value={outputFormat}
          disabled={busy}
          onChange={(event) => onOutputFormat(event.target.value as OutputSlug)}
        >
          {catalogue.outputs.map((output) => (
            <option key={output.slug} value={output.slug}>
              {output.slug.toUpperCase()}
            </option>
          ))}
        </select>
      </div>

      <button
        type="button"
        className="pc-btn"
        onClick={onToggleLog}
        aria-pressed={logOpen}
        title="Show or hide the activity log"
      >
        {logOpen ? "Hide Log" : "Show Log"}
      </button>

      <button
        type="button"
        className="pc-btn pc-btn-primary"
        onClick={onExport}
        disabled={busy || !hasPhotos}
        title="Render the page at the chosen PPI and download it"
      >
        {busy ? "Working…" : "Export…"}
      </button>
    </div>
  );
}
