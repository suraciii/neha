import {
  createEffect,
  createSignal,
  createUniqueId,
  onCleanup,
  onSettled,
  untrack,
} from "solid-js";

import type { BotArtShape } from "./avatarArt";
import { geometryPaths, loadGeometry } from "./geometry";
import { liveArt } from "./liveArt";
import {
  bodyTransform,
  eyeTransform,
  type Gaze,
  hashSeed,
  type LiveState,
  liveFrame,
  type Point,
} from "./liveMotion";
import { subscribe } from "./liveTicker";

interface LiveAvatarProps {
  shape: BotArtShape;
  state: LiveState;
  name: string;
}

function buildSvg(shape: BotArtShape, uid: string) {
  const art = liveArt(shape);
  const W = 128;
  const size = 112 / Math.max(art.bodyWidth, art.bodyHeight);
  const base = `translate(${64 - art.center.x * size} ${64 - art.center.y * size}) scale(${size})`;
  const eyeWidth = art.bodyWidth * 0.0973;
  const eyeHeight = art.bodyWidth * 0.2124;
  const gap = art.bodyWidth * 0.1327;
  const center = art.center;
  const leftX = center.x - gap / 2 - eyeWidth;
  const rightX = center.x + gap / 2;
  const eyes = [
    `<rect data-live-eye="0" data-cx="${leftX + eyeWidth / 2}" data-cy="${center.y}" x="${leftX}" y="${center.y - eyeHeight / 2}" width="${eyeWidth}" height="${eyeHeight}" rx="${eyeWidth / 2}" fill="#000" />`,
    `<rect data-live-eye="1" data-cx="${rightX + eyeWidth / 2}" data-cy="${center.y}" x="${rightX}" y="${center.y - eyeHeight / 2}" width="${eyeWidth}" height="${eyeHeight}" rx="${eyeWidth / 2}" fill="#000" />`,
  ].join("");
  const maskX = art.bounds.x - 8;
  const maskY = art.bounds.y - 8;
  const maskWidth = art.bounds.width + 16;
  const maskHeight = art.bounds.height + 16;
  const body = `<path data-live-body-path d="${art.body}" fill="var(--bav-fill)" fill-rule="evenodd" mask="url(#${uid}-holes)" />`;
  const painted = art.stems.map((path) => `<path d="${path.d}" fill="${path.fill}" />`).join("");
  return {
    width: W,
    base,
    mask: { x: maskX, y: maskY, width: maskWidth, height: maskHeight },
    markup: [
      `<svg xmlns="http://www.w3.org/2000/svg" class="bav__live" data-bav-live="${shape}" viewBox="0 0 ${W} ${W}" aria-hidden="true">`,
      `<defs><mask id="${uid}-holes" maskUnits="userSpaceOnUse" x="${maskX}" y="${maskY}" width="${maskWidth}" height="${maskHeight}">`,
      `<rect data-live-mask-fill x="${maskX}" y="${maskY}" width="${maskWidth}" height="${maskHeight}" fill="#fff" />`,
      `<g data-live-eyes>${eyes}</g>`,
      `</mask></defs>`,
      `<g data-live-body>${body}${painted}</g>`,
      `</svg>`,
    ].join(""),
  };
}

export default function LiveAvatar(props: LiveAvatarProps) {
  const uid = `bav-live-${createUniqueId().replace(/[^a-zA-Z0-9_-]/g, "")}`;
  const [reduced, setReduced] = createSignal(false);
  let host!: HTMLDivElement;
  let body: SVGGElement | null = null;
  let bodyPath: SVGPathElement | null = null;
  let mask: SVGMaskElement | null = null;
  let svg: SVGSVGElement | null = null;
  let eyes: SVGRectElement[] = [];
  let centers: Point[] = [];
  let width = 64;
  let base = "";
  let unsubscribe: (() => void) | null = null;
  let disposed = false;
  let started = 0;
  let builtShape = "";
  let geometryReady = false;
  let geometryUnits = false;
  let lastGeometryAt = 0;
  let gaze: Gaze = { x: 0, y: 0 };

  const applyGeometryUnits = () => {
    if (mask == null) return;
    mask.setAttribute("x", "0");
    mask.setAttribute("y", "0");
    mask.setAttribute("width", "128");
    mask.setAttribute("height", "128");
    const fill = mask.querySelector<SVGRectElement>("[data-live-mask-fill]");
    fill?.setAttribute("x", "0");
    fill?.setAttribute("y", "0");
    fill?.setAttribute("width", "128");
    fill?.setAttribute("height", "128");
    const eyeWidth = 11;
    const eyeHeight = 24;
    const gap = 15;
    const center = 64;
    const left = center - gap / 2 - eyeWidth;
    const right = center + gap / 2;
    const top = center - eyeHeight / 2;
    for (let index = 0; index < eyes.length; index += 1) {
      const eye = eyes[index];
      if (eye == null) continue;
      eye.setAttribute("x", String(index === 0 ? left : right));
      eye.setAttribute("y", String(top));
      eye.setAttribute("width", String(eyeWidth));
      eye.setAttribute("height", String(eyeHeight));
      eye.setAttribute("rx", String(eyeWidth / 2));
      eye.dataset.cx = String(index === 0 ? left + eyeWidth / 2 : right + eyeWidth / 2);
      eye.dataset.cy = String(center);
      const point = centers[index];
      if (point != null) {
        point.x = Number(eye.dataset.cx);
        point.y = center;
      }
    }
    geometryUnits = true;
  };

  const render = (time: number) => {
    if (body == null) return;
    const frame = liveFrame(props.state, time, hashSeed(props.name), gaze, untrack(reduced));
    const now = performance.now();
    if (geometryReady) {
      if (now - lastGeometryAt > 32) {
        const paths = geometryPaths(props.shape, {
          yaw: frame.yaw,
          pitch: frame.pitch,
          roll: frame.roll,
        });
        if (paths?.[0] != null && bodyPath != null) {
          lastGeometryAt = now;
          bodyPath.setAttribute("d", paths[0]);
          svg?.setAttribute("data-live-geometry", "true");
          applyGeometryUnits();
        }
      }
    }
    body.setAttribute(
      "transform",
      geometryUnits
        ? bodyTransform("", 64, 1, { ...frame, rotate: 0 })
        : bodyTransform(base, 64, 1, frame),
    );
    for (let index = 0; index < eyes.length; index += 1) {
      const eye = eyes[index];
      const point = centers[index];
      if (eye != null && point != null) {
        eye.setAttribute("transform", eyeTransform(point, 1, frame));
      }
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
    if (untrack(reduced) || typeof requestAnimationFrame !== "function") return;
    unsubscribe = subscribe((now) => {
      if (!disposed) render((now - started) / 1000);
    });
  };

  const rebuild = () => {
    stop();
    if (host == null) return;
    if (builtShape === props.shape && host.firstChild != null) return;
    builtShape = props.shape;
    geometryUnits = false;
    const built = buildSvg(props.shape, uid);
    width = built.width;
    base = built.base;
    host.innerHTML = built.markup;
    body = host.querySelector<SVGGElement>("[data-live-body]");
    bodyPath = host.querySelector<SVGPathElement>("[data-live-body-path]");
    mask = host.querySelector<SVGMaskElement>("mask");
    svg = host.querySelector<SVGSVGElement>("svg");
    eyes = Array.from(host.querySelectorAll<SVGRectElement>("[data-live-eye]"));
    centers = eyes.map((eye) => ({
      x: Number(eye.dataset.cx ?? width / 2),
      y: Number(eye.dataset.cy ?? width / 2),
    }));
    start();
  };

  createEffect(
    () => props.shape,
    () => rebuild(),
  );
  createEffect(
    () => reduced(),
    () => start(),
  );
  createEffect(
    () => props.state,
    () => {
      if (untrack(reduced)) render(0);
    },
  );

  onSettled(() => {
    if (host == null) return;
    const media = window.matchMedia?.("(prefers-reduced-motion: reduce)");
    const change = (event: MediaQueryListEvent) => setReduced(event.matches);
    if (media != null) {
      setReduced(media.matches);
      media.addEventListener("change", change);
    }
    const move = (event: PointerEvent) => {
      const rect = host.getBoundingClientRect();
      if (rect.width === 0 || rect.height === 0) return;
      gaze = {
        x: ((event.clientX - rect.left) / rect.width) * 2 - 1,
        y: ((event.clientY - rect.top) / rect.height) * 2 - 1,
      };
    };
    const leave = () => {
      gaze = { x: 0, y: 0 };
    };
    host.addEventListener("pointermove", move, { passive: true });
    host.addEventListener("pointerleave", leave);
    void loadGeometry().then((module) => {
      if (module == null || disposed || host == null) return;
      geometryReady = true;
      render(0);
    });
    return () => {
      media?.removeEventListener("change", change);
      host.removeEventListener("pointermove", move);
      host.removeEventListener("pointerleave", leave);
    };
  });

  onCleanup(() => {
    disposed = true;
    stop();
  });

  return <div class="bav__art bav__art--live" aria-hidden="true" ref={host} />;
}

export type { LiveState };
