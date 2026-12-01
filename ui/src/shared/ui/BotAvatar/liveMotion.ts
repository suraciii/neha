// The live preview's motion. The desktop engine's Idle_B, Working_B, Blocked_A,
// Done_A, and Done_B recipes drive the states this client shows. This layer
// samples their position/rotation/squash/expression tracks into the 3D body;
// the desktop's separate zoom/scale channel is not applied.
import { type Clip, type ClipName, type ClipTrack, OFFICIAL_CLIPS } from "./officialClips";

export type LiveState = "idle" | "working" | "waiting" | "blocked" | "thinking" | "done" | "unread";

export interface Gaze {
  x: number;
  y: number;
}

export interface LiveFrame {
  yaw: number;
  pitch: number;
  roll: number;
  rotate: number;
  scaleX: number;
  scaleY: number;
  dx: number;
  dy: number;
  eyeX: number;
  eyeY: number;
  lid: number;
}

const CLIP_FOR_STATE: Record<LiveState, ClipName> = {
  idle: "Idle_B",
  working: "Working_B",
  waiting: "Idle_B",
  blocked: "Blocked_A",
  thinking: "Idle_B",
  done: "Done_A",
  unread: "Done_B",
};

function bezier(ease: number[] | undefined, progress: number): number {
  if (ease == null) return progress;
  const [x1 = 0, y1 = 0, x2 = 1, y2 = 1] = ease;
  const curve = (t: number, a: number, b: number) => {
    const u = 1 - t;
    return 3 * u * u * t * a + 3 * u * t * t * b + t * t * t;
  };
  let low = 0;
  let high = 1;
  for (let index = 0; index < 16; index += 1) {
    const mid = (low + high) / 2;
    if (curve(mid, x1, x2) < progress) low = mid;
    else high = mid;
  }
  return curve((low + high) / 2, y1, y2);
}

function sample<T extends number[]>(
  tracks: ClipTrack<T>[] | undefined,
  at: number,
  fallback: T,
): T {
  if (tracks == null || tracks.length === 0) return fallback;
  const first = tracks[0];
  if (first == null) return fallback;
  if (at <= first.t) return first.v;
  for (let index = 0; index < tracks.length; index += 1) {
    const current = tracks[index];
    const next = tracks[index + 1];
    if (current == null) continue;
    if (next == null || at < next.t) {
      if (next == null) return current.v;
      const span = Math.max(1e-6, next.t - current.t);
      const progress = bezier(current.ease, Math.max(0, Math.min(1, (at - current.t) / span)));
      return current.v.map(
        (value, axis) => value + ((next.v[axis] ?? value) - value) * progress,
      ) as T;
    }
  }
  return tracks.at(-1)?.v ?? fallback;
}

function expressionAt(clip: Clip, at: number): string | null {
  let value: string | null = null;
  for (const track of clip.tracks.expression ?? []) {
    if (track.t <= at) value = track.v;
  }
  return value;
}

function blinkAt(clip: Clip, at: number): number {
  let amount = 0;
  for (const track of clip.tracks.expression ?? []) {
    if (track.v !== "blink" || at < track.t) continue;
    const local = at - track.t;
    if (local < 0.16) amount = Math.max(amount, Math.sin((local / 0.16) * Math.PI));
  }
  return amount;
}

function baseLid(expression: string | null): number {
  switch (expression) {
    case "happy":
      return 0.58;
    case "confused":
      return 0.5;
    case "inspect":
      return 0.85;
    case "sleepy":
      return 0.35;
    default:
      return 1;
  }
}

function clamp(value: number, low: number, high: number): number {
  return Math.max(low, Math.min(high, value));
}

function clampUnit(value: number): number {
  return clamp(value, -1, 1);
}

export function hashSeed(name: string): number {
  let hash = 2166136261;
  for (let index = 0; index < name.length; index += 1) {
    hash ^= name.charCodeAt(index);
    hash = Math.imul(hash, 16777619);
  }
  return hash >>> 0;
}

// A deterministic frame: the same state, time, and seed always draw the same
// picture, so a screenshot or test can pin it.
export function liveFrame(
  state: LiveState,
  time: number,
  seed: number,
  gaze: Gaze = { x: 0, y: 0 },
  reduced = false,
): LiveFrame {
  if (reduced) {
    return {
      yaw: 0,
      pitch: 0,
      roll: 0,
      rotate: 0,
      scaleX: 1,
      scaleY: 1,
      dx: 0,
      dy: 0,
      eyeX: 0,
      eyeY: 0,
      lid: 1,
    };
  }
  const clip = OFFICIAL_CLIPS[CLIP_FOR_STATE[state]];
  const offset = ((seed % 997) / 997) * clip.duration;
  const at = (time + offset) % clip.duration;
  const position = sample<number[]>(clip.tracks.position, at, [0, 0]);
  const rotation = sample<number[]>(clip.tracks.rotation, at, [0, 0, 0]);
  const squash = sample<number[]>(clip.tracks.squash, at, [1, 1]);
  const expression = expressionAt(clip, at);
  const yaw = rotation[1] ?? 0;
  const pitch = rotation[0] ?? 0;
  const roll = rotation[2] ?? 0;
  const blink = blinkAt(clip, at);
  const gx = clampUnit(gaze.x);
  const gy = clampUnit(gaze.y);
  return {
    yaw,
    pitch,
    roll,
    rotate: clamp(yaw * 0.35 + roll * 0.15, -14, 14),
    scaleX: squash[0] ?? 1,
    scaleY: squash[1] ?? 1,
    dx: (position[0] ?? 0) * 24,
    dy: -(position[1] ?? 0) * 24,
    eyeX: clamp(yaw * 0.12 + gx * 4.2, -5, 5),
    eyeY: clamp(-pitch * 0.08 + roll * 0.06 + gy * 3.2, -4, 4),
    lid: Math.max(0.04, baseLid(expression) * (1 - blink * 0.95)),
  };
}

export function bodyTransform(
  base: string,
  center: number,
  scale: number,
  frame: LiveFrame,
): string {
  // The base scales the body's source coordinates into the 128 box. Put it to
  // the right so the motion's pivot and offsets are already in box units.
  const basePart = base ? ` ${base}` : "";
  return `translate(${frame.dx * scale} ${frame.dy * scale}) translate(${center} ${center}) rotate(${frame.rotate}) scale(${frame.scaleX} ${frame.scaleY}) translate(${-center} ${-center})${basePart}`;
}

export interface Point {
  x: number;
  y: number;
}

export function eyeTransform(center: Point, scale: number, frame: LiveFrame): string {
  return `translate(${frame.eyeX * scale} ${frame.eyeY * scale}) translate(${center.x} ${center.y}) scale(1 ${frame.lid}) translate(${-center.x} ${-center.y})`;
}
