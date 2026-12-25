import type { GummyMaterial } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { type BotColour, hashName } from "../../palette";
import amber96 from "./assets/amber-96.png";
import amber192 from "./assets/amber-192.png";
import galaxy96 from "./assets/galaxy-96.png";
import galaxy192 from "./assets/galaxy-192.png";
import lime96 from "./assets/lime-96.png";
import lime192 from "./assets/lime-192.png";
import peach96 from "./assets/peach-96.png";
import peach192 from "./assets/peach-192.png";
import raspberry96 from "./assets/raspberry-96.png";
import raspberry192 from "./assets/raspberry-192.png";
import seaSalt96 from "./assets/sea-salt-96.png";
import seaSalt192 from "./assets/sea-salt-192.png";

export const GUMMY_MATERIALS = [
  "raspberry",
  "sea_salt",
  "galaxy",
  "lime",
  "amber",
  "peach",
] as const satisfies readonly GummyMaterial[];

export interface GummyAssetSet {
  readonly s96: string;
  readonly s192: string;
}

export const GUMMY_ASSETS: Record<GummyMaterial, GummyAssetSet> = {
  raspberry: { s96: raspberry96, s192: raspberry192 },
  sea_salt: { s96: seaSalt96, s192: seaSalt192 },
  galaxy: { s96: galaxy96, s192: galaxy192 },
  lime: { s96: lime96, s192: lime192 },
  amber: { s96: amber96, s192: amber192 },
  peach: { s96: peach96, s192: peach192 },
};

const MATERIAL_SET: ReadonlySet<string> = new Set(GUMMY_MATERIALS);

export function isValidGummyMaterial(value: unknown): value is GummyMaterial {
  return typeof value === "string" && MATERIAL_SET.has(value);
}

export function gummyMaterialForName(name: string): GummyMaterial {
  return GUMMY_MATERIALS[(hashName(name) >>> 8) % GUMMY_MATERIALS.length] ?? "raspberry";
}

const COLOUR_TO_MATERIAL: Record<BotColour, GummyMaterial> = {
  red: "raspberry",
  blue: "sea_salt",
  cyan: "sea_salt",
  violet: "galaxy",
  black: "galaxy",
  gray: "galaxy",
  green: "lime",
  orange: "amber",
  yellow: "amber",
  brown: "amber",
  magenta: "peach",
};

export function gummyMaterialForColour(colour: BotColour): GummyMaterial {
  return COLOUR_TO_MATERIAL[colour];
}

export function randomGummyMaterial(): GummyMaterial {
  return GUMMY_MATERIALS[Math.floor(Math.random() * GUMMY_MATERIALS.length)] ?? "raspberry";
}

export const GUMMY_MATERIAL_LABEL_KEYS: Record<GummyMaterial, MessageKey> = {
  raspberry: "bot.picture.gummy.raspberry",
  sea_salt: "bot.picture.gummy.seaSalt",
  galaxy: "bot.picture.gummy.galaxy",
  lime: "bot.picture.gummy.lime",
  amber: "bot.picture.gummy.amber",
  peach: "bot.picture.gummy.peach",
};

export function gummyMaterialLabel(material: GummyMaterial): string {
  return t(GUMMY_MATERIAL_LABEL_KEYS[material]);
}

export function nextGummyMaterial(current: GummyMaterial): GummyMaterial {
  const currentIdx = GUMMY_MATERIALS.indexOf(current);
  const pick = Math.floor(Math.random() * (GUMMY_MATERIALS.length - 1));
  const nextIdx = currentIdx >= 0 && pick >= currentIdx ? pick + 1 : pick;
  return GUMMY_MATERIALS[nextIdx] ?? "raspberry";
}
