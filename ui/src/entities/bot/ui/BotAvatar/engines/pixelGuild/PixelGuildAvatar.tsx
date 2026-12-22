import { createEffect } from "solid-js";

import type { BotPicture } from "@/shared/api";
import type { AvatarRenderProps } from "../../engine";
import { subscribe } from "../../liveTicker";
import { pixelGuildArt } from "./pixelGuildArt";

export type PixelGuildPicture = Extract<BotPicture, { engine: "pixel_guild" }>;

const SETTLE_DURATION_MS = 260;

export default function PixelGuildAvatar(props: AvatarRenderProps<PixelGuildPicture>) {
  let host!: HTMLDivElement;
  let lastKey: string | undefined;

  createEffect(
    () => ({
      companion: props.picture.companion,
      variant: props.picture.variant,
      live: props.live,
      reduced: props.reducedMotion,
    }),
    ({ companion, variant, live, reduced }) => {
      if (host == null) return;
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
