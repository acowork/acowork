/** Virtual-desktop frame metadata from `screenshot_get_frame`. */
export interface MonitorFrame {
  x: number;
  y: number;
  width: number;
  height: number;
  scaleFactor: number;
  /** Absolute filesystem path to the BMP capture. */
  path: string;
}

export interface FramePayload {
  originX: number;
  originY: number;
  width: number;
  height: number;
  monitors: MonitorFrame[];
  /** App highlight color from settings (`--color-accent`). */
  accentColor?: string;
}

export type AnnotTool = "rect" | "arrow" | "text";

export interface RectAnnotation {
  kind: "rect";
  x: number;
  y: number;
  w: number;
  h: number;
  color: string;
  stroke: number;
}

export interface ArrowAnnotation {
  kind: "arrow";
  x1: number;
  y1: number;
  x2: number;
  y2: number;
  color: string;
  stroke: number;
}

export interface TextAnnotation {
  kind: "text";
  x: number;
  y: number;
  text: string;
  color: string;
  /** Font size in CSS px (logical). */
  fontSize: number;
}

export type Annotation = RectAnnotation | ArrowAnnotation | TextAnnotation;

/** Selection rectangle in overlay-local logical coordinates. */
export interface SelectionRect {
  x: number;
  y: number;
  w: number;
  h: number;
}

export const COLOR_PRESETS = [
  "#ff3b30",
  "#ff9500",
  "#ffcc00",
  "#34c759",
  "#007aff",
  "#ffffff",
] as const;

export const STROKE_PRESETS = [2, 4, 6] as const;

export const SCREENSHOT_HOTKEY_HINT = "Alt+S";
