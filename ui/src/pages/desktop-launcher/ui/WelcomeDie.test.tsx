import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { t } from "@/shared/i18n";
import WelcomeDie, { resetWelcomeIntroForTests } from "./WelcomeDie";
import {
  WELCOME_DIE_CELL_PX,
  WELCOME_DIE_FPS,
  WELCOME_DIE_REST_SRC,
  WELCOME_DIE_ROLL_FRAMES,
  WELCOME_DIE_ROLL_SRC,
  WELCOME_DIE_TAP_FRAMES,
  WELCOME_DIE_TAP_SRC,
  welcomeDieCell,
  welcomeDieDurationMs,
  welcomeDieFrameIndex,
  welcomeDieLeadIn,
  welcomeDiePose,
  welcomeDieStage,
} from "./welcomeMotion";

interface Box {
  left: number;
  top: number;
  width: number;
  height: number;
}

const box = (left: number, top: number, width: number, height: number): Box => ({
  left,
  top,
  width,
  height,
});

let layout = {
  launcher: box(0, 0, 1200, 760),
  header: box(0, 0, 1200, 52),
  title: box(300, 370, 600, 41),
  die: box(518, 188, 164, 164),
};

function resetLayout(): void {
  layout = {
    launcher: box(0, 0, 1200, 760),
    header: box(0, 0, 1200, 52),
    title: box(300, 370, 600, 41),
    die: box(518, 188, 164, 164),
  };
}

function rectFor(this: HTMLElement): DOMRect {
  const found = this.classList.contains("launcher")
    ? layout.launcher
    : this.classList.contains("launcher__head")
      ? layout.header
      : this.classList.contains("launcher__welcome-title")
        ? layout.title
        : this.classList.contains("launcher__die")
          ? layout.die
          : box(0, 0, 0, 0);
  return {
    x: found.left,
    y: found.top,
    left: found.left,
    top: found.top,
    width: found.width,
    height: found.height,
    right: found.left + found.width,
    bottom: found.top + found.height,
    toJSON: () => ({}),
  } as DOMRect;
}

class FakeImage {
  static created: FakeImage[] = [];
  static reject = new Set<string>();
  src = "";
  decoding = "";
  onload: (() => void) | null = null;
  onerror: (() => void) | null = null;

  constructor() {
    FakeImage.created.push(this);
  }

  decode(): Promise<void> {
    return FakeImage.reject.has(this.src)
      ? Promise.reject(new Error("decode failed"))
      : Promise.resolve();
  }
}

const drawCalls: unknown[][] = [];

function fakeContext(): CanvasRenderingContext2D {
  return {
    save: () => undefined,
    restore: () => undefined,
    translate: () => undefined,
    scale: () => undefined,
    rotate: () => undefined,
    setTransform: () => undefined,
    clearRect: () => undefined,
    drawImage: (...args: unknown[]) => {
      const image = args[0] as { width?: number; height?: number } | undefined;
      const sourceX = Number(args[1] ?? 0);
      const sourceY = Number(args[2] ?? 0);
      const sourceWidth = Number(args[3] ?? 0);
      const sourceHeight = Number(args[4] ?? 0);
      if (
        image !== undefined &&
        typeof image.width === "number" &&
        typeof image.height === "number" &&
        (sourceX >= image.width ||
          sourceY >= image.height ||
          sourceX + sourceWidth <= 0 ||
          sourceY + sourceHeight <= 0)
      ) {
        // The browser clips a source rectangle wholly outside the image away,
        // so an out-of-bounds cell must not count as drawn.
        return;
      }
      drawCalls.push(args);
    },
    createRadialGradient: () => ({ addColorStop: () => undefined }),
    fillRect: () => undefined,
    globalAlpha: 1,
    fillStyle: "",
  } as unknown as CanvasRenderingContext2D;
}

let clock = 0;
let frames = new Map<number, FrameRequestCallback>();
let nextFrame = 1;

const requestFrame = vi.fn((callback: FrameRequestCallback) => {
  const id = nextFrame++;
  frames.set(id, callback);
  return id;
});

const cancelFrame = vi.fn((id: number) => {
  frames.delete(id);
});

/** Steps the monotonic clock in 60 Hz frames and fires pending callbacks. */
function advance(ms: number): void {
  const target = clock + ms;
  while (clock < target) {
    clock = Math.min(target, clock + 1000 / WELCOME_DIE_FPS);
    const pending = [...frames.values()];
    frames.clear();
    for (const callback of pending) callback(clock);
  }
  flush();
}

async function flushPromises(): Promise<void> {
  for (let index = 0; index < 24; index += 1) await Promise.resolve();
}

let media: EventTarget & { matches: boolean };

beforeEach(() => {
  resetWelcomeIntroForTests();
  resetLayout();
  drawCalls.length = 0;
  FakeImage.created = [];
  FakeImage.reject = new Set<string>();
  frames = new Map();
  nextFrame = 1;
  clock = 0;
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(rectFor);
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockImplementation((() =>
    fakeContext()) as never);
  vi.spyOn(performance, "now").mockImplementation(() => clock);
  vi.stubGlobal("requestAnimationFrame", requestFrame);
  vi.stubGlobal("cancelAnimationFrame", cancelFrame);
  vi.stubGlobal("Image", FakeImage);
  media = Object.assign(new EventTarget(), { matches: false });
  vi.stubGlobal("matchMedia", () => media);
  vi.spyOn(window, "devicePixelRatio", "get").mockReturnValue(1);
});

afterEach(() => {
  cleanup();
  resetWelcomeIntroForTests();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function Harness(props: { active: boolean }) {
  return (
    <div class="launcher">
      <header class="launcher__head" />
      <WelcomeDie active={props.active} />
      <h1 class="launcher__welcome-title">Neha is here</h1>
    </div>
  );
}

function dieButton(container: HTMLElement): HTMLButtonElement {
  const button = container.querySelector<HTMLButtonElement>("button.launcher__die");
  if (!button) throw new Error("no welcome die button");
  return button;
}

function dieLayer(container: HTMLElement): HTMLCanvasElement {
  const canvas = container.querySelector<HTMLCanvasElement>("canvas.launcher__die-layer");
  if (!canvas) throw new Error("no welcome die layer");
  return canvas;
}

async function startFirstRun(): Promise<ReturnType<typeof render>> {
  const view = render(() => <Harness active={true} />);
  flush();
  await flushPromises();
  return view;
}

describe("the welcome die", () => {
  it("plays the first-run roll once, settles on the front view, and never replays on toggles or remount", async () => {
    const [active, setActive] = createSignal(true);
    const view = render(() => <Harness active={active()} />);
    flush();
    await flushPromises();

    const button = dieButton(view.container);
    const canvas = dieLayer(view.container);
    expect(button.dataset.motion).toBe("roll");
    expect(button.disabled).toBe(true);
    expect(button.getAttribute("aria-hidden")).toBe("true");
    expect(canvas.style.display).toBe("block");
    expect(drawCalls.length).toBeGreaterThan(0);

    advance(1600);
    expect(button.dataset.motion).toBe("rest");
    expect(button.disabled).toBe(false);
    expect(button.getAttribute("aria-hidden")).toBeNull();
    expect(button.getAttribute("aria-label")).toBe(t("desktop.welcome.die"));
    expect(canvas.style.display).toBe("none");

    const drawsAfterRoll = drawCalls.length;
    flush(() => setActive(false));
    expect(button.disabled).toBe(true);
    flush(() => setActive(true));
    await flushPromises();
    expect(button.dataset.motion).toBe("rest");
    expect(button.disabled).toBe(false);
    expect(drawCalls.length).toBe(drawsAfterRoll);

    cleanup();
    const remounted = render(() => <Harness active={true} />);
    flush();
    await flushPromises();
    const next = dieButton(remounted.container);
    expect(next.dataset.motion).toBe("rest");
    expect(next.disabled).toBe(false);
    expect(drawCalls.length).toBe(drawsAfterRoll);
  });

  it("flips from the resting cell on a press, ignores presses while airborne, and flips again after landing", async () => {
    const view = await startFirstRun();
    advance(1600);
    const button = dieButton(view.container);
    expect(button.disabled).toBe(false);

    // Focus warms the click atlas so the press starts synchronously.
    flush(() => fireEvent.focus(button));
    await flushPromises();
    drawCalls.length = 0;

    flush(() => fireEvent.click(button));
    expect(button.dataset.motion).toBe("tap");
    expect(button.disabled).toBe(false);
    expect(button.getAttribute("aria-label")).toBe(t("desktop.welcome.die"));
    expect(drawCalls.length).toBeGreaterThan(0);
    const first = drawCalls[0];
    expect(first?.[1]).toBe(0);
    expect(first?.[2]).toBe(0);
    expect(first?.[3]).toBe(WELCOME_DIE_CELL_PX);
    expect(first?.[4]).toBe(WELCOME_DIE_CELL_PX);
    expect((first?.[0] as { width?: number } | undefined)?.width).toBe(WELCOME_DIE_CELL_PX);

    const drawsAtPress = drawCalls.length;
    flush(() => fireEvent.click(button));
    advance(400);
    expect(button.dataset.motion).toBe("tap");
    expect(drawCalls.length).toBeGreaterThan(drawsAtPress);

    advance(1000);
    expect(button.dataset.motion).toBe("rest");
    expect(button.disabled).toBe(false);

    flush(() => fireEvent.click(button));
    await flushPromises();
    expect(button.dataset.motion).toBe("tap");
    advance(1300);
    expect(button.dataset.motion).toBe("rest");
    expect(drawCalls.at(-1)?.[0]).toBeDefined();
  });

  it("stops at rest when reduced motion turns on mid-roll and does not replay when it turns off", async () => {
    const view = await startFirstRun();
    const button = dieButton(view.container);
    expect(button.dataset.motion).toBe("roll");

    media.matches = true;
    flush(() => media.dispatchEvent(Object.assign(new Event("change"), { matches: true })));
    expect(button.dataset.motion).toBe("rest");
    expect(button.disabled).toBe(true);
    expect(dieLayer(view.container).style.display).toBe("none");

    const drawsAtStop = drawCalls.length;
    advance(1600);
    expect(drawCalls.length).toBe(drawsAtStop);

    media.matches = false;
    flush(() => media.dispatchEvent(Object.assign(new Event("change"), { matches: false })));
    await flushPromises();
    expect(button.dataset.motion).toBe("rest");
    expect(button.disabled).toBe(false);
    expect(drawCalls.length).toBe(drawsAtStop);
  });

  it("greets with the still mark under reduced motion and leaves the click to play when motion is allowed", async () => {
    media.matches = true;
    const view = await startFirstRun();
    const button = dieButton(view.container);
    expect(button.dataset.motion).toBe("rest");
    expect(button.disabled).toBe(true);
    expect(button.getAttribute("aria-hidden")).toBe("true");
    expect(dieLayer(view.container).style.display).toBe("none");
    expect(FakeImage.created).toHaveLength(0);

    media.matches = false;
    flush(() => media.dispatchEvent(Object.assign(new Event("change"), { matches: false })));
    await flushPromises();
    expect(button.dataset.motion).toBe("rest");
    expect(button.disabled).toBe(false);
    expect(drawCalls.length).toBe(0);
    expect(FakeImage.created).toHaveLength(0);

    flush(() => fireEvent.click(button));
    await flushPromises();
    expect(button.dataset.motion).toBe("tap");
  });

  it("stays static and unreachable when the roll atlas fails to decode", async () => {
    FakeImage.reject.add(WELCOME_DIE_ROLL_SRC);
    const view = await startFirstRun();
    const button = dieButton(view.container);
    expect(button.dataset.motion).toBe("rest");
    expect(button.disabled).toBe(true);
    expect(button.getAttribute("aria-hidden")).toBe("true");
    expect(dieLayer(view.container).style.display).toBe("none");
    expect(drawCalls.length).toBe(0);
    const image = view.container.querySelector("img");
    expect(image?.getAttribute("src")).toBe(WELCOME_DIE_REST_SRC);
    expect(FakeImage.created.map((entry) => entry.src)).toEqual([WELCOME_DIE_ROLL_SRC]);

    // No retry loop follows a broken atlas.
    flush(() => fireEvent.click(button));
    await flushPromises();
    expect(FakeImage.created).toHaveLength(1);
    expect(drawCalls.length).toBe(0);
  });

  it("stops the clock when the window is hidden and stays at rest when it returns", async () => {
    const view = await startFirstRun();
    const button = dieButton(view.container);
    expect(button.dataset.motion).toBe("roll");

    const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
    flush(() => document.dispatchEvent(new Event("visibilitychange")));
    expect(button.dataset.motion).toBe("rest");
    expect(dieLayer(view.container).style.display).toBe("none");

    const drawsAtStop = drawCalls.length;
    advance(1600);
    expect(drawCalls.length).toBe(drawsAtStop);

    hidden.mockReturnValue(false);
    flush(() => document.dispatchEvent(new Event("visibilitychange")));
    await flushPromises();
    expect(button.dataset.motion).toBe("rest");
    expect(button.disabled).toBe(false);
    expect(drawCalls.length).toBe(drawsAtStop);
  });

  it("stays static when the welcome band is too short and becomes reachable after a resize", async () => {
    layout.title = box(300, 100, 600, 41);
    const view = await startFirstRun();
    const button = dieButton(view.container);
    expect(button.dataset.motion).toBe("rest");
    expect(button.disabled).toBe(true);
    expect(drawCalls.length).toBe(0);

    layout.title = box(300, 370, 600, 41);
    flush(() => window.dispatchEvent(new Event("resize")));
    await flushPromises();
    expect(button.dataset.motion).toBe("rest");
    expect(button.disabled).toBe(false);
    expect(drawCalls.length).toBe(0);
  });

  it("falls back to the static front view when the click atlas fails to decode", async () => {
    const view = await startFirstRun();
    advance(1600);
    const button = dieButton(view.container);
    FakeImage.reject.add(WELCOME_DIE_TAP_SRC);

    flush(() => fireEvent.focus(button));
    await flushPromises();
    expect(button.dataset.motion).toBe("rest");
    expect(button.disabled).toBe(true);
    expect(button.getAttribute("aria-hidden")).toBe("true");
    expect(dieLayer(view.container).style.display).toBe("none");
    expect(FakeImage.created.filter((entry) => entry.src === WELCOME_DIE_TAP_SRC)).toHaveLength(1);

    flush(() => fireEvent.click(button));
    await flushPromises();
    expect(FakeImage.created.filter((entry) => entry.src === WELCOME_DIE_TAP_SRC)).toHaveLength(1);
    expect(button.disabled).toBe(true);
  });

  it("stops a tap when the welcome goes inactive and stays at rest on return", async () => {
    const [active, setActive] = createSignal(true);
    const view = render(() => <Harness active={active()} />);
    flush();
    await flushPromises();
    advance(1600);
    const button = dieButton(view.container);
    flush(() => fireEvent.focus(button));
    await flushPromises();
    flush(() => fireEvent.click(button));
    expect(button.dataset.motion).toBe("tap");

    flush(() => setActive(false));
    expect(button.dataset.motion).toBe("rest");
    flush(() => setActive(true));
    await flushPromises();
    expect(button.dataset.motion).toBe("rest");
    expect(button.disabled).toBe(false);
    advance(400);
    expect(button.dataset.motion).toBe("rest");
  });

  it("cancels the frame clock and releases the layer when unmounted mid-roll", async () => {
    const view = await startFirstRun();
    const draws = drawCalls.length;
    expect(dieButton(view.container).dataset.motion).toBe("roll");

    cleanup();
    advance(1600);
    expect(drawCalls.length).toBe(draws);
  });
});

describe("the calibrated welcome motion", () => {
  it("rounds a monotonic clock to 60 Hz frames without playing past either end", () => {
    expect(welcomeDieFrameIndex("roll", 0)).toBe(0);
    expect(welcomeDieFrameIndex("roll", 1000)).toBe(60);
    expect(welcomeDieFrameIndex("roll", 60_000)).toBe(WELCOME_DIE_ROLL_FRAMES.length - 1);
    expect(welcomeDieFrameIndex("tap", 60_000)).toBe(WELCOME_DIE_TAP_FRAMES.length - 1);
  });

  it("draws the rest cell for roll[83], tap[0] and tap[68] and never addresses a tail cell", () => {
    const rest = { sheet: "roll", index: WELCOME_DIE_ROLL_FRAMES.length - 1 };
    expect(welcomeDieCell("roll", WELCOME_DIE_ROLL_FRAMES.length - 1)).toEqual(rest);
    expect(welcomeDieCell("tap", 0)).toEqual({ sheet: "rest", index: 0 });
    expect(welcomeDieCell("tap", WELCOME_DIE_TAP_FRAMES.length - 1)).toEqual({
      sheet: "rest",
      index: 0,
    });
    expect(welcomeDieCell("tap", 10)).toEqual({ sheet: "tap", index: 10 });
    expect(welcomeDieCell("roll", 10)).toEqual({ sheet: "roll", index: 10 });
  });

  it("extends the start on wide viewports with the same rolling arc, not a slip or a pop-in", () => {
    expect(welcomeDieLeadIn(600, 1)).toEqual({ distance: 0, durationMs: 0 });
    const leadIn = welcomeDieLeadIn(960, 1);
    expect(leadIn.distance).toBeCloseTo(353, 3);
    expect(leadIn.durationMs).toBeCloseTo((353 / 985.134) * 1000, 2);

    const before = welcomeDiePose("roll", 0, leadIn);
    const seam = welcomeDiePose("roll", leadIn.durationMs, leadIn);
    const rollStart = WELCOME_DIE_ROLL_FRAMES[0];
    if (!rollStart) throw new Error("missing roll start frame");
    expect(before.offsetX).toBeCloseTo(rollStart[0] - 600 - leadIn.distance, 3);
    expect(before.rotation).toBeLessThan(0);
    expect(seam.rotation).toBe(0);
    expect(seam.offsetX).toBeCloseTo(rollStart[0] - 600, 3);
    expect(seam.frame).toEqual(rollStart);
    expect(seam.cell).toEqual({ sheet: "roll", index: 0 });

    expect(welcomeDieDurationMs("roll", leadIn)).toBeCloseTo(
      leadIn.durationMs + ((WELCOME_DIE_ROLL_FRAMES.length - 1) * 1000) / WELCOME_DIE_FPS,
      3,
    );
    expect(welcomeDieDurationMs("tap", leadIn)).toBeCloseTo(
      ((WELCOME_DIE_TAP_FRAMES.length - 1) * 1000) / WELCOME_DIE_FPS,
      3,
    );
  });

  it("anchors on the button and refuses layouts that would cross the header or the title", () => {
    const stage = welcomeDieStage({
      buttonLeft: 518,
      buttonTop: 188,
      buttonWidth: 164,
      buttonHeight: 164,
      viewportWidth: 1200,
      viewportHeight: 760,
      headerBottom: 52,
      titleTop: 370,
      devicePixelRatio: 2,
    });
    expect(stage).not.toBeNull();
    expect(stage?.scale).toBe(1);
    expect(stage?.anchorX).toBe(600);
    expect(stage?.bandTop).toBe(52);
    expect(stage?.bandHeight).toBe(318);
    expect(stage?.dpr).toBe(2);

    expect(
      welcomeDieStage({
        buttonLeft: 518,
        buttonTop: 188,
        buttonWidth: 164,
        buttonHeight: 164,
        viewportWidth: 1200,
        viewportHeight: 760,
        headerBottom: 52,
        titleTop: 120,
        devicePixelRatio: 1,
      }),
    ).toBeNull();
    expect(
      welcomeDieStage({
        buttonLeft: 0,
        buttonTop: 0,
        buttonWidth: 0,
        buttonHeight: 0,
        viewportWidth: 1200,
        viewportHeight: 760,
        headerBottom: 52,
        titleTop: 370,
        devicePixelRatio: 1,
      }),
    ).toBeNull();
  });

  it("keeps the tap atlas out of the first-run roll's requests", async () => {
    await startFirstRun();
    expect(FakeImage.created.map((entry) => entry.src)).toEqual([WELCOME_DIE_ROLL_SRC]);
    expect(FakeImage.created.some((entry) => entry.src === WELCOME_DIE_TAP_SRC)).toBe(false);
  });
});
