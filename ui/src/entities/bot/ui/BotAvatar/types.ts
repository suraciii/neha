import type { BotPicture } from "@/shared/api";
import type { AnyAvatarEngine } from "./engine";
import type { VermilionChatCue } from "./engines/vermilion/vermilionMotion";

export type BotState = "idle" | "working" | "waiting" | "blocked" | "thinking" | "done" | "unread";

export type BotSize = "sm" | "md" | "lg" | "xl";

export type BotAvatarSurface = "app" | "desktop-orb";

export type BotAvatarChatCue = VermilionChatCue;

/** Optional ambient motion tier; only the home roster's Primary Bot asks for it. */
export type BotAvatarMotion = "roster-work";

export interface BotAvatarProps {
  name: string;
  /** A picture the User or Space chose; absent derives one from the default engine and name. */
  picture?: BotPicture | null;
  state?: BotState;
  size?: BotSize;
  /** Visual surface adapter: `"desktop-orb"` renders over arbitrary transparent desktops. */
  surface?: BotAvatarSurface;
  /** The exact still by default; `front` runs the live layer in create/edit previews. */
  pose?: "still" | "front";
  /** Optional gentle working motion for the owner's Primary Bot stage. */
  motion?: BotAvatarMotion;
  /** Optional one-shot vermilion chat motion cue; omitted on static identity surfaces. */
  chatCue?: BotAvatarChatCue | null;
  /** Whether to draw the corner status dot on compact sizes; XL previews never show a dot. */
  showDot?: boolean;
  /** Optional engine table override; defaults to the built-in registry. */
  engines?: readonly AnyAvatarEngine[];
  class?: string;
}
