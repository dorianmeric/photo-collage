/**
 * Pure geometry helpers: hit-testing, canvas↔screen conversions and the affine map used to paint a
 * cell.
 *
 * All rects are in **canvas pixels** unless a name says otherwise. Keeping the maths here (and not
 * inside components) makes it testable and keeps the pointer code readable.
 */

import type { DividerView, PageEdge, Rect, SlotView, Snapshot } from "./types";

/** Clamp `value` into `[min, max]`. */
export function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

/** True when `(x, y)` is inside `rect` (edges inclusive). */
export function pointInRect(x: number, y: number, rect: Rect): boolean {
  return x >= rect.x && y >= rect.y && x <= rect.x + rect.w && y <= rect.y + rect.h;
}

/** Grow a rect by `pad` on every side. */
export function expandRect(rect: Rect, pad: number): Rect {
  return {
    x: rect.x - pad,
    y: rect.y - pad,
    w: rect.w + pad * 2,
    h: rect.h + pad * 2,
  };
}

/** Convert a pointer event position to canvas pixels. */
export function canvasPoint(
  clientX: number,
  clientY: number,
  element: { getBoundingClientRect(): DOMRect },
  snapshot: Snapshot,
): { x: number; y: number } {
  const bounds = element.getBoundingClientRect();
  return {
    x: ((clientX - bounds.left) / Math.max(1, bounds.width)) * snapshot.canvas.width,
    y: ((clientY - bounds.top) / Math.max(1, bounds.height)) * snapshot.canvas.height,
  };
}

/** The cell under a canvas point, or `null`. */
export function slotAt(
  snapshot: Snapshot,
  x: number,
  y: number,
): SlotView | null {
  for (const slot of snapshot.slots) {
    if (pointInRect(x, y, slot.rect)) {
      return slot;
    }
  }
  return null;
}

/**
 * The area in which a divider can be grabbed.
 *
 * The real gutter can be zero-width (gap 0), so the hit area is the strip widened to at least
 * `grabPx` across its axis — otherwise a border you can see but not grab would exist.
 */
export function dividerHitRect(divider: DividerView, grabPx: number): Rect {
  if (divider.axis === "vertical") {
    const centre = divider.strip.x + divider.strip.w / 2;
    const width = Math.max(divider.strip.w, grabPx);
    return {
      x: centre - width / 2,
      y: divider.strip.y,
      w: width,
      h: divider.strip.h,
    };
  }
  const centre = divider.strip.y + divider.strip.h / 2;
  const height = Math.max(divider.strip.h, grabPx);
  return {
    x: divider.strip.x,
    y: centre - height / 2,
    w: divider.strip.w,
    h: height,
  };
}

/** The divider under a canvas point, if any. */
export function dividerAt(
  snapshot: Snapshot,
  x: number,
  y: number,
  grabPx: number,
): DividerView | null {
  for (const divider of snapshot.dividers) {
    if (pointInRect(x, y, dividerHitRect(divider, grabPx))) {
      return divider;
    }
  }
  return null;
}

/** Which page edge the pointer is close enough to grab, if any. */
export function pageEdgeAt(
  snapshot: Snapshot,
  x: number,
  y: number,
  grabPx: number,
): PageEdge | null {
  const { width, height } = snapshot.canvas;
  if (x < -grabPx || y < -grabPx || x > width + grabPx || y > height + grabPx) {
    return null;
  }
  const distances: [PageEdge, number][] = [
    ["left", Math.abs(x)],
    ["right", Math.abs(width - x)],
    ["top", Math.abs(y)],
    ["bottom", Math.abs(height - y)],
  ];
  const [edge, distance] = distances.reduce((best, candidate) =>
    candidate[1] < best[1] ? candidate : best,
  );
  return distance <= grabPx ? edge : null;
}

/**
 * The ratio a divider drag implies.
 *
 * The gutter is centred on the pointer (so the border does not jump half a gap when the drag
 * starts) and the result is unclamped: the engine clamps it to 8–92 %.
 */
export function ratioForPointer(
  divider: DividerView,
  gutterPx: number,
  x: number,
  y: number,
): number {
  const vertical = divider.axis === "vertical";
  const along = vertical ? x : y;
  const origin = vertical ? divider.area.x : divider.area.y;
  const length = vertical ? divider.area.w : divider.area.h;
  const available = Math.max(1, length - gutterPx);
  return (along - origin - gutterPx / 2) / available;
}

/** How many millimetres one canvas pixel represents along a page axis. */
export function mmPerPixel(snapshot: Snapshot, axis: "x" | "y"): number {
  const millimetres =
    axis === "x" ? snapshot.page.width_mm : snapshot.page.height_mm;
  const pixels = axis === "x" ? snapshot.canvas.width : snapshot.canvas.height;
  return millimetres / Math.max(1, pixels);
}

/** The band painted along the hovered/dragged page edge. */
export function pageEdgeBand(
  edge: PageEdge,
  snapshot: Snapshot,
  thickness: number,
): Rect {
  const { width, height } = snapshot.canvas;
  const band = Math.max(1, thickness);
  switch (edge) {
    case "left":
      return { x: 0, y: 0, w: band, h: height };
    case "right":
      return { x: width - band, y: 0, w: band, h: height };
    case "top":
      return { x: 0, y: 0, w: width, h: band };
    case "bottom":
      return { x: 0, y: height - band, w: width, h: band };
  }
}

/** The colour a page starts as. */
export function borderColor(border: "white" | "black"): string {
  return border === "black" ? "#000000" : "#ffffff";
}

/** A 2×3 affine matrix mapping source points onto destination points. */
export interface Affine {
  a: number;
  b: number;
  c: number;
  d: number;
  e: number;
  f: number;
}

/**
 * The affine transform that maps triangle `p0,p1,p2` onto `q0,q1,q2`.
 *
 * Each cell is painted by mapping its source UV quad onto the cell rectangle; three corners are
 * enough to determine the transform, and the fourth follows because both quads are parallelograms.
 *
 * Returns `null` for a degenerate triangle (a zero-sized crop), which the caller skips.
 */
export function affineFromTriangles(
  p0: [number, number],
  p1: [number, number],
  p2: [number, number],
  q0: [number, number],
  q1: [number, number],
  q2: [number, number],
): Affine | null {
  const e1x = p1[0] - p0[0];
  const e1y = p1[1] - p0[1];
  const e2x = p2[0] - p0[0];
  const e2y = p2[1] - p0[1];
  const d1x = q1[0] - q0[0];
  const d1y = q1[1] - q0[1];
  const d2x = q2[0] - q0[0];
  const d2y = q2[1] - q0[1];

  const determinant = e1x * e2y - e2x * e1y;
  if (Math.abs(determinant) < 1e-9) {
    return null;
  }
  const a = (d1x * e2y - d2x * e1y) / determinant;
  const c = (d2x * e1x - d1x * e2x) / determinant;
  const b = (d1y * e2y - d2y * e1y) / determinant;
  const d = (d2y * e1x - d1y * e2x) / determinant;
  return {
    a,
    b,
    c,
    d,
    e: q0[0] - a * p0[0] - c * p0[1],
    f: q0[1] - b * p0[0] - d * p0[1],
  };
}

/** Sizes (in CSS pixels) of the hovered-cell button strip. */
export const ICON_STRIP = { size: 26, gap: 6, pad: 4 } as const;

/** Button size used when the strip is driven by a finger instead of a mouse. */
export const ICON_STRIP_TOUCH_SIZE = 34;

/**
 * Where the hovered-cell buttons go: centred on the cell, kept inside the canvas.
 *
 * `cell` and `canvas` are in canvas pixels; `scale` converts to CSS pixels. `size` is the button
 * edge in CSS pixels — touch screens pass a larger one. Mirrors the desktop's `icon_group_rect`,
 * including the clamping that keeps the strip reachable on tiny cells.
 */
export function iconStripRect(
  cell: Rect,
  canvas: { width: number; height: number },
  scale: number,
  size: number = ICON_STRIP.size,
): Rect {
  const { gap, pad } = ICON_STRIP;
  const width = 4 * size + 3 * gap + 2 * pad;
  const height = size + 2 * pad;
  const centreX = (cell.x + cell.w / 2) * scale;
  const centreY = (cell.y + cell.h / 2) * scale;
  const canvasWidth = canvas.width * scale;
  const canvasHeight = canvas.height * scale;
  const x = clamp(centreX - width / 2, 4, Math.max(4, canvasWidth - width - 4));
  const y = clamp(centreY - height / 2, 4, Math.max(4, canvasHeight - height - 4));
  return { x, y, w: width, h: height };
}
