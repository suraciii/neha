import { createEffect, createSignal, onCleanup, Show } from "solid-js";

import type { BotPicture } from "@/shared/api";
import type { AvatarRenderProps } from "../../engine";
import {
  VERMILION_ASSETS,
  VERMILION_ATLAS_SCALE,
  VERMILION_CLIPS,
  type VermilionCue,
  vermilionCellRect,
  vermilionFrameIndex,
  vermilionPlaybackMode,
} from "./vermilionMotion";

export type VermilionPicture = Extract<BotPicture, { engine: "vermilion" }>;

// Bounded per-session atlas cache so a cue that replays later (e.g., ask/done)
// does not refetch its WebP, while non-vermilion or static surfaces load nothing.
const atlasCache = new Map<string, Promise<HTMLImageElement>>();

function loadAtlas(src: string): Promise<HTMLImageElement> {
  const existing = atlasCache.get(src);
  if (existing) return existing;
  const promise = new Promise<HTMLImageElement>((resolve, reject) => {
    const image = new Image();
    image.decoding = "async";
    let settled = false;
    const succeed = () => {
      if (!settled) {
        settled = true;
        resolve(image);
      }
    };
    const fail = () => {
      if (!settled) {
        settled = true;
        atlasCache.delete(src);
        reject(new Error(`cannot load ${src}`));
      }
    };
    image.onload = succeed;
    image.onerror = fail;
    image.src = src;
    if (typeof image.decode === "function") image.decode().then(succeed, fail);
  });
  atlasCache.set(src, promise);
  return promise;
}

/** Clears cached chat-die atlases between test cases. */
export function resetVermilionAtlasCacheForTests(): void {
  atlasCache.clear();
}

export default function VermilionAvatar(props: AvatarRenderProps<VermilionPicture>) {
  const xl = () => props.size === "xl";
  const [canvasActive, setCanvasActive] = createSignal(false);
  const [activeCue, setActiveCue] = createSignal<VermilionCue | null>(null);

  let hostEl: HTMLDivElement | undefined;
  let canvasEl: HTMLCanvasElement | undefined;
  let raf = 0;
  let requestToken = 0;
  let currentSeq = 0;
  let settledSeq = 0;
  let loadedAtlas: { cue: VermilionCue; image: HTMLImageElement } | null = null;

  function stopClock(): void {
    if (raf !== 0 && typeof cancelAnimationFrame === "function") {
      cancelAnimationFrame(raf);
    }
    raf = 0;
  }

  function clearCanvasDom(): void {
    stopClock();
    const canvas = canvasEl;
    if (!canvas) return;
    if (canvas.width !== 0) canvas.width = 0;
    if (canvas.height !== 0) canvas.height = 0;
  }

  function clearCanvas(): void {
    clearCanvasDom();
    setCanvasActive(false);
    setActiveCue(null);
  }

  function paintFrame(image: HTMLImageElement, cue: VermilionCue, frame: number): boolean {
    const canvas = canvasEl;
    const host = hostEl;
    if (!canvas || !host) return false;
    const rect = host.getBoundingClientRect();
    const slot = rect.width > 0 ? rect.width : xl() ? 96 : 32;
    const drawCss = Math.max(1, Math.round(slot * VERMILION_ATLAS_SCALE));
    const dpr = typeof window !== "undefined" ? Math.min(3, window.devicePixelRatio || 1) : 1;
    const px = Math.max(1, Math.round(drawCss * dpr));
    canvas.style.width = `${drawCss}px`;
    canvas.style.height = `${drawCss}px`;
    if (canvas.width !== px) canvas.width = px;
    if (canvas.height !== px) canvas.height = px;
    const ctx = canvas.getContext("2d");
    if (!ctx) return false;
    ctx.clearRect(0, 0, px, px);
    ctx.imageSmoothingEnabled = true;
    ctx.imageSmoothingQuality = "high";
    const cell = vermilionCellRect(cue, frame);
    ctx.drawImage(image, cell.sx, cell.sy, cell.sw, cell.sh, 0, 0, px, px);
    return true;
  }

  createEffect(
    () => ({
      cue: props.chatCue?.cue ?? null,
      seq: props.chatCue?.seq ?? 0,
      reduced: props.reducedMotion,
    }),
    ({ cue, seq, reduced }) => {
      requestToken += 1;
      const token = requestToken;
      stopClock();

      if (cue === null) {
        currentSeq = 0;
        settledSeq = 0;
        loadedAtlas = null;
        clearCanvas();
        return;
      }

      const spec = VERMILION_CLIPS[cue];

      // Never replay an already-completed or already-settled one-shot cue when
      // reducedMotion toggles later without a fresh event sequence.
      if (seq !== 0 && seq === settledSeq) {
        if (!spec.holdEnd) clearCanvas();
        return;
      }

      currentSeq = seq;
      const hidden = typeof document !== "undefined" && document.hidden;
      const decision = vermilionPlaybackMode(cue, reduced || hidden);

      if (decision.mode === "still") {
        settledSeq = seq;
        clearCanvas();
        return;
      }

      setActiveCue(decision.cue);

      void loadAtlas(spec.src)
        .then((image) => {
          if (token !== requestToken) return;
          loadedAtlas = { cue: decision.cue, image };

          const settleEndOrStill = () => {
            settledSeq = seq;
            if (spec.holdEnd && paintFrame(image, decision.cue, spec.count - 1)) {
              setCanvasActive(true);
            } else {
              clearCanvas();
            }
          };

          if (typeof document !== "undefined" && document.hidden) {
            settleEndOrStill();
            return;
          }

          if (decision.mode === "hold-end") {
            settleEndOrStill();
            return;
          }

          if (typeof requestAnimationFrame !== "function") {
            settleEndOrStill();
            return;
          }

          const startedAt = performance.now();
          let lastFrame = -1;

          const step = (now: number) => {
            if (token !== requestToken) return;
            if (typeof document !== "undefined" && document.hidden) {
              stopClock();
              settleEndOrStill();
              return;
            }
            const elapsed = Math.max(0, now - startedAt);
            const frame = vermilionFrameIndex(decision.cue, elapsed);
            if (frame !== lastFrame) {
              lastFrame = frame;
              if (!paintFrame(image, decision.cue, frame)) {
                settledSeq = seq;
                clearCanvas();
                return;
              }
              setCanvasActive(true);
            }
            if (frame >= spec.count - 1) {
              stopClock();
              settledSeq = seq;
              if (!spec.holdEnd) clearCanvas();
              return;
            }
            raf = requestAnimationFrame(step);
          };

          raf = requestAnimationFrame(step);
        })
        .catch(() => {
          if (token !== requestToken) return;
          settledSeq = seq;
          clearCanvas();
        });
    },
  );

  // Stop any running animation immediately if the tab hides: settle holdEnd
  // clips cleanly on their final pose (02/06) so returning never shows a frozen
  // mid-transition frame, and return non-hold clips to rest 01.
  if (typeof document !== "undefined") {
    const onVisibility = () => {
      if (!document.hidden || raf === 0) return;
      const cue = activeCue();
      stopClock();
      settledSeq = currentSeq;
      if (cue && VERMILION_CLIPS[cue].holdEnd) {
        const spec = VERMILION_CLIPS[cue];
        if (loadedAtlas?.cue === cue && paintFrame(loadedAtlas.image, cue, spec.count - 1)) {
          setCanvasActive(true);
          return;
        }
      }
      clearCanvas();
    };
    document.addEventListener("visibilitychange", onVisibility);
    onCleanup(() => document.removeEventListener("visibilitychange", onVisibility));
  }

  onCleanup(() => {
    requestToken += 1;
    loadedAtlas = null;
    clearCanvasDom();
  });

  return (
    <div
      ref={hostEl}
      class="bav__art bav__art--vermilion"
      data-vermilion-cue={activeCue() ?? undefined}
      data-vermilion-canvas={canvasActive() ? "active" : undefined}
      aria-hidden="true"
    >
      <img
        class={`bav__vermilion${canvasActive() ? " is-hidden" : ""}`}
        src={xl() ? VERMILION_ASSETS.s192 : VERMILION_ASSETS.s96}
        srcset={xl() ? undefined : `${VERMILION_ASSETS.s96} 1x, ${VERMILION_ASSETS.s192} 2x`}
        alt=""
        draggable={false}
        decoding="async"
      />
      <Show when={props.chatCue != null && (activeCue() !== null || canvasActive())}>
        <canvas ref={canvasEl} class="bav__vermilion-canvas" />
      </Show>
    </div>
  );
}
