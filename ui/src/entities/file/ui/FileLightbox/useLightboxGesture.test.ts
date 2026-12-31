import { afterEach, describe, expect, it, vi } from "vitest";
import {
  anchoredTranslation,
  clampTranslation,
  createLightboxGesture,
  isLongImage,
  type LightboxGestureOptions,
  lightboxFit,
  lightboxMaxZoom,
  longImageDefaultZoom,
  swipeDistanceThreshold,
} from "./useLightboxGesture";

function makeGesture(
  overrides: Partial<LightboxGestureOptions> & {
    stageWidth?: number;
    stageHeight?: number;
    desktop?: boolean;
    naturalWidth?: number;
    naturalHeight?: number;
  } = {},
) {
  let clock = 0;
  let frameId = 0;
  const frames = new Map<number, FrameRequestCallback>();
  const onClose = vi.fn();
  const onStep = vi.fn();
  const onToggleChrome = vi.fn();
  let chromeHidden = false;
  let reduced = false;
  const gesture = createLightboxGesture({
    stageWidth: 1000,
    stageHeight: 700,
    desktop: true,
    naturalWidth: 1920,
    naturalHeight: 1080,
    imageCount: 3,
    reducedMotion: () => reduced,
    isMobile: () => false,
    isChromeHidden: () => chromeHidden,
    onClose,
    onStep,
    onToggleChrome: () => {
      chromeHidden = !chromeHidden;
      onToggleChrome();
    },
    now: () => clock,
    requestFrame: (callback) => {
      frameId += 1;
      frames.set(frameId, callback);
      return frameId;
    },
    cancelFrame: (id) => {
      frames.delete(id);
    },
    ...overrides,
  });
  return {
    gesture,
    onClose,
    onStep,
    onToggleChrome,
    get clock() {
      return clock;
    },
    getClock: () => clock,
    setClock: (value: number) => {
      clock = value;
    },
    advance: (delta: number) => {
      clock += delta;
      return clock;
    },
    setReduced: (value: boolean) => {
      reduced = value;
    },
    setChromeHidden: (value: boolean) => {
      chromeHidden = value;
    },
    isChromeHidden: () => chromeHidden,
    frames,
    stepFrame: (time: number) => {
      const pending = [...frames.entries()];
      frames.clear();
      for (const [, callback] of pending) callback(time);
    },
  };
}

function tap(
  gesture: ReturnType<typeof createLightboxGesture>,
  time: number,
  x = 0,
  y = 0,
  options: { touch?: boolean; onImage?: boolean; id?: number; duration?: number } = {},
) {
  const id = options.id ?? 1;
  gesture.pointerDown({
    id,
    x,
    y,
    time,
    pointerType: options.touch ? "touch" : "mouse",
    touch: options.touch,
    onImage: options.onImage ?? true,
  });
  gesture.pointerUp({
    id,
    x,
    y,
    time: time + (options.duration ?? 40),
  });
}

afterEach(() => {
  vi.useRealTimers();
});

describe("lightbox gesture math", () => {
  it("fits with the desktop side reserve and caps small images at 1", () => {
    expect(lightboxFit(1000, 800, 1920, 1080, true)).toBeCloseTo(952 / 1920);
    expect(lightboxFit(1000, 800, 1920, 1080, false)).toBeCloseTo(1000 / 1920);
    expect(lightboxFit(1000, 800, 100, 100, true)).toBe(1);
    expect(lightboxFit(1352, 696, 960, 540, true, true)).toBeCloseTo(696 / 540);
  });

  it("computes the relative zoom ceiling between 4x and 8x", () => {
    expect(lightboxMaxZoom(0.5)).toBe(4);
    expect(lightboxMaxZoom(0.2)).toBe(8);
    expect(lightboxMaxZoom(0.1)).toBe(8);
    expect(lightboxMaxZoom(1)).toBe(4);
  });

  it("recognizes long screenshots by ratio and minimum width", () => {
    expect(isLongImage(780, 3640)).toBe(true);
    expect(isLongImage(300, 1200)).toBe(false);
    expect(isLongImage(320, 900)).toBe(true);
    expect(isLongImage(1920, 1080)).toBe(false);
  });

  it("clamps translation per axis and anchors zoom math", () => {
    expect(clampTranslation(900, 2000, 1000)).toBe(500);
    expect(clampTranslation(-900, 2000, 1000)).toBe(-500);
    expect(clampTranslation(20, 800, 1000)).toBe(0);
    expect(anchoredTranslation(50, 1, 2, 100, 100)).toBe(0);
    expect(anchoredTranslation(20, 1, 2, 100, 80)).toBe(80 + (20 - 100) * 2);
    expect(swipeDistanceThreshold(390)).toBeCloseTo(97.5);
    expect(swipeDistanceThreshold(1000)).toBe(110);
  });

  it("opens long images at screen-width reading scale", () => {
    expect(longImageDefaultZoom(390, 780, 0.1945, false)).toBeCloseTo(0.46 / 0.1945, 3);
    expect(longImageDefaultZoom(1440, 1600, 0.1, false)).toBeCloseTo(8.28, 3);
    expect(longImageDefaultZoom(390, 206, 0.737, true)).toBeCloseTo((0.92 * 390) / 206 / 0.737, 3);
  });
});

describe("the lightbox gesture controller", () => {
  it("opens regular images fit-centered and long screenshots top-aligned at screen width", () => {
    const regular = makeGesture({ naturalWidth: 1920, naturalHeight: 1080 });
    expect(regular.gesture.snapshot().zoom).toBe(1);
    expect(regular.gesture.snapshot().read).toBe(false);
    expect(regular.gesture.snapshot().x).toBe(0);
    expect(regular.gesture.snapshot().y).toBe(0);
    expect(regular.gesture.snapshot().baseWidth).toBeCloseTo(1920 * (952 / 1920));

    const tall = makeGesture({
      stageWidth: 390,
      stageHeight: 708,
      desktop: false,
      naturalWidth: 780,
      naturalHeight: 3640,
    });
    const state = tall.gesture.snapshot();
    expect(state.read).toBe(true);
    expect(state.zoom).toBeGreaterThan(1.05);
    expect(state.baseWidth * state.zoom).toBeCloseTo(0.92 * 390, 1);
    expect(state.y).toBeGreaterThan(0);
    expect(state.y).toBeCloseTo((state.baseHeight * state.zoom - 708) / 2, 4);
  });

  it("uses a downscaled preview's aspect without changing the final fitted size", () => {
    const regular = makeGesture({ stageWidth: 1352, stageHeight: 696 });
    regular.gesture.setImage(960, 540, { reset: true, preview: true });
    const preview = regular.gesture.snapshot();
    expect(preview.baseWidth).toBeCloseTo(1237, 0);
    expect(preview.baseHeight).toBeCloseTo(696, 0);
    regular.gesture.setImage(1920, 1080, { reset: false, preview: false });
    const full = regular.gesture.snapshot();
    expect(full.baseWidth).toBeCloseTo(preview.baseWidth, 3);
    expect(full.baseHeight).toBeCloseTo(preview.baseHeight, 3);

    const tall = makeGesture({
      stageWidth: 390,
      stageHeight: 708,
      desktop: false,
      naturalWidth: 0,
      naturalHeight: 0,
    });
    tall.gesture.setImage(206, 960, { reset: true, preview: true });
    const tallPreview = tall.gesture.snapshot();
    expect(Math.abs(tallPreview.baseWidth * tallPreview.zoom - 0.92 * 390)).toBeLessThan(1);
    tall.gesture.setImage(780, 3640, { reset: false, preview: false });
    const tallFull = tall.gesture.snapshot();
    expect(
      Math.abs(tallFull.baseWidth * tallFull.zoom - tallPreview.baseWidth * tallPreview.zoom),
    ).toBeLessThan(1);
  });

  it("zooms with the wheel anchored at the pointer and clamps a single step", () => {
    const { gesture } = makeGesture({ naturalWidth: 1920, naturalHeight: 1080 });
    const before = gesture.snapshot();
    gesture.wheel({ deltaY: -100, deltaMode: 0, x: 100, y: 50 });
    const after = gesture.snapshot();
    expect(after.zoom).toBeCloseTo(1.18, 5);
    expect(after.x).toBeCloseTo(
      clampTranslation(
        anchoredTranslation(before.x, 1, after.zoom, 100, 100),
        after.baseWidth * after.zoom,
        1000,
      ),
      5,
    );
    expect(after.y).toBeCloseTo(
      clampTranslation(
        anchoredTranslation(before.y, 1, after.zoom, 50, 50),
        after.baseHeight * after.zoom,
        700,
      ),
      5,
    );

    gesture.resetView(false);
    gesture.wheel({ deltaY: -10000, deltaMode: 0, x: 0, y: 0 });
    expect(gesture.snapshot().zoom).toBeCloseTo(1.18 ** 3, 4);
    expect(gesture.snapshot().zoom).toBeLessThanOrEqual(gesture.snapshot().maxZoom);

    gesture.resetView(false);
    gesture.wheel({ deltaY: -20, deltaMode: 0, ctrlKey: true, x: 0, y: 0 });
    expect(gesture.snapshot().zoom).toBeCloseTo(1.18 ** (20 * 0.045), 4);
  });

  it("scrolls a long image at reading scale with a plain wheel and zooms with Ctrl", () => {
    const { gesture } = makeGesture({
      stageWidth: 390,
      stageHeight: 708,
      desktop: false,
      naturalWidth: 780,
      naturalHeight: 3640,
    });
    const start = gesture.snapshot();
    expect(start.read).toBe(true);
    gesture.wheel({ deltaY: 120, deltaMode: 0, x: 0, y: 0 });
    const scrolled = gesture.snapshot();
    expect(scrolled.read).toBe(true);
    expect(scrolled.zoom).toBeCloseTo(start.zoom);
    expect(scrolled.y).toBeCloseTo(start.y - 120);
    gesture.wheel({ deltaY: 100000, deltaMode: 0, x: 0, y: 0 });
    expect(gesture.snapshot().y).toBeGreaterThanOrEqual(
      -(gesture.snapshot().baseHeight * gesture.snapshot().zoom - 708) / 2,
    );
    const beforeZoom = gesture.snapshot().zoom;
    gesture.wheel({ deltaY: -100, deltaMode: 0, ctrlKey: true, x: 0, y: 0 });
    expect(gesture.snapshot().read).toBe(false);
    expect(gesture.snapshot().zoom).toBeGreaterThan(beforeZoom);
  });

  it("distinguishes a single tap (delayed toggle) from a double tap zoom", () => {
    vi.useFakeTimers();
    const { gesture, onToggleChrome, setClock } = makeGesture({
      stageWidth: 1000,
      stageHeight: 700,
      desktop: false,
      naturalWidth: 1600,
      naturalHeight: 1000,
    });
    setClock(1000);
    tap(gesture, 1000, 0, 0, { touch: true });
    vi.advanceTimersByTime(300);
    expect(onToggleChrome).not.toHaveBeenCalled();
    vi.advanceTimersByTime(2);
    expect(onToggleChrome).toHaveBeenCalledTimes(1);

    setClock(2000);
    tap(gesture, 2000, 0, 0, { touch: true });
    tap(gesture, 2150, 10, 10, { touch: true });
    expect(gesture.snapshot().zoom).toBeCloseTo(2.2, 4);
    expect(gesture.snapshot().easing).toBe(true);
    expect(onToggleChrome).toHaveBeenCalledTimes(1);
    expect(gesture.snapshot().x).not.toBe(0);

    setClock(3000);
    tap(gesture, 3000, 10, 10, { touch: true });
    tap(gesture, 3150, 10, 10, { touch: true });
    expect(gesture.snapshot().zoom).toBe(1);
    expect(gesture.snapshot().x).toBe(0);
  });

  it("ignores a second tap that is too far or too late and clears a long press", () => {
    vi.useFakeTimers();
    const { gesture, onToggleChrome, setClock } = makeGesture({
      stageWidth: 1000,
      stageHeight: 700,
      desktop: false,
      naturalWidth: 1600,
      naturalHeight: 1000,
    });
    setClock(1000);
    tap(gesture, 1000, 0, 0, { touch: true });
    tap(gesture, 1150, 30, 0, { touch: true });
    expect(gesture.snapshot().zoom).toBe(1);
    vi.advanceTimersByTime(400);
    expect(onToggleChrome).toHaveBeenCalledTimes(1);

    setClock(2000);
    tap(gesture, 2000, 0, 0, { touch: true });
    tap(gesture, 2400, 0, 0, { touch: true });
    expect(gesture.snapshot().zoom).toBe(1);
    vi.advanceTimersByTime(400);
    expect(onToggleChrome).toHaveBeenCalledTimes(2);
  });

  it("desktop double click toggles fit and actual size, and small images zoom 2.2x", () => {
    const { gesture, setClock } = makeGesture({
      stageWidth: 1000,
      stageHeight: 700,
      desktop: true,
      naturalWidth: 1600,
      naturalHeight: 1000,
    });
    setClock(1000);
    tap(gesture, 1000, 0, 0, { onImage: true });
    tap(gesture, 1150, 0, 0, { onImage: true });
    expect(gesture.snapshot().zoom).toBeCloseTo(1 / gesture.snapshot().fit, 4);
    setClock(2000);
    tap(gesture, 2000, 0, 0, { onImage: true });
    tap(gesture, 2150, 0, 0, { onImage: true });
    expect(gesture.snapshot().zoom).toBe(1);

    const small = makeGesture({
      stageWidth: 1000,
      stageHeight: 700,
      desktop: true,
      naturalWidth: 400,
      naturalHeight: 300,
    });
    expect(small.gesture.snapshot().fit).toBe(1);
    small.setClock(1000);
    tap(small.gesture, 1000, 0, 0, { onImage: true });
    tap(small.gesture, 1150, 0, 0, { onImage: true });
    expect(small.gesture.snapshot().zoom).toBeCloseTo(2.2, 4);
  });

  it("closes on a blank 1x mouse click and reveals hidden chrome first", () => {
    const { gesture, onClose, onToggleChrome, setChromeHidden } = makeGesture({
      naturalWidth: 1920,
      naturalHeight: 1080,
    });
    tap(gesture, 100, 0, 0, { onImage: false });
    expect(onClose).toHaveBeenCalledTimes(1);

    setChromeHidden(true);
    tap(gesture, 500, 0, 0, { onImage: false });
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(onToggleChrome).toHaveBeenCalledTimes(1);
  });

  it("locks a zoomed single finger to panning and never steps or closes", () => {
    const { gesture, onStep, onClose, setClock, advance } = makeGesture({
      stageWidth: 1000,
      stageHeight: 700,
      desktop: false,
      naturalWidth: 1600,
      naturalHeight: 1000,
    });
    gesture.zoomTo(2, { x: 0, y: 0 });
    setClock(1000);
    gesture.pointerDown({
      id: 1,
      x: 0,
      y: 0,
      time: 1000,
      pointerType: "touch",
      touch: true,
      onImage: true,
    });
    gesture.pointerMove({ id: 1, x: -200, y: 10, time: advance(40) });
    gesture.pointerMove({ id: 1, x: -400, y: 10, time: advance(40) });
    const mid = gesture.snapshot();
    expect(mid.dragging).toBe(true);
    expect(mid.swipe).toBe(0);
    expect(mid.pull).toBe(0);
    gesture.pointerUp({ id: 1, x: -400, y: 10, time: advance(12) });
    expect(onStep).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });

  it("coasts a fast pan with inertia, dampens at the edge, and stops on a new touch", () => {
    const { gesture, frames, stepFrame, setClock, advance, getClock } = makeGesture({
      stageWidth: 1000,
      stageHeight: 700,
      desktop: false,
      naturalWidth: 1600,
      naturalHeight: 1000,
    });
    gesture.zoomTo(2, { x: 0, y: 0 });
    setClock(1000);
    gesture.pointerDown({
      id: 1,
      x: 0,
      y: 0,
      time: 1000,
      pointerType: "touch",
      touch: true,
      onImage: true,
    });
    gesture.pointerMove({ id: 1, x: 30, y: 0, time: advance(40) });
    gesture.pointerMove({ id: 1, x: 60, y: 0, time: advance(40) });
    gesture.pointerUp({ id: 1, x: 60, y: 0, time: advance(10) });
    expect(frames.size).toBe(1);
    const before = gesture.snapshot().x;
    const t = getClock() + 16;
    stepFrame(t);
    expect(gesture.snapshot().x).toBeGreaterThan(before);
    expect(gesture.snapshot().easing).toBe(false);

    // A new finger stops the coast immediately.
    gesture.pointerDown({
      id: 2,
      x: 0,
      y: 0,
      time: t + 1,
      pointerType: "touch",
      touch: true,
      onImage: true,
    });
    expect(frames.size).toBe(0);

    // Slow releases do not start inertia.
    gesture.pointerMove({ id: 2, x: 5, y: 0, time: t + 50 });
    gesture.pointerMove({ id: 2, x: 10, y: 0, time: t + 150 });
    gesture.pointerUp({ id: 2, x: 10, y: 0, time: t + 250 });
    expect(frames.size).toBe(0);
  });

  it("swipes at 1x with direction lock, threshold, edge resistance, and no wrap", () => {
    const { gesture, onStep, setClock, advance } = makeGesture({
      stageWidth: 1000,
      stageHeight: 700,
      desktop: false,
      naturalWidth: 1600,
      naturalHeight: 1000,
      imageCount: 3,
      index: 1,
    });
    setClock(1000);
    gesture.pointerDown({
      id: 1,
      x: 0,
      y: 0,
      time: 1000,
      pointerType: "touch",
      touch: true,
      onImage: true,
    });
    gesture.pointerMove({ id: 1, x: -50, y: 30, time: advance(30) });
    gesture.pointerMove({ id: 1, x: -120, y: 32, time: advance(30) });
    const swiping = gesture.snapshot();
    expect(swiping.swipeDirection).toBe(1);
    expect(swiping.swipe).toBe(-120);
    expect(swiping.pull).toBe(0);
    gesture.pointerUp({ id: 1, x: -120, y: 32, time: advance(10) });
    expect(onStep).toHaveBeenCalledWith(1);
    expect(gesture.snapshot().index).toBe(2);
    expect(gesture.snapshot().zoom).toBe(1);
    expect(gesture.snapshot().swipe).toBe(0);

    // At the last slide a further left swipe only moves 0.32x and never wraps.
    setClock(2000);
    gesture.pointerDown({
      id: 2,
      x: 0,
      y: 0,
      time: 2000,
      pointerType: "touch",
      touch: true,
      onImage: true,
    });
    gesture.pointerMove({ id: 2, x: -100, y: 0, time: advance(30) });
    expect(gesture.snapshot().swipe).toBeCloseTo(-32);
    expect(gesture.snapshot().swipeDirection).toBe(0);
    gesture.pointerUp({ id: 2, x: -100, y: 0, time: advance(200) });
    expect(gesture.snapshot().index).toBe(2);
    expect(gesture.snapshot().swipe).toBe(0);
  });

  it("rejects a diagonal drag and a slow short swipe", () => {
    const { gesture, onStep, setClock, advance } = makeGesture({
      stageWidth: 1000,
      stageHeight: 700,
      desktop: false,
      naturalWidth: 1600,
      naturalHeight: 1000,
      imageCount: 3,
      index: 1,
    });
    setClock(1000);
    gesture.pointerDown({
      id: 1,
      x: 0,
      y: 0,
      time: 1000,
      pointerType: "touch",
      touch: true,
      onImage: true,
    });
    gesture.pointerMove({ id: 1, x: 50, y: 45, time: advance(30) });
    expect(gesture.snapshot().swipe).toBe(0);
    expect(gesture.snapshot().pull).toBe(0);
    gesture.pointerUp({ id: 1, x: 50, y: 45, time: advance(30) });
    expect(onStep).not.toHaveBeenCalled();

    setClock(2000);
    gesture.pointerDown({
      id: 2,
      x: 0,
      y: 0,
      time: 2000,
      pointerType: "touch",
      touch: true,
      onImage: true,
    });
    gesture.pointerMove({ id: 2, x: -60, y: 0, time: advance(200) });
    gesture.pointerUp({ id: 2, x: -60, y: 0, time: advance(200) });
    expect(onStep).not.toHaveBeenCalled();
  });

  it("pulls down at 1x to dim, scale, and close, or settles back under the threshold", () => {
    const { gesture, onClose, setClock, advance } = makeGesture({
      stageWidth: 1000,
      stageHeight: 700,
      desktop: false,
      naturalWidth: 1600,
      naturalHeight: 1000,
      imageCount: 3,
      index: 1,
    });
    setClock(1000);
    gesture.pointerDown({
      id: 1,
      x: 0,
      y: 0,
      time: 1000,
      pointerType: "touch",
      touch: true,
      onImage: true,
    });
    gesture.pointerMove({ id: 1, x: 0, y: 100, time: advance(30) });
    const pulling = gesture.snapshot();
    expect(pulling.pull).toBe(100);
    expect(pulling.pulling).toBe(true);
    expect(pulling.backgroundShade).toBeCloseTo(1 - 0.75 * (100 / 160), 4);
    expect(pulling.imageScale).toBeCloseTo(1 - 0.12 * (100 / 160), 4);
    gesture.pointerUp({ id: 1, x: 0, y: 100, time: advance(10) });
    expect(onClose).toHaveBeenCalledTimes(1);

    const settle = makeGesture({
      stageWidth: 1000,
      stageHeight: 700,
      desktop: false,
      naturalWidth: 1600,
      naturalHeight: 1000,
    });
    settle.setClock(1000);
    settle.gesture.pointerDown({
      id: 1,
      x: 0,
      y: 0,
      time: 1000,
      pointerType: "touch",
      touch: true,
      onImage: true,
    });
    settle.gesture.pointerMove({ id: 1, x: 0, y: 40, time: settle.advance(30) });
    settle.gesture.pointerUp({ id: 1, x: 0, y: 40, time: settle.advance(200) });
    expect(settle.onClose).not.toHaveBeenCalled();
    expect(settle.gesture.snapshot().pull).toBe(0);
    expect(settle.gesture.snapshot().backgroundShade).toBe(1);
    expect(settle.gesture.snapshot().imageScale).toBe(1);
    expect(settle.gesture.snapshot().easing).toBe(true);
  });

  it("pinches at the midpoint with elastic bounds, ignores a third finger, and hands off to one", () => {
    const { gesture, setClock, advance } = makeGesture({
      stageWidth: 1000,
      stageHeight: 700,
      desktop: false,
      naturalWidth: 1600,
      naturalHeight: 1000,
      imageCount: 3,
      index: 1,
    });
    setClock(1000);
    gesture.pointerDown({
      id: 1,
      x: -50,
      y: 0,
      time: 1000,
      pointerType: "touch",
      touch: true,
      onImage: true,
    });
    gesture.pointerDown({
      id: 2,
      x: 50,
      y: 0,
      time: 1010,
      pointerType: "touch",
      touch: true,
      onImage: true,
    });
    expect(gesture.snapshot().pinching).toBe(true);
    expect(
      gesture.pointerDown({
        id: 3,
        x: 0,
        y: 0,
        time: 1020,
        pointerType: "touch",
        touch: true,
        onImage: true,
      }),
    ).toBe(false);
    expect(gesture.pointerMove({ id: 3, x: 100, y: 0, time: 1030 })).toBe(false);

    gesture.pointerMove({ id: 2, x: 100, y: 0, time: advance(40) });
    const zoomed = gesture.snapshot();
    expect(zoomed.zoom).toBeCloseTo(1.5, 4);
    expect(zoomed.pinching).toBe(true);

    // 2 -> 1 handoff at 1.5x: no jump, the remaining finger pans.
    gesture.pointerUp({ id: 2, x: 100, y: 0, time: advance(10) });
    const handed = gesture.snapshot();
    expect(handed.pinching).toBe(false);
    expect(handed.zoom).toBeCloseTo(1.5, 4);
    gesture.pointerMove({ id: 1, x: -40, y: 20, time: advance(20) });
    const panned = gesture.snapshot();
    expect(panned.x).toBeCloseTo(handed.x + 10, 4);
    expect(panned.y).toBeCloseTo(handed.y + 20, 4);
    gesture.pointerUp({ id: 1, x: -40, y: 20, time: advance(10) });
    expect(gesture.snapshot().zoom).toBeCloseTo(1.5, 4);

    // A fresh two-finger pinch can pull below fit to the elastic floor.
    setClock(2000);
    gesture.pointerDown({ id: 4, x: -50, y: 0, time: 2000, touch: true });
    gesture.pointerDown({ id: 5, x: 50, y: 0, time: 2010, touch: true });
    gesture.pointerMove({ id: 5, x: 20, y: 0, time: advance(30) });
    gesture.pointerMove({ id: 5, x: -20, y: 0, time: advance(30) });
    expect(gesture.snapshot().zoom).toBeCloseTo(0.85, 4);
    expect(gesture.snapshot().elastic).toBe(true);
    gesture.pointerUp({ id: 4, x: -50, y: 0, time: advance(10) });
    gesture.pointerUp({ id: 5, x: -20, y: 0, time: advance(10) });
    expect(gesture.snapshot().zoom).toBe(1);
    expect(gesture.snapshot().easing).toBe(true);
  });

  it("preempts a swipe when a second finger arrives and never steps", () => {
    const { gesture, onStep, setClock, advance } = makeGesture({
      stageWidth: 1000,
      stageHeight: 700,
      desktop: false,
      naturalWidth: 1600,
      naturalHeight: 1000,
      imageCount: 3,
      index: 1,
    });
    setClock(1000);
    gesture.pointerDown({
      id: 1,
      x: 0,
      y: 0,
      time: 1000,
      pointerType: "touch",
      touch: true,
      onImage: true,
    });
    gesture.pointerMove({ id: 1, x: -80, y: 0, time: advance(30) });
    expect(gesture.snapshot().swipe).toBe(-80);
    gesture.pointerDown({
      id: 2,
      x: 80,
      y: 0,
      time: advance(10),
      pointerType: "touch",
      touch: true,
      onImage: true,
    });
    expect(gesture.snapshot().swipe).toBe(0);
    expect(gesture.snapshot().pinching).toBe(true);
    gesture.pointerUp({ id: 1, x: 0, y: 0, time: advance(10) });
    gesture.pointerUp({ id: 2, x: 80, y: 0, time: advance(10) });
    expect(onStep).not.toHaveBeenCalled();
  });

  it("resets every half gesture on interrupt and pointer cancellation", () => {
    const { gesture, onClose, onStep, frames, setClock, advance } = makeGesture({
      stageWidth: 1000,
      stageHeight: 700,
      desktop: false,
      naturalWidth: 1600,
      naturalHeight: 1000,
      imageCount: 3,
      index: 1,
    });
    setClock(1000);
    gesture.pointerDown({
      id: 1,
      x: 0,
      y: 0,
      time: 1000,
      pointerType: "touch",
      touch: true,
      onImage: true,
    });
    gesture.pointerMove({ id: 1, x: 0, y: 90, time: advance(30) });
    expect(gesture.snapshot().pull).toBe(90);
    gesture.pointerCancel(1);
    expect(gesture.snapshot().pull).toBe(0);
    expect(gesture.snapshot().backgroundShade).toBe(1);
    expect(gesture.snapshot().imageScale).toBe(1);
    expect(gesture.snapshot().easing).toBe(false);
    gesture.pointerUp({ id: 1, x: 0, y: 90, time: advance(10) });
    expect(onClose).not.toHaveBeenCalled();

    // Elastic pinch interrupted mid-flight snaps back without animation.
    setClock(2000);
    gesture.pointerDown({ id: 2, x: -50, y: 0, time: 2000, touch: true });
    gesture.pointerDown({ id: 3, x: 50, y: 0, time: 2010, touch: true });
    gesture.pointerMove({ id: 3, x: 20, y: 0, time: advance(30) });
    expect(gesture.snapshot().elastic).toBe(true);
    gesture.interrupt();
    expect(gesture.snapshot().zoom).toBe(1);
    expect(gesture.snapshot().elastic).toBe(false);
    expect(gesture.snapshot().easing).toBe(false);
    expect(gesture.snapshot().pinching).toBe(false);
    expect(frames.size).toBe(0);
    gesture.pointerMove({ id: 2, x: 100, y: 0, time: advance(20) });
    expect(onStep).not.toHaveBeenCalled();
  });

  it("settles instantly with prefers-reduced-motion and never coasts", () => {
    const { gesture, frames, setClock, advance, setReduced } = makeGesture({
      stageWidth: 1000,
      stageHeight: 700,
      desktop: false,
      naturalWidth: 1600,
      naturalHeight: 1000,
    });
    setReduced(true);
    gesture.zoomTo(2, { x: 0, y: 0 }, { x: 0, y: 0 }, { animate: true });
    expect(gesture.snapshot().easing).toBe(false);
    setClock(1000);
    gesture.pointerDown({
      id: 1,
      x: 0,
      y: 0,
      time: 1000,
      pointerType: "touch",
      touch: true,
      onImage: true,
    });
    gesture.pointerMove({ id: 1, x: 30, y: 0, time: advance(40) });
    gesture.pointerMove({ id: 1, x: 60, y: 0, time: advance(40) });
    gesture.pointerUp({ id: 1, x: 60, y: 0, time: advance(10) });
    expect(frames.size).toBe(0);
    expect(gesture.snapshot().easing).toBe(false);
  });

  it("handles keyboard zoom, fit, actual size, panning, and stepping", () => {
    const { gesture, onStep } = makeGesture({
      stageWidth: 1000,
      stageHeight: 700,
      desktop: true,
      naturalWidth: 1920,
      naturalHeight: 1080,
      imageCount: 3,
      index: 1,
    });
    expect(gesture.keyDown("+")).toBe(true);
    expect(gesture.snapshot().zoom).toBeCloseTo(1.35, 4);
    expect(gesture.keyDown("=")).toBe(true);
    expect(gesture.snapshot().zoom).toBeCloseTo(1.35 ** 2, 4);
    expect(gesture.keyDown("-")).toBe(true);
    expect(gesture.snapshot().zoom).toBeCloseTo(1.35, 4);
    expect(gesture.keyDown("0")).toBe(true);
    expect(gesture.snapshot().zoom).toBe(1);
    expect(gesture.keyDown("1")).toBe(true);
    expect(gesture.snapshot().zoom).toBeCloseTo(1 / gesture.snapshot().fit, 4);
    expect(gesture.keyDown("0")).toBe(true);

    expect(gesture.keyDown("ArrowRight")).toBe(true);
    expect(onStep).toHaveBeenLastCalledWith(1);
    expect(gesture.keyDown("ArrowLeft")).toBe(true);
    expect(onStep).toHaveBeenLastCalledWith(-1);
    expect(gesture.keyDown("[")).toBe(true);
    expect(gesture.keyDown("]")).toBe(true);
    expect(gesture.keyDown("Tab")).toBe(false);
    expect(gesture.keyDown("Escape")).toBe(false);

    gesture.zoomTo(2, { x: 0, y: 0 });
    const before = gesture.snapshot();
    gesture.keyDown("ArrowLeft");
    expect(gesture.snapshot().x).toBeCloseTo(before.x + 80);
    gesture.keyDown("ArrowUp");
    expect(gesture.snapshot().y).toBeCloseTo(before.y + 80);
    expect(onStep).toHaveBeenCalledTimes(4);
  });

  it("steps only within the gallery bounds", () => {
    const { gesture, onStep, setClock } = makeGesture({ imageCount: 2, index: 0 });
    setClock(100);
    expect(gesture.keyDown("ArrowLeft")).toBe(true);
    expect(onStep).not.toHaveBeenCalled();
    expect(gesture.keyDown("ArrowRight")).toBe(true);
    expect(onStep).toHaveBeenCalledWith(1);
    expect(gesture.snapshot().index).toBe(1);
    expect(gesture.keyDown("]")).toBe(true);
    expect(onStep).toHaveBeenCalledTimes(1);
  });

  it("recomputes layout on resize without dropping the zoom", () => {
    const { gesture } = makeGesture({ naturalWidth: 1920, naturalHeight: 1080 });
    gesture.zoomTo(2, { x: 0, y: 0 });
    gesture.setStage(600, 500, true);
    const state = gesture.snapshot();
    expect(state.zoom).toBe(2);
    expect(state.baseWidth).toBeCloseTo(1920 * ((600 - 48) / 1920));
    expect(state.maxZoom).toBe(lightboxMaxZoom((600 - 48) / 1920));
  });
});
