import { lazy } from "solid-js";
import type { AvatarEngine } from "../../engine";
import { pictureColour } from "../../palette";
import GummyAvatar, { type GummyPicture } from "./GummyAvatar";
import {
  GUMMY_ASSETS,
  GUMMY_MATERIALS,
  gummyMaterialForColour,
  gummyMaterialForName,
  gummyMaterialLabel,
  isValidGummyMaterial,
  nextGummyMaterial,
  randomGummyMaterial,
} from "./gummyArt";

const LazyGummyControls = lazy(() => import("./GummyControls"));

export type { GummyPicture } from "./GummyAvatar";
export type { GummyAssetSet } from "./gummyArt";
export {
  GUMMY_ASSETS,
  GUMMY_MATERIALS,
  gummyMaterialForColour,
  gummyMaterialForName,
  nextGummyMaterial,
};

export const gummyEngine: AvatarEngine<GummyPicture> = {
  id: "gummy",
  labelKey: "bot.picture.engine.gummy",
  isValid(picture): picture is GummyPicture {
    if (picture == null || typeof picture !== "object") return false;
    const candidate = picture as Record<string, unknown>;
    return candidate.engine === "gummy" && isValidGummyMaterial(candidate.material);
  },
  derive(name) {
    return {
      engine: "gummy",
      material: gummyMaterialForName(name),
    };
  },
  random() {
    return {
      engine: "gummy",
      material: randomGummyMaterial(),
    };
  },
  adaptFrom(previous, name) {
    if (gummyEngine.isValid(previous)) {
      return previous;
    }
    const colour = pictureColour(previous);
    if (colour !== null) {
      return {
        engine: "gummy",
        material: gummyMaterialForColour(colour),
      };
    }
    const trimmed = name.trim();
    return {
      engine: "gummy",
      material: trimmed !== "" ? gummyMaterialForName(trimmed) : "raspberry",
    };
  },
  describe(picture) {
    return gummyMaterialLabel(picture.material);
  },
  Render: GummyAvatar,
  Controls: LazyGummyControls,
};
