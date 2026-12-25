import type { GrokbotGaze, GrokbotShape } from "@/shared/api";
import {
  GROKBOT_GAZES,
  GROKBOT_SHAPES,
  grokbotGazeForName,
  grokbotShapeForName,
  isValidGrokbotGaze,
  isValidGrokbotShape,
  nextGrokbotLook,
  randomGrokbotGaze,
  randomGrokbotShape,
} from "./meta";
import rawShapes from "./shapes.json";

export {
  GROKBOT_GAZES,
  GROKBOT_SHAPES,
  grokbotGazeForName,
  grokbotShapeForName,
  isValidGrokbotGaze,
  isValidGrokbotShape,
  nextGrokbotLook,
  randomGrokbotGaze,
  randomGrokbotShape,
};

export interface GrokbotPoseArt {
  readonly body: string;
  readonly eyes: readonly [string, string];
}

type GrokbotShapeTable = Record<GrokbotShape, Record<GrokbotGaze, GrokbotPoseArt>>;

export const GROKBOT_ART_TABLE: GrokbotShapeTable = rawShapes as unknown as GrokbotShapeTable;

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
