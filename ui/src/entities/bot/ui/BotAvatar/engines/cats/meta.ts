import type { CatCoatsId, CatEarsId } from "@/shared/api";
import type { MessageKey } from "@/shared/i18n";

export const CAT_EARS_IDS: readonly CatEarsId[] = [
  "listen",
  "side",
  "grin",
  "wink",
  "perch",
  "hello",
  "nap",
  "wonder",
];

export const CAT_COATS_IDS: readonly CatCoatsId[] = [
  "calico",
  "tuxedo",
  "marmalade",
  "siamese",
  "silver",
  "peach",
  "butter",
  "snow",
];

export const CAT_EARS_LABEL_KEYS: Record<CatEarsId, MessageKey> = {
  listen: "bot.picture.catEars.listen",
  side: "bot.picture.catEars.side",
  grin: "bot.picture.catEars.grin",
  wink: "bot.picture.catEars.wink",
  perch: "bot.picture.catEars.perch",
  hello: "bot.picture.catEars.hello",
  nap: "bot.picture.catEars.nap",
  wonder: "bot.picture.catEars.wonder",
};

export const CAT_COATS_LABEL_KEYS: Record<CatCoatsId, MessageKey> = {
  calico: "bot.picture.catCoats.calico",
  tuxedo: "bot.picture.catCoats.tuxedo",
  marmalade: "bot.picture.catCoats.marmalade",
  siamese: "bot.picture.catCoats.siamese",
  silver: "bot.picture.catCoats.silver",
  peach: "bot.picture.catCoats.peach",
  butter: "bot.picture.catCoats.butter",
  snow: "bot.picture.catCoats.snow",
};

// One uniformly different value from the list: the shared "random" step for
// both Cat series, so the editor and its shuffle controls never repeat the
// current coat or pose.
export function nextCatOption<T extends string>(items: readonly T[], current: T): T {
  const currentIdx = items.indexOf(current);
  const count = items.length;
  let pick: number;
  if (typeof crypto !== "undefined" && typeof crypto.getRandomValues === "function") {
    const buf = new Uint32Array(1);
    crypto.getRandomValues(buf);
    pick = (buf[0] ?? 0) % (count - 1);
  } else {
    pick = Math.floor(Math.random() * (count - 1));
  }
  const nextIdx = currentIdx >= 0 && pick >= currentIdx ? pick + 1 : pick;
  return items[nextIdx] ?? items[0] ?? current;
}
