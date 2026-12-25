import { lazy } from "solid-js";
import { t } from "@/shared/i18n";
import type { AvatarEngine } from "../../engine";
import {
  botColour,
  botColourLabel,
  isBotColour,
  pictureColour,
  randomBotColour,
} from "../../palette";
import type { GrokbotPicture } from "./GrokbotAvatar";
import {
  GROKBOT_GAZE_LABEL_KEYS,
  GROKBOT_GAZES,
  GROKBOT_SHAPES,
  grokbotGazeForName,
  grokbotShapeForName,
  isValidGrokbotGaze,
  isValidGrokbotShape,
  nextGrokbotLook,
  randomGrokbotGaze,
  randomGrokbotShape,
} from "./meta";

export type { GrokbotPicture } from "./GrokbotAvatar";
export type { GrokbotArt, GrokbotArtOptions, GrokbotPoseArt } from "./grokbotArt";
export { GROKBOT_GAZES, GROKBOT_SHAPES, grokbotGazeForName, grokbotShapeForName, nextGrokbotLook };

const LazyGrokbotAvatar = lazy(() => import("./GrokbotAvatar"));
const LazyGrokbotControls = lazy(() => import("./GrokbotControls"));

export const grokbotEngine: AvatarEngine<GrokbotPicture> = {
  id: "grokbot",
  labelKey: "bot.picture.engine.grokbot",
  isValid(picture): picture is GrokbotPicture {
    if (picture == null || typeof picture !== "object") return false;
    const candidate = picture as Record<string, unknown>;
    return (
      candidate.engine === "grokbot" &&
      isValidGrokbotShape(candidate.shape) &&
      isValidGrokbotGaze(candidate.gaze) &&
      isBotColour(candidate.colour)
    );
  },
  derive(name) {
    return {
      engine: "grokbot",
      shape: grokbotShapeForName(name),
      gaze: grokbotGazeForName(name),
      colour: botColour(name),
    };
  },
  random(hint) {
    const trimmed = hint?.name?.trim() ?? "";
    return {
      engine: "grokbot",
      shape: randomGrokbotShape(),
      gaze: randomGrokbotGaze(),
      colour: hint?.colour ?? (trimmed !== "" ? botColour(trimmed) : randomBotColour()),
    };
  },
  adaptFrom(previous, name) {
    const trimmed = name.trim();
    const colour = pictureColour(previous) ?? (trimmed !== "" ? botColour(trimmed) : "blue");
    if (grokbotEngine.isValid(previous)) {
      return { ...previous, colour };
    }
    return {
      engine: "grokbot",
      shape: trimmed !== "" ? grokbotShapeForName(trimmed) : randomGrokbotShape(),
      gaze: trimmed !== "" ? grokbotGazeForName(trimmed) : "up",
      colour,
    };
  },
  describe(picture) {
    return t("bot.picture.grokbot.summary", {
      colour: botColourLabel(picture.colour),
      gaze: t(GROKBOT_GAZE_LABEL_KEYS[picture.gaze]),
    });
  },
  Render: LazyGrokbotAvatar,
  Controls: LazyGrokbotControls,
};
