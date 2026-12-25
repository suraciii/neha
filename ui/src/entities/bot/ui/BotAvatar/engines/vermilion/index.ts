import { lazy } from "solid-js";
import { t } from "@/shared/i18n";
import type { AvatarEngine } from "../../engine";
import VermilionAvatar, {
  resetVermilionAtlasCacheForTests,
  type VermilionPicture,
} from "./VermilionAvatar";
import {
  VERMILION_ASSETS,
  VERMILION_ATLAS_SCALE,
  VERMILION_CLIPS,
  VERMILION_CUE_LABEL_KEYS,
  VERMILION_CUES,
  VERMILION_FRAME_MS,
  VERMILION_STATIC_SCALE,
  VERMILION_STILL_SRC,
  type VermilionChatCue,
  type VermilionClipSpec,
  type VermilionCue,
  type VermilionPlaybackMode,
  vermilionCellRect,
  vermilionFrameIndex,
  vermilionPlaybackMode,
} from "./vermilionMotion";

const LazyVermilionControls = lazy(() => import("./VermilionControls"));

export type {
  VermilionChatCue,
  VermilionClipSpec,
  VermilionCue,
  VermilionPicture,
  VermilionPlaybackMode,
};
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
  vermilionFrameIndex,
  vermilionPlaybackMode,
};

export const vermilionEngine: AvatarEngine<VermilionPicture> = {
  id: "vermilion",
  labelKey: "bot.picture.engine.vermilion",
  isValid(picture): picture is VermilionPicture {
    if (picture == null || typeof picture !== "object") return false;
    return (picture as Record<string, unknown>).engine === "vermilion";
  },
  derive() {
    return { engine: "vermilion" };
  },
  random() {
    return { engine: "vermilion" };
  },
  adaptFrom() {
    return { engine: "vermilion" };
  },
  describe() {
    return t("bot.picture.engine.vermilion");
  },
  Render: VermilionAvatar,
  Controls: LazyVermilionControls,
};
