import { createEffect, createMemo, createSignal, createUniqueId } from "solid-js";

import type { BotPicture } from "@/shared/api";
import type { AvatarRenderProps } from "../../engine";
import { subscribe } from "../../liveTicker";
import { createRosterWorkClock } from "../../rosterWork";
import {
  act,
  botStateToCatMotion,
  CAT_DURATIONS,
  type CatMotionState,
  type CatPose,
  mixPose,
  type RosterWorkPose,
  rosterWorkPose,
  smooth,
  staticCatPose,
} from "./beats";
import { CAT_COATS_IDS, CAT_EARS_IDS, type CatSeries, renderCatSvg } from "./paint";

export type CatEarsPicture = Extract<BotPicture, { engine: "cat_ears" }>;
export type CatCoatsPicture = Extract<BotPicture, { engine: "cat_coats" }>;

const BLEND_SECONDS = 0.185;
const IDLE_FIRST_PAUSE_MS = 1800;
const IDLE_REPEAT_MIN_MS = 9000;
const IDLE_REPEAT_SPAN_MS = 4500;

function isLoopingMotion(state: CatMotionState): boolean {
  return state === "thinking" || state === "working" || state === "nap";
}

function isHoldMotion(state: CatMotionState): boolean {
  return state === "waiting" || state === "blocked";
}

function isTransientMotion(state: CatMotionState): boolean {
  return state === "heard" || state === "done";
}

function fmtRig(value: number): string {
  const rounded = Math.round(value * 1e5) / 1e5;
  return Object.is(rounded, -0) ? "0" : String(rounded);
}

interface CatRosterRig {
  setEnabled(enabled: boolean, options?: { reset?: boolean }): void;
  release(): void;
}

function createCatRosterRig(
  host: HTMLElement,
  series: CatSeries,
  catNum: number,
  uid: string,
): CatRosterRig {
  // The roster-work cycle starts from the grounded working pose, never the
  // expressive preview peak with one paw held up.
  host.innerHTML = renderCatSvg(series, catNum, act("working", 0, catNum), {
    uid,
    state: "working",
    animating: false,
  });
  const svg = host.querySelector("svg");
  const head = host.querySelector<SVGGElement>("[data-cat-head]");
  const gaze = host.querySelector<SVGGElement>("[data-cat-eyes]");
  const eyes = Array.from(host.querySelectorAll<SVGGElement>("[data-cat-eye]"));
  const paw = host.querySelector<SVGGElement>('[data-cat-foot="right"]');
  const pawCutout = host.querySelector<SVGGElement>('[data-cat-foot-cutout="right"]');
  if (!head || !gaze || !paw) {
    return { setEnabled: () => undefined, release: () => undefined };
  }

  const headBase = head.getAttribute("transform") ?? "";
  const gazeBase = gaze.getAttribute("transform") ?? "";
  const eyeBases = eyes.map((eye) => eye.getAttribute("transform") ?? "");
  const pawBase = paw.getAttribute("transform") ?? "";
  const cutoutBase = pawCutout?.getAttribute("transform") ?? null;

  const setTransform = (node: Element, value: string): void => {
    if (node.getAttribute("transform") !== value) node.setAttribute("transform", value);
  };

  const paint = (pose: RosterWorkPose): void => {
    setTransform(head, `translate(0 ${fmtRig(pose.head)}) ${headBase}`);
    setTransform(gaze, `${gazeBase} translate(${fmtRig(pose.eyeX)} ${fmtRig(pose.eyeY)})`);
    for (let index = 0; index < eyes.length; index += 1) {
      const eye = eyes[index];
      if (!eye) continue;
      setTransform(
        eye,
        `${eyeBases[index] ?? ""} scale(${fmtRig(pose.eyeW)} ${fmtRig(pose.eyeH)})`,
      );
    }
    const pawTransform = `translate(0 ${fmtRig(pose.paw)}) rotate(${fmtRig(pose.tilt)} 182 203) ${pawBase}`;
    setTransform(paw, pawTransform);
    if (pawCutout && cutoutBase !== null) {
      setTransform(
        pawCutout,
        `translate(0 ${fmtRig(pose.paw)}) rotate(${fmtRig(pose.tilt)} 182 203) ${cutoutBase}`,
      );
    }
  };

  const clock = createRosterWorkClock({
    activeStartMs: 300,
    activeEndMs: 2800,
    paint: (phase) => paint(rosterWorkPose(phase)),
  });
  paint(rosterWorkPose(0));

  return {
    setEnabled(enabled, options) {
      if (svg) {
        if (enabled) svg.setAttribute("data-cat-animating", "true");
        else svg.removeAttribute("data-cat-animating");
      }
      clock.setEnabled(enabled, options);
    },
    release() {
      clock.release();
    },
  };
}

function CatAvatarCore(props: {
  series: CatSeries;
  catNum: number;
  state: AvatarRenderProps["state"];
  live: boolean;
  reducedMotion: boolean;
  motion?: AvatarRenderProps["motion"];
  visible?: boolean;
}) {
  const uid = `bav-cat-${createUniqueId()}`;
  const series = createMemo(() => props.series);
  const catNum = createMemo(() => props.catNum);
  const artKey = createMemo(() => `${series()}:${catNum()}`);
  const rosterWork = () => props.motion === "roster-work" && !props.live;
  const [pageHidden, setPageHidden] = createSignal(
    typeof document !== "undefined" && document.hidden,
  );
  let host!: HTMLDivElement;
  let currentPose: CatPose | null = null;
  let lastCatKey: string | undefined;
  let lastBotMotion: CatMotionState | undefined;
  let rosterRig: CatRosterRig | null = null;

  // Keep a reactive visibility listener attached while live motion is enabled
  // so hiding a tab pauses rAF/timers and returning to the tab resumes cleanly
  // (including when a Run starts while the tab is in the background).
  createEffect(
    () => (props.live || rosterWork()) && !props.reducedMotion,
    (trackVisibility) => {
      if (!trackVisibility || typeof document === "undefined") {
        setPageHidden(typeof document !== "undefined" && document.hidden);
        return;
      }
      const sync = () => setPageHidden(document.hidden);
      sync();
      document.addEventListener("visibilitychange", sync);
      return () => document.removeEventListener("visibilitychange", sync);
    },
  );

  // The roster-work tier builds its SVG once per art change, then writes only
  // relative transforms. Leaving the tier releases the clock and lets the
  // preview effect paint the target still (waiting/blocked/idle) immediately.
  createEffect(
    () => ({
      active: rosterWork(),
      artKey: artKey(),
      series: series(),
      catNum: catNum(),
    }),
    ({ active, series: nextSeries, catNum: nextCatNum }) => {
      if (!active || host == null) return;
      const rig = createCatRosterRig(host, nextSeries, nextCatNum, uid);
      rosterRig = rig;
      return () => {
        if (rosterRig === rig) rosterRig = null;
        rig.release();
      };
    },
  );

  createEffect(
    () => ({
      active: rosterWork(),
      artKey: artKey(),
      visible: props.visible ?? true,
      reduced: props.reducedMotion,
      hidden: pageHidden(),
    }),
    ({ active, visible, reduced, hidden }) => {
      if (!active || host == null) return;
      const rig = rosterRig;
      if (rig == null) return;
      rig.setEnabled(visible && !hidden && !reduced, { reset: reduced });
    },
  );

  createEffect(
    () => ({
      series: series(),
      catNum: catNum(),
      motion: botStateToCatMotion(props.state),
      live: props.live,
      reduced: props.reducedMotion,
      hidden: pageHidden(),
      roster: rosterWork(),
    }),
    ({ series, catNum, motion, live, reduced, hidden, roster }) => {
      if (host == null) return;
      if (roster) {
        lastCatKey = undefined;
        lastBotMotion = undefined;
        currentPose = null;
        return;
      }
      const catKey = `${series}:${catNum}`;
      const prevCatKey = lastCatKey;
      const prevBotMotion = lastBotMotion;
      lastCatKey = catKey;
      lastBotMotion = motion;

      const draw = (pose: CatPose, stateTag: CatMotionState, animating: boolean) => {
        currentPose = pose;
        host.innerHTML = renderCatSvg(series, catNum, pose, {
          uid,
          state: stateTag,
          animating,
        });
      };

      const canAnimate = live && !reduced && !hidden && typeof requestAnimationFrame === "function";

      if (!canAnimate) {
        draw(staticCatPose(motion, catNum), motion, false);
        return;
      }

      // Determine the initial motion beat for this transition:
      // - Picking a different cat while idle plays a short "heard" perk-and-nod.
      // - Finishing working/thinking cleanly back to idle plays "done" once.
      let activeMotion: CatMotionState = motion;
      let startRestingIdle = false;
      if (prevCatKey !== undefined && prevCatKey !== catKey && motion === "idle") {
        activeMotion = "heard";
      } else if (
        prevCatKey === catKey &&
        (prevBotMotion === "working" || prevBotMotion === "thinking") &&
        motion === "idle"
      ) {
        activeMotion = "done";
      } else if (motion === "idle") {
        startRestingIdle = true;
      }

      let active = true;
      let releaseTick: (() => void) | null = null;
      let idleTimer: ReturnType<typeof setTimeout> | null = null;

      const clearTimers = () => {
        releaseTick?.();
        releaseTick = null;
        if (idleTimer !== null) {
          clearTimeout(idleTimer);
          idleTimer = null;
        }
      };

      let fromPose: CatPose | null =
        prevCatKey === catKey && currentPose !== null ? currentPose : null;
      let beatStarted = performance.now();

      const scheduleIdleCycle = (delayMs: number) => {
        if (!active) return;
        idleTimer = setTimeout(() => {
          idleTimer = null;
          if (!active || (typeof document !== "undefined" && document.hidden)) return;
          activeMotion = "idle";
          fromPose = currentPose;
          beatStarted = performance.now();
          startTicker();
        }, delayMs);
      };

      const stepFrame = (now: number) => {
        if (!active) return;
        if (typeof document !== "undefined" && document.hidden) {
          active = false;
          clearTimers();
          draw(staticCatPose(motion, catNum), motion, false);
          return;
        }
        const elapsed = Math.max(0, (now - beatStarted) / 1000);
        const dur = CAT_DURATIONS[activeMotion];

        if (isLoopingMotion(activeMotion)) {
          const target = act(activeMotion, elapsed % dur, catNum);
          const pose =
            fromPose !== null && elapsed < BLEND_SECONDS
              ? mixPose(fromPose, target, smooth(elapsed / BLEND_SECONDS))
              : target;
          draw(pose, activeMotion, true);
          return;
        }

        if (isHoldMotion(activeMotion)) {
          const clamped = Math.min(elapsed, dur);
          const target = act(activeMotion, clamped, catNum);
          const pose =
            fromPose !== null && elapsed < BLEND_SECONDS
              ? mixPose(fromPose, target, smooth(elapsed / BLEND_SECONDS))
              : target;
          const settled = elapsed >= dur && elapsed >= BLEND_SECONDS;
          draw(pose, activeMotion, !settled);
          if (settled) {
            releaseTick?.();
            releaseTick = null;
          }
          return;
        }

        if (isTransientMotion(activeMotion)) {
          if (elapsed >= dur) {
            releaseTick?.();
            releaseTick = null;
            draw(staticCatPose("idle", catNum), "idle", false);
            scheduleIdleCycle(IDLE_REPEAT_MIN_MS + Math.random() * IDLE_REPEAT_SPAN_MS);
            return;
          }
          const target = act(activeMotion, elapsed, catNum);
          const pose =
            fromPose !== null && elapsed < BLEND_SECONDS
              ? mixPose(fromPose, target, smooth(elapsed / BLEND_SECONDS))
              : target;
          draw(pose, activeMotion, true);
          return;
        }

        // Idle cycle: breathe, blink, twitch ears once over 4.8s, then pause quietly.
        const clamped = Math.min(elapsed, dur);
        const target = act("idle", clamped, catNum);
        const pose =
          fromPose !== null && elapsed < BLEND_SECONDS
            ? mixPose(fromPose, target, smooth(elapsed / BLEND_SECONDS))
            : target;
        const finished = elapsed >= dur;
        draw(pose, "idle", !finished);
        if (finished) {
          releaseTick?.();
          releaseTick = null;
          scheduleIdleCycle(IDLE_REPEAT_MIN_MS + Math.random() * IDLE_REPEAT_SPAN_MS);
        }
      };

      const startTicker = () => {
        if (releaseTick !== null || !active) return;
        stepFrame(beatStarted);
        if (active) {
          releaseTick = subscribe(stepFrame);
        }
      };

      if (startRestingIdle) {
        // Blend smoothly back to resting idle when coming from an active/hold state
        // such as waiting/blocked, or settle directly on fresh mount.
        if (fromPose !== null && prevBotMotion !== undefined && prevBotMotion !== "idle") {
          activeMotion = "idle";
          beatStarted = performance.now();
          startTicker();
        } else {
          draw(staticCatPose("idle", catNum), "idle", false);
          scheduleIdleCycle(IDLE_FIRST_PAUSE_MS);
        }
      } else {
        beatStarted = performance.now();
        startTicker();
      }

      return () => {
        active = false;
        clearTimers();
      };
    },
  );

  return (
    <div
      class={`bav__art bav__art--cat bav__art--cat-${props.series.toLowerCase()}`}
      aria-hidden="true"
      ref={host}
    />
  );
}

export function CatEarsAvatar(props: AvatarRenderProps<CatEarsPicture>) {
  const catNum = () => {
    const idx = CAT_EARS_IDS.indexOf(props.picture.cat);
    return idx >= 0 ? idx + 1 : 1;
  };
  return (
    <CatAvatarCore
      series="A"
      catNum={catNum()}
      state={props.state}
      live={props.live}
      reducedMotion={props.reducedMotion}
      motion={props.motion}
      visible={props.visible}
    />
  );
}

export function CatCoatsAvatar(props: AvatarRenderProps<CatCoatsPicture>) {
  const catNum = () => {
    const idx = CAT_COATS_IDS.indexOf(props.picture.cat);
    return idx >= 0 ? idx + 1 : 1;
  };
  return (
    <CatAvatarCore
      series="B"
      catNum={catNum()}
      state={props.state}
      live={props.live}
      reducedMotion={props.reducedMotion}
      motion={props.motion}
      visible={props.visible}
    />
  );
}
