import { lazy } from "solid-js";
import type { CatCoatsId, CatEarsId } from "@/shared/api";
import { t } from "@/shared/i18n";
import type { AvatarEngine } from "../../engine";
import {
  botColour,
  botColourLabel,
  hashName,
  isBotColour,
  pictureColour,
  randomBotColour,
} from "../../palette";
import type { CatCoatsPicture, CatEarsPicture } from "./CatAvatar";
import { CAT_COATS_IDS, CAT_COATS_LABEL_KEYS, CAT_EARS_IDS, CAT_EARS_LABEL_KEYS } from "./meta";

export type { CatMotionState, CatPose } from "./beats";
export type { CatCoatsPicture, CatEarsPicture } from "./CatAvatar";
export type { CatRenderOptions, CatSeries } from "./paint";
export { CAT_COATS_IDS, CAT_EARS_IDS };

const LazyCatEarsAvatar = lazy(() =>
  import("./CatAvatar").then((mod) => ({ default: mod.CatEarsAvatar })),
);
const LazyCatCoatsAvatar = lazy(() =>
  import("./CatAvatar").then((mod) => ({ default: mod.CatCoatsAvatar })),
);
const LazyCatEarsControls = lazy(() =>
  import("./CatControls").then((mod) => ({ default: mod.CatEarsControls })),
);
const LazyCatCoatsControls = lazy(() =>
  import("./CatControls").then((mod) => ({ default: mod.CatCoatsControls })),
);

const EARS_SET = new Set<string>(CAT_EARS_IDS);
const COATS_SET = new Set<string>(CAT_COATS_IDS);

export function isValidCatEarsId(value: unknown): value is CatEarsId {
  return typeof value === "string" && EARS_SET.has(value);
}

export function isValidCatCoatsId(value: unknown): value is CatCoatsId {
  return typeof value === "string" && COATS_SET.has(value);
}

function randomFrom<T>(items: readonly T[], fallback: T): T {
  let idx: number;
  if (typeof crypto !== "undefined" && typeof crypto.getRandomValues === "function") {
    const buf = new Uint32Array(1);
    crypto.getRandomValues(buf);
    idx = (buf[0] ?? 0) % items.length;
  } else {
    idx = Math.floor(Math.random() * items.length);
  }
  return items[idx] ?? fallback;
}

export function catEarsForName(name: string): CatEarsId {
  return CAT_EARS_IDS[(hashName(name) >>> 8) % CAT_EARS_IDS.length] ?? "listen";
}

export function catCoatsForName(name: string): CatCoatsId {
  return CAT_COATS_IDS[(hashName(name) >>> 8) % CAT_COATS_IDS.length] ?? "calico";
}

export const catEarsEngine: AvatarEngine<CatEarsPicture> = {
  id: "cat_ears",
  labelKey: "bot.picture.engine.catEars",
  isValid(picture): picture is CatEarsPicture {
    if (picture == null || typeof picture !== "object") return false;
    const candidate = picture as Record<string, unknown>;
    return (
      candidate.engine === "cat_ears" &&
      isValidCatEarsId(candidate.cat) &&
      isBotColour(candidate.colour)
    );
  },
  derive(name) {
    return {
      engine: "cat_ears",
      cat: catEarsForName(name),
      colour: botColour(name),
    };
  },
  random(hint) {
    const trimmed = hint?.name?.trim() ?? "";
    return {
      engine: "cat_ears",
      cat: randomFrom(CAT_EARS_IDS, "listen"),
      colour: hint?.colour ?? (trimmed !== "" ? botColour(trimmed) : randomBotColour()),
    };
  },
  adaptFrom(previous, name) {
    const trimmed = name.trim();
    const colour = pictureColour(previous) ?? (trimmed !== "" ? botColour(trimmed) : "violet");
    if (catEarsEngine.isValid(previous)) {
      return { ...previous, colour };
    }
    return {
      engine: "cat_ears",
      cat: trimmed !== "" ? catEarsForName(trimmed) : randomFrom(CAT_EARS_IDS, "listen"),
      colour,
    };
  },
  describe(picture) {
    return t("bot.picture.catEars.summary", {
      colour: botColourLabel(picture.colour),
      cat: t(CAT_EARS_LABEL_KEYS[picture.cat]),
    });
  },
  Render: LazyCatEarsAvatar,
  Controls: LazyCatEarsControls,
};

export const catCoatsEngine: AvatarEngine<CatCoatsPicture> = {
  id: "cat_coats",
  labelKey: "bot.picture.engine.catCoats",
  isValid(picture): picture is CatCoatsPicture {
    if (picture == null || typeof picture !== "object") return false;
    const candidate = picture as Record<string, unknown>;
    return candidate.engine === "cat_coats" && isValidCatCoatsId(candidate.cat);
  },
  derive(name) {
    return {
      engine: "cat_coats",
      cat: catCoatsForName(name),
    };
  },
  random() {
    return {
      engine: "cat_coats",
      cat: randomFrom(CAT_COATS_IDS, "calico"),
    };
  },
  adaptFrom(previous, name) {
    if (catCoatsEngine.isValid(previous)) {
      return previous;
    }
    const trimmed = name.trim();
    return {
      engine: "cat_coats",
      cat: trimmed !== "" ? catCoatsForName(trimmed) : randomFrom(CAT_COATS_IDS, "calico"),
    };
  },
  describe(picture) {
    return t(CAT_COATS_LABEL_KEYS[picture.cat]);
  },
  Render: LazyCatCoatsAvatar,
  Controls: LazyCatCoatsControls,
};
