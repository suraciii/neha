import rawPoses from "./poses.json";

// Neha's v1.0 dice avatar: a rounded icosahedron with faceted shading and two
// white eyes. Persisted values 1–20 index directly into the fixed `poses` table
// (`poses[value - 1]`), giving each Bot a stable silhouette, facet lighting,
// tilt, and gaze without numerals, stars, or rank badges.
export const DICE_MIN = 1;
export const DICE_MAX = 20;

export interface DicePose {
  readonly clip: string;
  readonly planes: readonly (readonly [string, number])[];
  readonly gaze: readonly [number, number, number];
  readonly tilt: number;
}

export const DICE_POSES: readonly DicePose[] = rawPoses as unknown as readonly DicePose[];

export function isValidDieValue(value: unknown): value is number {
  return (
    typeof value === "number" && Number.isInteger(value) && value >= DICE_MIN && value <= DICE_MAX
  );
}

export function dieValue(value: number | null | undefined, fallback: number): number {
  if (isValidDieValue(value)) return value;
  return fallback;
}

// Mixes the theme-provided `--bav-fill` coat colour toward white (positive
// shade) or toward 42% of itself (negative shade: n * (1 - 0.58 * |v|)),
// matching Neha Brand v1.0's channel shading in both light and dark themes
// without duplicating palette hex values in JS.
function planeFill(shade: number): string {
  if (shade === 0) return "var(--bav-fill)";
  if (shade > 0) {
    return `color-mix(in srgb, var(--bav-fill), white ${(shade * 100).toFixed(2)}%)`;
  }
  return `color-mix(in srgb, var(--bav-fill), black ${(Math.abs(shade) * 58).toFixed(2)}%)`;
}

export interface DiceArtOptions {
  /** Unique clipPath id so side-by-side inline SVGs never collide. */
  clipId?: string;
  /** Compact sizes (<= 32px) enlarge the eyes and accentuate gaze angle. */
  compact?: boolean;
  /** Visual pose index (1–20) drawn for the current frame; defaults to `value`. */
  poseValue?: number;
  /** Body spin angle in degrees during the 760ms roll animation. */
  turn?: number;
  /** Eye vertical openness (0–1) during the roll blink. */
  blink?: number;
  /** Vertical hop offset in 256-unit viewBox space during the roll animation. */
  hop?: number;
  /** Marks an in-flight roll animation frame on the root SVG. */
  rolling?: boolean;
}

export interface DiceArt {
  markup: string;
}

export function diceArt(value: number, options: DiceArtOptions = {}): DiceArt {
  const persisted = dieValue(value, DICE_MAX);
  const shown = dieValue(options.poseValue ?? persisted, persisted);
  const pose = DICE_POSES[shown - 1] ?? DICE_POSES[DICE_MAX - 1];
  if (!pose) return { markup: "" };
  const clipId = options.clipId ?? `neha-die-${shown}`;
  const compact = options.compact === true;
  const turn = options.turn ?? 0;
  const blink = options.blink ?? 1;
  const hop = options.hop ?? 0;

  const [gx, gy, gr] = pose.gaze;
  const eyeWidth = compact ? 29 : 27;
  const eyeHeight = (compact ? 50 : 48) * blink;
  const eyeRadius = eyeWidth / 2;
  const eyeAngle = compact ? gr * 1.375 : gr;

  const planes = pose.planes
    .map(([path, shade]) => {
      const colour = planeFill(shade);
      return `<path d="${path}" fill="${colour}" stroke="${colour}" stroke-width="0.45" stroke-linejoin="round" />`;
    })
    .join("");

  const eyes = [-25, 25]
    .map(
      (dx) =>
        `<rect x="${(dx - eyeWidth / 2).toFixed(2)}" y="${(-eyeHeight / 2).toFixed(2)}" width="${eyeWidth}" height="${eyeHeight.toFixed(2)}" rx="${eyeRadius}" />`,
    )
    .join("");

  const outerTransform =
    hop !== 0
      ? `translate(0 ${hop.toFixed(2)}) rotate(${pose.tilt} 128 128)`
      : `rotate(${pose.tilt} 128 128)`;
  const bodyTransform = turn !== 0 ? ` transform="rotate(${turn.toFixed(2)} 128 128)"` : "";
  const rollingAttr = options.rolling ? ` data-die-rolling="true"` : "";
  const compactAttr = compact ? ` data-die-compact="true"` : "";

  return {
    markup: [
      `<svg xmlns="http://www.w3.org/2000/svg" class="bav__die" data-die-value="${persisted}" data-die-pose="${shown}"${compactAttr}${rollingAttr} viewBox="0 0 256 256" aria-hidden="true">`,
      `<defs><clipPath id="${clipId}"><path d="${pose.clip}" /></clipPath></defs>`,
      `<g transform="${outerTransform}">`,
      `<g data-die-body clip-path="url(#${clipId})"${bodyTransform}>`,
      `<rect width="256" height="256" fill="var(--bav-fill)" />`,
      planes,
      `</g>`,
      `<g data-die-eyes transform="translate(${gx} ${gy}) rotate(${eyeAngle})" fill="white">${eyes}</g>`,
      `</g>`,
      `</svg>`,
    ].join(""),
  };
}
