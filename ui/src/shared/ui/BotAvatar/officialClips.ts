// The desktop engine's motion recipes for the states this client shows:
// Idle_B, Working_B, Blocked_A, Done_A, and Done_B. They are captured keyframe
// tracks, not hand-written sine curves; the 2D layer samples them while the
// desktop projects the same rotations through its 3D body mesh.
import raw from "./officialClips.json";

export interface ClipTrack<T> {
  t: number;
  v: T;
  ease?: number[];
}

export interface Clip {
  duration: number;
  tracks: {
    position?: ClipTrack<number[]>[];
    rotation?: ClipTrack<number[]>[];
    squash?: ClipTrack<number[]>[];
    expression?: ClipTrack<string>[];
  };
}

export type ClipName = "Idle_B" | "Working_B" | "Blocked_A" | "Done_A" | "Done_B";

export const OFFICIAL_CLIPS = raw as Record<ClipName, Clip>;
