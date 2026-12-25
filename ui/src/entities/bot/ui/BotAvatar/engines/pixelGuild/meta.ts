import type { PixelGuildCompanion, PixelGuildVariant } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { hashName } from "../../palette";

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

export const PIXEL_GUILD_LABEL_KEYS: Record<
  PixelGuildCompanion,
  Record<PixelGuildVariant, MessageKey>
> = {
  die: { a: "bot.picture.pixelGuild.die.a", b: "bot.picture.pixelGuild.die.b" },
  cat: { a: "bot.picture.pixelGuild.cat.a", b: "bot.picture.pixelGuild.cat.b" },
  kingfisher: {
    a: "bot.picture.pixelGuild.kingfisher.a",
    b: "bot.picture.pixelGuild.kingfisher.b",
  },
  mage: { a: "bot.picture.pixelGuild.mage.a", b: "bot.picture.pixelGuild.mage.b" },
  botanist: { a: "bot.picture.pixelGuild.botanist.a", b: "bot.picture.pixelGuild.botanist.b" },
  tinker: { a: "bot.picture.pixelGuild.tinker.a", b: "bot.picture.pixelGuild.tinker.b" },
  ghost: { a: "bot.picture.pixelGuild.ghost.a", b: "bot.picture.pixelGuild.ghost.b" },
  rabbit: { a: "bot.picture.pixelGuild.rabbit.a", b: "bot.picture.pixelGuild.rabbit.b" },
  crafter: { a: "bot.picture.pixelGuild.crafter.a", b: "bot.picture.pixelGuild.crafter.b" },
  bear: { a: "bot.picture.pixelGuild.bear.a", b: "bot.picture.pixelGuild.bear.b" },
  owl: { a: "bot.picture.pixelGuild.owl.a", b: "bot.picture.pixelGuild.owl.b" },
  dragon: { a: "bot.picture.pixelGuild.dragon.a", b: "bot.picture.pixelGuild.dragon.b" },
  penguin: { a: "bot.picture.pixelGuild.penguin.a", b: "bot.picture.pixelGuild.penguin.b" },
  jelly: { a: "bot.picture.pixelGuild.jelly.a", b: "bot.picture.pixelGuild.jelly.b" },
  fox: { a: "bot.picture.pixelGuild.fox.a", b: "bot.picture.pixelGuild.fox.b" },
  shroom: { a: "bot.picture.pixelGuild.shroom.a", b: "bot.picture.pixelGuild.shroom.b" },
};

export function pixelGuildLabel(
  companion: PixelGuildCompanion,
  variant: PixelGuildVariant,
): string {
  return t(PIXEL_GUILD_LABEL_KEYS[companion][variant]);
}

const COMPANION_SET = new Set<string>(PIXEL_GUILD_COMPANIONS);
const VARIANT_SET = new Set<string>(PIXEL_GUILD_VARIANTS);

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
