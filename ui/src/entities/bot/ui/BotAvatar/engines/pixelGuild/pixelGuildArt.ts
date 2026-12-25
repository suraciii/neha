import type { PixelGuildCompanion, PixelGuildVariant } from "@/shared/api";
import {
  isValidPixelGuildCompanion,
  isValidPixelGuildVariant,
  nextPixelGuildLook,
  PIXEL_GUILD_COMPANIONS,
  PIXEL_GUILD_VARIANTS,
  pixelGuildCompanionForName,
  pixelGuildVariantForName,
  randomPixelGuildCompanion,
  randomPixelGuildVariant,
} from "./meta";
import rawSprites from "./sprites.json";

export {
  isValidPixelGuildCompanion,
  isValidPixelGuildVariant,
  nextPixelGuildLook,
  PIXEL_GUILD_COMPANIONS,
  PIXEL_GUILD_VARIANTS,
  pixelGuildCompanionForName,
  pixelGuildVariantForName,
  randomPixelGuildCompanion,
  randomPixelGuildVariant,
};

interface PixelSpritesBundle {
  readonly palette: readonly string[];
  readonly sprites: Readonly<Record<string, string>>;
}

const BUNDLE = rawSprites as unknown as PixelSpritesBundle;
const INNER_CACHE = new Map<string, string>();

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
