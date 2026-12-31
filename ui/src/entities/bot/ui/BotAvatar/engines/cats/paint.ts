import type { CatCoatsId, CatEarsId } from "@/shared/api";
import rawArt from "./artData.json";
import { type CatMotionState, type CatPose, step } from "./beats";
import { CAT_COATS_IDS, CAT_EARS_IDS } from "./meta";

export type CatSeries = "A" | "B";
export { CAT_COATS_IDS, CAT_EARS_IDS };

interface SvgNodeData {
  readonly tag: string;
  readonly attrs?: Readonly<Record<string, string>>;
  readonly children?: readonly SvgNodeData[];
}

interface SeriesACatData {
  readonly id: CatEarsId;
  readonly angle: number;
  readonly bodyPath: string;
  readonly whiskerChunks: readonly string[];
}

interface SeriesBCatData {
  readonly id: CatCoatsId;
  readonly angle: number;
  readonly base: string;
  readonly ink: string;
  readonly elements: readonly SvgNodeData[];
  readonly whiskerChunks: readonly string[];
  readonly whiskerAttrs: Readonly<Record<string, string>>;
  readonly face: SvgNodeData;
  readonly mouth: readonly SvgNodeData[];
  readonly cheek: SvgNodeData | null;
}

interface CatsArtBundle {
  readonly A: readonly SeriesACatData[];
  readonly B: readonly SeriesBCatData[];
}

const ART_DATA = rawArt as unknown as CatsArtBundle;

type PathCommand = readonly [string, readonly (readonly [number, number])[]];

const COMMAND_CACHE = new Map<string, readonly PathCommand[]>();
const TOKEN_RE = /[A-Za-z]|-?\d+(?:\.\d+)?/g;

function parseCommands(d: string): readonly PathCommand[] {
  const cached = COMMAND_CACHE.get(d);
  if (cached) return cached;
  const words = d.match(TOKEN_RE) ?? [];
  const res: PathCommand[] = [];
  let i = 0;
  let cx = 0;
  let cy = 0;
  let cmd = "";
  while (i < words.length) {
    const token = words[i];
    if (token !== undefined && /^[A-Za-z]$/.test(token)) {
      cmd = token;
      i += 1;
    }
    const size =
      cmd === "L" || cmd === "M"
        ? 2
        : cmd === "H" || cmd === "V"
          ? 1
          : cmd === "C"
            ? 6
            : cmd === "Q"
              ? 4
              : 0;
    if (cmd === "Z") {
      res.push(["Z", []]);
      continue;
    }
    if (size === 0) break;
    const pars: number[] = [];
    for (let k = 0; k < size; k += 1) {
      pars.push(Number.parseFloat(words[i + k] ?? "0"));
    }
    i += size;
    let emitCmd = cmd;
    if (cmd === "H") {
      pars.push(cy);
      emitCmd = "L";
    } else if (cmd === "V") {
      pars.unshift(cx);
      emitCmd = "L";
    }
    const pts: (readonly [number, number])[] = [];
    for (let k = 0; k + 1 < pars.length; k += 2) {
      pts.push([pars[k] ?? 0, pars[k + 1] ?? 0]);
    }
    res.push([emitCmd, pts]);
    const last = pts[pts.length - 1];
    if (last) {
      cx = last[0];
      cy = last[1];
    }
    if (cmd === "M") cmd = "L";
  }
  COMMAND_CACHE.set(d, res);
  return res;
}

/**
 * Deforms ear-tip control points along an SVG path matching Neha-Cats-Source/paint.py.
 */
export function reshapePath(d: string, left: number, right: number, catNum: number): string {
  const cmds = parseCommands(d);
  let out = "";
  for (const [cmd, pts] of cmds) {
    out += cmd;
    for (let idx = 0; idx < pts.length; idx += 1) {
      const pt = pts[idx];
      if (!pt) continue;
      const [x, y] = pt;
      const wy = Math.max(0, Math.min(1, (110 - y) / 77));
      const wx = Math.max(0, Math.min(1, (Math.abs(x - 128) - 23) / 43));
      const side = x > 128 ? 1 : -1;
      const ear = side > 0 ? right : left;
      const w = wy * wx * (catNum === 7 ? 0.59 : 1);
      const dx = (ear > 0 ? 10 : 17) * ear * w;
      const dy = (ear > 0 ? 10 : 42) * ear * w;
      if (idx > 0) out += " ";
      out += `${(x - dx * side).toFixed(2)} ${(y - dy).toFixed(2)}`;
    }
  }
  return out;
}

function fmt(n: number): string {
  const fixed = n.toFixed(3);
  return fixed.replace(/\.?0+$/, "") || "0";
}

function renderAttrs(
  attrs: Readonly<Record<string, string>> | undefined,
  clipId: string,
  extra?: Readonly<Record<string, string>>,
): string {
  let out = "";
  if (attrs) {
    for (const [key, raw] of Object.entries(attrs)) {
      const val = raw === "__CLIP__" ? clipId : raw === "url(#__CLIP__)" ? `url(#${clipId})` : raw;
      out += ` ${key}="${val}"`;
    }
  }
  if (extra) {
    for (const [key, val] of Object.entries(extra)) {
      out += ` ${key}="${val}"`;
    }
  }
  return out;
}

function renderAstNode(
  node: SvgNodeData,
  clipId: string,
  deform: { left: number; right: number; catNum: number } | null,
): string {
  const attrs = node.attrs ? { ...node.attrs } : undefined;
  if (deform && node.tag === "path" && attrs?.d) {
    attrs.d = reshapePath(attrs.d, deform.left, deform.right, deform.catNum);
  }
  const attrStr = renderAttrs(attrs, clipId);
  if (!node.children || node.children.length === 0) {
    return `<${node.tag}${attrStr} />`;
  }
  const inner = node.children.map((child) => renderAstNode(child, clipId, deform)).join("");
  return `<${node.tag}${attrStr}>${inner}</${node.tag}>`;
}

const SERIES_A_EYE_CENTERS: readonly (readonly [number, number, number, number])[] = [
  [146, 119, -5, 25],
  [93, 125, 5, 23],
  [128, 129, 0, 34],
  [138, 128, 2, 28],
  [128, 137, -3, 29],
  [118, 125, -3, 25],
  [128, 148, 0, 35],
  [110, 120, 4, 28],
];

const SERIES_B_EYE_CENTERS: readonly (readonly [number, number, number, number])[] = [
  [128, 141, 0, 44],
  [101, 131, 0, 43],
  [128, 136, 0, 45],
  [141, 135, 0, 41],
  [128, 139, 0, 46],
  [118, 133, 0, 40],
  [128, 134, 0, 49],
  [123, 136, 0, 42],
];

const SERIES_A_EYE_DIMS: readonly (readonly [
  readonly [number, number],
  readonly [number, number],
])[] = [
  [
    [28, 49],
    [25, 46],
  ],
  [
    [22, 44],
    [28, 48],
  ],
  [
    [26, 43],
    [26, 43],
  ],
  [
    [27, 48],
    [27, 48],
  ],
  [
    [26, 43],
    [26, 43],
  ],
  [
    [25, 44],
    [25, 44],
  ],
  [
    [27, 44],
    [27, 44],
  ],
  [
    [34, 42],
    [42, 48],
  ],
];

const SERIES_B_MOUTH_CENTERS: readonly (readonly [number, number])[] = [
  [128, 165],
  [98, 161],
  [128, 162],
  [141, 165],
  [128, 165],
  [118, 158],
  [128, 160],
  [124, 161],
];

const SERIES_B_PAW_PADS: readonly string[] = [
  "#FFF8E8",
  "#FFF9EC",
  "#FFF3DB",
  "#60413E",
  "#FFFAF1",
  "#FFFAF0",
  "#F9D8A9",
  "#FFFEFC",
];

const SERIES_B_BRIGHT_EYES: Readonly<Record<number, readonly [string, string]>> = {
  2: ["#FFDA69", "#FFDA69"],
  4: ["#8EE8FF", "#8EE8FF"],
  8: ["#6CCBEA", "#FFBD4E"],
};

const PAW_A_MASK_FEET = "M-40 6C-40 -16 -24 -32 0 -32C26 -32 40 -17 40 6Q40 30 0 30Q-40 30 -40 6Z";
const PAW_A_VISIBLE_FEET =
  "M-32 3C-32 -14 -20 -24 0 -24C20 -24 32 -13 32 4Q32 20 13 21V12A3.2 3.2 0 0 0 6.6 12V22H-6.6V12A3.2 3.2 0 0 0 -13 12V21Q-32 20 -32 3Z";
const PAW_B_VISIBLE_FEET =
  "M-32 3C-32 -14 -20 -24 0 -24C20 -24 32 -13 32 4C32 18 17 22 0 22Q-32 22 -32 3Z";
const PAW_RAISED_PAD =
  "M-39 -2C-39 -30 -21 -48 0 -48C23 -48 39 -30 39 -3C39 24 25 45 1 45C-24 45 -39 25 -39 -2Z";
const PAW_RAISED_PALM =
  "M-18 16C-16 4 -7 -4 0 -4C8 -4 16 5 18 16C19 28 7 21 0 21C-9 21 -20 27 -18 16Z";
const PAW_TOES: readonly (readonly [number, number, number])[] = [
  [-21, -11, -25],
  [0, -24, 0],
  [21, -11, 25],
];

function renderExpression(series: CatSeries, n: number, ink: string, v: CatPose): string {
  const isA = series === "A";
  const st = v.straight;
  const active = v.attention;
  const bl = v.open;
  const spec = (isA ? SERIES_A_EYE_CENTERS : SERIES_B_EYE_CENTERS)[n - 1] ?? [128, 136, 0, 40];
  const [x, y, r, dist] = spec;
  let xshift =
    v.lookx * (isA ? 1.3 : 0.62) + (128 - x) * st * (isA ? 0.88 : 0.16) - v.paw * (isA ? 4 : 6);
  let yshift = v.looky * (isA ? 1 : 0.65) - (n === 7 ? 7 : 0) * active - v.paw * 4;
  if (n === 5 || n === 7) {
    yshift -= Math.min(1, v.feet + v.paw) * (n === 7 ? 10 : 7);
  }
  if (n === 4 && !isA) {
    yshift -= v.feet * 4 + v.paw * 3;
  }
  if (n === 6) {
    xshift -= 3;
  }

  const eyeTint = isA ? "var(--bav-eye)" : n === 2 || n === 4 ? "#FFF3DE" : ink;
  const aDims = SERIES_A_EYE_DIMS[n - 1] ?? [
    [28, 48],
    [28, 48],
  ];

  const glyphs: string[] = [];
  for (let ii = 0; ii < 2; ii += 1) {
    const sg = ii === 0 ? -1 : 1;
    const bw = isA ? (aDims[ii]?.[0] ?? 28) : 23.4;
    const bh = isA ? (aDims[ii]?.[1] ?? 48) : 28.2;
    const closed = (n === 3 || (n === 4 && ii === 1) ? 1 : 0) * (1 - active);
    const smile = Math.max(closed, v.smile) * (1 - v.doze);
    const asleep = Math.max((1 - active) * (n === 7 ? 1 : 0), v.doze) * (1 - smile);
    const openness = Math.max(0.01, (1 - smile - asleep) * bl);
    const down = (ii === 1 ? 1 : -1) * v.trouble * 1.4;
    const gap = dist + (isA ? Math.max(0, 34 - dist) * Math.max(smile, asleep) : 0);
    const transform = `translate(${fmt(sg * gap)} ${fmt(down)}) rotate(${fmt(-sg * 21 * v.trouble)})`;

    if (openness > 0.22) {
      if (isA) {
        const w = bw * (1 - 0.03 * v.trouble);
        const h = bh * openness;
        const rx = Math.min(h / 2, w / 2);
        glyphs.push(
          `<g data-cat-eye transform="${transform}"><rect x="${fmt(-w / 2)}" y="${fmt(-h / 2)}" width="${fmt(w)}" height="${fmt(h)}" rx="${fmt(rx)}" fill="var(--bav-eye)" /></g>`,
        );
      } else {
        const bright = SERIES_B_BRIGHT_EYES[n];
        if (bright) {
          const w = n === 2 ? (ii === 0 ? 14.5 : 17) : n === 4 ? 16.5 : 19;
          const h = n === 2 ? (ii === 0 ? 16.9 : 18.3) : n === 4 ? 19 : 21;
          const iris = bright[ii] ?? "#FFDA69";
          const pupilX = v.lookx * 0.27 + (n === 2 || n === 8 ? -3.4 : 2.6) * (1 - active);
          const pupilY = (-1.4 + v.looky * 0.15) * openness;
          glyphs.push(
            `<g data-cat-eye transform="${transform}">` +
              `<ellipse cx="0" cy="0" rx="${fmt(w)}" ry="${fmt(h * openness)}" fill="${iris}" />` +
              `<ellipse cx="${fmt(pupilX)}" cy="${fmt(pupilY)}" rx="${fmt(w * 0.53)}" ry="${fmt(h * 0.66 * openness)}" fill="#292632" />` +
              `</g>`,
          );
        } else {
          glyphs.push(
            `<g data-cat-eye transform="${transform}"><ellipse cx="0" cy="0" rx="${fmt(bw / 2)}" ry="${fmt((bh * openness) / 2)}" fill="${ink}" /></g>`,
          );
        }
      }
    } else {
      const span = (isA ? 16.8 : 15.1) * (Math.max(smile, asleep) > 0.3 ? 1 : 0.84);
      const amp = (smile - asleep) * (isA ? 17 : 13);
      const sw = Math.abs(amp) > 4 ? (isA ? 15.5 : 8.2) : isA ? 9.7 : 6.6;
      const d = `M${fmt(-span)} ${fmt(amp * 0.43)} Q0 ${fmt(-amp * 1.46)} ${fmt(span)} ${fmt(amp * 0.43)}`;
      glyphs.push(
        `<g data-cat-eye transform="${transform}"><path d="${d}" fill="none" stroke="${eyeTint}" stroke-width="${fmt(sw)}" stroke-linecap="round" stroke-linejoin="round" /></g>`,
      );
    }
  }

  return `<g data-cat-eyes transform="translate(${fmt(x + xshift)} ${fmt(y + yshift)}) rotate(${fmt(r * (1 - st))})">${glyphs.join("")}</g>`;
}

function feetTransforms(feetVal: number, tapL: number, tapR: number): readonly string[] {
  const specs: readonly (readonly [number, number, number])[] = [
    [74, tapL, -1],
    [182, tapR, 1],
  ];
  return specs.map(([x, tap, sign]) => {
    const centerY = 203 + 8 * (1 - feetVal) - 23 * tap;
    const sx = feetVal * (1 - 0.065 * tap);
    const sy = feetVal * (1 + 0.16 * tap);
    const rot = sign * (3 + 4 * tap);
    return `translate(${fmt(x)} ${fmt(centerY)}) scale(${fmt(sx)} ${fmt(sy)}) rotate(${fmt(rot)})`;
  });
}

function raisedPawTransform(series: CatSeries, a: number, wave: number): string {
  const offset = series === "A" ? -2 : 5;
  const tx = 210 + offset - 51 * (1 - a) ** 2;
  const ty = 177 + 17 * (1 - a) + 6 * Math.sin(Math.PI * a);
  const rot = 11 + 16 * wave + 17 * (1 - a);
  const sc = a * (0.955 + 0.045 * wave);
  return `translate(${fmt(tx)} ${fmt(ty)}) rotate(${fmt(rot)}) scale(${fmt(sc)})`;
}

function renderPawPads(series: CatSeries, a: number): string {
  const fill = series === "A" ? "var(--bav-eye)" : "#F8878D";
  const opacity = fmt(step(a, 0.2, 0.69));
  const toes = PAW_TOES.map(
    ([x, y, r]) =>
      `<g transform="translate(${x} ${y}) rotate(${r})"><ellipse cx="0" cy="0" rx="6.4" ry="8.6" fill="${fill}" /></g>`,
  ).join("");
  return `<g fill="${fill}" opacity="${opacity}">${toes}<path d="${PAW_RAISED_PALM}" fill="${fill}" stroke="none" /></g>`;
}

export interface CatRenderOptions {
  /** Unique per-instance prefix so SVG clipPath and mask IDs never collide. */
  uid: string;
  /** Semantic motion state tag exposed for diagnostics/tests. */
  state?: CatMotionState;
  /** True while a live pose transition/loop is actively advancing. */
  animating?: boolean;
}

/**
 * Renders one frame of a Neha Cat (Series A or B, character 1..8) at `pose`.
 * Returns a complete inline SVG string in the canonical `0 0 256 256` viewBox
 * matching the other vector avatar engines; `.bav__cat` uses `overflow: visible`
 * so ears and paws breathe cleanly during motion without shrinking resting size.
 */
export function renderCatSvg(
  series: CatSeries,
  catNum: number,
  pose: CatPose,
  options: CatRenderOptions,
): string {
  const n = Math.min(8, Math.max(1, Math.trunc(catNum)));
  const v = pose;
  const pawFeet =
    n === 5 && pose.feet < 1 ? Math.max(pose.feet, 1 - pose.paw - pose.trouble) : pose.feet;

  const isA = series === "A";
  const catA = ART_DATA.A[n - 1];
  const catB = ART_DATA.B[n - 1];
  const angle = isA ? (catA?.angle ?? 0) : (catB?.angle ?? 0);
  const catId = isA ? (catA?.id ?? "listen") : (catB?.id ?? "calico");
  const ink = isA ? "var(--bav-eye)" : (catB?.ink ?? "#362933");
  const base = isA ? "var(--bav-fill)" : (catB?.base ?? "#FFF8E8");

  const f = Math.max(0, pose.feet);
  const ad = isA ? 1 : 0.8;
  const rot = angle * (1 - v.straight * 0.87) + v.tilt * ad;
  const x = v.x + (n === 6 ? 6 : 0) - 5 * v.paw;
  let y = v.y - f * 9 + (n === 6 ? 6 : 0) + (n === 3 || n === 5 || n === 7 ? -4 : 1);
  if (!isA && (n === 1 || n === 2 || n === 4 || n === 8)) {
    y += 3 * Math.max(0, -v.y / 14);
  }

  const headTransform = `translate(${fmt(128 + x)} ${fmt(128 + y)}) scale(${fmt(1 + v.squeeze * 0.55)} ${fmt(1 - v.squeeze)}) rotate(${fmt(rot)}) translate(-128 -128)`;
  const deform = v.left !== 0 || v.right !== 0 ? { left: v.left, right: v.right, catNum: n } : null;
  const clipId = `${options.uid}-clip`;
  const maskId = `${options.uid}-cut`;

  const headParts: string[] = [];
  if (isA && catA) {
    const bodyD = deform
      ? reshapePath(catA.bodyPath, deform.left, deform.right, deform.catNum)
      : catA.bodyPath;
    headParts.push(`<path data-cat-body d="${bodyD}" />`);
    const nod = v.whisk * 8;
    for (let j = 0; j < catA.whiskerChunks.length; j += 1) {
      const chunk = catA.whiskerChunks[j];
      if (!chunk) continue;
      const tx = j < 2 ? 39 : 212;
      const wrot = nod * (j < 2 ? 1 : -1);
      headParts.push(
        `<path d="${chunk}" fill="none" stroke="var(--bav-fill)" stroke-width="10" stroke-linecap="round" transform="rotate(${fmt(wrot)} ${tx} 156)" />`,
      );
    }
  } else if (catB) {
    for (const el of catB.elements) {
      headParts.push(renderAstNode(el, clipId, deform));
    }
    const nod = v.whisk * 8;
    for (let j = 0; j < catB.whiskerChunks.length; j += 1) {
      const chunk = catB.whiskerChunks[j];
      if (!chunk) continue;
      const tx = j < 2 ? 39 : 212;
      const wrot = nod * (j < 2 ? 1 : -1);
      const attrStr = renderAttrs(catB.whiskerAttrs, clipId, {
        d: chunk,
        transform: `rotate(${fmt(wrot)} ${tx} 156)`,
      });
      headParts.push(`<path${attrStr} />`);
    }
    if (catB.cheek) {
      headParts.push(
        `<g opacity="${fmt(1 - v.trouble)}">${renderAstNode(catB.cheek, clipId, null)}</g>`,
      );
    }
    const noseParts: string[] = [];
    let mixMouth = (1 - v.trouble) * (1 - v.doze);
    if (n === 3) {
      mixMouth *= 1 - v.attention;
    }
    if (mixMouth > 0.02) {
      const mouthMarkup = catB.mouth.map((m) => renderAstNode(m, clipId, null)).join("");
      noseParts.push(`<g opacity="${fmt(mixMouth)}">${mouthMarkup}</g>`);
    }
    if (mixMouth < 0.98) {
      const [cx, cy] = SERIES_B_MOUTH_CENTERS[n - 1] ?? [128, 162];
      const stroke = n !== 4 ? ink : "#FFF2DB";
      const d = `M-10 6 Q0 ${fmt(14 - 19 * v.trouble - 8 * v.doze)} 10 6`;
      noseParts.push(
        `<g transform="translate(${cx} ${cy})" opacity="${fmt(1 - mixMouth)}"><path d="${d}" fill="none" stroke="${stroke}" stroke-width="5.6" stroke-linecap="round" stroke-linejoin="round" /></g>`,
      );
    }
    noseParts.push(renderAstNode(catB.face, clipId, null));
    headParts.push(
      `<g transform="translate(${fmt(v.lookx * 0.22)} ${fmt(v.looky * 0.28 - v.nose * 2)})">${noseParts.join("")}</g>`,
    );
  }

  headParts.push(renderExpression(series, n, ink, v));
  const headGroup = `<g data-cat-head transform="${headTransform}" fill="${base}" stroke-linecap="round" stroke-linejoin="round">${headParts.join("")}</g>`;

  const hasFeet = pawFeet >= 0.001;
  const hasPaw = v.paw >= 0.001;
  let bodyContent: string;

  if (!isA) {
    const overlays: string[] = [];
    if (hasFeet) {
      const padFill = SERIES_B_PAW_PADS[n - 1] ?? "#FFF8E8";
      for (const [footIndex, tf] of feetTransforms(pawFeet, v.tapL, v.tapR).entries()) {
        overlays.push(
          `<g data-cat-feet data-cat-foot="${footIndex === 0 ? "left" : "right"}" transform="${tf}">` +
            `<path d="${PAW_B_VISIBLE_FEET}" fill="${padFill}" stroke="${ink}" stroke-width="7.4" stroke-linecap="round" stroke-linejoin="round" />` +
            `<path d="M-10 20V10M10 20V10" fill="none" stroke="${ink}" stroke-width="5.2" stroke-linecap="round" stroke-linejoin="round" />` +
            `</g>`,
        );
      }
    }
    if (hasPaw) {
      const tf = raisedPawTransform("B", v.paw, v.wave);
      overlays.push(
        `<g data-cat-paw transform="${tf}">` +
          `<path d="${PAW_RAISED_PAD}" fill="#FFF7E9" stroke="${ink}" stroke-width="7.5" stroke-linecap="round" stroke-linejoin="round" />` +
          renderPawPads("B", v.paw) +
          `</g>`,
      );
    }
    bodyContent = `${headGroup}${overlays.join("")}`;
  } else if (!hasFeet && !hasPaw) {
    bodyContent = headGroup;
  } else {
    const maskCutouts: string[] = [];
    const visiblePaws: string[] = [];
    if (hasFeet) {
      for (const [footIndex, tf] of feetTransforms(pawFeet, v.tapL, v.tapR).entries()) {
        const side = footIndex === 0 ? "left" : "right";
        maskCutouts.push(
          `<g data-cat-foot-cutout="${side}" transform="${tf}"><path d="${PAW_A_MASK_FEET}" fill="black" stroke="none" /></g>`,
        );
        visiblePaws.push(
          `<g data-cat-feet data-cat-foot="${side}" transform="${tf}"><path d="${PAW_A_VISIBLE_FEET}" fill="var(--bav-fill)" stroke="none" /></g>`,
        );
      }
    }
    if (hasPaw) {
      const tf = raisedPawTransform("A", v.paw, v.wave);
      maskCutouts.push(
        `<g transform="${tf}"><path d="${PAW_RAISED_PAD}" fill="black" stroke="black" stroke-width="17" stroke-linecap="round" stroke-linejoin="round" /></g>`,
      );
      visiblePaws.push(
        `<g data-cat-paw transform="${tf}">` +
          `<path d="${PAW_RAISED_PAD}" fill="var(--bav-fill)" stroke="none" />` +
          renderPawPads("A", v.paw) +
          `</g>`,
      );
    }
    bodyContent =
      `<defs><mask id="${maskId}" maskUnits="userSpaceOnUse" x="-50" y="-50" width="360" height="360">` +
      `<rect x="-50" y="-50" width="360" height="360" fill="white" />` +
      `<g>${maskCutouts.join("")}</g>` +
      `</mask></defs>` +
      `<g mask="url(#${maskId})">${headGroup}</g>` +
      visiblePaws.join("");
  }

  const stateAttr = options.state ? ` data-cat-state="${options.state}"` : "";
  const animAttr = options.animating ? ` data-cat-animating="true"` : "";
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" class="bav__cat" data-cat-series="${series}" data-cat-id="${catId}"${stateAttr}${animAttr} viewBox="0 0 256 256" aria-hidden="true">` +
    bodyContent +
    `</svg>`
  );
}
