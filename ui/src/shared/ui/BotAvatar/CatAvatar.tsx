import { createEffect, createSignal, onCleanup, onSettled, untrack } from "solid-js";

import type { BotShape } from "./BotAvatar";
import { catArt } from "./catArt";
import { hashSeed, type LiveState, liveFrame } from "./liveMotion";
import { subscribe } from "./liveTicker";

interface CatAvatarProps {
  shape: BotShape;
  state: LiveState;
  name: string;
  live?: boolean;
}

function catTransform(frame: ReturnType<typeof liveFrame>): string {
  return `translate(${frame.dx} ${frame.dy}) translate(64 70) rotate(${frame.rotate * 0.7}) scale(${frame.scaleX} ${frame.scaleY}) translate(-64 -70)`;
}

export default function CatAvatar(props: CatAvatarProps) {
  const [reduced, setReduced] = createSignal(false);
  let host!: HTMLDivElement;
  let body: SVGGElement | null = null;
  let eyes: SVGGElement[] = [];
  let centers: { x: number; y: number }[] = [];
  let unsubscribe: (() => void) | null = null;
  let disposed = false;
  let started = 0;

  const render = (time: number) => {
    if (body == null) return;
    if (!props.live) {
      body.setAttribute("transform", "");
      for (const eye of eyes) eye.removeAttribute("transform");
      return;
    }
    const frame = liveFrame(props.state, time, hashSeed(props.name), untrack(reduced));
    body.setAttribute("transform", catTransform(frame));
    for (let index = 0; index < eyes.length; index += 1) {
      const eye = eyes[index];
      const center = centers[index];
      if (eye == null || center == null) continue;
      eye.setAttribute(
        "transform",
        `translate(${center.x} ${center.y}) scale(1 ${frame.lid}) translate(${-center.x} ${-center.y})`,
      );
    }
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
    const art = catArt(props.shape);
    host.innerHTML = art.markup;
    body = host.querySelector<SVGGElement>("[data-cat-body]");
    eyes = Array.from(host.querySelectorAll<SVGGElement>("[data-cat-eye]"));
    centers = eyes.map((eye) => ({
      x: Number(eye.dataset.cx ?? 64),
      y: Number(eye.dataset.cy ?? 68),
    }));
    start();
  };

  createEffect(
    () => props.shape,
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

  return <div class="bav__art bav__art--cat" aria-hidden="true" ref={host} />;
}
