import { createEffect, createSignal, onSettled } from "solid-js";

import { diceArt } from "./diceArt";
import { hashSeed, type LiveState, liveFrame } from "./liveMotion";
import { subscribe } from "./liveTicker";

interface DiceAvatarProps {
  value: number;
  state: LiveState;
  name: string;
  live?: boolean;
}

function dieTransform(frame: ReturnType<typeof liveFrame>): string {
  return `translate(${frame.dx} ${frame.dy}) translate(64 64) rotate(${frame.rotate * 0.8}) scale(${frame.scaleX} ${frame.scaleY}) translate(-64 -64)`;
}

export default function DiceAvatar(props: DiceAvatarProps) {
  const [reduced, setReduced] = createSignal(
    typeof window !== "undefined" &&
      window.matchMedia?.("(prefers-reduced-motion: reduce)").matches === true,
  );
  let host!: HTMLDivElement;
  let body: SVGGElement | null = null;

  createEffect(
    () => props.value,
    (value) => {
      if (host == null) return;
      host.innerHTML = diceArt(value).markup;
      body = host.querySelector<SVGGElement>("[data-die-live]");
    },
  );

  createEffect(
    () => ({
      value: props.value,
      state: props.state,
      live: props.live === true,
      seed: hashSeed(props.name),
      reduced: reduced(),
    }),
    ({ state, live, seed, reduced: reduceMotion }) => {
      if (body == null) return;
      if (!live) {
        body.removeAttribute("transform");
        return;
      }
      const target = body;
      const apply = (time: number) => {
        const frame = liveFrame(state, time, seed, reduceMotion);
        target.setAttribute("transform", dieTransform(frame));
      };
      const started = performance.now();
      apply(0);
      if (reduceMotion || typeof requestAnimationFrame !== "function") return;
      return subscribe((now) => {
        apply((now - started) / 1000);
      });
    },
  );

  onSettled(() => {
    const media = window.matchMedia?.("(prefers-reduced-motion: reduce)");
    if (media == null) return;
    const change = (event: MediaQueryListEvent) => setReduced(event.matches);
    setReduced(media.matches);
    media.addEventListener("change", change);
    return () => {
      media.removeEventListener("change", change);
    };
  });

  return <div class="bav__art bav__art--dice" aria-hidden="true" ref={host} />;
}
