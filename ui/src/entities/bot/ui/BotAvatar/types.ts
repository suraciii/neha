import type { BotPicture } from "@/shared/api";
import type { AnyAvatarEngine } from "./engine";

export type BotState = "idle" | "working" | "waiting" | "blocked" | "thinking" | "done" | "unread";

export type BotSize = "sm" | "md" | "lg" | "xl";

export interface BotAvatarProps {
  name: string;
  /** A picture the User or Space chose; absent derives one from the default engine and name. */
  picture?: BotPicture | null;
  state?: BotState;
  size?: BotSize;
  /** The exact still by default; `front` runs the live layer in create/edit previews. */
  pose?: "still" | "front";
  /** Whether to draw the corner status dot on compact sizes; XL previews never show a dot. */
  showDot?: boolean;
  /** Optional engine table override; defaults to the built-in registry. */
  engines?: readonly AnyAvatarEngine[];
  class?: string;
}
