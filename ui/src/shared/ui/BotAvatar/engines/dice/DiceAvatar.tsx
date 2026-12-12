import { createEffect } from "solid-js";

import type { BotPicture } from "@/shared/api";
import type { AvatarRenderProps } from "../../engine";
import { hashSeed, liveFrame } from "../../liveMotion";
import { subscribe } from "../../liveTicker";
import { diceArt } from "./diceArt";

export type DicePicture = Extract<BotPicture, { engine: "dice" }>;

function dieTransform(frame: ReturnType<typeof liveFrame>): string {
  return `translate(${frame.dx} ${frame.dy}) translate(64 64) rotate(${frame.rotate * 0.8}) scale(${frame.scaleX} ${frame.scaleY}) translate(-64 -64)`;
}

export default function DiceAvatar(props: AvatarRenderProps<DicePicture>) {
  let host!: HTMLDivElement;
  let body: SVGGElement | null = null;

  createEffect(
    () => props.picture.value,
    (value) => {
      if (host == null) return;
      host.innerHTML = diceArt(value).markup;
      body = host.querySelector<SVGGElement>("[data-die-live]");
    },
  );

  createEffect(
    () => ({
      value: props.picture.value,
      state: props.state,
      live: props.live,
      seed: hashSeed(props.name),
      reduced: props.reducedMotion,
    }),
    ({ state, live, seed, reduced }) => {
      if (body == null) return;
      if (!live) {
        body.removeAttribute("transform");
        return;
      }
      const target = body;
      const apply = (time: number) => {
        const frame = liveFrame(state, time, seed, reduced);
        target.setAttribute("transform", dieTransform(frame));
      };
      const started = performance.now();
      apply(0);
      if (reduced || typeof requestAnimationFrame !== "function") return;
      return subscribe((now) => {
        apply((now - started) / 1000);
      });
    },
  );

  return <div class="bav__art bav__art--dice" aria-hidden="true" ref={host} />;
}
