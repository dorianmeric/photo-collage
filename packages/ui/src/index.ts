/**
 * `@photo-collage/ui` — the React editor and its building blocks.
 *
 * The package is engine-agnostic: pass an implementation of {@link Engine}. `apps/web` supplies one
 * backed by the WASM build of `collage-core`; an API-backed engine can be dropped in instead.
 */

export { CollageEditor } from "./CollageEditor";
export type { CollageEditorProps } from "./CollageEditor";
export { CanvasStage } from "./CanvasStage";
export type { CanvasStageProps, Status, StatusKind } from "./CanvasStage";
export { Toolbar } from "./Toolbar";
export type { ToolbarProps } from "./Toolbar";
export { StatusBar } from "./StatusBar";
export type { StatusBarProps, LogEntry } from "./StatusBar";
export { ExportOverlay } from "./ExportOverlay";
export type { ExportOverlayProps } from "./ExportOverlay";
export { SwapIcon, ZoomIcon, MoveIcon, RotateIcon, PlusIcon } from "./icons";
export * from "./geometry";
export type * from "./types";
