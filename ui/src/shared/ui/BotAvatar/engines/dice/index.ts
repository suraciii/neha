import { t } from "@/shared/i18n";
import { rollD20 } from "@/shared/lib/d20";
import type { AvatarEngine } from "../../engine";
import { botColour, hashName, isBotColour, pictureColour, randomBotColour } from "../../palette";
import DiceAvatar, { type DicePicture } from "./DiceAvatar";
import DiceControls from "./DiceControls";
import { diceArt, dieValue, isValidDieValue } from "./diceArt";

export type { DicePicture } from "./DiceAvatar";
export type { DiceArt } from "./diceArt";
export { diceArt, dieValue };

// Deterministic d20 result derived from a Bot's name on an independent hash
// band from botColour(), so name-derived colour and value vary independently.
export function botValue(name: string): number {
  return ((hashName(name) >>> 8) % 20) + 1;
}

export const diceEngine: AvatarEngine<DicePicture> = {
  id: "dice",
  labelKey: "bot.picture.engine.dice",
  isValid(picture): picture is DicePicture {
    if (picture == null || typeof picture !== "object") return false;
    const candidate = picture as Record<string, unknown>;
    return (
      candidate.engine === "dice" &&
      isBotColour(candidate.colour) &&
      isValidDieValue(candidate.value)
    );
  },
  derive(name) {
    return {
      engine: "dice",
      colour: botColour(name),
      value: botValue(name),
    };
  },
  random(hint) {
    const trimmed = hint?.name?.trim() ?? "";
    return {
      engine: "dice",
      colour: hint?.colour ?? (trimmed !== "" ? botColour(trimmed) : randomBotColour()),
      value: rollD20(),
    };
  },
  adaptFrom(previous, name) {
    const trimmed = name.trim();
    const colour = pictureColour(previous) ?? (trimmed !== "" ? botColour(trimmed) : "violet");
    if (diceEngine.isValid(previous)) {
      return { ...previous, colour };
    }
    return {
      engine: "dice",
      colour,
      value: rollD20(),
    };
  },
  describe(picture) {
    return t("bots.new.rolled", { value: picture.value });
  },
  Render: DiceAvatar,
  Controls: DiceControls,
};
