import type { BotState } from "../../types";

/**
 * Shared parametric pose driving both Neha Cats Series A (silhouette ears) and
 * Series B (illustrated coats). Ported directly from Neha-Cats-Source/beats.py.
 */
export interface CatPose {
  x: number;
  y: number;
  tilt: number;
  squeeze: number;
  left: number;
  right: number;
  lookx: number;
  looky: number;
  straight: number;
  open: number;
  attention: number;
  smile: number;
  doze: number;
  trouble: number;
  feet: number;
  tapL: number;
  tapR: number;
  paw: number;
  wave: number;
  whisk: number;
  nose: number;
}

export const CAT_MOTION_STATES = [
  "idle",
  "heard",
  "thinking",
  "working",
  "waiting",
  "blocked",
  "done",
  "nap",
] as const;

export type CatMotionState = (typeof CAT_MOTION_STATES)[number];

/** Duration in seconds of one cycle or one-shot beat for each motion state. */
export const CAT_DURATIONS: Record<CatMotionState, number> = {
  idle: 4.8,
  heard: 0.72,
  thinking: 3.2,
  working: 2.4,
  waiting: 0.92,
  blocked: 0.88,
  done: 1.16,
  nap: 4.8,
};

/** Representative keyframe time (seconds) used for static thumbnails and reduced motion. */
export const CAT_PEAKS: Record<CatMotionState, number> = {
  idle: 0.66,
  heard: 0.2,
  thinking: 1.96,
  working: 0.6,
  waiting: 0.84,
  blocked: 0.8,
  done: 0.52,
  nap: 1.8,
};

export function createCatPose(): CatPose {
  return {
    x: 0,
    y: 0,
    tilt: 0,
    squeeze: 0,
    left: 0,
    right: 0,
    lookx: 0,
    looky: 0,
    straight: 0,
    open: 1,
    attention: 0,
    smile: 0,
    doze: 0,
    trouble: 0,
    feet: 0,
    tapL: 0,
    tapR: 0,
    paw: 0,
    wave: 0,
    whisk: 0,
    nose: 0,
  };
}

export function smooth(a: number): number {
  const clamped = Math.min(1, Math.max(0, a));
  return 0.5 - 0.5 * Math.cos(Math.PI * clamped);
}

export function step(t: number, a: number, b: number): number {
  return smooth((t - a) / (b - a));
}

export function hold(t: number, a: number, b: number, c: number, d: number): number {
  return step(t, a, b) - step(t, c, d);
}

export function pulse(t: number, a: number, b: number, c: number): number {
  return hold(t, a, b, b, c);
}

/**
 * Relative SVG rig increments for the home roster's gentle working cycle.
 * All lengths are in the canonical 256-unit viewBox; `t` is milliseconds in
 * the 8,400 ms cycle. Every increment is zero (and both eye scales are 1) in
 * the rest windows, so the cycle starts and ends on the same open-eye pose.
 */
export interface RosterWorkPose {
  /** Head group translateY: -3 * pulse(300, 1350, 2800). */
  head: number;
  /** Eye group local translateX: 2.4 * hold(1260, 1600, 1990, 2460). */
  eyeX: number;
  /** Eye group local translateY: 2 * hold(1260, 1600, 1990, 2460). */
  eyeY: number;
  /** Eye scale X: 1 + .26 * blinkHold(620, 720, 760, 880). */
  eyeW: number;
  /** Eye scale Y: 1 - .78 * blinkHold(620, 720, 760, 880). */
  eyeH: number;
  /** Right paw translateY: -10 * liftPulse(1440, 1760, 2020) + 1.6 * pressPulse(1970, 2050, 2200). */
  paw: number;
  /** Right paw extra rotation around (182, 203): 3 * liftPulse - .5 * pressPulse. */
  tilt: number;
}

export function rosterWorkPose(t: number): RosterWorkPose {
  const headLift = pulse(t, 300, 1350, 2800);
  const blinkHold = hold(t, 620, 720, 760, 880);
  const gazeHold = hold(t, 1260, 1600, 1990, 2460);
  const pawLift = pulse(t, 1440, 1760, 2020);
  const pawPress = pulse(t, 1970, 2050, 2200);
  return {
    head: -3 * headLift,
    eyeX: 2.4 * gazeHold,
    eyeY: 2 * gazeHold,
    eyeW: 1 + 0.26 * blinkHold,
    eyeH: 1 - 0.78 * blinkHold,
    paw: -10 * pawLift + 1.6 * pawPress,
    tilt: 3 * pawLift - 0.5 * pawPress,
  };
}

export function blink(t: number, a: number, w = 0.18): number {
  return 1 - 0.94 * hold(t, a, a + w * 0.41, a + w * 0.51, a + w);
}

export function mixPose(start: CatPose, end: CatPose, ratio: number): CatPose {
  return {
    x: start.x + (end.x - start.x) * ratio,
    y: start.y + (end.y - start.y) * ratio,
    tilt: start.tilt + (end.tilt - start.tilt) * ratio,
    squeeze: start.squeeze + (end.squeeze - start.squeeze) * ratio,
    left: start.left + (end.left - start.left) * ratio,
    right: start.right + (end.right - start.right) * ratio,
    lookx: start.lookx + (end.lookx - start.lookx) * ratio,
    looky: start.looky + (end.looky - start.looky) * ratio,
    straight: start.straight + (end.straight - start.straight) * ratio,
    open: start.open + (end.open - start.open) * ratio,
    attention: start.attention + (end.attention - start.attention) * ratio,
    smile: start.smile + (end.smile - start.smile) * ratio,
    doze: start.doze + (end.doze - start.doze) * ratio,
    trouble: start.trouble + (end.trouble - start.trouble) * ratio,
    feet: start.feet + (end.feet - start.feet) * ratio,
    tapL: start.tapL + (end.tapL - start.tapL) * ratio,
    tapR: start.tapR + (end.tapR - start.tapR) * ratio,
    paw: start.paw + (end.paw - start.paw) * ratio,
    wave: start.wave + (end.wave - start.wave) * ratio,
    whisk: start.whisk + (end.whisk - start.whisk) * ratio,
    nose: start.nose + (end.nose - start.nose) * ratio,
  };
}

/**
 * Samples the motion curve for `key` at elapsed time `t` (seconds) for character
 * `who` (1..8). Preserves per-character personality traits across Series A & B.
 */
export function act(key: CatMotionState, t: number, who = 1): CatPose {
  const v = createCatPose();
  if (key === "idle") {
    const breath = Math.sin((Math.PI * t) / 4.8) ** 2;
    v.squeeze = -0.015 * breath;
    v.y = -1.8 * breath;
    v.right = pulse(t, 0.39, 0.6, 0.8) * 0.94 - 0.18 * pulse(t, 0.76, 0.87, 1);
    v.left = 0.52 * pulse(t, 0.63, 0.77, 0.98);
    v.open = blink(t, 1.38, 0.33);
    v.lookx = -9 * hold(t, 2.53, 2.81, 3.76, 4.14);
    v.looky = -3 * hold(t, 2.53, 2.86, 3.8, 4.26);
    v.tilt = 2 * hold(t, 2.66, 3.06, 3.76, 4.31);
    v.whisk = 0.42 * pulse(t, 0.61, 0.8, 1.05);
  } else if (key === "heard") {
    const pr = hold(t, 0, 0.116, 0.23, 0.53);
    const pr2 = hold(t, 0.052, 0.173, 0.27, 0.55);
    v.left = 1.04 * pr;
    v.right = 1.08 * pr2;
    const attention = hold(t, 0.035, 0.178, 0.35, 0.71);
    const lift = pulse(t, 0.03, 0.19, 0.345);
    const nod = pulse(t, 0.19, 0.355, 0.552);
    const res = pulse(t, 0.355, 0.535, 0.72);
    v.attention = attention;
    v.straight = attention;
    v.open = (1 + 0.135 * lift) * blink(t, 0.263, 0.166);
    v.y = -11 * lift + 8 * nod - 3 * res;
    v.squeeze = -0.047 * lift + 0.065 * nod - 0.018 * res;
    v.looky = -5 * lift + 8 * nod;
    v.whisk = pr2 * 0.85;
    v.nose = 0.7 * lift;
    if (who === 6) {
      v.right += 0.45 * pulse(t, 0.33, 0.44, 0.57);
    }
  } else if (key === "thinking") {
    const other = hold(t, 1.18, 1.51, 2.61, 3.07);
    const head = hold(t, 1.28, 1.77, 2.63, 3.2);
    v.attention = 1;
    v.straight = 0.88;
    v.lookx = 13 - 29 * other;
    v.looky = -15 + 4 * pulse(t, 1.08, 1.25, 1.47) + 4 * pulse(t, 2.55, 2.74, 2.97);
    v.tilt = -10 + 22 * head;
    v.x = 2 - 5 * head;
    v.y = -2 + 2 * Math.sin((Math.PI * t) / 3.2) ** 2;
    v.left = -0.53 + 0.94 * other + 0.45 * pulse(t, 0.35, 0.56, 0.77);
    v.right = 0.44 - 1.06 * other + 0.42 * pulse(t, 1.81, 1.98, 2.18);
    v.open = 0.97 * blink(t, 1.17, 0.164);
    v.whisk = 0.36 - 0.77 * head;
  } else if (key === "working") {
    v.attention = 1;
    v.straight = 1;
    v.feet = 1;
    v.tapL = pulse(t, 0.08, 0.25, 0.46) + pulse(t, 0.77, 0.94, 1.18);
    v.tapR = pulse(t, 0.42, 0.6, 0.83) + pulse(t, 1.14, 1.31, 1.55);
    const roll = v.tapL - v.tapR;
    const force = v.tapL + v.tapR;
    v.lookx = 6 * roll;
    v.looky = 12 - 3 * force;
    v.tilt = -3.2 * roll;
    v.x = -2.8 * roll;
    v.y = -1 - 3.5 * force;
    v.squeeze = 0.046 - 0.035 * force;
    v.left = 0.22 + v.tapR * 0.28;
    v.right = 0.22 + v.tapL * 0.28;
    v.open = 0.77 * blink(t, 1.77, 0.19);
    v.whisk = -0.63 + 0.28 * force;
  } else if (key === "waiting") {
    const raisePaw = step(t, 0.119, 0.45);
    const overshoot = pulse(t, 0.29, 0.467, 0.76);
    const settle = step(t, 0, 0.315);
    v.attention = settle;
    v.straight = settle;
    v.x = -8 * settle;
    v.y = -5 * settle + 2.5 * overshoot;
    v.tilt = 7 * settle + 3 * overshoot;
    v.open = 1 + 0.075 * settle;
    v.lookx = -3 * settle;
    v.looky = -2 * settle;
    v.whisk = 0.55 * settle;
    v.left = 0.37 * settle;
    v.right = 0.92 * settle;
    v.paw = raisePaw;
    v.wave = -0.2 * raisePaw + 0.75 * overshoot;
  } else if (key === "blocked") {
    v.attention = step(t, 0, 0.14);
    v.straight = v.attention;
    v.trouble = step(t, 0, 0.34);
    const f = step(t, 0.04, 0.3);
    v.left = -f;
    v.right = -step(t, 0.07, 0.36);
    v.open = blink(t, 0.09, 0.188) * (1 - 0.18 * f);
    v.looky = 4 * f;
    v.whisk = -f;
    v.squeeze = 0.062 * f;
    v.y = 5 * f;
    v.tilt = 4 * f + 5 * pulse(t, 0.15, 0.32, 0.5) - 7 * pulse(t, 0.32, 0.52, 0.78);
    v.x = 4 * pulse(t, 0.14, 0.32, 0.51) - 4 * pulse(t, 0.32, 0.52, 0.8);
  } else if (key === "done") {
    const prep = pulse(t, 0, 0.135, 0.27);
    const rise = pulse(t, 0.135, 0.34, 0.55);
    const land = pulse(t, 0.45, 0.57, 0.77);
    const follow = pulse(t, 0.57, 0.76, 0.97);
    v.squeeze = 0.09 * prep - 0.039 * rise + 0.074 * land - 0.017 * follow;
    v.y = 7 * prep - 14 * rise + 6 * land - 2 * follow;
    v.tilt = 6 * rise - 2 * land;
    v.left = 0.82 * rise - 0.54 * land + 0.31 * follow;
    v.right = 0.94 * rise - 0.63 * land + 0.41 * follow;
    v.smile = hold(t, 0.095, 0.239, 0.83, 1.13);
    v.straight = 0.55 * v.smile;
    v.whisk = 1.05 * v.smile;
    v.nose = v.smile;
    if (who === 3) {
      v.tilt += 4.6 * hold(t, 0.21, 0.39, 0.81, 1.16);
    }
  } else if (key === "nap") {
    const b = Math.sin((Math.PI * t) / 4.8) ** 2;
    v.straight = 0.66;
    v.doze = 1;
    v.tilt = 7.5;
    v.left = -0.36 + 0.45 * pulse(t, 3.25, 3.44, 3.76);
    v.right = -0.41;
    v.y = 12 - 5 * b;
    v.squeeze = 0.115 - 0.044 * b;
    v.looky = 9;
    v.whisk = -0.49;
    v.feet = 0.9;
  }

  if (who === 3 && (key === "idle" || key === "heard" || key === "done")) {
    v.attention = Math.max(v.attention, 1 - v.smile);
  }
  if (who === 7 && (key === "idle" || key === "heard" || key === "done")) {
    v.attention = 1;
    v.open *= 0.8 + 0.2 * v.straight;
  }
  return v;
}

export function botStateToCatMotion(state: BotState): CatMotionState {
  switch (state) {
    case "thinking":
    case "working":
    case "waiting":
    case "blocked":
    case "done":
      return state;
    default:
      return "idle";
  }
}

/** Static pose used on still surfaces, thumbnails, and reduced-motion views. */
export function staticCatPose(state: CatMotionState, who: number): CatPose {
  if (state === "idle") {
    // Resting neutral pose preserves each character's iconic idle personality
    // (wink on cat 4, perch on cat 5, half-lidded on cat 7) without mid-twitch ears.
    return act("idle", 0, who);
  }
  return act(state, CAT_PEAKS[state], who);
}
