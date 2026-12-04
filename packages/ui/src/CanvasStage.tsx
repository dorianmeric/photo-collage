/**
 * The canvas: paints the page and owns every pointer gesture.
 *
 * Painting is deliberately dumb — the engine hands over cell rectangles and source UV quads, and
 * this component maps the quads onto the rectangles with an affine transform. That is the same
 * mapping the exporter uses, so framing, zoom, pan and rotation look identical on screen and in the
 * downloaded file.
 *
 * Gestures mirror the desktop editor:
 *
 * | where | what happens |
 * | --- | --- |
 * | hover or tap a cell | four buttons appear: swap, zoom, move, rotate |
 * | click ⇄ then a photo | the button stays pressed; the next photo clicked trades places |
 * | press ⇄ and drag onto a photo | the same swap without the second click |
 * | hover a border | it turns light blue; drag to re-flow the two sides |
 * | hover the page edge | the sheet can be dragged into a free-form size |
 * | click a photo | select it (or clear the selection); clicks never swap |
 * | right-click a photo | reset framing / delete |
 * | Delete / Backspace | delete the selected photo |
 * | Escape | cancel the gesture in progress |
 */

import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type PointerEvent as ReactPointerEvent,
} from "react";

import {
  ICON_STRIP,
  ICON_STRIP_TOUCH_SIZE,
  affineFromTriangles,
  borderColor,
  canvasPoint,
  clamp,
  dividerAt,
  dividerHitRect,
  iconStripRect,
  pageEdgeAt,
  pageEdgeBand,
  ratioForPointer,
  slotAt,
} from "./geometry";
import { MoveIcon, PlusIcon, RotateIcon, SwapIcon, ZoomIcon } from "./icons";
import type { DividerView, Engine, PageEdge, Rect, SlotView, Snapshot } from "./types";

/** Severity of a status-bar message. */
export type StatusKind = "info" | "success" | "warning" | "error";

/** One line of feedback for the status bar. */
export interface Status {
  kind: StatusKind;
  text: string;
  hint?: string;
}

/** A swap in flight: from which cell, and onto which cell (if the pointer found one yet). */
interface SwapView {
  source: number;
  target: number | null;
}

/**
 * A press on the page that has not been released yet.
 *
 * Keeping the start point and the time is what separates a click from the release that ends a long
 * press: on a phone the browser finishes a long press with `pointerup` (or `pointercancel`) over the
 * very same cell, and treating that as a click cleared the selection the context menu had just made.
 */
interface Press {
  slot: number;
  x: number;
  y: number;
  at: number;
}

/** How far (CSS px) a "click" may wander before it stops counting as one. */
const CLICK_DRIFT_PX = 8;

/** A press held longer than this is a long press (the platform's own threshold), never a click. */
const LONG_PRESS_MS = 450;

/** What the pointer is over, when nothing is being dragged. */
type Hover =
  | { kind: "slot"; slot: number }
  | { kind: "divider"; path: boolean[]; axis: "vertical" | "horizontal" }
  | { kind: "edge"; edge: PageEdge }
  | null;

/**
 * A gesture in progress.
 *
 * Divider and page drags are handled by the canvas (it holds pointer capture); icon gestures are
 * driven by window listeners so the pointer may leave the button without ending the gesture.
 */
type Gesture =
  | {
      kind: "divider";
      path: boolean[];
      divider: DividerView;
      originalRatio: number;
    }
  | {
      kind: "page";
      edge: PageEdge;
      startWidth: number;
      startHeight: number;
      startFreeForm: boolean;
      startClientX: number;
      startClientY: number;
      /** CSS pixels per millimetre, captured at drag start so the page does not chase itself. */
      cssPerMmX: number;
      cssPerMmY: number;
      moved: boolean;
    }
  | {
      kind: "swap";
      source: number;
      target: number | null;
      /** Where the press started, and whether the pointer left it — a press that never moved is a
       * click, which arms the button instead of dragging. */
      startClientX: number;
      startClientY: number;
      moved: boolean;
    }
  | {
      kind: "zoom";
      slot: number;
      startZoom: number;
      startPan: [number, number];
      startClientX: number;
      startClientY: number;
    }
  | {
      kind: "pan";
      slot: number;
      zoom: number;
      startPan: [number, number];
      startClientX: number;
      startClientY: number;
      slackCss: [number, number];
    };

/** Props for {@link CanvasStage}. */
export interface CanvasStageProps {
  engine: Engine;
  snapshot: Snapshot;
  selected: number | null;
  /** True while photos load or an export renders; all gestures are refused. */
  disabled: boolean;
  /** True while files are dragged over the window (paints the green drop hint). */
  dropping: boolean;
  onSelect: (slot: number | null) => void;
  onRefresh: () => void;
  onStatus: (status: Status) => void;
  onOpenPicker: () => void;
}

function samePath(a: boolean[], b: boolean[]): boolean {
  return a.length === b.length && a.every((step, index) => step === b[index]);
}

/**
 * True when the primary pointer is a finger (no hover, no precise cursor).
 *
 * Touch screens get the button strip from the *selection* and larger buttons; a mouse keeps the
 * hover-driven strip it has always had. Re-evaluated when the browser reports a change, so a
 * tablet switching between a finger and its trackpad behaves like the device in use.
 */
function useCoarsePointer(): boolean {
  const query = "(pointer: coarse)";
  const [coarse, setCoarse] = useState(
    () => typeof window !== "undefined" && window.matchMedia?.(query).matches === true,
  );
  useEffect(() => {
    const media = window.matchMedia?.(query);
    if (!media) return;
    const update = () => setCoarse(media.matches);
    update();
    media.addEventListener("change", update);
    return () => media.removeEventListener("change", update);
  }, []);
  return coarse;
}

/** True when two hover targets are the same, so pointer moves inside one cell stay free of renders. */
function sameHover(a: Hover, b: Hover): boolean {
  if (a === null || b === null) return a === b;
  if (a.kind !== b.kind) return false;
  if (a.kind === "slot" && b.kind === "slot") return a.slot === b.slot;
  if (a.kind === "divider" && b.kind === "divider") {
    return a.axis === b.axis && samePath(a.path, b.path);
  }
  if (a.kind === "edge" && b.kind === "edge") return a.edge === b.edge;
  return false;
}

/** The photo a cell shows, including an uncommitted swap preview. */
function previewPhoto(slot: SlotView, snapshot: Snapshot, swap: SwapView | null): number {
  if (!swap || swap.target === null) return slot.photo;
  if (slot.slot === swap.source) {
    return snapshot.slots[swap.target]?.photo ?? slot.photo;
  }
  if (slot.slot === swap.target) {
    return snapshot.slots[swap.source]?.photo ?? slot.photo;
  }
  return slot.photo;
}

/** What the paint should show as an in-flight swap: an actual drag, or the preview under the
 * pointer while the button is armed. */
function swapView(gesture: Gesture | null, pendingSwap: number | null, hover: Hover): SwapView | null {
  if (gesture?.kind === "swap") return { source: gesture.source, target: gesture.target };
  if (pendingSwap === null) return null;
  return {
    source: pendingSwap,
    target: hover?.kind === "slot" && hover.slot !== pendingSwap ? hover.slot : null,
  };
}

/** The source UV quad for the photo a cell previews. */
function quadFor(
  engine: Engine,
  slot: SlotView,
  snapshot: Snapshot,
  photoIndex: number,
): [number, number][] {
  if (photoIndex === slot.photo) return slot.quad;
  const photo = snapshot.photos[photoIndex];
  if (!photo) return slot.quad;
  const slotAspect = slot.rect.w / Math.max(1, slot.rect.h);
  return engine.cropQuad(
    photo.aspect,
    slotAspect,
    slot.crop.zoom,
    slot.crop.pan[0],
    slot.crop.pan[1],
    photo.rotation,
  );
}

/** Width and height of a decoded preview, whatever `CanvasImageSource` flavour it is. */
function sourceSize(image: CanvasImageSource): [number, number] {
  if (image instanceof ImageBitmap) return [image.width, image.height];
  if (image instanceof HTMLImageElement) {
    return [image.naturalWidth, image.naturalHeight];
  }
  const sized = image as unknown as { width?: number; height?: number };
  return [sized.width ?? 0, sized.height ?? 0];
}

export function CanvasStage(props: CanvasStageProps) {
  const {
    engine,
    snapshot,
    selected,
    disabled,
    dropping,
    onSelect,
    onRefresh,
    onStatus,
    onOpenPicker,
  } = props;

  const canvasRef = useRef<HTMLCanvasElement>(null);
  const frameRef = useRef<HTMLDivElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const snapshotRef = useRef(snapshot);
  snapshotRef.current = snapshot;
  const press = useRef<Press | null>(null);

  const [hover, setHover] = useState<Hover>(null);
  const [gesture, setGesture] = useState<Gesture | null>(null);
  /** An armed swap: the ⇄ button was clicked, so the next cell clicked trades places with it.
   * Held separately from {@link Gesture} because it outlives the press — the pointer is free to
   * travel to another photo while the button stays pressed. */
  const [pendingSwap, setPendingSwap] = useState<number | null>(null);
  const [menu, setMenu] = useState<{ x: number; y: number; slot: number } | null>(null);
  const [frame, setFrame] = useState({ width: 0, height: 0 });
  const coarse = useCoarsePointer();
  const iconSize = coarse ? ICON_STRIP_TOUCH_SIZE : ICON_STRIP.size;

  /** Update the hover target only when it actually changed (avoids repainting on every move). */
  const updateHover = useCallback((next: Hover) => {
    setHover((previous) => (sameHover(previous, next) ? previous : next));
  }, []);

  // The page is drawn at the largest size that fits the stage. The canvas itself has to be sized
  // from the available frame: `max-width`/`max-height` alone never upscale a canvas, which used to
  // leave the page at its backing-store size in the middle of a large window.
  useEffect(() => {
    const frame = frameRef.current;
    if (!frame) return;
    const measure = () =>
      setFrame((previous) => {
        const width = frame.clientWidth;
        const height = frame.clientHeight;
        return previous.width === width && previous.height === height
          ? previous
          : { width, height };
      });
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(frame);
    return () => observer.disconnect();
  }, []);

  const pageAspect = snapshot.canvas.width / Math.max(1, snapshot.canvas.height);
  const fitted = useMemo(() => {
    if (frame.width < 2 || frame.height < 2) return { width: 0, height: 0 };
    let width = frame.width;
    let height = width / pageAspect;
    if (height > frame.height) {
      height = frame.height;
      width = height * pageAspect;
    }
    return {
      width: Math.max(1, Math.floor(width)),
      height: Math.max(1, Math.floor(height)),
    };
  }, [frame.width, frame.height, pageAspect]);

  const scale = useMemo(
    () => (fitted.width > 0 ? snapshot.canvas.width / fitted.width : 1),
    [snapshot.canvas.width, fitted.width],
  );

  // ---------------------------------------------------------------- painting

  const paint = useCallback(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const cssWidth = canvas.clientWidth;
    const cssHeight = canvas.clientHeight;
    if (cssWidth < 2 || cssHeight < 2) return;

    const dpr = window.devicePixelRatio || 1;
    const backingWidth = Math.max(1, Math.round(cssWidth * dpr));
    const backingHeight = Math.max(1, Math.round(cssHeight * dpr));
    if (canvas.width !== backingWidth || canvas.height !== backingHeight) {
      canvas.width = backingWidth;
      canvas.height = backingHeight;
    }

    const context = canvas.getContext("2d");
    if (!context) return;
    const sx = backingWidth / snapshot.canvas.width;
    const sy = backingHeight / snapshot.canvas.height;

    context.setTransform(1, 0, 0, 1, 0, 0);
    context.imageSmoothingEnabled = true;
    context.imageSmoothingQuality = "high";
    context.fillStyle = borderColor(snapshot.options.border);
    context.fillRect(0, 0, backingWidth, backingHeight);

    const swap = swapView(gesture, pendingSwap, hover);
    for (const slot of snapshot.slots) {
      const photoIndex = previewPhoto(slot, snapshot, swap);
      const left = Math.round(slot.rect.x * sx);
      const top = Math.round(slot.rect.y * sy);
      const right = Math.round((slot.rect.x + slot.rect.w) * sx);
      const bottom = Math.round((slot.rect.y + slot.rect.h) * sy);
      const width = Math.max(1, right - left);
      const height = Math.max(1, bottom - top);

      context.save();
      context.beginPath();
      context.rect(left, top, width, height);
      context.clip();

      const image = engine.photoImage(photoIndex);
      if (image) {
        const [sourceWidth, sourceHeight] = sourceSize(image);
        if (sourceWidth > 0 && sourceHeight > 0) {
          const quad = quadFor(engine, slot, snapshot, photoIndex);
          const source = quad.map(
            ([u, v]) => [u * sourceWidth, v * sourceHeight] as [number, number],
          );
          const destination: [number, number][] = [
            [left, top],
            [right, top],
            [right, bottom],
            [left, bottom],
          ];
          const transform = affineFromTriangles(
            source[0],
            source[1],
            source[3],
            destination[0],
            destination[1],
            destination[3],
          );
          if (transform) {
            context.setTransform(
              transform.a,
              transform.b,
              transform.c,
              transform.d,
              transform.e,
              transform.f,
            );
            context.drawImage(image, 0, 0);
          }
        }
      }
      context.restore();
    }

    // The cell a swap would drop onto, and the selected cell, get an outline.
    const outline = (rect: Rect, colour: string, thickness: number) => {
      context.setTransform(1, 0, 0, 1, 0, 0);
      context.lineWidth = Math.max(1, thickness);
      context.strokeStyle = colour;
      context.strokeRect(
        rect.x * sx + context.lineWidth / 2,
        rect.y * sy + context.lineWidth / 2,
        rect.w * sx - context.lineWidth,
        rect.h * sy - context.lineWidth,
      );
    };
    if (swap) {
      const source = snapshot.slots[swap.source];
      if (source) outline(source.rect, "#50dc82", 2 * dpr);
    }
    if (swap && swap.target !== null) {
      const target = snapshot.slots[swap.target];
      if (target) outline(target.rect, "#50dc82", 3 * dpr);
    }
    if (selected !== null && !swap) {
      const slot = snapshot.slots[selected];
      if (slot) outline(slot.rect, "#00a8ff", 2 * dpr);
    }

    // Border highlight: the real gutter when it has thickness, otherwise the grab band.
    //
    // The divider is looked up in the *current* snapshot by its path, not taken from the gesture:
    // the gesture remembers where the border was when the drag started, so painting from it left the
    // blue band behind while the gutter (painted with the cells) moved with the pointer.
    const liveDivider = (path: boolean[]) =>
      snapshot.dividers.find((divider) => samePath(divider.path, path));
    const dividerTarget =
      gesture?.kind === "divider"
        ? (liveDivider(gesture.path) ?? gesture.divider)
        : hover?.kind === "divider"
          ? liveDivider(hover.path)
          : undefined;
    if (dividerTarget) {
      const strip = dividerTarget.strip;
      const hasThickness = strip.w >= 1 && strip.h >= 1;
      const band = hasThickness ? strip : dividerHitRect(dividerTarget, 5 * scale);
      context.setTransform(1, 0, 0, 1, 0, 0);
      context.fillStyle = gesture?.kind === "divider" ? "#4696ff" : "#8cc8ff";
      context.fillRect(
        band.x * sx,
        band.y * sy,
        Math.max(1, band.w * sx),
        Math.max(1, band.h * sy),
      );
    }

    // Page-edge highlight.
    const edgeTarget =
      gesture?.kind === "page" ? gesture.edge : hover?.kind === "edge" ? hover.edge : null;
    if (edgeTarget) {
      const band = pageEdgeBand(edgeTarget, snapshot, 4 * scale);
      context.setTransform(1, 0, 0, 1, 0, 0);
      context.fillStyle = gesture?.kind === "page" ? "#4696ff" : "#8cc8ff";
      context.fillRect(
        band.x * sx,
        band.y * sy,
        Math.max(1, band.w * sx),
        Math.max(1, band.h * sy),
      );
    }
  }, [
    engine,
    snapshot,
    selected,
    hover,
    gesture,
    pendingSwap,
    scale,
    fitted.width,
    fitted.height,
    engine.photosVersion,
  ]);

  useLayoutEffect(() => {
    const frame = requestAnimationFrame(paint);
    return () => cancelAnimationFrame(frame);
  }, [paint]);

  // ---------------------------------------------------------------- helpers

  const point = useCallback(
    (event: { clientX: number; clientY: number }) => {
      const canvas = canvasRef.current;
      if (!canvas) return { x: 0, y: 0 };
      return canvasPoint(event.clientX, event.clientY, canvas, snapshotRef.current);
    },
    [],
  );

  const capture = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    try {
      event.currentTarget.setPointerCapture(event.pointerId);
    } catch {
      // Pointer capture is best effort: the drag is also tracked through window listeners below.
    }
  };

  /** Trade the photos of two cells and say so once, whatever started the swap. */
  const commitSwap = useCallback(
    (source: number, target: number) => {
      engine.swap(source, target);
      setPendingSwap(null);
      onRefresh();
      onStatus({
        kind: "success",
        text: `Swapped cells ${source + 1} and ${target + 1}.`,
      });
    },
    [engine, onRefresh, onStatus],
  );

  // An armed swap belongs to one photo list: new photos, a disabled editor or an Escape key all
  // put it back to rest, so a stale cell index can never move the wrong photo.
  const slotsSeen = useRef(snapshot.slots.length);
  useEffect(() => {
    const count = snapshot.slots.length;
    const photoListChanged = count !== slotsSeen.current;
    slotsSeen.current = count;
    if (pendingSwap === null) return;
    if (photoListChanged || disabled) {
      setPendingSwap(null);
      return;
    }
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      setPendingSwap(null);
      onStatus({ kind: "info", text: "Swap cancelled — nothing was moved." });
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [pendingSwap, disabled, snapshot.slots.length, onStatus]);

  /** How much slack (in CSS px) a cell's framing has on each axis at its current zoom. */
  const slackCss = useCallback(
    (slot: SlotView): [number, number] => {
      const photo = snapshot.photos[slot.photo];
      if (!photo) return [0, 0];
      const oriented = slot.rotation % 2 === 1 ? 1 / photo.aspect : photo.aspect;
      const slotAspect = slot.rect.w / Math.max(1, slot.rect.h);
      const fitU = oriented > slotAspect ? slotAspect / oriented : 1;
      const fitV = oriented > slotAspect ? 1 : oriented / slotAspect;
      const zoom = clamp(slot.crop.zoom, 1, 8);
      const cssScale = 1 / scale;
      return [
        (1 - clamp(fitU / zoom, 0.01, 1)) * slot.rect.w * cssScale,
        (1 - clamp(fitV / zoom, 0.01, 1)) * slot.rect.h * cssScale,
      ];
    },
    [snapshot, scale],
  );

  // ---------------------------------------------------------------- divider + page drags

  const updatePageDrag = useCallback(
    (event: { clientX: number; clientY: number }, state: Extract<Gesture, { kind: "page" }>) => {
      const dx = event.clientX - state.startClientX;
      const dy = event.clientY - state.startClientY;
      if (Math.abs(dx) < 2 && Math.abs(dy) < 2) return;

      let width = state.startWidth;
      let height = state.startHeight;
      if (state.edge === "left") width = state.startWidth - dx / state.cssPerMmX;
      if (state.edge === "right") width = state.startWidth + dx / state.cssPerMmX;
      if (state.edge === "top") height = state.startHeight - dy / state.cssPerMmY;
      if (state.edge === "bottom") height = state.startHeight + dy / state.cssPerMmY;

      engine.setPageMm(width, height);
      onRefresh();
      setGesture({ ...state, moved: true });
    },
    [engine, onRefresh],
  );

  // Divider and page drags are tracked on the window, not the canvas: the pointer leaves the sheet
  // as soon as the page grows or the border moves far, and pointer capture is not guaranteed in
  // every browser/embedding.
  useEffect(() => {
    if (!gesture || (gesture.kind !== "divider" && gesture.kind !== "page")) return;
    const active = gesture;

    const onMove = (event: PointerEvent) => {
      if (active.kind === "divider") {
        const canvas = canvasRef.current;
        if (!canvas) return;
        const position = canvasPoint(
          event.clientX,
          event.clientY,
          canvas,
          snapshotRef.current,
        );
        engine.setDividerRatio(
          active.path,
          ratioForPointer(active.divider, snapshotRef.current.gutter_px, position.x, position.y),
        );
        onRefresh();
        return;
      }
      updatePageDrag(event, active);
    };

    const onUp = () => {
      setGesture(null);
      if (active.kind === "divider") {
        onStatus({
          kind: "success",
          text: "Border moved — the rest of the grid re-flowed to fit.",
        });
      } else if (active.moved) {
        const page = engine.snapshot().page;
        onStatus({
          kind: "success",
          text: `Page resized to ${page.width_mm.toFixed(0)} × ${page.height_mm.toFixed(0)} mm.`,
          hint: "Use preset puts the paper back to the chosen format; the grid keeps its photos.",
        });
      }
    };

    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      if (active.kind === "divider") {
        engine.setDividerRatio(active.path, active.originalRatio);
      } else if (active.startFreeForm) {
        engine.setPageMm(active.startWidth, active.startHeight);
      } else {
        engine.usePreset();
      }
      setGesture(null);
      onRefresh();
      onStatus({
        kind: "info",
        text: "Gesture cancelled — the collage was left as it was.",
      });
    };

    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onUp);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onUp);
      window.removeEventListener("keydown", onKey);
    };
  }, [gesture, engine, onRefresh, onStatus, updatePageDrag]);

  /** Close the context menu and put the framing back to centred for its cell. */
  const resetMenuSlot = useCallback(
    (slot: number) => {
      engine.resetCrop(slot);
      setMenu(null);
      onRefresh();
      onStatus({ kind: "info", text: "Zoom and pan reset to centred." });
    },
    [engine, onRefresh, onStatus],
  );

  /** Close the context menu and prune its cell out of the grid. */
  const deleteMenuSlot = useCallback(
    (slot: number) => {
      engine.removeSlot(slot);
      setMenu(null);
      onSelect(null);
      onRefresh();
      onStatus({ kind: "success", text: "Photo removed — its neighbour took the space." });
    },
    [engine, onSelect, onRefresh, onStatus],
  );

  const onPointerDown = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    if (disabled || event.button !== 0) return;
    const canvas = canvasRef.current;
    const position = point(event);
    const grab = 5 * scale;

    // An armed swap takes the press: the cell clicked trades places with its source, and clicking
    // the source cell itself puts the button back. Borders and the page edge keep their gestures.
    if (pendingSwap !== null) {
      const clicked = slotAt(snapshot, position.x, position.y);
      if (clicked && clicked.slot !== pendingSwap) {
        event.preventDefault();
        press.current = null;
        commitSwap(pendingSwap, clicked.slot);
        return;
      }
      if (clicked) setPendingSwap(null);
    }

    const divider = dividerAt(snapshot, position.x, position.y, grab);
    if (divider) {
      event.preventDefault();
      capture(event);
      setGesture({
        kind: "divider",
        path: divider.path,
        divider,
        originalRatio: divider.ratio,
      });
      return;
    }

    const edge = pageEdgeAt(snapshot, position.x, position.y, 7 * scale);
    if (edge) {
      event.preventDefault();
      capture(event);
      const bounds = canvas?.getBoundingClientRect();
      setGesture({
        kind: "page",
        edge,
        startWidth: snapshot.page.width_mm,
        startHeight: snapshot.page.height_mm,
        startFreeForm: snapshot.page.free_form,
        startClientX: event.clientX,
        startClientY: event.clientY,
        cssPerMmX: Math.max(0.001, (bounds?.width ?? 1) / snapshot.page.width_mm),
        cssPerMmY: Math.max(0.001, (bounds?.height ?? 1) / snapshot.page.height_mm),
        moved: false,
      });
      return;
    }

    const slot = slotAt(snapshot, position.x, position.y);
    press.current = slot
      ? { slot: slot.slot, x: event.clientX, y: event.clientY, at: performance.now() }
      : null;
    setMenu(null);
    if (!slot) {
      // Pressing the page around the cells drops the armed swap too, like any other toggle.
      setPendingSwap(null);
      onSelect(null);
    }
  };

  const onPointerMove = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    if (disabled) return;
    // Drags are handled by the window listeners; this only updates hover feedback.
    if (gesture) return;

    const position = point(event);
    const grab = 5 * scale;
    const divider = dividerAt(snapshot, position.x, position.y, grab);
    if (divider) {
      updateHover({ kind: "divider", path: divider.path, axis: divider.axis });
      return;
    }
    const edge = pageEdgeAt(snapshot, position.x, position.y, 7 * scale);
    if (edge) {
      updateHover({ kind: "edge", edge });
      return;
    }
    const slot = slotAt(snapshot, position.x, position.y);
    updateHover(slot ? { kind: "slot", slot: slot.slot } : null);
  };

  const onPointerUp = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    // Divider/page releases are handled by the window listener above.
    if (gesture) return;

    const started = press.current;
    press.current = null;
    if (!started) return;
    // Everything below refuses to treat a release as a click. A phone ends a long press with a
    // release over the same cell: without these guards it read as "click the selected photo", which
    // cleared the selection the context menu had just made — and left the menu fighting the click.
    if (menu) return;
    // A mouse click is quick and deliberate; a finger is not, and the long press belongs to the
    // context menu. Only the touch paths need the held-too-long guard.
    if (event.pointerType !== "mouse" && performance.now() - started.at > LONG_PRESS_MS) return;
    if (Math.hypot(event.clientX - started.x, event.clientY - started.y) > CLICK_DRIFT_PX) return;

    const position = point(event);
    const slot = slotAt(snapshot, position.x, position.y);
    if (!slot || slot.slot !== started.slot) return;
    // A click only ever selects: swapping is the ⇄ button's job (armed by a click or dragged onto
    // another photo), so a click sequence can never move a photo by accident. Clicking the selected
    // cell again clears the selection.
    onSelect(selected === started.slot ? null : started.slot);
  };

  /** A cancelled pointer (the browser took the touch for its own gesture) is never a click. */
  const onPointerCancel = () => {
    press.current = null;
  };

  // ---------------------------------------------------------------- icon gestures

  const beginIconGesture = (
    event: ReactPointerEvent<HTMLButtonElement>,
    slot: SlotView,
    kind: "swap" | "zoom" | "pan",
  ) => {
    event.preventDefault();
    event.stopPropagation();
    onSelect(slot.slot);
    if (kind === "swap") {
      setGesture({
        kind: "swap",
        source: slot.slot,
        target: null,
        startClientX: event.clientX,
        startClientY: event.clientY,
        moved: false,
      });
    } else if (kind === "zoom") {
      setPendingSwap(null);
      setGesture({
        kind: "zoom",
        slot: slot.slot,
        startZoom: slot.crop.zoom,
        startPan: slot.crop.pan,
        startClientX: event.clientX,
        startClientY: event.clientY,
      });
    } else {
      setPendingSwap(null);
      setGesture({
        kind: "pan",
        slot: slot.slot,
        zoom: slot.crop.zoom,
        startPan: slot.crop.pan,
        startClientX: event.clientX,
        startClientY: event.clientY,
        slackCss: slackCss(slot),
      });
    }
  };

  useEffect(() => {
    if (!gesture || gesture.kind === "divider" || gesture.kind === "page") return;

    const onMove = (event: PointerEvent) => {
      if (gesture.kind === "swap") {
        // The press becomes a drag as soon as the pointer walks off the button; a press that never
        // moved is a click, which arms the button for a second click instead.
        const moved =
          gesture.moved ||
          Math.abs(event.clientX - gesture.startClientX) > 3 ||
          Math.abs(event.clientY - gesture.startClientY) > 3;
        const canvas = canvasRef.current;
        if (!canvas) return;
        const position = canvasPoint(event.clientX, event.clientY, canvas, snapshotRef.current);
        const slot = slotAt(snapshotRef.current, position.x, position.y);
        const target = slot && slot.slot !== gesture.source ? slot.slot : null;
        if (target !== gesture.target || moved !== gesture.moved) {
          setGesture({ ...gesture, target, moved });
        }
        return;
      }
      if (gesture.kind === "zoom") {
        const travel =
          (event.clientX - gesture.startClientX - (event.clientY - gesture.startClientY)) /
          Math.SQRT2;
        const zoom = gesture.startZoom * Math.pow(2, travel / 180);
        engine.setCrop(gesture.slot, zoom, gesture.startPan[0], gesture.startPan[1]);
        onRefresh();
        return;
      }
      // Pan: drag the photo, which means moving the crop window the other way.
      const dx = event.clientX - gesture.startClientX;
      const dy = event.clientY - gesture.startClientY;
      const [slackX, slackY] = gesture.slackCss;
      const panX =
        slackX > 1 ? clamp(gesture.startPan[0] - dx / slackX, 0, 1) : gesture.startPan[0];
      const panY =
        slackY > 1 ? clamp(gesture.startPan[1] - dy / slackY, 0, 1) : gesture.startPan[1];
      engine.setCrop(gesture.slot, gesture.zoom, panX, panY);
      onRefresh();
    };

    const onUp = () => {
      if (gesture.kind === "swap") {
        if (gesture.target !== null) {
          commitSwap(gesture.source, gesture.target);
          setGesture(null);
          return;
        }
        if (!gesture.moved) {
          // Clicked, not dragged: toggle the button so the next photo clicked trades places.
          const source = gesture.source;
          const arming = pendingSwap !== source;
          setPendingSwap(arming ? source : null);
          setGesture(null);
          onStatus(
            arming
              ? {
                  kind: "info",
                  text: `Cell ${source + 1} is armed — click another photo to swap them.`,
                  hint: "Escape or clicking the same photo cancels.",
                }
              : { kind: "info", text: "Swap cancelled — nothing was moved." },
          );
          return;
        }
        onStatus({
          kind: "info",
          text: "Drag cancelled — drop a photo onto a different photo to swap them.",
        });
      } else if (gesture.kind === "zoom") {
        const crop = snapshotRef.current.slots[gesture.slot]?.crop;
        onStatus({
          kind: "success",
          text: crop ? `Zoom ${crop.zoom.toFixed(2)}×.` : "Zoom applied.",
        });
      } else {
        onStatus({ kind: "success", text: "Photo moved inside its frame." });
      }
      setGesture(null);
    };

    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      setGesture(null);
      onRefresh();
      onStatus({ kind: "info", text: "Gesture cancelled." });
    };

    // A finger can be taken away mid-drag (the browser starts scrolling, an app switch, a call).
    // Ending the gesture here keeps the strip and the cursor from staying armed for a pointer that
    // no longer exists — and keeps whatever framing the drag already applied.
    const onCancel = () => {
      setGesture(null);
      onStatus({ kind: "info", text: "Gesture interrupted — the change so far was kept." });
    };

    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onCancel);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onCancel);
      window.removeEventListener("keydown", onKey);
    };
  }, [gesture, engine, onRefresh, onStatus, commitSwap, pendingSwap]);

  // ---------------------------------------------------------------- keyboard + menu

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable)
      ) {
        return;
      }
      // An export in progress owns the session: mutating it now would export the page the user is
      // no longer looking at, and the worker's photo list would change under it.
      if (disabled) return;
      if (
        (event.key === "Delete" || event.key === "Backspace") &&
        selected !== null &&
        snapshot.slots.length > 1
      ) {
        event.preventDefault();
        engine.removeSlot(selected);
        onSelect(null);
        onRefresh();
        onStatus({
          kind: "success",
          text: "Photo removed — its neighbour took the space.",
        });
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [disabled, selected, snapshot.slots.length, engine, onSelect, onRefresh, onStatus]);

  useEffect(() => {
    if (!menu) return;
    const close = (event: PointerEvent) => {
      // A press *inside* the menu belongs to the item under it: closing on pointerdown would unmount
      // the button before the click that runs the action is dispatched, so the menu vanished and the
      // action never happened (every tap on a phone, and a click with a mouse too).
      if (event.target instanceof Node && menuRef.current?.contains(event.target)) return;
      setMenu(null);
    };
    window.addEventListener("pointerdown", close);
    return () => window.removeEventListener("pointerdown", close);
  }, [menu]);

  // A long press near the edge of a phone screen would otherwise push "Delete photo" off the
  // bottom-right corner, where it cannot be tapped at all. Keep the whole menu in view instead.
  useLayoutEffect(() => {
    const element = menuRef.current;
    if (!menu || !element) return;
    const rect = element.getBoundingClientRect();
    const x = Math.max(8, Math.min(menu.x, window.innerWidth - rect.width - 8));
    const y = Math.max(8, Math.min(menu.y, window.innerHeight - rect.height - 8));
    if (x !== menu.x || y !== menu.y) setMenu({ ...menu, x, y });
  }, [menu]);

  /**
   * Open the context menu for a cell.
   *
   * # What it does
   * Selects the cell and anchors the menu at the pointer. Opening a menu ends whatever gesture was
   * running: on a phone the long press often starts on one of the cell's own buttons, and a gesture
   * left running under the menu would keep moving the photo behind it.
   *
   * # How to use
   * Called from the canvas's `contextmenu` handler (cell under the pointer) and from the icon
   * strip's (the pressed cell, which is what a finger usually lands on).
   */
  const openMenu = (
    slot: number | null,
    event: { clientX: number; clientY: number },
  ) => {
    // The press that opened this menu is not a click: its release must not run the cell click logic
    // and undo the selection the menu just made.
    press.current = null;
    // An armed swap would swallow the press that picks a menu item, and the strip stays hidden while
    // the menu is open.
    setPendingSwap(null);
    setGesture(null);
    if (slot === null) {
      setMenu(null);
      return;
    }
    onSelect(slot);
    setMenu({ x: event.clientX, y: event.clientY, slot });
  };

  const onContextMenu = (event: ReactPointerEvent<HTMLCanvasElement> | React.MouseEvent) => {
    event.preventDefault();
    const position = point(event);
    const slot = slotAt(snapshot, position.x, position.y);
    openMenu(slot ? slot.slot : null, event);
  };

  // ---------------------------------------------------------------- render

  // Which cell's buttons to show. An armed swap wins (the pressed button stays where it was clicked,
  // so the user can see it while reaching for the second photo), then a gesture in progress (so the
  // buttons stay put while a button is dragged). Then the input decides: a mouse gets the hovered
  // cell and falls back to the selected one, while a finger (no hover) gets the selected cell — that
  // tap is the only way to reach the toolbar on a phone.
  const gestureSlot =
    gesture?.kind === "swap"
      ? snapshot.slots[gesture.source]
      : gesture?.kind === "zoom" || gesture?.kind === "pan"
        ? snapshot.slots[gesture.slot]
        : undefined;
  const pendingSlot = pendingSwap !== null ? snapshot.slots[pendingSwap] : undefined;
  const hoverSlot = hover?.kind === "slot" ? snapshot.slots[hover.slot] : undefined;
  const selectedSlot = selected !== null ? snapshot.slots[selected] : undefined;
  const stripSlot =
    pendingSlot ??
    gestureSlot ??
    (coarse ? (selectedSlot ?? hoverSlot) : (hoverSlot ?? selectedSlot)) ??
    null;
  const swapArmed = pendingSwap !== null && pendingSlot !== undefined;

  let stripStyle: (CSSProperties & Record<`--pc-${string}`, string | number>) | undefined;
  if (stripSlot && !disabled) {
    const bounds = canvasRef.current?.getBoundingClientRect();
    if (bounds) {
      const cssScale = bounds.width / snapshot.canvas.width;
      const strip = iconStripRect(stripSlot.rect, snapshot.canvas, cssScale, iconSize);
      stripStyle = {
        position: "fixed",
        left: bounds.left + strip.x,
        top: bounds.top + strip.y,
        width: strip.w,
        height: strip.h,
        "--pc-icon-size": `${iconSize}px`,
      };
    }
  }

  let cursor: string | undefined;
  if (gesture?.kind === "divider") {
    cursor = gesture.divider.axis === "vertical" ? "col-resize" : "row-resize";
  } else if (gesture?.kind === "page") {
    cursor =
      gesture.edge === "left" || gesture.edge === "right" ? "col-resize" : "row-resize";
  } else if (gesture) {
    cursor = "grabbing";
  } else if (hover?.kind === "divider") {
    cursor = hover.axis === "vertical" ? "col-resize" : "row-resize";
  } else if (hover?.kind === "edge") {
    cursor = hover.edge === "left" || hover.edge === "right" ? "col-resize" : "row-resize";
  } else if (swapArmed && hover?.kind === "slot" && hover.slot !== pendingSwap) {
    // The armed swap turns the pointer into a "drop here" cue over the photo to trade with.
    cursor = "copy";
  }

  const caption =
    gesture?.kind === "zoom"
      ? "Drag up or right to zoom in — down or left to zoom out"
      : gesture?.kind === "pan"
        ? "Drag to move the photo inside its frame"
        : gesture?.kind === "swap"
          ? "Drop on another photo to swap"
          : swapArmed
            ? "Click another photo to swap with this one"
            : hover?.kind === "divider"
              ? "Drag to move this border"
              : hover?.kind === "edge"
                ? "Drag to resize the page"
                : null;

  return (
    <div
      className={`pc-stage ${dropping ? "pc-dropping" : ""}`}
      // Leaving the whole stage hides the hover UI; moving onto the icon strip (a child of the
      // stage, drawn above the canvas) must not, or the strip would flicker on and off forever.
      onPointerLeave={() => {
        if (!gesture) updateHover(null);
      }}
    >
      <div className="pc-page" ref={frameRef}>
        <canvas
          ref={canvasRef}
          className={`pc-canvas ${gesture ? "is-grabbing" : ""}`}
          style={{
            cursor,
            width: fitted.width > 0 ? fitted.width : undefined,
            height: fitted.height > 0 ? fitted.height : undefined,
          }}
          onPointerDown={onPointerDown}
          onPointerMove={onPointerMove}
          onPointerUp={onPointerUp}
          onPointerCancel={onPointerCancel}
          onContextMenu={onContextMenu}
          aria-label="Collage page"
          role="img"
        />

        {stripSlot && stripStyle && !menu && (
          <div
            className={`pc-icon-strip ${swapArmed ? "is-armed" : ""}`}
            style={stripStyle}
            onPointerDown={(event) => event.stopPropagation()}
            onContextMenu={(event) => {
              // A finger long-presses the middle of a photo — exactly where these buttons sit — so the
              // menu has to be reachable from here too, not only from the bare canvas.
              event.preventDefault();
              event.stopPropagation();
              openMenu(stripSlot.slot, event);
            }}
          >
            <button
              type="button"
              className="pc-icon-btn pc-icon-btn-swap"
              title="Swap with another photo — click it, then click the other one, or drag onto it"
              aria-label="Swap with another photo"
              aria-pressed={swapArmed || gesture?.kind === "swap"}
              data-active={swapArmed || gesture?.kind === "swap"}
              onPointerDown={(event) => beginIconGesture(event, stripSlot, "swap")}
            >
              <SwapIcon />
            </button>
            <button
              type="button"
              className="pc-icon-btn"
              title="Zoom inside the frame — drag up or right to zoom in, down or left to zoom out"
              aria-label="Zoom inside the frame"
              data-active={gesture?.kind === "zoom"}
              onPointerDown={(event) => beginIconGesture(event, stripSlot, "zoom")}
            >
              <ZoomIcon />
            </button>
            <button
              type="button"
              className="pc-icon-btn"
              title="Move inside the frame"
              aria-label="Move inside the frame"
              data-active={gesture?.kind === "pan"}
              onPointerDown={(event) => beginIconGesture(event, stripSlot, "pan")}
            >
              <MoveIcon />
            </button>
            <button
              type="button"
              className="pc-icon-btn"
              title="Turn 90° clockwise — the angle stays with the photo"
              aria-label="Turn 90 degrees clockwise"
              onClick={() => {
                engine.rotate(stripSlot.slot);
                onRefresh();
                onStatus({
                  kind: "success",
                  text: "Photo turned 90° clockwise — the angle stays with the photo.",
                });
              }}
            >
              <RotateIcon />
            </button>
            {caption && <span className="pc-caption">{caption}</span>}
          </div>
        )}

        {snapshot.slots.length === 0 && (
          <div className="pc-empty">
            <div className="pc-empty-zone">
              <PlusIcon className="pc-empty-plus" />
              <h2>Drop images here</h2>
              <p>
                Add 2–12 photos and a grid appears immediately. Drop files or a folder onto the
                window at any time to add more — nothing already placed is lost.
              </p>
              <button type="button" className="pc-btn pc-btn-primary" onClick={onOpenPicker}>
                Select Photos
              </button>
            </div>
          </div>
        )}
      </div>

      {dropping && <div className="pc-drop-overlay">Drop to add these photos</div>}

      {menu && (
        <div className="pc-menu" ref={menuRef} style={{ left: menu.x, top: menu.y }}>
          {/*
           * Items act on the press, not on `click`. Every other control in this editor works from
           * pointer events, and a phone does not always deliver a `click` for a tap that follows a
           * long press: the menu would close with the action never run. `onClick` stays as the
           * keyboard path (Enter/Space on a focused item); the two cannot both fire because the
           * press already closed the menu.
           */}
          <button
            type="button"
            onPointerDown={(event) => {
              event.preventDefault();
              event.stopPropagation();
              resetMenuSlot(menu.slot);
            }}
            onClick={() => resetMenuSlot(menu.slot)}
          >
            Reset zoom &amp; pan
          </button>
          <button
            type="button"
            className="is-danger"
            disabled={snapshot.slots.length <= 1}
            onPointerDown={(event) => {
              event.preventDefault();
              event.stopPropagation();
              deleteMenuSlot(menu.slot);
            }}
            onClick={() => deleteMenuSlot(menu.slot)}
          >
            Delete photo
          </button>
        </div>
      )}
    </div>
  );
}
