import { lazy } from "solid-js";

export { default } from "./BotAvatar";
export type { BotPictureDialogProps, BotPictureEditorProps } from "./BotPictureEditor";
export const BotPictureDialog = lazy(() =>
  import("./BotPictureEditor").then((mod) => ({ default: mod.BotPictureDialog })),
);
export const BotPictureEditor = lazy(() =>
  import("./BotPictureEditor").then((mod) => ({ default: mod.BotPictureEditor })),
);
export { default as ColourPicker } from "./ColourPicker";
export type {
  AnyAvatarEngine,
  AvatarChangeMeta,
  AvatarControlsProps,
  AvatarEngine,
  AvatarRenderProps,
  BotPictureEngine,
} from "./engine";
export { eraseAvatarEngine } from "./engine";
export type {
  CatCoatsPicture,
  CatEarsPicture,
  CatMotionState,
  CatPose,
  CatRenderOptions,
  CatSeries,
  GrokbotArt,
  GrokbotArtOptions,
  GrokbotPicture,
  GrokbotPoseArt,
  GummyAssetSet,
  GummyPicture,
  PixelGuildArt,
  PixelGuildArtOptions,
  PixelGuildPicture,
  VermilionChatCue,
  VermilionClipSpec,
  VermilionCue,
  VermilionPicture,
  VermilionPlaybackMode,
} from "./engines";
export {
  AVATAR_ENGINES,
  CAT_COATS_IDS,
  CAT_EARS_IDS,
  catCoatsEngine,
  catCoatsForName,
  catEarsEngine,
  catEarsForName,
  describePicture,
  GROKBOT_GAZES,
  GROKBOT_SHAPES,
  GUMMY_ASSETS,
  GUMMY_MATERIALS,
  grokbotEngine,
  grokbotGazeForName,
  grokbotShapeForName,
  gummyEngine,
  gummyMaterialForColour,
  gummyMaterialForName,
  loadPreferredEngine,
  nextGrokbotLook,
  nextGummyMaterial,
  nextPixelGuildLook,
  PIXEL_GUILD_COMPANIONS,
  PIXEL_GUILD_VARIANTS,
  pixelGuildCompanionForName,
  pixelGuildEngine,
  pixelGuildVariantForName,
  randomPicture,
  resetVermilionAtlasCacheForTests,
  resolvePicture,
  savePreferredEngine,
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
} from "./engines";
export type { NewBotPictureDialogProps, NewBotPictureDraft } from "./NewBotPictureDialog";
export const NewBotPictureDialog = lazy(() =>
  import("./NewBotPictureDialog").then((mod) => ({ default: mod.NewBotPictureDialog })),
);
export type { BotColour } from "./palette";
export {
  BOT_COLOURS,
  BOT_PICTURE_COLOURS,
  botColour,
  botColourLabel,
  botInkColour,
  isBotColour,
  pictureColour,
} from "./palette";
export type {
  BotAvatarChatCue,
  BotAvatarMotion,
  BotAvatarProps,
  BotSize,
  BotState,
} from "./types";
