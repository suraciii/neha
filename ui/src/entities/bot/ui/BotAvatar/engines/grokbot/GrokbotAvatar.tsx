import { createEffect, createMemo, createSignal } from "solid-js";

import type { BotPicture } from "@/shared/api";
import type { AvatarRenderProps } from "../../engine";
import { subscribe } from "../../liveTicker";
import { createRosterWorkClock } from "../../rosterWork";
import { grokbotArt } from "./grokbotArt";

export type GrokbotPicture = Extract<BotPicture, { engine: "grokbot" }>;

const SETTLE_DURATION_MS = 280;
const ROSTER_WORK_START_MS = 620;
const ROSTER_WORK_END_MS = 880;

function fmt(value: number): string {
  const rounded = Math.round(value * 1e4) / 1e4;
  return Object.is(rounded, -0) ? "0" : String(rounded);
}

function smoothStep(t: number, a: number, b: number): number {
  const u = Math.min(1, Math.max(0, (t - a) / (b - a)));
  return 0.5 - 0.5 * Math.cos(Math.PI * u);
}

/** The 620–880 ms eye closure shared with the roster-work cycle. */
function blinkAmount(t: number): number {
  return smoothStep(t, ROSTER_WORK_START_MS, 720) - smoothStep(t, 760, ROSTER_WORK_END_MS);
}

function pathCenter(path: SVGPathElement): { x: number; y: number } | null {
  if (typeof path.getBBox === "function") {
    try {
      const box = path.getBBox();
      if (box.width > 0 || box.height > 0) {
        return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
      }
    } catch {
      // jsdom does not implement getBBox; fall back to the path coordinates.
    }
  }
  const numbers = path.getAttribute("d")?.match(/-?\d+(?:\.\d+)?/g);
  if (!numbers || numbers.length < 2) return null;
  let minX = Infinity;
  let maxX = -Infinity;
  let minY = Infinity;
  let maxY = -Infinity;
  for (let index = 0; index + 1 < numbers.length; index += 2) {
    const x = Number(numbers[index]);
    const y = Number(numbers[index + 1]);
    if (x < minX) minX = x;
    if (x > maxX) maxX = x;
    if (y < minY) minY = y;
    if (y > maxY) maxY = y;
  }
  return { x: (minX + maxX) / 2, y: (minY + maxY) / 2 };
}

interface GrokbotRosterRig {
  setEnabled(enabled: boolean, options?: { reset?: boolean }): void;
  release(): void;
}

function createGrokbotRosterRig(
  host: HTMLElement,
  shape: GrokbotPicture["shape"],
  gaze: GrokbotPicture["gaze"],
): GrokbotRosterRig {
  host.innerHTML = grokbotArt(shape, gaze).markup;
  const eyes = Array.from(host.querySelectorAll<SVGPathElement>("[data-grokbot-eyes] path"));
  const centers = eyes.map((eye) => pathCenter(eye));

  const paint = (phase: number): void => {
    const amount = blinkAmount(phase);
    const scaleY = 1 - 0.65 * amount;
    for (let index = 0; index < eyes.length; index += 1) {
      const eye = eyes[index];
      const center = centers[index];
      if (!eye || !center) continue;
      if (amount <= 0) {
        if (eye.hasAttribute("transform")) eye.removeAttribute("transform");
        continue;
      }
      const value = `translate(${fmt(center.x)} ${fmt(center.y)}) scale(1 ${fmt(scaleY)}) translate(${fmt(-center.x)} ${fmt(-center.y)})`;
      if (eye.getAttribute("transform") !== value) eye.setAttribute("transform", value);
    }
  };

  const clock = createRosterWorkClock({
    activeStartMs: ROSTER_WORK_START_MS,
    activeEndMs: ROSTER_WORK_END_MS,
    paint,
  });
  paint(0);

  return {
    setEnabled(enabled, options) {
      clock.setEnabled(enabled, options);
    },
    release() {
      clock.release();
    },
  };
}

export default function GrokbotAvatar(props: AvatarRenderProps<GrokbotPicture>) {
  let host!: HTMLDivElement;
  let lastKey: string | undefined;
  let rosterRig: GrokbotRosterRig | null = null;
  const shape = createMemo(() => props.picture.shape);
  const gaze = createMemo(() => props.picture.gaze);
  const lookKey = createMemo(() => `${shape()}:${gaze()}`);
  const rosterWork = () => props.motion === "roster-work" && !props.live;
  const [pageHidden, setPageHidden] = createSignal(
    typeof document !== "undefined" && document.hidden,
  );

  createEffect(
    () => rosterWork() && !props.reducedMotion,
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

  createEffect(
    () => ({
      active: rosterWork(),
      lookKey: lookKey(),
      shape: shape(),
      gaze: gaze(),
    }),
    ({ active, shape: nextShape, gaze: nextGaze }) => {
      if (!active || host == null) return;
      const rig = createGrokbotRosterRig(host, nextShape, nextGaze);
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
      lookKey: lookKey(),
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
      shape: shape(),
      gaze: gaze(),
      live: props.live,
      reduced: props.reducedMotion,
      roster: rosterWork(),
    }),
    ({ shape, gaze, live, reduced, roster }) => {
      if (host == null) return;
      if (roster) {
        lastKey = undefined;
        return;
      }
      const key = `${shape}:${gaze}`;
      const prev = lastKey;
      lastKey = key;

      const draw = (options: { hop?: number; scale?: number; settling?: boolean }) => {
        host.innerHTML = grokbotArt(shape, gaze, options).markup;
      };

      const shouldSettle =
        live &&
        prev !== undefined &&
        prev !== key &&
        !reduced &&
        typeof requestAnimationFrame === "function" &&
        (typeof document === "undefined" || !document.hidden);

      if (!shouldSettle) {
        draw({});
        return;
      }

      const started = performance.now();
      let active = true;
      let releaseTick: (() => void) | null = null;

      const finish = (settle: boolean) => {
        if (!active) return;
        active = false;
        releaseTick?.();
        releaseTick = null;
        if (typeof document !== "undefined") {
          document.removeEventListener("visibilitychange", onVisibility);
        }
        if (settle) draw({});
      };

      const onVisibility = () => {
        if (document.hidden) finish(true);
      };

      const step = (now: number) => {
        if (!active) return;
        const progress = Math.min(1, Math.max(0, (now - started) / SETTLE_DURATION_MS));
        if (progress >= 1 || (typeof document !== "undefined" && document.hidden)) {
          finish(true);
          return;
        }
        const wave = Math.sin(progress * Math.PI);
        draw({
          hop: -6 * wave * wave,
          scale: 1 + 0.04 * wave,
          settling: true,
        });
      };

      if (typeof document !== "undefined") {
        document.addEventListener("visibilitychange", onVisibility);
      }
      step(started);
      releaseTick = subscribe(step);

      return () => finish(false);
    },
  );

  return <div class="bav__art bav__art--grokbot" aria-hidden="true" ref={host} />;
}
