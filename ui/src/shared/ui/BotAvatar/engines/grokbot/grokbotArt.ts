import type { GrokbotGaze, GrokbotShape } from "@/shared/api";
import { hashName } from "../../palette";
import rawShapes from "./shapes.json";

export const GROKBOT_SHAPES: readonly GrokbotShape[] = [
  "blob",
  "pebble",
  "squircle",
  "tablet",
  "wedge",
  "hex",
  "cloud",
  "teardrop",
];

export const GROKBOT_GAZES: readonly GrokbotGaze[] = ["up", "left"];

const SHAPE_SET = new Set<string>(GROKBOT_SHAPES);
const GAZE_SET = new Set<string>(GROKBOT_GAZES);

export interface GrokbotPoseArt {
  readonly body: string;
  readonly eyes: readonly [string, string];
}

type GrokbotShapeTable = Record<GrokbotShape, Record<GrokbotGaze, GrokbotPoseArt>>;

export const GROKBOT_ART_TABLE: GrokbotShapeTable = rawShapes as unknown as GrokbotShapeTable;

export function isValidGrokbotShape(value: unknown): value is GrokbotShape {
  return typeof value === "string" && SHAPE_SET.has(value);
}

export function isValidGrokbotGaze(value: unknown): value is GrokbotGaze {
  return typeof value === "string" && GAZE_SET.has(value);
}

// Deterministic silhouette and gaze derived from a Bot's name on hash bands
// independent of `botColour()`, so colour, shape, and gaze vary independently.
export function grokbotShapeForName(name: string): GrokbotShape {
  const index = (hashName(name) >>> 8) % GROKBOT_SHAPES.length;
  return GROKBOT_SHAPES[index] ?? "blob";
}

export function grokbotGazeForName(name: string): GrokbotGaze {
  const index = (hashName(name) >>> 16) % GROKBOT_GAZES.length;
  return GROKBOT_GAZES[index] ?? "up";
}

function randomIndex(length: number): number {
  if (typeof crypto !== "undefined" && typeof crypto.getRandomValues === "function") {
    const buf = new Uint32Array(1);
    crypto.getRandomValues(buf);
    return (buf[0] ?? 0) % length;
  }
  return Math.floor(Math.random() * length);
}

export function randomGrokbotShape(): GrokbotShape {
  return GROKBOT_SHAPES[randomIndex(GROKBOT_SHAPES.length)] ?? "blob";
}

export function randomGrokbotGaze(): GrokbotGaze {
  return GROKBOT_GAZES[randomIndex(GROKBOT_GAZES.length)] ?? "up";
}

// Picks uniformly among the other 15 (shape, gaze) combinations so Shuffle
// always produces a visible change on every press.
export function nextGrokbotLook(current: { shape: GrokbotShape; gaze: GrokbotGaze }): {
  shape: GrokbotShape;
  gaze: GrokbotGaze;
} {
  const total = GROKBOT_SHAPES.length * GROKBOT_GAZES.length;
  const shapeIndex = GROKBOT_SHAPES.indexOf(current.shape);
  const gazeIndex = GROKBOT_GAZES.indexOf(current.gaze);
  const currentIndex =
    shapeIndex >= 0 && gazeIndex >= 0 ? shapeIndex * GROKBOT_GAZES.length + gazeIndex : -1;
  const pick = randomIndex(total - 1);
  const nextIndex = currentIndex >= 0 && pick >= currentIndex ? pick + 1 : pick;
  const shape = GROKBOT_SHAPES[Math.floor(nextIndex / GROKBOT_GAZES.length)] ?? "blob";
  const gaze = GROKBOT_GAZES[nextIndex % GROKBOT_GAZES.length] ?? "up";
  return { shape, gaze };
}

export interface GrokbotArtOptions {
  /** Vertical bounce offset in 256-unit viewBox space during interactive transitions. */
  hop?: number;
  /** Subtle scale pulse around viewBox center (128, 128) during interactive transitions. */
  scale?: number;
  /** Marks an in-flight interactive transition frame on the root SVG. */
  settling?: boolean;
}

export interface GrokbotArt {
  markup: string;
}

export function grokbotArt(
  shape: GrokbotShape,
  gaze: GrokbotGaze,
  options: GrokbotArtOptions = {},
): GrokbotArt {
  const resolvedShape = isValidGrokbotShape(shape) ? shape : "blob";
  const resolvedGaze = isValidGrokbotGaze(gaze) ? gaze : "up";
  const pose = GROKBOT_ART_TABLE[resolvedShape][resolvedGaze];
  const hop = options.hop ?? 0;
  const scale = options.scale ?? 1;
  const settlingAttr = options.settling ? ` data-grokbot-settling="true"` : "";
  const transformAttr =
    hop !== 0 || scale !== 1
      ? ` transform="translate(128 ${(128 + hop).toFixed(2)}) scale(${scale.toFixed(4)}) translate(-128 -128)"`
      : "";

  return {
    markup: [
      `<svg xmlns="http://www.w3.org/2000/svg" class="bav__grokbot" data-grokbot-shape="${resolvedShape}" data-grokbot-gaze="${resolvedGaze}"${settlingAttr} viewBox="0 0 256 256" aria-hidden="true">`,
      `<g${transformAttr}>`,
      `<path data-grokbot-body d="${pose.body}" fill="var(--bav-fill)" />`,
      `<g data-grokbot-eyes fill="var(--bav-eye)">`,
      `<path d="${pose.eyes[0]}" />`,
      `<path d="${pose.eyes[1]}" />`,
      `</g>`,
      `</g>`,
      `</svg>`,
    ].join(""),
  };
}
