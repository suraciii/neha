import type { MessageKey } from "@/shared/i18n";
import vermilion96 from "./assets/vermilion-96.png";
import vermilion192 from "./assets/vermilion-192.png";

export type VermilionCue = "empty" | "typing" | "work" | "ask" | "done";

export interface VermilionChatCue {
  readonly cue: VermilionCue;
  readonly seq: number;
}

export interface VermilionClipSpec {
  readonly sq: number;
  readonly count: number;
  readonly cols: number;
  readonly ms: number;
  readonly src: string;
  /** True when the clip settles on a non-01 pose (02 for typing, 06 for ask) until cleared. */
  readonly holdEnd: boolean;
}

/** Static 01 front-facing brand die assets for identity surfaces and fallbacks. */
export const VERMILION_ASSETS = {
  s96: vermilion96,
  s192: vermilion192,
} as const;

/** Static 01 single-cell atlas matching the motion clips' framing. */
export const VERMILION_STILL_SRC = "/icons/chat-die/still.webp";

/** Calibrated 25 fps (40 ms/frame) chat motion clips from the 2026-12-21 vermilion handoff. */
export const VERMILION_CLIPS: Record<VermilionCue, VermilionClipSpec> = {
  empty: {
    sq: 272,
    count: 19,
    cols: 5,
    ms: 720,
    src: "/icons/chat-die/empty.webp",
    holdEnd: false,
  },
  typing: {
    sq: 272,
    count: 11,
    cols: 4,
    ms: 400,
    src: "/icons/chat-die/typing.webp",
    holdEnd: true,
  },
  work: {
    sq: 272,
    count: 11,
    cols: 4,
    ms: 400,
    src: "/icons/chat-die/work.webp",
    holdEnd: false,
  },
  ask: {
    sq: 272,
    count: 12,
    cols: 4,
    ms: 440,
    src: "/icons/chat-die/ask.webp",
    holdEnd: true,
  },
  done: {
    sq: 272,
    count: 16,
    cols: 4,
    ms: 600,
    src: "/icons/chat-die/done.webp",
    holdEnd: false,
  },
};

export const VERMILION_CUES: readonly VermilionCue[] = ["empty", "typing", "work", "ask", "done"];

export const VERMILION_CUE_LABEL_KEYS: Record<VermilionCue, MessageKey> = {
  empty: "bot.picture.vermilion.cue.empty",
  typing: "bot.picture.vermilion.cue.typing",
  work: "bot.picture.vermilion.cue.work",
  ask: "bot.picture.vermilion.cue.ask",
  done: "bot.picture.vermilion.cue.done",
};

/** Frame interval in milliseconds from the handoff (25 Hz). */
export const VERMILION_FRAME_MS = 40;

/**
 * Optical scale aligning the static 01 asset (156/192 fill) and the padded
 * motion atlas cell (148/272 fill) to the standard BotAvatar slot (~0.92 fill),
 * matching the handoff's 1.48 × 1.14 calibration without distorting the die.
 */
export const VERMILION_STATIC_SCALE = 1.14;
export const VERMILION_ATLAS_SCALE = 1.48 * 1.14;

/** Maps elapsed milliseconds onto a valid frame index in `[0, spec.count - 1]`. */
export function vermilionFrameIndex(cue: VermilionCue, elapsedMs: number): number {
  const spec = VERMILION_CLIPS[cue];
  if (!Number.isFinite(elapsedMs) || elapsedMs <= 0) return 0;
  return Math.min(spec.count - 1, Math.round(elapsedMs / VERMILION_FRAME_MS));
}

/** Returns the source pixel rectangle for one valid cell; blank tail cells are never addressed. */
export function vermilionCellRect(
  cue: VermilionCue,
  frame: number,
): { sx: number; sy: number; sw: number; sh: number } {
  const spec = VERMILION_CLIPS[cue];
  const clamped = Math.min(spec.count - 1, Math.max(0, Math.floor(frame)));
  return {
    sx: (clamped % spec.cols) * spec.sq,
    sy: Math.floor(clamped / spec.cols) * spec.sq,
    sw: spec.sq,
    sh: spec.sq,
  };
}

export type VermilionPlaybackMode =
  | { readonly mode: "still" }
  | { readonly mode: "hold-end"; readonly cue: VermilionCue }
  | { readonly mode: "play"; readonly cue: VermilionCue };

/** Resolves how a requested cue should render under current reduced-motion rules. */
export function vermilionPlaybackMode(
  cue: VermilionCue | null | undefined,
  reducedMotion: boolean,
): VermilionPlaybackMode {
  if (!cue) return { mode: "still" };
  const spec = VERMILION_CLIPS[cue];
  if (reducedMotion) {
    return spec.holdEnd ? { mode: "hold-end", cue } : { mode: "still" };
  }
  return { mode: "play", cue };
}
