import { createEffect, createSignal, onCleanup, onSettled, untrack } from "solid-js";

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
  const [reduced, setReduced] = createSignal(false);
  let host!: HTMLDivElement;
  let body: SVGGElement | null = null;
  let unsubscribe: (() => void) | null = null;
  let disposed = false;
  let started = 0;

  const render = (time: number) => {
    if (body == null) return;
    if (!props.live) {
      body.removeAttribute("transform");
      return;
    }
    const frame = liveFrame(props.state, time, hashSeed(props.name), untrack(reduced));
    body.setAttribute("transform", dieTransform(frame));
  };

  const stop = () => {
    unsubscribe?.();
    unsubscribe = null;
  };

  const start = () => {
    stop();
    if (disposed || host == null) return;
    started = performance.now();
    render(0);
    if (!props.live || untrack(reduced) || typeof requestAnimationFrame !== "function") return;
    unsubscribe = subscribe((now) => {
      if (!disposed) render((now - started) / 1000);
    });
  };

  const rebuild = () => {
    stop();
    if (host == null) return;
    host.innerHTML = diceArt(props.value).markup;
    body = host.querySelector<SVGGElement>("[data-die-live]");
    start();
  };

  createEffect(
    () => props.value,
    () => rebuild(),
  );
  createEffect(
    () => [props.state, props.live] as const,
    () => start(),
  );
  createEffect(
    () => reduced(),
    () => start(),
  );

  onSettled(() => {
    if (host == null) return;
    const media = window.matchMedia?.("(prefers-reduced-motion: reduce)");
    const change = (event: MediaQueryListEvent) => setReduced(event.matches);
    if (media != null) {
      setReduced(media.matches);
      media.addEventListener("change", change);
    }
    rebuild();
    return () => {
      media?.removeEventListener("change", change);
    };
  });

  onCleanup(() => {
    disposed = true;
    stop();
  });

  return <div class="bav__art bav__art--dice" aria-hidden="true" ref={host} />;
}
