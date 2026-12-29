import type {
  BotPicture,
  BotPictureColour,
  CatCoatsId,
  GummyMaterial,
  PixelGuildCompanion,
} from "@/shared/api";

// The product's eleven colours, in catalogue order for deterministic hash
// derivation from a Bot's name.
export const BOT_COLOURS = [
  "black",
  "blue",
  "brown",
  "cyan",
  "gray",
  "green",
  "magenta",
  "orange",
  "red",
  "violet",
  "yellow",
] as const satisfies readonly BotPictureColour[];

export type BotColour = BotPictureColour;

// Presentation order for colour swatch pickers (warm-to-cool spectrum).
export const BOT_PICTURE_COLOURS = [
  "black",
  "brown",
  "red",
  "orange",
  "yellow",
  "green",
  "cyan",
  "blue",
  "violet",
  "magenta",
  "gray",
] as const satisfies readonly BotColour[];

const COLOUR_SET: ReadonlySet<string> = new Set(BOT_COLOURS);

export function isBotColour(value: unknown): value is BotColour {
  return typeof value === "string" && COLOUR_SET.has(value);
}

// Extracts the colour from any picture variant that carries one. Engines that
// do not use the shared eleven-colour coat palette return null.
export function pictureColour(picture: BotPicture | null | undefined): BotColour | null {
  if (picture == null || typeof picture !== "object" || !("colour" in picture)) return null;
  return isBotColour(picture.colour) ? picture.colour : null;
}

// FNV-1a over the name, then the SplitMix32 finalizer. The finalizer pulls
// the high bits down, so two names that differ in one letter do not land on
// neighbouring values.
export function hashName(name: string): number {
  let hash = 0x811c9dc5;
  for (let index = 0; index < name.length; index += 1) {
    hash ^= name.charCodeAt(index);
    hash = Math.imul(hash, 0x01000193);
  }
  hash = Math.imul(hash ^ (hash >>> 16), 0x21f0aaad);
  hash = Math.imul(hash ^ (hash >>> 15), 0x735a2d97);
  hash ^= hash >>> 15;
  return hash >>> 0;
}

export function botColour(name: string): BotColour {
  return BOT_COLOURS[hashName(name) % BOT_COLOURS.length] ?? "gray";
}

export function randomBotColour(): BotColour {
  return BOT_COLOURS[Math.floor(Math.random() * BOT_COLOURS.length)] ?? "violet";
}

// The eleven ink tokens (`--bav-ink-*`) are the WCAG-AA text companions of the
// picture colours. Pictures without an explicit coat colour map onto the one
// ink that reads as their material, coat, or companion at a glance.
const GUMMY_INK: Record<GummyMaterial, BotPictureColour> = {
  raspberry: "red",
  sea_salt: "blue",
  galaxy: "violet",
  lime: "green",
  amber: "orange",
  peach: "yellow",
};

const CAT_COATS_INK: Record<CatCoatsId, BotPictureColour> = {
  calico: "orange",
  tuxedo: "black",
  marmalade: "red",
  siamese: "brown",
  silver: "gray",
  peach: "magenta",
  butter: "yellow",
  snow: "cyan",
};

const PIXEL_GUILD_INK: Record<PixelGuildCompanion, BotPictureColour> = {
  die: "violet",
  cat: "orange",
  kingfisher: "blue",
  mage: "magenta",
  botanist: "green",
  tinker: "brown",
  ghost: "cyan",
  rabbit: "gray",
  crafter: "brown",
  bear: "brown",
  owl: "yellow",
  dragon: "red",
  penguin: "black",
  jelly: "cyan",
  fox: "orange",
  shroom: "red",
};

function tableInk<T extends string>(
  table: Record<T, BotPictureColour>,
  key: unknown,
  name: string,
): BotPictureColour {
  return typeof key === "string" && Object.hasOwn(table, key) ? table[key as T] : botColour(name);
}

/**
 * The ink colour a Bot link draws for a Bot's picture: coat colours and
 * pictures with a colour take that colour; vermilion, Gummy, CatCoats, and
 * PixelGuild derive one of the same eleven inks; a missing or unknown picture
 * falls back to the name's deterministic colour.
 */
export function botInkColour(
  picture: BotPicture | null | undefined,
  name: string,
): BotPictureColour {
  if (picture == null || typeof picture !== "object") return botColour(name);
  switch (picture.engine) {
    case "grokbot":
    case "cat_ears":
      return isBotColour(picture.colour) ? picture.colour : botColour(name);
    case "vermilion":
      return "red";
    case "gummy":
      return tableInk(GUMMY_INK, picture.material, name);
    case "cat_coats":
      return tableInk(CAT_COATS_INK, picture.cat, name);
    case "pixel_guild":
      return tableInk(PIXEL_GUILD_INK, picture.companion, name);
    default:
      return botColour(name);
  }
}
