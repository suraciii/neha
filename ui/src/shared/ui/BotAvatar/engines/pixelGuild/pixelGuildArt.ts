import type { PixelGuildCompanion, PixelGuildVariant } from "@/shared/api";
import { hashName } from "../../palette";
import rawSprites from "./sprites.json";

export const PIXEL_GUILD_COMPANIONS: readonly PixelGuildCompanion[] = [
  "die",
  "cat",
  "kingfisher",
  "mage",
  "botanist",
  "tinker",
  "ghost",
  "rabbit",
  "crafter",
  "bear",
  "owl",
  "dragon",
  "penguin",
  "jelly",
  "fox",
  "shroom",
];

export const PIXEL_GUILD_VARIANTS: readonly PixelGuildVariant[] = ["a", "b"];

const COMPANION_SET = new Set<string>(PIXEL_GUILD_COMPANIONS);
const VARIANT_SET = new Set<string>(PIXEL_GUILD_VARIANTS);

interface PixelSpritesBundle {
  readonly palette: readonly string[];
  readonly sprites: Readonly<Record<string, string>>;
}

const BUNDLE = rawSprites as unknown as PixelSpritesBundle;
const INNER_CACHE = new Map<string, string>();

export function isValidPixelGuildCompanion(value: unknown): value is PixelGuildCompanion {
  return typeof value === "string" && COMPANION_SET.has(value);
}

export function isValidPixelGuildVariant(value: unknown): value is PixelGuildVariant {
  return typeof value === "string" && VARIANT_SET.has(value);
}

// Deterministic companion and variant derived on independent hash bands.
export function pixelGuildCompanionForName(name: string): PixelGuildCompanion {
  const idx = (hashName(name) >>> 8) % PIXEL_GUILD_COMPANIONS.length;
  return PIXEL_GUILD_COMPANIONS[idx] ?? "die";
}

export function pixelGuildVariantForName(name: string): PixelGuildVariant {
  const idx = (hashName(name) >>> 16) % PIXEL_GUILD_VARIANTS.length;
  return PIXEL_GUILD_VARIANTS[idx] ?? "a";
}

function randomIndex(length: number): number {
  if (typeof crypto !== "undefined" && typeof crypto.getRandomValues === "function") {
    const buf = new Uint32Array(1);
    crypto.getRandomValues(buf);
    return (buf[0] ?? 0) % length;
  }
  return Math.floor(Math.random() * length);
}

export function randomPixelGuildCompanion(): PixelGuildCompanion {
  return PIXEL_GUILD_COMPANIONS[randomIndex(PIXEL_GUILD_COMPANIONS.length)] ?? "die";
}

export function randomPixelGuildVariant(): PixelGuildVariant {
  return PIXEL_GUILD_VARIANTS[randomIndex(PIXEL_GUILD_VARIANTS.length)] ?? "a";
}

// Picks uniformly among the other 31 (companion, variant) combinations so
// Shuffle always produces a visible change on every press.
export function nextPixelGuildLook(current: {
  companion: PixelGuildCompanion;
  variant: PixelGuildVariant;
}): { companion: PixelGuildCompanion; variant: PixelGuildVariant } {
  const total = PIXEL_GUILD_COMPANIONS.length * PIXEL_GUILD_VARIANTS.length;
  const compIndex = PIXEL_GUILD_COMPANIONS.indexOf(current.companion);
  const varIndex = PIXEL_GUILD_VARIANTS.indexOf(current.variant);
  const currentIndex =
    compIndex >= 0 && varIndex >= 0 ? compIndex * PIXEL_GUILD_VARIANTS.length + varIndex : -1;
  const pick = randomIndex(total - 1);
  const nextIndex = currentIndex >= 0 && pick >= currentIndex ? pick + 1 : pick;
  const companion =
    PIXEL_GUILD_COMPANIONS[Math.floor(nextIndex / PIXEL_GUILD_VARIANTS.length)] ?? "die";
  const variant = PIXEL_GUILD_VARIANTS[nextIndex % PIXEL_GUILD_VARIANTS.length] ?? "a";
  return { companion, variant };
}

function decodeSpriteInner(key: string): string {
  const cached = INNER_CACHE.get(key);
  if (cached !== undefined) return cached;
  const encoded = BUNDLE.sprites[key];
  if (!encoded) return "";

  const binary = atob(encoded);
  const parts: string[] = [];
  let activeColor = -1;
  let pathChunks: string[] = [];

  const flush = () => {
    if (activeColor < 0 || pathChunks.length === 0) return;
    const fill = BUNDLE.palette[activeColor] ?? "#000000";
    parts.push(`<path fill="${fill}" d="${pathChunks.join("")}" />`);
    pathChunks = [];
  };

  for (let i = 0; i + 2 < binary.length; i += 3) {
    const ci = binary.charCodeAt(i);
    const pack = (binary.charCodeAt(i + 1) << 8) | binary.charCodeAt(i + 2);
    const y = (pack >> 10) & 31;
    const x = (pack >> 5) & 31;
    const w = (pack & 31) + 1;
    if (ci !== activeColor) {
      flush();
      activeColor = ci;
    }
    pathChunks.push(`M${x} ${y}h${w}v1h-${w}Z`);
  }
  flush();

  const inner = parts.join("");
  INNER_CACHE.set(key, inner);
  return inner;
}

export interface PixelGuildArtOptions {
  /** Vertical bounce offset in 32-unit viewBox space during interactive transitions. */
  hop?: number;
  /** Marks an in-flight interactive transition frame on the root SVG. */
  settling?: boolean;
}

export interface PixelGuildArt {
  markup: string;
}

export function pixelGuildArt(
  companion: PixelGuildCompanion,
  variant: PixelGuildVariant,
  options: PixelGuildArtOptions = {},
): PixelGuildArt {
  const resolvedCompanion = isValidPixelGuildCompanion(companion) ? companion : "die";
  const resolvedVariant = isValidPixelGuildVariant(variant) ? variant : "a";
  const inner = decodeSpriteInner(`${resolvedCompanion}_${resolvedVariant}`);
  const hop = options.hop ?? 0;
  const settlingAttr = options.settling ? ` data-pixel-settling="true"` : "";
  const transformAttr = hop !== 0 ? ` transform="translate(0 ${hop.toFixed(2)})"` : "";

  return {
    markup:
      `<svg xmlns="http://www.w3.org/2000/svg" class="bav__pixel" data-pixel-companion="${resolvedCompanion}" data-pixel-variant="${resolvedVariant}"${settlingAttr} viewBox="0 0 32 32" shape-rendering="crispEdges" aria-hidden="true">` +
      `<g${transformAttr}>${inner}</g>` +
      `</svg>`,
  };
}
