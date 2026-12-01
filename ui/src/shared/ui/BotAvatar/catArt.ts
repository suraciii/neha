import type { BotShape } from "./BotAvatar";

// Neha's cat is our own geometry, built from the same silhouette the oracle
// study recommended: broad ears flow straight into the cheeks, the head comes
// to a soft chin, and the dark almond eyes keep their expression at roster
// size. Each persisted catalogue value picks a slightly different face; the
// thirteen create-page values are one-to-one, and the rest fold onto the
// nearest face so old pictures stay stable.
export interface CatLook {
  key: string;
  width: number;
  top: number;
  earHeight: number;
  earOuter: number;
}

export const CAT_LOOKS: CatLook[] = [
  { key: "round", width: 96, top: 28, earHeight: 14, earOuter: 0 },
  { key: "fluffy", width: 104, top: 30, earHeight: 8, earOuter: 2 },
  { key: "boxy", width: 100, top: 32, earHeight: 12, earOuter: 1 },
  { key: "tuft", width: 92, top: 26, earHeight: 18, earOuter: 2 },
  { key: "clover", width: 98, top: 30, earHeight: 10, earOuter: 4 },
  { key: "heart", width: 94, top: 26, earHeight: 16, earOuter: 0 },
  { key: "bloom", width: 100, top: 30, earHeight: 8, earOuter: 5 },
  { key: "drop", width: 88, top: 28, earHeight: 20, earOuter: 0 },
  { key: "flat", width: 104, top: 34, earHeight: 6, earOuter: 6 },
  { key: "wedge", width: 90, top: 26, earHeight: 18, earOuter: 2 },
  { key: "house", width: 96, top: 25, earHeight: 17, earOuter: 0 },
  { key: "star", width: 92, top: 26, earHeight: 18, earOuter: 1 },
  { key: "hex", width: 98, top: 30, earHeight: 10, earOuter: 3 },
];

const LOOK_INDEX: Record<BotShape, number> = {
  arch: 10,
  bean: 0,
  blob: 0,
  capsule: 8,
  cloud: 1,
  clover: 4,
  crystal: 7,
  cylinder: 8,
  dome: 0,
  egg: 0,
  flower: 6,
  gem: 12,
  heart: 5,
  hex: 12,
  house: 10,
  leaf: 7,
  pebble: 1,
  pumpkin: 0,
  shield: 2,
  sparkle: 3,
  square: 2,
  squircle: 0,
  star: 11,
  tablet: 8,
  teardrop: 7,
  wedge: 9,
};

export function catLook(shape: BotShape): CatLook {
  return CAT_LOOKS[LOOK_INDEX[shape]] ?? CAT_LOOKS[0]!;
}

function n(value: number): string {
  return Number.isInteger(value) ? String(value) : value.toFixed(2);
}

function headPath(look: CatLook): string {
  const hw = look.width / 2;
  const left = 64 - hw;
  const right = 64 + hw;
  const top = look.top;
  const bottom = top + 87;
  const tip = top - look.earHeight;
  return [
    `M${n(left)} ${n(top + 29)}`,
    `Q${n(left - 3 - look.earOuter)} ${n(top + 8)} ${n(left + 7 - look.earOuter)} ${n(tip)}`,
    `Q${n(left + 8)} ${n(tip - 6)} ${n(left + 14)} ${n(tip - 3)}`,
    `Q${n(left + 28)} ${n(top - 4)} ${n(left + 32)} ${n(top + 5)}`,
    `Q64 ${n(top - 2)} ${n(right - 32)} ${n(top + 5)}`,
    `Q${n(right - 28)} ${n(top - 4)} ${n(right - 14)} ${n(tip - 3)}`,
    `Q${n(right - 8)} ${n(tip - 6)} ${n(right - 7 + look.earOuter)} ${n(tip)}`,
    `Q${n(right + 3 + look.earOuter)} ${n(top + 8)} ${n(right)} ${n(top + 29)}`,
    `C${n(right + 5)} ${n(top + 37)} ${n(right + 8)} ${n(top + 44)} ${n(right + 6)} ${n(top + 52)}`,
    `C${n(right + 4)} ${n(top + 63)} ${n(right - 6)} ${n(top + 68)} ${n(right - 18)} ${n(top + 74)}`,
    `C${n(right - 32)} ${n(top + 81)} ${n(right - 39)} ${n(bottom)} 64 ${n(bottom)}`,
    `C${n(left + 39)} ${n(bottom)} ${n(left + 32)} ${n(top + 81)} ${n(left + 18)} ${n(top + 74)}`,
    `C${n(left + 6)} ${n(top + 68)} ${n(left - 4)} ${n(top + 63)} ${n(left - 6)} ${n(top + 52)}`,
    `C${n(left - 8)} ${n(top + 44)} ${n(left - 5)} ${n(top + 37)} ${n(left)} ${n(top + 29)}Z`,
  ].join(" ");
}

function innerEarPath(look: CatLook, side: "left" | "right"): string {
  const hw = look.width / 2;
  const left = side === "left" ? 64 - hw : 64 + hw;
  const direction = side === "left" ? 1 : -1;
  const base = left + direction * 6;
  const outer = left + direction * 16;
  const inner = left + direction * (hw * 0.54);
  const top = look.top;
  const tip = top - look.earHeight * 0.28;
  return `M${n(base)} ${n(top - 5)} Q${n(outer)} ${n(tip)} ${n(inner)} ${n(top + 9)} Q${n(outer)} ${n(top + 13)} ${n(base)} ${n(top + 23)} Q${n(left + direction * 4)} ${n(top + 9)} ${n(base)} ${n(top - 5)}Z`;
}

function eyePath(cx: number): string {
  return `M${n(cx - 12)} 63 C${n(cx - 7)} 54 ${n(cx + 2)} 53 ${n(cx + 8)} 58 Q${n(cx + 14)} 63 ${n(cx + 13)} 70 C${n(cx + 4)} 76 ${n(cx - 8)} 74 ${n(cx - 12)} 63Z`;
}

export interface CatArt {
  markup: string;
}

export function catArt(shape: BotShape): CatArt {
  const look = catLook(shape);
  const dy = look.top - 28;
  const hw = look.width / 2;
  const shift = (48 - hw) * 0.35;
  const leftEye = 39 - shift;
  const rightEye = 89 + shift;
  const eye = (cx: number, index: number) => {
    const path = eyePath(cx);
    return (
      `<g data-cat-eye="${index}" data-cx="${cx}" data-cy="63">` +
      `<path fill="var(--cat-pupil)" d="${path}" transform="translate(0 ${n(dy)})" />` +
      `<g fill="var(--cat-eye)" transform="translate(0 ${n(dy)})">` +
      `<circle cx="${n(cx - 2)}" cy="61.5" r="3.6" /><circle cx="${n(cx + 6)}" cy="68.5" r="1.5" />` +
      `</g></g>`
    );
  };
  const innerEars = (["left", "right"] as const)
    .map(
      (side) =>
        `<path fill="var(--cat-inner)" stroke="var(--cat-pupil)" stroke-width="0.8" stroke-linejoin="round" d="${innerEarPath(look, side)}" />`,
    )
    .join("");
  return {
    markup: [
      `<svg xmlns="http://www.w3.org/2000/svg" class="bav__cat" data-cat-shape="${shape}" viewBox="0 0 128 128" aria-hidden="true">`,
      `<g data-cat-body>`,
      `<path data-cat-head d="${headPath(look)}" fill="var(--bav-fill)" stroke="var(--cat-pupil)" stroke-width="3.5" stroke-linejoin="round" />`,
      innerEars,
      eye(leftEye, 0),
      eye(rightEye, 1),
      `<path fill="var(--cat-muzzle)" d="M64 78 C59 77 54 77 50 81 C45 87 49 94 55 95 Q60 96 64 92 Q69 96 74 94 C81 92 82 85 77 81 Q72 77 64 78Z" transform="translate(0 ${n(dy)})" />`,
      `<path fill="var(--cat-pupil)" d="M59 81 Q64 78 69 81 Q70 84 65 87 Q64 88 63 87 Q58 84 59 81Z" transform="translate(0 ${n(dy)})" />`,
      `<path fill="none" stroke="var(--cat-pupil)" stroke-width="2.7" stroke-linecap="round" stroke-linejoin="round" d="M64 86 V88 Q62 92 58 90 M64 88 Q66 92 70 90 M29 81 L12 77 M30 87 L16 89 M99 81 L116 77 M98 87 L112 89" transform="translate(0 ${n(dy)})" />`,
      `</g>`,
      `</svg>`,
    ].join(""),
  };
}
