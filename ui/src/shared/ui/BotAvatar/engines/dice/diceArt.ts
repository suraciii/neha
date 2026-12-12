// The dice avatar. The d20 is drawn as a front-facing die icon: a central
// triangular face carrying the roll, a faceted surround, and a cream numeral.
// It is deliberately an icon, not an exact 20-face perspective render: it stays
// legible at 26px and the number never falls outside its face.
export const DICE_MIN = 1;
export const DICE_MAX = 20;

export function isValidDieValue(value: unknown): value is number {
  return (
    typeof value === "number" && Number.isInteger(value) && value >= DICE_MIN && value <= DICE_MAX
  );
}

export function dieValue(value: number | null | undefined, fallback: number): number {
  if (isValidDieValue(value)) return value;
  return fallback;
}

function numeral(value: number): string {
  // Keep the result as large as the central face allows: at 26px a 23-unit
  // numeral measured under 4px, so both forms use the same 30-unit cap.
  return `<text data-die-numeral x="64" y="82" text-anchor="middle" font-family="Inter,ui-sans-serif,sans-serif" font-size="30" font-weight="700" fill="var(--die-number)" stroke="var(--die-ink)" stroke-width="0.7" paint-order="stroke">${value}</text>`;
}

function crit(value: number): string {
  if (value !== DICE_MAX) return "";
  return [
    `<g data-die-crit>`,
    `<path d="M99 19L101 27L109 29L101 31L99 39L97 31L89 29L97 27Z" fill="var(--die-number)" stroke="var(--die-ink)" stroke-width="1.2" stroke-linejoin="round" />`,
    `<path d="M22 90C30 83 38 79 42 77" fill="none" stroke="var(--die-number)" stroke-width="2.4" stroke-linecap="round" opacity="0.55" />`,
    `<path d="M106 56C108 67 105 79 98 88" fill="none" stroke="var(--die-number)" stroke-width="2.2" stroke-linecap="round" opacity="0.45" />`,
    `</g>`,
  ].join("");
}

export interface DiceArt {
  markup: string;
}

export function diceArt(value: number): DiceArt {
  const roll = dieValue(value, DICE_MAX);
  const light = "color-mix(in srgb, var(--bav-fill), white 28%)";
  const mid = "var(--bav-fill)";
  const soft = "color-mix(in srgb, var(--bav-fill), white 12%)";
  const dark = "color-mix(in srgb, var(--bav-fill), black 24%)";
  const deep = "color-mix(in srgb, var(--bav-fill), var(--die-ink) 58%)";
  return {
    markup: [
      `<svg xmlns="http://www.w3.org/2000/svg" class="bav__die" data-die-value="${roll}" viewBox="0 0 128 128" aria-hidden="true">`,
      `<g data-die-live>`,
      `<g transform="rotate(-7 64 64)">`,
      `<path d="M64 8L111 36V92L64 120L17 92V36Z" fill="${dark}" stroke="var(--die-ink)" stroke-width="2.5" stroke-linejoin="round" />`,
      `<path d="M64 8L17 36L22 90L64 18Z" fill="${light}" stroke="var(--die-ink)" stroke-width="2.2" stroke-linejoin="round" />`,
      `<path d="M64 8L111 36L106 90L64 18Z" fill="${mid}" stroke="var(--die-ink)" stroke-width="2.2" stroke-linejoin="round" />`,
      `<path d="M17 36V92L64 120L22 90Z" fill="${soft}" stroke="var(--die-ink)" stroke-width="2.2" stroke-linejoin="round" />`,
      `<path d="M111 36V92L64 120L106 90Z" fill="${deep}" stroke="var(--die-ink)" stroke-width="2.2" stroke-linejoin="round" />`,
      `<path data-die-face d="M64 18L106 90L22 90Z" fill="var(--die-ink)" stroke="var(--die-ink)" stroke-width="2.4" stroke-linejoin="round" />`,
      numeral(roll),
      `</g>`,
      crit(roll),
      `</g>`,
      `</svg>`,
    ].join(""),
  };
}
