import { createEffect, createMemo, createSignal } from "solid-js";

import type { BotPicture } from "@/shared/api";
import type { AvatarRenderProps } from "../../engine";
import { subscribe, wakeAfter } from "../../liveTicker";
import { isPixelAlignedWidth } from "../../rosterWork";
import { pixelGuildArt } from "./pixelGuildArt";

export type PixelGuildPicture = Extract<BotPicture, { engine: "pixel_guild" }>;

const SETTLE_DURATION_MS = 260;
const ROSTER_NUDGE_HOLD_MS = 140;

interface PixelGuildRosterRig {
  setEnabled(enabled: boolean, options?: { reset?: boolean }): void;
  release(): void;
}

interface PixelGuildNudgeState {
  lookKey: string | undefined;
}

function createPixelGuildRosterRig(
  host: HTMLElement,
  companion: PixelGuildPicture["companion"],
  variant: PixelGuildPicture["variant"],
  boxWidth: number,
  lookKey: string,
  nudge: PixelGuildNudgeState,
): PixelGuildRosterRig {
  host.innerHTML = pixelGuildArt(companion, variant).markup;
  const svg = host.querySelector("svg");
  const width =
    boxWidth > 0
      ? boxWidth
      : host.getBoundingClientRect().width || (host as HTMLElement).clientWidth || 0;
  const aligned = isPixelAlignedWidth(width);
  let releaseNudge: (() => void) | null = null;

  const restore = (): void => {
    if (svg && svg.style.transform !== "") svg.style.transform = "";
  };

  const cancelNudge = (): void => {
    releaseNudge?.();
    releaseNudge = null;
    restore();
  };

  return {
    setEnabled(enabled, options) {
      if (options?.reset) {
        cancelNudge();
        if (nudge.lookKey === lookKey) nudge.lookKey = undefined;
      }
      if (!enabled) {
        cancelNudge();
        return;
      }
      if (nudge.lookKey === lookKey || !aligned || !svg) return;
      nudge.lookKey = lookKey;
      svg.style.transform = "translateY(-1px)";
      releaseNudge = wakeAfter(ROSTER_NUDGE_HOLD_MS, () => {
        releaseNudge = null;
        restore();
      });
    },
    release() {
      cancelNudge();
    },
  };
}

export default function PixelGuildAvatar(props: AvatarRenderProps<PixelGuildPicture>) {
  let host!: HTMLDivElement;
  let lastKey: string | undefined;
  let rosterRig: PixelGuildRosterRig | null = null;
  const nudge: PixelGuildNudgeState = { lookKey: undefined };
  const companion = createMemo(() => props.picture.companion);
  const variant = createMemo(() => props.picture.variant);
  const lookKey = createMemo(() => `${companion()}:${variant()}`);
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
      boxWidth: props.boxWidth ?? 0,
      companion: companion(),
      variant: variant(),
    }),
    ({
      active,
      lookKey: nextLookKey,
      boxWidth,
      companion: nextCompanion,
      variant: nextVariant,
    }) => {
      if (!active || host == null) {
        nudge.lookKey = undefined;
        return;
      }
      if (nudge.lookKey !== undefined && nudge.lookKey !== nextLookKey) {
        nudge.lookKey = undefined;
      }
      const rig = createPixelGuildRosterRig(
        host,
        nextCompanion,
        nextVariant,
        boxWidth,
        nextLookKey,
        nudge,
      );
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
      boxWidth: props.boxWidth ?? 0,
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
      companion: companion(),
      variant: variant(),
      live: props.live,
      reduced: props.reducedMotion,
      roster: rosterWork(),
    }),
    ({ companion, variant, live, reduced, roster }) => {
      if (host == null) return;
      if (roster) {
        lastKey = undefined;
        return;
      }
      const key = `${companion}:${variant}`;
      const prev = lastKey;
      lastKey = key;

      const draw = (options: { hop?: number; settling?: boolean }) => {
        host.innerHTML = pixelGuildArt(companion, variant, options).markup;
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
          hop: -2.2 * wave * wave,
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

  return <div class="bav__art bav__art--pixel" aria-hidden="true" ref={host} />;
}
