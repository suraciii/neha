import type { AvatarEngine } from "../../engine";
import PixelGuildAvatar, { type PixelGuildPicture } from "./PixelGuildAvatar";
import PixelGuildControls, { pixelGuildLabel } from "./PixelGuildControls";
import {
  isValidPixelGuildCompanion,
  isValidPixelGuildVariant,
  nextPixelGuildLook,
  PIXEL_GUILD_COMPANIONS,
  PIXEL_GUILD_VARIANTS,
  pixelGuildArt,
  pixelGuildCompanionForName,
  pixelGuildVariantForName,
  randomPixelGuildCompanion,
  randomPixelGuildVariant,
} from "./pixelGuildArt";

export type { PixelGuildPicture } from "./PixelGuildAvatar";
export type { PixelGuildArt, PixelGuildArtOptions } from "./pixelGuildArt";
export {
  nextPixelGuildLook,
  PIXEL_GUILD_COMPANIONS,
  PIXEL_GUILD_VARIANTS,
  pixelGuildArt,
  pixelGuildCompanionForName,
  pixelGuildVariantForName,
};

export const pixelGuildEngine: AvatarEngine<PixelGuildPicture> = {
  id: "pixel_guild",
  labelKey: "bot.picture.engine.pixelGuild",
  isValid(picture): picture is PixelGuildPicture {
    if (picture == null || typeof picture !== "object") return false;
    const candidate = picture as Record<string, unknown>;
    return (
      candidate.engine === "pixel_guild" &&
      isValidPixelGuildCompanion(candidate.companion) &&
      isValidPixelGuildVariant(candidate.variant)
    );
  },
  derive(name) {
    return {
      engine: "pixel_guild",
      companion: pixelGuildCompanionForName(name),
      variant: pixelGuildVariantForName(name),
    };
  },
  random() {
    return {
      engine: "pixel_guild",
      companion: randomPixelGuildCompanion(),
      variant: randomPixelGuildVariant(),
    };
  },
  adaptFrom(previous, name) {
    if (pixelGuildEngine.isValid(previous)) {
      return previous;
    }
    const trimmed = name.trim();
    return {
      engine: "pixel_guild",
      companion: trimmed !== "" ? pixelGuildCompanionForName(trimmed) : randomPixelGuildCompanion(),
      variant: trimmed !== "" ? pixelGuildVariantForName(trimmed) : "a",
    };
  },
  describe(picture) {
    return pixelGuildLabel(picture.companion, picture.variant);
  },
  Render: PixelGuildAvatar,
  Controls: PixelGuildControls,
};
