import { cleanup, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import VermilionAvatar, { resetVermilionAtlasCacheForTests } from "./VermilionAvatar";
import { VERMILION_CLIPS, type VermilionChatCue } from "./vermilionMotion";

type FakeCtx = {
  clearRect: ReturnType<typeof vi.fn>;
  drawImage: ReturnType<typeof vi.fn>;
  imageSmoothingEnabled: boolean;
  imageSmoothingQuality: ImageSmoothingQuality;
};

let createdImages: Array<{
  src: string;
  onload: (() => void) | null;
  onerror: (() => void) | null;
}> = [];
let fakeCtx: FakeCtx;
let rafCallbacks: Map<number, FrameRequestCallback>;
let nextRafId = 1;
let nowMs = 0;

function setHidden(hidden: boolean): void {
  Object.defineProperty(document, "hidden", { configurable: true, value: hidden });
  document.dispatchEvent(new Event("visibilitychange"));
}

function advanceFrame(ms: number): void {
  nowMs = ms;
  const pending = Array.from(rafCallbacks.entries());
  rafCallbacks.clear();
  for (const [, cb] of pending) cb(nowMs);
}

beforeEach(() => {
  resetVermilionAtlasCacheForTests();
  createdImages = [];
  rafCallbacks = new Map();
  nextRafId = 1;
  nowMs = 0;
  setHidden(false);

  fakeCtx = {
    clearRect: vi.fn(),
    drawImage: vi.fn(),
    imageSmoothingEnabled: false,
    imageSmoothingQuality: "low",
  };
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(
    fakeCtx as unknown as CanvasRenderingContext2D,
  );
  vi.spyOn(performance, "now").mockImplementation(() => nowMs);
  vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) => {
    const id = nextRafId++;
    rafCallbacks.set(id, cb);
    return id;
  });
  vi.stubGlobal("cancelAnimationFrame", (id: number) => {
    rafCallbacks.delete(id);
  });
  vi.stubGlobal(
    "Image",
    class FakeImage {
      decoding = "auto";
      onload: (() => void) | null = null;
      onerror: (() => void) | null = null;
      private _src = "";
      get src() {
        return this._src;
      }
      set src(value: string) {
        this._src = value;
        createdImages.push(this);
      }
    },
  );
});

afterEach(() => {
  cleanup();
  setHidden(false);
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("VermilionAvatar", () => {
  it("loads zero WebP atlases and mounts no canvas when rendered as a static identity avatar", () => {
    const view = render(() => (
      <VermilionAvatar
        picture={{ engine: "vermilion" }}
        name="Neha"
        state="idle"
        size="md"
        live={false}
        chatCue={null}
        reducedMotion={false}
      />
    ));
    expect(createdImages).toHaveLength(0);
    expect(view.container.querySelector("canvas")).toBeNull();
    const img = view.container.querySelector<HTMLImageElement>("img");
    expect(img).toBeTruthy();
    expect(img?.classList.contains("is-hidden")).toBe(false);
  });

  it("falls back cleanly to static PNG when an atlas fails to load", async () => {
    const view = render(() => (
      <VermilionAvatar
        picture={{ engine: "vermilion" }}
        name="Neha"
        state="idle"
        size="lg"
        live={false}
        chatCue={{ cue: "empty", seq: 1 }}
        reducedMotion={false}
      />
    ));
    expect(createdImages).toHaveLength(1);
    createdImages[0]?.onerror?.();
    await waitFor(() => expect(view.container.querySelector("canvas")).toBeNull());
    expect(view.container.querySelector("img")?.classList.contains("is-hidden")).toBe(false);
  });

  it("never replays a completed one-shot cue when reducedMotion toggles later", async () => {
    const [reduced, setReduced] = createSignal(false);
    const [cue] = createSignal<VermilionChatCue | null>({ cue: "done", seq: 1 });

    const view = render(() => (
      <VermilionAvatar
        picture={{ engine: "vermilion" }}
        name="Neha"
        state="idle"
        size="sm"
        live={false}
        chatCue={cue()}
        reducedMotion={reduced()}
      />
    ));
    expect(createdImages).toHaveLength(1);
    createdImages[0]?.onload?.();
    await waitFor(() => expect(rafCallbacks.size).toBe(1));

    // Complete the 600ms done clip -> canvas unmounts and static image returns.
    advanceFrame(0);
    advanceFrame(VERMILION_CLIPS.done.ms);
    await waitFor(() => expect(view.container.querySelector("canvas")).toBeNull());
    expect(rafCallbacks.size).toBe(0);

    // Toggling reducedMotion true -> false must not replay the settled one-shot cue.
    flush(() => setReduced(true));
    flush(() => setReduced(false));
    await Promise.resolve();
    expect(rafCallbacks.size).toBe(0);
    expect(view.container.querySelector("canvas")).toBeNull();
  });

  it("settles holdEnd cues at their final pose on reducedMotion and mid-flight tab hide", async () => {
    const [cue, setCue] = createSignal<VermilionChatCue | null>({ cue: "ask", seq: 1 });
    const view = render(() => (
      <VermilionAvatar
        picture={{ engine: "vermilion" }}
        name="Neha"
        state="waiting"
        size="sm"
        live={false}
        chatCue={cue()}
        reducedMotion={false}
      />
    ));
    createdImages[0]?.onload?.();
    await waitFor(() => expect(rafCallbacks.size).toBe(1));

    // Paint frame 0 mid-flight, then hide the tab -> must jump to settled final pose (frame 11), not stay frozen on frame 0.
    advanceFrame(0);
    fakeCtx.drawImage.mockClear();
    setHidden(true);
    expect(rafCallbacks.size).toBe(0);
    expect(fakeCtx.drawImage).toHaveBeenCalledTimes(1);
    const [, sx, sy] = fakeCtx.drawImage.mock.calls[0] as [unknown, number, number];
    const spec = VERMILION_CLIPS.ask;
    const lastIndex = spec.count - 1;
    expect(sx).toBe((lastIndex % spec.cols) * spec.sq);
    expect(sy).toBe(Math.floor(lastIndex / spec.cols) * spec.sq);
    expect(view.container.querySelector("canvas")).toBeTruthy();

    // Clearing the cue returns cleanly to static 01 with no canvas.
    flush(() => setCue(null));
    expect(view.container.querySelector("canvas")).toBeNull();
  });
});
