import type { BotPicture, BotPictureColour } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";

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

const COLOUR_KEYS: Record<BotColour, MessageKey> = {
  black: "bots.colour.black",
  blue: "bots.colour.blue",
  brown: "bots.colour.brown",
  cyan: "bots.colour.cyan",
  gray: "bots.colour.gray",
  green: "bots.colour.green",
  magenta: "bots.colour.magenta",
  orange: "bots.colour.orange",
  red: "bots.colour.red",
  violet: "bots.colour.violet",
  yellow: "bots.colour.yellow",
};

export function isBotColour(value: unknown): value is BotColour {
  return typeof value === "string" && COLOUR_SET.has(value);
}

export function botColourLabel(colour: BotColour): string {
  return t(COLOUR_KEYS[colour]);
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
