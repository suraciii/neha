// The welcome die's calibrated motion, transcribed from the 2026-12-21
// vermilion handoff (motion/welcome/timing.json and paint-reference.js).
//
// Each frame row is [centerX, centerY, liftPx, contactOffsetPx, lidOpen] on the
// handoff's 1200 x 760 reference canvas. The eyes are already painted into the
// sprite cells, so lidOpen is carried as data only and is never repainted.
//
// The atlases, timing table, and shadow palette are fixed artwork: they do not
// follow the light/dark themes, so their values live here beside the data.

export type WelcomeDieFrame = readonly [
  centerX: number,
  centerY: number,
  liftPx: number,
  contactOffsetPx: number,
  lidOpen: number,
];

export type WelcomeDieClip = "roll" | "tap";

/** Sprite cells are 328 px in each atlas and shown in a 164 px box. */
export const WELCOME_DIE_SPRITE_PX = 164;
export const WELCOME_DIE_CELL_PX = 328;
export const WELCOME_DIE_COLUMNS = 10;
export const WELCOME_DIE_FPS = 60;
/** The die's resting center on the reference canvas. */
export const WELCOME_DIE_REST_X = 600;
export const WELCOME_DIE_REST_Y = 269.59375;
export const WELCOME_DIE_FLOOR_Y = 327.71775211553603;

export const WELCOME_DIE_REST_SRC = "/icons/welcome-rest.png";
export const WELCOME_DIE_ROLL_SRC = "/icons/welcome-roll.webp";
export const WELCOME_DIE_TAP_SRC = "/icons/welcome-tap.webp";

export const WELCOME_DIE_ROLL_FRAMES: readonly WelcomeDieFrame[] = [
  [-73, 264.8581, 0.4786, -19.2369, 1],
  [-56.5811, 263.6644, 0.3048, 17.3641, 1],
  [-40.1618, 261.7308, 0, 4.0218, 1],
  [-23.7486, 262.3773, 0, -8.6688, 1],
  [-7.3476, 265.2547, 0.6601, -21.5522, 1],
  [9.0348, 265.4485, 2.1177, 25.0239, 1],
  [25.3923, 263.167, 0, 12.21, 1],
  [41.7186, 261.696, 0, -0.2908, 1],
  [58.0075, 263.0107, 0, -13.1736, 1],
  [74.2526, 264.5984, 2.6904, -3.6643, 1],
  [90.4476, 263.8801, 0, 9.2841, 1],
  [106.5862, 263.469, 0, -3.925, 1],
  [122.6621, 264.717, 1.3361, -16.5284, 1],
  [138.6691, 264.2324, 0.5873, 20.6221, 1],
  [154.6008, 261.9083, 0, 7.4624, 1],
  [170.451, 261.7734, 0, -4.9142, 1],
  [186.2132, 264.2952, 0, -17.1448, 1],
  [201.8813, 266.0438, 3.5822, -6.0434, 1],
  [217.449, 264.722, 0, 18.201, 1],
  [232.9099, 262.0123, 0, 6.2008, 1],
  [248.2577, 261.8348, 0, -5.6816, 1],
  [263.4861, 264.1459, 0, -18.0694, 1],
  [278.5889, 265.3642, 1.8528, 9.8313, 1],
  [293.5597, 264.9944, 0, 5.8317, 1],
  [308.3923, 265.4045, 0, -5.0268, 1],
  [323.0803, 265.7764, 1.3544, -13.6956, 1],
  [337.5771, 264.7791, 0.2082, 20.8082, 1],
  [351.7925, 262.2491, 0, 9.0617, 1],
  [365.7162, 261.7276, 0, -1.8653, 1],
  [379.3405, 263.1971, 0, -12.3221, 1],
  [392.6578, 265.9938, 0.5816, -22.8161, 1],
  [405.6602, 266.273, 2.019, 25.125, 1],
  [418.3401, 264.24, 0, 16.9687, 1],
  [430.6897, 262.0714, 0, 7.3689, 1],
  [442.7014, 261.5253, 0, -1.9029, 1],
  [454.3674, 262.4604, 0, -11.2038, 1],
  [465.68, 264.6818, 0.1314, -20.6078, 1],
  [476.6315, 265.081, 1.7095, 12.5725, 1],
  [487.2142, 263.8835, 0, 14.0481, 1],
  [497.4203, 262.4273, 0, 5.5539, 1],
  [507.2421, 262.2168, 0, -2.5967, 1],
  [516.672, 263.119, 0, -10.4651, 1],
  [525.7022, 264.7669, 0.273, -17.5232, 1],
  [534.325, 265.0126, 1.1682, 12.2265, 1],
  [542.5905, 263.9839, 0, 16.1547, 1],
  [550.5953, 262.6077, 0, 9.6414, 1],
  [558.3081, 261.9393, 0, 3.539, 1],
  [565.6936, 261.8738, 0, -2.1746, 1],
  [572.7167, 262.3473, 0, -7.56, 1],
  [579.3422, 263.2719, 0, -12.6702, 1],
  [585.5348, 264.5765, 0, -17.5289, 1],
  [591.2594, 266.1847, 0, -22.1216, 1],
  [596.4808, 267.9938, 0, -25.2125, 1],
  [601.1422, 269.8729, 0, 0.3794, 1],
  [604.81, 268.3332, 0, 23.9273, 1],
  [607.4267, 267.3189, 0, 24.9012, 0.9959],
  [609.1253, 266.6935, 0, 23.4906, 0.8229],
  [610.0386, 266.3709, 0, 22.7107, 0.5144],
  [610.2994, 266.2669, 0, 22.4844, 0.2356],
  [609.9293, 266.3725, 0, 22.7959, 0.145],
  [608.9777, 266.6838, 0, 23.6044, 0.153],
  [607.5944, 267.1668, 0, 24.7711, 0.275],
  [605.9293, 267.793, 0, 25.6829, 0.4904],
  [604.1324, 268.5141, 0, 23.3311, 0.7295],
  [602.3534, 269.2715, 0, 13.9434, 0.9226],
  [600.7423, 270.0011, 0, 1.2447, 1],
  [599.4489, 269.6135, 0, -9.076, 1],
  [598.6232, 269.3397, 0, -15.0743, 1],
  [598.4028, 269.31, 0, -16.3221, 1],
  [598.4923, 269.3936, 0, -15.5392, 1],
  [598.6825, 269.5009, 0, -14.0876, 1],
  [598.9386, 269.6125, 0, -12.1474, 1],
  [599.2263, 269.717, 0, -9.9428, 1],
  [599.5108, 269.797, 0, -7.7863, 1],
  [599.7576, 269.8501, 0, -5.9858, 1],
  [599.9322, 269.8672, 0, -4.8474, 1],
  [600, 269.8384, 0, -4.6554, 1],
  [600, 269.7845, 0, -5.0533, 1],
  [600, 269.7278, 0, -5.45, 1],
  [600, 269.6783, 0, -5.8187, 1],
  [600, 269.6399, 0, -6.1357, 1],
  [600, 269.6131, 0, -6.3801, 1],
  [600, 269.5977, 0, -6.5313, 1],
  [600, 269.5938, 0, -6.5712, 1],
];

export const WELCOME_DIE_TAP_FRAMES: readonly WelcomeDieFrame[] = [
  [600, 269.5938, 0, -6.5712, 1],
  [599.7188, 269.4167, 0, -9.8714, 1],
  [598.9858, 268.9673, 0, -17.301, 1],
  [597.9671, 268.4155, 0, -23.4951, 1],
  [596.8288, 267.8774, 0, -25.5821, 1],
  [595.7371, 267.4786, 0, -25.3927, 1],
  [594.8579, 267.2708, 0, -24.9741, 1],
  [594.3574, 267.3488, 0, -25.0962, 1],
  [594.3491, 267.884, 0, -25.6235, 1],
  [594.6657, 257.7132, 11.3426, -16.2545, 1],
  [595.244, 246.7568, 22.037, 19.824, 1],
  [596.0468, 234.2706, 32.0833, 22.8373, 1],
  [597.0367, 222.6336, 41.4815, 16.5156, 1],
  [598.1766, 212.1839, 50.2315, 9.4466, 1],
  [599.429, 203.2251, 58.3333, 1.6386, 1],
  [600.7568, 196.0754, 65.787, -6.9943, 1],
  [602.1226, 191.013, 72.5926, -16.4792, 1],
  [603.4891, 188.2769, 78.75, -7.737, 1],
  [604.8191, 179.5397, 84.2593, 16.902, 1],
  [606.0752, 172.2024, 89.1204, 6.1957, 1],
  [607.2203, 167.5717, 93.3333, -5.1514, 1],
  [608.217, 165.907, 96.8981, -16.9068, 1],
  [609.028, 166.6989, 99.8148, 0.2567, 1],
  [609.616, 162.1091, 102.0833, 7.6678, 1],
  [609.9438, 160.3544, 103.7037, -3.7786, 1],
  [609.9932, 161.4291, 104.6759, -15.0175, 1],
  [609.9183, 165.236, 105, -4.1936, 1],
  [609.7662, 160.9591, 104.6759, 21.0683, 1],
  [609.5435, 158.7516, 103.7037, 9.689, 1],
  [609.2568, 159.4467, 102.0833, -1.617, 1],
  [608.9127, 163.0161, 99.8148, -13.0786, 1],
  [608.5178, 169.3108, 96.8981, -14.7646, 1],
  [608.0788, 170.6752, 93.3333, 18.5016, 1],
  [607.6022, 172.9355, 89.1204, 7.3001, 1],
  [607.0946, 177.976, 84.2593, -3.5299, 1],
  [606.5627, 185.5674, 78.75, -13.7894, 1],
  [606.013, 194.2102, 72.5926, 10.6552, 1],
  [605.4522, 197.8515, 65.787, 16.1193, 1],
  [604.8869, 203.6077, 58.3333, 7.2913, 1],
  [604.3237, 211.3112, 50.2315, -0.8059, 1],
  [603.7691, 220.755, 41.4815, -8.476, 1],
  [603.2299, 231.9185, 32.0833, -16.1978, 0.9899],
  [602.7126, 244.5483, 22.037, -23.4545, 0.7179],
  [602.2238, 258.1276, 11.3426, -8.1994, 0.3242],
  [601.7701, 268.0225, 0, 25.3715, 0.145],
  [601.3142, 263.3603, 3.5372, 24.1883, 0.1465],
  [600.7148, 260.2149, 6.3669, 23.4406, 0.2553],
  [600.0349, 258.0884, 8.4893, 23.4277, 0.4779],
  [599.3589, 256.8757, 9.9041, 23.9251, 0.7313],
  [598.7714, 256.6084, 10.6116, 24.9201, 0.9323],
  [598.3569, 257.2291, 10.6116, 25.6943, 1],
  [598.2, 258.6929, 9.9041, 22.8466, 1],
  [598.2485, 260.9116, 8.4893, 12.2499, 1],
  [598.3805, 263.6555, 6.3669, -1.206, 1],
  [598.5755, 265.9987, 3.5372, -11.8308, 1],
  [598.8133, 269.2724, 0, -17.2232, 1],
  [599.0735, 268.3398, 0.928, -17.792, 1],
  [599.3358, 267.9525, 1.392, -16.754, 1],
  [599.5797, 268.0445, 1.392, -15.0266, 1],
  [599.7849, 268.607, 0.928, -12.8008, 1],
  [599.9311, 269.6235, 0, -10.3474, 1],
  [599.998, 269.6967, 0, -8.0238, 1],
  [600, 269.7447, 0, -6.2455, 1],
  [600, 269.7495, 0, -5.4097, 1],
  [600, 269.6975, 0, -5.6706, 1],
  [600, 269.6504, 0, -6.0454, 1],
  [600, 269.6175, 0, -6.3387, 1],
  [600, 269.5986, 0, -6.5223, 1],
  [600, 269.5938, 0, -6.5712, 1],
];

const CLIP_FRAMES: Record<WelcomeDieClip, readonly WelcomeDieFrame[]> = {
  roll: WELCOME_DIE_ROLL_FRAMES,
  tap: WELCOME_DIE_TAP_FRAMES,
};

// The settled front view: roll[83], tap[0], and tap[68] all draw this cell so
// compression differences between the two atlases cannot show a seam.
const REST_FRAME: WelcomeDieFrame = [600, 269.5938, 0, -6.5712, 1];

function frameAt(clip: WelcomeDieClip, index: number): WelcomeDieFrame {
  const frames = CLIP_FRAMES[clip];
  const clamped = Math.min(Math.max(0, Math.trunc(index)), frames.length - 1);
  return frames[clamped] ?? REST_FRAME;
}

/** The frame index at a monotonic elapsed time: 60 Hz, rounded, never replayed. */
export function welcomeDieFrameIndex(clip: WelcomeDieClip, elapsedMs: number): number {
  const end = CLIP_FRAMES[clip].length - 1;
  if (!(elapsedMs > 0) || !Number.isFinite(elapsedMs)) return 0;
  return Math.min(end, Math.round((elapsedMs * WELCOME_DIE_FPS) / 1000));
}

export interface WelcomeDieCell {
  sheet: WelcomeDieClip | "rest";
  index: number;
}

/**
 * roll[83] draws the last roll cell. tap[0] and tap[68] draw the cropped rest
 * sheet (roll[83]'s cell) so compression differences between the atlases
 * cannot show a seam, and blank trailing cells are never addressed.
 */
export function welcomeDieCell(clip: WelcomeDieClip, index: number): WelcomeDieCell {
  const end = CLIP_FRAMES[clip].length - 1;
  const n = Math.min(end, Math.max(0, Math.trunc(index)));
  if (clip === "roll" && n === end) {
    return { sheet: "roll", index: end };
  }
  if (clip === "tap" && (n === 0 || n === end)) {
    return { sheet: "rest", index: 0 };
  }
  return { sheet: clip, index: n };
}

function frameReach(): { top: number; bottom: number } {
  const half = WELCOME_DIE_SPRITE_PX / 2;
  let top = 0;
  let bottom = 0;
  for (const clip of ["roll", "tap"] as const) {
    for (const frame of CLIP_FRAMES[clip]) {
      top = Math.max(top, WELCOME_DIE_REST_Y - frame[1] + half);
      bottom = Math.max(bottom, frame[1] - WELCOME_DIE_REST_Y + half);
    }
  }
  // The larger contact shadow sits just below the floor line.
  bottom = Math.max(bottom, WELCOME_DIE_FLOOR_Y + 1.5 + 5.6 - WELCOME_DIE_REST_Y);
  return { top, bottom };
}

const REACH = frameReach();
/** How far the motion can reach above/below the button center, in reference px. */
export const WELCOME_DIE_TOP_REACH = REACH.top;
export const WELCOME_DIE_BOTTOM_REACH = REACH.bottom;

// Frame 0's visible pixels (alpha > 0, measured from the delivered atlas)
// reach 65.5 px right of the cell center. A viewport that would already show
// the die when reference frame 0 starts gets a lead-in so the die never
// appears mid-screen.
export const WELCOME_DIE_ROLL_START_REACH = 66;

const ROLL_START_X = WELCOME_DIE_ROLL_FRAMES[0]?.[0] ?? WELCOME_DIE_REST_X;
const ROLL_SECOND_X = WELCOME_DIE_ROLL_FRAMES[1]?.[0] ?? ROLL_START_X;
// The roll starts at a steady 16.4189 reference px per frame (~985 px/s).
const ROLL_START_SPEED_REF = (ROLL_SECOND_X - ROLL_START_X) * WELCOME_DIE_FPS;
// The resting support radius in reference px: one radian of rolling carries
// the die this far along the ground. The handoff computes rotation from the
// bottom point's arc travel; at frame 0 that is the floor-to-center distance.
const ROLL_RADIUS_REF = WELCOME_DIE_FLOOR_Y - WELCOME_DIE_REST_Y;

export interface WelcomeDieLeadIn {
  /** Reference px covered before the calibrated roll starts. */
  distance: number;
  /** Lead-in time at the roll's starting speed. */
  durationMs: number;
}

/**
 * On a viewport wider than the calibration canvas, the calibrated roll would
 * start already on screen. Extend the start with a lead-in at the roll's own
 * starting speed: the travelling speed at the seam matches the calibrated
 * roll, and the die rolls in place by the same support-arc angle the extra
 * distance implies. The 0-83 timeline, overshoot, and settle stay untouched.
 */
export function welcomeDieLeadIn(anchorX: number, scale: number): WelcomeDieLeadIn {
  if (!(scale > 0)) return { distance: 0, durationMs: 0 };
  const referenceStart = anchorX / scale + (ROLL_START_X - WELCOME_DIE_REST_X);
  const distance = referenceStart + WELCOME_DIE_ROLL_START_REACH;
  if (!(distance > 0) || !(ROLL_START_SPEED_REF > 0)) return { distance: 0, durationMs: 0 };
  return { distance, durationMs: (distance / ROLL_START_SPEED_REF) * 1000 };
}

export interface WelcomeDiePose {
  frame: WelcomeDieFrame;
  /** Horizontal displacement from the button center, in reference px. */
  offsetX: number;
  /**
   * Extra in-plane roll angle (radians, canvas-positive clockwise) applied to
   * the cell during a lead-in. The handoff's atlases have no frames before
   * roll[0], so the extended start spins that cell by the remaining arc angle
   * instead of sliding in frozen.
   */
  rotation: number;
  cell: WelcomeDieCell;
}

export function welcomeDiePose(
  clip: WelcomeDieClip,
  elapsedMs: number,
  leadIn: WelcomeDieLeadIn,
): WelcomeDiePose {
  const leadInMs = clip === "roll" ? leadIn.durationMs : 0;
  if (leadInMs > 0 && elapsedMs < leadInMs) {
    const start = frameAt("roll", 0);
    const progress = Math.max(0, elapsedMs / leadInMs);
    const remaining = leadIn.distance * (1 - progress);
    return {
      frame: start,
      offsetX: start[0] - WELCOME_DIE_REST_X - remaining,
      // Rolling right turns the die clockwise on screen, so earlier in the
      // approach it sits counter-clockwise of the calibrated first frame.
      rotation: -remaining / ROLL_RADIUS_REF,
      cell: welcomeDieCell("roll", 0),
    };
  }
  const index = welcomeDieFrameIndex(clip, Math.max(0, elapsedMs - leadInMs));
  return {
    frame: frameAt(clip, index),
    offsetX: frameAt(clip, index)[0] - WELCOME_DIE_REST_X,
    rotation: 0,
    cell: welcomeDieCell(clip, index),
  };
}

/** Whole clip duration: the lead-in plus the calibrated frame span. */
export function welcomeDieDurationMs(clip: WelcomeDieClip, leadIn: WelcomeDieLeadIn): number {
  const frames = CLIP_FRAMES[clip];
  const end = Math.max(0, frames.length - 1);
  const leadInMs = clip === "roll" ? leadIn.durationMs : 0;
  return leadInMs + (end * 1000) / WELCOME_DIE_FPS;
}

export interface WelcomeDieStageInput {
  buttonLeft: number;
  buttonTop: number;
  buttonWidth: number;
  buttonHeight: number;
  viewportWidth: number;
  viewportHeight: number;
  headerBottom: number;
  titleTop: number;
  devicePixelRatio: number;
}

export interface WelcomeDieStage {
  /** Button center in CSS px from the canvas's left edge (the canvas spans the viewport). */
  anchorX: number;
  /** Button center in CSS px from the canvas's top edge (the welcome band). */
  anchorY: number;
  /** The band between the page header and the welcome title, in CSS px. */
  bandTop: number;
  bandHeight: number;
  canvasWidth: number;
  dpr: number;
  scale: number;
  leadIn: WelcomeDieLeadIn;
}

/**
 * The button center anchors every frame; the actual button side sets the
 * uniform scale. A motion that would cross the page header or the welcome
 * title (or has no measurable layout) returns null and stays static.
 */
export function welcomeDieStage(input: WelcomeDieStageInput): WelcomeDieStage | null {
  const side = Math.min(input.buttonWidth, input.buttonHeight);
  if (!(side > 0) || !(input.viewportWidth > 0) || !(input.viewportHeight > 0)) return null;
  const scale = side / WELCOME_DIE_SPRITE_PX;
  const bandTop = Math.max(input.headerBottom, 0);
  const bandBottom = Math.min(input.titleTop, input.viewportHeight);
  if (!(bandBottom > bandTop)) return null;
  const anchorX = input.buttonLeft + input.buttonWidth / 2;
  const anchorY = input.buttonTop + input.buttonHeight / 2;
  if (anchorY - WELCOME_DIE_TOP_REACH * scale < bandTop) return null;
  if (anchorY + WELCOME_DIE_BOTTOM_REACH * scale > bandBottom) return null;
  return {
    anchorX,
    anchorY: anchorY - bandTop,
    bandTop,
    bandHeight: bandBottom - bandTop,
    canvasWidth: input.viewportWidth,
    dpr: Math.min(Math.max(input.devicePixelRatio || 1, 1), 2),
    scale,
    leadIn: welcomeDieLeadIn(anchorX, scale),
  };
}

export interface WelcomeDieImages {
  /** The cropped 328 px rest cell (roll[83]'s cell). */
  rest?: CanvasImageSource;
  roll?: CanvasImageSource;
  tap?: CanvasImageSource;
}

const SHADOW_FILL = "#491d10";
const SHADOW_MID = "#50241978";
const SHADOW_CLEAR = "#5d302000";

function paintContactShadow(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  rx: number,
  ry: number,
  opacity: number,
): void {
  ctx.save();
  ctx.translate(x, y);
  ctx.scale(rx, ry);
  ctx.globalAlpha = Math.min(1, opacity);
  const shade = ctx.createRadialGradient(0, 0, 0, 0, 0, 1);
  shade.addColorStop(0, SHADOW_FILL);
  shade.addColorStop(0.4, SHADOW_MID);
  shade.addColorStop(1, SHADOW_CLEAR);
  ctx.fillStyle = shade;
  ctx.fillRect(-1, -1, 2, 2);
  ctx.restore();
}

/**
 * Draws only the two contact shadows and the current atlas cell. The caller
 * clears the canvas and sets the device-pixel transform; the canvas clips the
 * result to the welcome band and the viewport, and no page background is ever
 * painted.
 */
export function paintWelcomeDie(
  ctx: CanvasRenderingContext2D,
  stage: WelcomeDieStage,
  clip: WelcomeDieClip,
  elapsedMs: number,
  images: WelcomeDieImages,
): boolean {
  const pose = welcomeDiePose(clip, elapsedMs, stage.leadIn);
  const sheet = images[pose.cell.sheet];
  if (sheet === undefined) return false;
  const [, y, lift, contact] = pose.frame;
  const offsetY = y - WELCOME_DIE_REST_Y;
  ctx.save();
  ctx.translate(stage.anchorX, stage.anchorY);
  ctx.scale(stage.scale, stage.scale);
  paintContactShadow(
    ctx,
    pose.offsetX + contact * 0.11,
    WELCOME_DIE_FLOOR_Y + 1.5 - WELCOME_DIE_REST_Y,
    54 + lift * 0.17,
    5.6 + lift * 0.057,
    0.13 * Math.exp(-lift / 64),
  );
  paintContactShadow(
    ctx,
    pose.offsetX + contact * 0.76,
    WELCOME_DIE_FLOOR_Y + 0.55 - WELCOME_DIE_REST_Y,
    21,
    2.95,
    0.14 * Math.exp(-lift / 6.7),
  );
  const sourceX = (pose.cell.index % WELCOME_DIE_COLUMNS) * WELCOME_DIE_CELL_PX;
  const sourceY = Math.floor(pose.cell.index / WELCOME_DIE_COLUMNS) * WELCOME_DIE_CELL_PX;
  const cellX = pose.cell.sheet === "rest" ? 0 : sourceX;
  const cellY = pose.cell.sheet === "rest" ? 0 : sourceY;
  ctx.save();
  ctx.translate(pose.offsetX, offsetY);
  if (pose.rotation !== 0) ctx.rotate(pose.rotation);
  ctx.drawImage(
    sheet,
    cellX,
    cellY,
    WELCOME_DIE_CELL_PX,
    WELCOME_DIE_CELL_PX,
    -WELCOME_DIE_SPRITE_PX / 2,
    -WELCOME_DIE_SPRITE_PX / 2,
    WELCOME_DIE_SPRITE_PX,
    WELCOME_DIE_SPRITE_PX,
  );
  ctx.restore();
  ctx.restore();
  return true;
}
