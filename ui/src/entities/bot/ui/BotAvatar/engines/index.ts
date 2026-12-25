import type { BotPicture } from "@/shared/api";
import {
  type AnyAvatarEngine,
  type AvatarEngine,
  type BotPictureEngine,
  DEFAULT_AVATAR_ENGINE,
  eraseAvatarEngine,
} from "../engine";
import { type BotColour, pictureColour } from "../palette";
import { catCoatsEngine, catEarsEngine } from "./cats";
import { diceEngine } from "./dice";
import { grokbotEngine } from "./grokbot";
import { gummyEngine } from "./gummy";
import { pixelGuildEngine } from "./pixelGuild";
import { vermilionEngine } from "./vermilion";

export type {
  CatCoatsPicture,
  CatEarsPicture,
  CatMotionState,
  CatPose,
  CatRenderOptions,
  CatSeries,
} from "./cats";
export {
  act as catAct,
  botStateToCatMotion,
  CAT_COATS_IDS,
  CAT_DURATIONS,
  CAT_EARS_IDS,
  CAT_MOTION_STATES,
  CAT_PEAKS,
  catCoatsEngine,
  catCoatsForName,
  catEarsEngine,
  catEarsForName,
  mixPose as mixCatPose,
  renderCatSvg,
  reshapePath as reshapeCatPath,
  staticCatPose,
} from "./cats";
export type { DiceArt, DiceArtOptions, DicePicture, DicePose } from "./dice";
export { botValue, DICE_POSES, diceArt, diceEngine, dieValue } from "./dice";
export type { GrokbotArt, GrokbotArtOptions, GrokbotPicture, GrokbotPoseArt } from "./grokbot";
export {
  GROKBOT_ART_TABLE,
  GROKBOT_GAZES,
  GROKBOT_SHAPES,
  grokbotArt,
  grokbotEngine,
  grokbotGazeForName,
  grokbotShapeForName,
  nextGrokbotLook,
} from "./grokbot";
export type { GummyAssetSet, GummyPicture } from "./gummy";
export {
  GUMMY_ASSETS,
  GUMMY_MATERIALS,
  gummyEngine,
  gummyMaterialForColour,
  gummyMaterialForName,
  nextGummyMaterial,
} from "./gummy";
export type { PixelGuildArt, PixelGuildArtOptions, PixelGuildPicture } from "./pixelGuild";
export {
  nextPixelGuildLook,
  PIXEL_GUILD_COMPANIONS,
  PIXEL_GUILD_VARIANTS,
  pixelGuildArt,
  pixelGuildCompanionForName,
  pixelGuildEngine,
  pixelGuildVariantForName,
} from "./pixelGuild";
export type {
  VermilionChatCue,
  VermilionClipSpec,
  VermilionCue,
  VermilionPicture,
  VermilionPlaybackMode,
} from "./vermilion";
export {
  resetVermilionAtlasCacheForTests,
  VERMILION_ASSETS,
  VERMILION_ATLAS_SCALE,
  VERMILION_CLIPS,
  VERMILION_CUE_LABEL_KEYS,
  VERMILION_CUES,
  VERMILION_FRAME_MS,
  VERMILION_STATIC_SCALE,
  VERMILION_STILL_SRC,
  vermilionCellRect,
  vermilionEngine,
  vermilionFrameIndex,
  vermilionPlaybackMode,
} from "./vermilion";

// Exhaustive static registry of built-in avatar engines. Adding a new variant
// to Rust's BotPicture and regenerating wire types causes TypeScript to require
// its engine entry here while keeping each engine strictly typed against its
// own variant.
export const ENGINE_REGISTRY = {
  vermilion: vermilionEngine,
  gummy: gummyEngine,
  dice: diceEngine,
  grokbot: grokbotEngine,
  cat_ears: catEarsEngine,
  cat_coats: catCoatsEngine,
  pixel_guild: pixelGuildEngine,
} satisfies {
  [K in BotPictureEngine]: AvatarEngine<Extract<BotPicture, { engine: K }>>;
};

const DEFAULT_ERASED_ENGINE: AnyAvatarEngine = eraseAvatarEngine(ENGINE_REGISTRY.gummy);

/**
 * Active avatar engines offered in picture pickers. The official vermilion
 * brand die replaces the legacy `dice` series for new choices while persisted
 * legacy `dice` pictures remain readable through `ALL_AVATAR_ENGINES`.
 */
export const AVATAR_ENGINES: readonly AnyAvatarEngine[] = [
  DEFAULT_ERASED_ENGINE,
  eraseAvatarEngine(ENGINE_REGISTRY.vermilion),
  eraseAvatarEngine(ENGINE_REGISTRY.grokbot),
  eraseAvatarEngine(ENGINE_REGISTRY.cat_ears),
  eraseAvatarEngine(ENGINE_REGISTRY.cat_coats),
  eraseAvatarEngine(ENGINE_REGISTRY.pixel_guild),
];

/** Complete built-in engine table including legacy `dice` for lossless rendering. */
export const ALL_AVATAR_ENGINES: readonly AnyAvatarEngine[] = [
  ...AVATAR_ENGINES,
  eraseAvatarEngine(ENGINE_REGISTRY.dice),
];

const LAST_ENGINE_STORAGE_KEY = "neha.avatarEngine";

function findEngine(
  id: string | undefined,
  engines: readonly AnyAvatarEngine[] = ALL_AVATAR_ENGINES,
): AnyAvatarEngine | undefined {
  if (id === undefined) return undefined;
  return engines.find((engine) => engine.id === id);
}

export function defaultEngine(
  engines: readonly AnyAvatarEngine[] = AVATAR_ENGINES,
): AnyAvatarEngine {
  return findEngine(DEFAULT_AVATAR_ENGINE, engines) ?? engines[0] ?? DEFAULT_ERASED_ENGINE;
}

export function resolveEngine(
  id: string | undefined,
  engines: readonly AnyAvatarEngine[] = ALL_AVATAR_ENGINES,
): AnyAvatarEngine {
  return findEngine(id, engines) ?? defaultEngine(engines);
}

// Resolves any persisted or external picture against the available engine list.
// An absent picture, an unknown engine id (e.g. from a newer server), or
// malformed parameters safely fall back to the default engine derived from name
// (preserving a valid coat colour when both pictures use the coat palette).
export function resolvePicture(
  picture: BotPicture | null | undefined,
  name: string,
  engines: readonly AnyAvatarEngine[] = ALL_AVATAR_ENGINES,
): { engine: AnyAvatarEngine; picture: BotPicture } {
  if (picture != null && typeof picture === "object") {
    const matched = findEngine(picture.engine, engines);
    if (matched?.isValid(picture)) {
      return { engine: matched, picture };
    }
  }
  const fallback = defaultEngine(engines);
  const derived = fallback.derive(name);
  const colour = pictureColour(picture);
  if (colour !== null && pictureColour(derived) !== null) {
    const tinted = { ...derived, colour } as BotPicture;
    if (fallback.isValid(tinted)) {
      return { engine: fallback, picture: tinted };
    }
  }
  return { engine: fallback, picture: derived };
}

export function randomPicture(
  engineId: BotPictureEngine = DEFAULT_AVATAR_ENGINE,
  hint?: { colour?: BotColour; name?: string },
  engines: readonly AnyAvatarEngine[] = AVATAR_ENGINES,
): BotPicture {
  return resolveEngine(engineId, engines).random(hint);
}

export function describePicture(
  picture: BotPicture | null | undefined,
  name: string,
  engines: readonly AnyAvatarEngine[] = ALL_AVATAR_ENGINES,
): string {
  const resolved = resolvePicture(picture, name, engines);
  return resolved.engine.describe(resolved.picture);
}

export function loadPreferredEngine(
  engines: readonly AnyAvatarEngine[] = AVATAR_ENGINES,
): BotPictureEngine {
  try {
    const saved =
      typeof localStorage !== "undefined" ? localStorage.getItem(LAST_ENGINE_STORAGE_KEY) : null;
    // The official vermilion brand die belongs to the Primary Bot; custom Bots
    // should not inherit it as their default even if saved earlier.
    const matched = saved && saved !== "vermilion" ? findEngine(saved, engines) : undefined;
    if (matched) return matched.id;
  } catch {
    // Private browsing or disabled storage falls back cleanly.
  }
  return defaultEngine(engines).id;
}

export function savePreferredEngine(engineId: BotPictureEngine): void {
  if (engineId === "vermilion") return;
  try {
    if (typeof localStorage !== "undefined") {
      localStorage.setItem(LAST_ENGINE_STORAGE_KEY, engineId);
    }
  } catch {
    // Ignore storage quota or private-mode errors.
  }
}
