import { createEffect, createUniqueId } from "solid-js";

import type { BotPicture } from "@/shared/api";
import type { AvatarRenderProps } from "../../engine";
import { subscribe } from "../../liveTicker";
import { diceArt } from "./diceArt";

export type DicePicture = Extract<BotPicture, { engine: "dice" }>;

const ROLL_DURATION_MS = 760;
const TUMBLE_POSES = [1, 2, 3, 4] as const;

export default function DiceAvatar(props: AvatarRenderProps<DicePicture>) {
  const clipId = `bav-die-${createUniqueId()}`;
  const compact = () => props.size === "sm" || props.size === "md";
  let host!: HTMLDivElement;
  let lastValue: number | undefined;

  createEffect(
    () => ({
      value: props.picture.value,
      live: props.live,
      compact: compact(),
      reduced: props.reducedMotion,
    }),
    ({ value, live, compact: isCompact, reduced }) => {
      if (host == null) return;
      const prev = lastValue;
      lastValue = value;

      const draw = (options: {
        poseValue?: number;
        turn?: number;
        blink?: number;
        hop?: number;
        rolling?: boolean;
      }) => {
        host.innerHTML = diceArt(value, {
          clipId,
          compact: isCompact,
          ...options,
        }).markup;
      };

      const shouldRoll =
        live &&
        prev !== undefined &&
        prev !== value &&
        !reduced &&
        typeof requestAnimationFrame === "function" &&
        (typeof document === "undefined" || !document.hidden);

      if (!shouldRoll) {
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
        const progress = Math.min(1, Math.max(0, (now - started) / ROLL_DURATION_MS));
        if (progress >= 1 || (typeof document !== "undefined" && document.hidden)) {
          finish(true);
          return;
        }
        const eased = (1 - Math.cos(progress * Math.PI)) / 2;
        const blink = 1 - 0.88 * Math.exp(-(((progress - 0.72) / 0.057) ** 2));
        const hop = -10 * Math.sin(progress * Math.PI) ** 2;
        const poseValue =
          progress < 0.2
            ? prev
            : progress < 0.76
              ? (TUMBLE_POSES[Math.min(3, Math.floor((progress - 0.2) * 7))] ?? value)
              : value;
        draw({
          poseValue,
          turn: 360 * eased,
          blink,
          hop,
          rolling: true,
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

  return <div class="bav__art bav__art--dice" aria-hidden="true" ref={host} />;
}
