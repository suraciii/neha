import type { Component } from "solid-js";

import type { BotPicture } from "@/shared/api";
import type { MessageKey } from "@/shared/i18n";
import type { VermilionChatCue, VermilionCue } from "./engines/vermilion/vermilionMotion";
import type { BotColour } from "./palette";
import type { BotAvatarMotion, BotSize, BotState } from "./types";

export type BotPictureEngine = BotPicture["engine"];

export const DEFAULT_AVATAR_ENGINE: BotPictureEngine = "gummy";

export interface AvatarChangeMeta {
  /** True when the User explicitly picked a coat colour swatch. */
  colourChanged?: boolean;
  /** Optional live status announcement when an action changes visuals without changing the static label. */
  announcement?: string;
}

export interface AvatarRenderProps<P extends BotPicture = BotPicture> {
  picture: P;
  name: string;
  state: BotState;
  size: BotSize;
  /** True only in interactive previews (create/edit); identity surfaces stay still. */
  live: boolean;
  /** Optional one-shot chat motion cue for eligible vermilion Primary Bot surfaces. */
  chatCue?: VermilionChatCue | null;
  /** Optional admitted roster-work motion tier; engines stay still without it. */
  motion?: BotAvatarMotion;
  /** True while an admitted roster-work candidate is visible in the viewport. */
  visible?: boolean;
  /** Measured CSS box width for an admitted roster-work candidate. */
  boxWidth?: number;
  /** Reactive reduced-motion preference owned by the BotAvatar shell. */
  reducedMotion: boolean;
}

export interface AvatarControlsProps<P extends BotPicture = BotPicture> {
  picture: P;
  name: string;
  disabled?: boolean;
  /** Optional interactive motion state preview driven by the editor. */
  previewState?: BotState;
  onPreviewState?: (state: BotState) => void;
  /** Optional interactive vermilion cue preview driven by the editor. */
  previewCue?: VermilionChatCue | null;
  onPreviewCue?: (cue: VermilionCue | null) => void;
  onChange: (next: P, meta?: AvatarChangeMeta) => void;
}

/**
 * One self-contained Bot avatar series.
 *
 * The BotAvatar shell owns sizing, the state corner dot, the shared animation
 * clock, reduced-motion listening, and unknown-engine fallback. Each engine
 * owns only its own parameters, rendering, summary text, and editor controls.
 */
export interface AvatarEngine<P extends BotPicture = BotPicture> {
  readonly id: P["engine"];
  readonly labelKey: MessageKey;
  /** Runtime guard used before rendering persisted or external pictures. */
  isValid(picture: unknown): picture is P;
  /** Deterministic fallback picture derived solely from a Bot's name. */
  derive(name: string): P;
  /** Fresh random picture, optionally preserving a preferred colour. */
  random(hint?: { colour?: BotColour; name?: string }): P;
  /** Adapts a picture from another engine, keeping compatible traits (such as colour). */
  adaptFrom(previous: BotPicture, name: string): P;
  /** Localized short summary for status readouts and read-only views. */
  describe(picture: P): string;
  /** Artwork renderer rendered inside the square `.bav__art` slot. */
  Render: Component<AvatarRenderProps<P>>;
  /** Engine-specific customization controls rendered inside BotPictureEditor. */
  Controls: Component<AvatarControlsProps<P>>;
}

/**
 * Type-erased avatar engine used by the registry, shell, and editor so
 * individual engines stay strictly typed against their own BotPicture variant
 * under `strictFunctionTypes` even as more variants are added.
 */
export type AnyAvatarEngine = AvatarEngine<BotPicture>;

/**
 * Single narrow type-erasure boundary from a variant-specific engine to
 * `AnyAvatarEngine`. Every dispatch through `AnyAvatarEngine` is guarded by
 * `engine.isValid(picture)` before rendering or editing.
 */
export function eraseAvatarEngine<P extends BotPicture>(engine: AvatarEngine<P>): AnyAvatarEngine {
  return engine as unknown as AnyAvatarEngine;
}
