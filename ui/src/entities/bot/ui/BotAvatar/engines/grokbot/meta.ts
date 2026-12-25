import type { GrokbotGaze, GrokbotShape } from "@/shared/api";
import type { MessageKey } from "@/shared/i18n";
import { hashName } from "../../palette";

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

export const GROKBOT_SHAPE_LABEL_KEYS: Record<GrokbotShape, MessageKey> = {
  blob: "bot.picture.grokbot.shape.blob",
  pebble: "bot.picture.grokbot.shape.pebble",
  squircle: "bot.picture.grokbot.shape.squircle",
  tablet: "bot.picture.grokbot.shape.tablet",
  wedge: "bot.picture.grokbot.shape.wedge",
  hex: "bot.picture.grokbot.shape.hex",
  cloud: "bot.picture.grokbot.shape.cloud",
  teardrop: "bot.picture.grokbot.shape.teardrop",
};

export const GROKBOT_GAZE_LABEL_KEYS: Record<GrokbotGaze, MessageKey> = {
  up: "bot.picture.grokbot.gaze.up",
  left: "bot.picture.grokbot.gaze.left",
};

const SHAPE_SET = new Set<string>(GROKBOT_SHAPES);
const GAZE_SET = new Set<string>(GROKBOT_GAZES);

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
