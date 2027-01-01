import { cleanup, fireEvent, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Chat } from "@/shared/api";
import {
  cancelDmReadWidthPreview,
  closeShortcutLayer,
  commitDmReadWidth,
  DM_FINE_POINTER_QUERY,
  DM_READ_WIDTH_STORAGE_KEY,
  dmReadWidthLayout,
  dmReadWidthLayoutActive,
  dmReadWidthPreference,
  dmReadWidthPreview,
  previewDmReadWidth,
  refreshDmReadWidthPreference,
  reportDmReadWidthLayout,
} from "@/shared/lib/interaction";
import { stubMatchMedia, stubResizeObserver } from "@/test/browserEnv";
import { fileOf } from "@/test/builders";
import { domRect, installStreamLayout, type StreamLayout } from "@/test/readingLayout";
import {
  element,
  message,
  type Overrides,
  testGroup,
  threadCommands,
  useChatViewHooks,
  view,
} from "./ChatView.testkit";
import { dmWidthControlsActive } from "./chat/dmInteraction";

const chat = { id: "h1", bot: "b1" } as Chat;

useChatViewHooks();

function act<T>(fn: () => T): T {
  let result!: T;
  flush(() => {
    result = fn();
  });
  return result;
}

function resetStore(): void {
  localStorage.clear();
  act(() => {
    refreshDmReadWidthPreference();
    reportDmReadWidthLayout({ paneWidth: 0, flowWidth: 0 });
  });
}

let frameId = 0;
let frames = new Map<number, FrameRequestCallback>();

function runFrames(): void {
  const pending = [...frames.values()];
  frames.clear();
  act(() => {
    for (const callback of pending) callback(performance.now());
  });
}

beforeEach(() => {
  resetStore();
  frames = new Map();
  frameId = 0;
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
    frameId += 1;
    frames.set(frameId, callback);
    return frameId;
  });
  vi.stubGlobal("cancelAnimationFrame", (id: number) => {
    frames.delete(id);
  });
});

afterEach(() => {
  vi.restoreAllMocks();
  resetStore();
});

interface MountOptions {
  width?: number;
  fine?: boolean;
  paneWidth?: number;
  flowWidth?: number;
  messages?: boolean;
  touchLayout?: boolean;
}

function mount(overrides: Overrides = {}, options: MountOptions = {}) {
  const width = options.width ?? 1440;
  const viewport = stubMatchMedia({
    width,
    queries: {
      [DM_FINE_POINTER_QUERY]: options.fine ?? true,
      "(max-width: 900px), (hover: none), (pointer: coarse)": options.touchLayout ?? false,
    },
  });
  const ro = stubResizeObserver();
  const screen = view({
    chat,
    messages:
      options.messages === false
        ? []
        : [
            message("Question", "user", "2026-01-01T00:00:00.000Z", "m1"),
            message("Answer", "bot", "2026-01-01T00:01:00.000Z", "m2"),
          ],
    ...overrides,
  });
  const stream = screen.container.querySelector<HTMLDivElement>("[data-chat-stream]");
  const viewEl = stream?.parentElement;
  const conversation = viewEl?.parentElement;
  if (!stream || !viewEl || !conversation) throw new Error("missing private chat shell");
  const report = (paneWidth: number, flowWidth: number) => {
    act(() => {
      ro.trigger(stream, [
        {
          target: conversation,
          contentRect: { width: paneWidth },
        } as unknown as ResizeObserverEntry,
        {
          target: stream,
          contentRect: { width: flowWidth },
        } as unknown as ResizeObserverEntry,
      ]);
    });
  };
  if (options.paneWidth !== undefined) {
    report(options.paneWidth, options.flowWidth ?? options.paneWidth - 48);
  }
  const handles = () => [
    ...screen.container.querySelectorAll<HTMLElement>('[data-edge="left"], [data-edge="right"]'),
  ];
  const left = () => handles().find((handle) => handle.dataset.edge === "left");
  const right = () => handles().find((handle) => handle.dataset.edge === "right");
  const meter = () => {
    const handle = right();
    return handle ? (handle.nextElementSibling as HTMLElement | null) : null;
  };
  const status = () =>
    [...viewEl.children]
      .filter((child) => child.tagName === "SPAN" && child.getAttribute("role") === "status")
      .at(-1) as HTMLElement | undefined;
  return {
    screen,
    viewport,
    ro,
    conversation,
    stream,
    viewEl,
    report,
    handles,
    left,
    right,
    meter,
    status,
  };
}

function pointer(
  type: string,
  clientX: number,
  options: {
    clientY?: number;
    pointerId?: number;
    pointerType?: string;
    buttons?: number;
    button?: number;
    isPrimary?: boolean;
  } = {},
): MouseEvent {
  const event = new MouseEvent(type, {
    bubbles: true,
    cancelable: true,
    clientX,
    clientY: options.clientY ?? 100,
    button: options.button ?? 0,
    buttons: options.buttons ?? 0,
  });
  Object.defineProperty(event, "pointerId", { value: options.pointerId ?? 1 });
  Object.defineProperty(event, "isPrimary", { value: options.isPrimary ?? true });
  Object.defineProperty(event, "pointerType", { value: options.pointerType ?? "mouse" });
  return event;
}

function send(target: EventTarget, event: Event): void {
  act(() => {
    target.dispatchEvent(event);
  });
}

function startDrag(handle: HTMLElement, clientX: number, clientY = 100, pointerId = 1): void {
  send(handle, pointer("pointerdown", clientX, { clientY, pointerId }));
}

function moveDrag(handle: HTMLElement, clientX: number, clientY = 100, pointerId = 1): void {
  send(
    handle,
    pointer("pointermove", clientX, {
      clientY,
      pointerId,
      buttons: 1,
    }),
  );
}

function endDrag(handle: HTMLElement, clientX: number, clientY = 100, pointerId = 1): void {
  send(handle, pointer("pointerup", clientX, { clientY, pointerId }));
}

describe("ChatView private-chat width handles", () => {
  it("renders the two handles from measured metrics and exposes the right separator ARIA", () => {
    const mounted = mount();
    expect(mounted.handles()).toHaveLength(0);
    expect(
      mounted.ro.instances.some(
        (instance) =>
          instance.targets.includes(mounted.stream) &&
          instance.targets.includes(mounted.conversation),
      ),
    ).toBe(true);

    mounted.report(1124, 1076);
    expect(mounted.handles()).toHaveLength(2);
    const left = mounted.left();
    const right = mounted.right();
    expect(left?.getAttribute("aria-hidden")).toBe("true");
    expect(left?.getAttribute("tabindex")).toBeNull();
    expect(right?.getAttribute("role")).toBe("separator");
    expect(right?.getAttribute("aria-orientation")).toBe("vertical");
    expect(right?.getAttribute("aria-label")).toBe("Chat width");
    expect(right?.getAttribute("aria-controls")).toBe(mounted.stream.id);
    expect(right?.getAttribute("tabindex")).toBe("0");
    expect(right?.getAttribute("aria-valuemin")).toBe("640");
    expect(right?.getAttribute("aria-valuemax")).toBe("996");
    expect(right?.getAttribute("aria-valuenow")).toBe("720");
    expect(right?.getAttribute("aria-valuetext")).toBe("720 pixels, automatic");
    expect(right?.getAttribute("aria-describedby")).toMatch(/^dm-width-help-/);
    expect(
      document.getElementById(right?.getAttribute("aria-describedby") ?? "")?.textContent,
    ).toContain("Use left and right arrows");
    expect(mounted.viewEl.hasAttribute("data-width-active")).toBe(false);
    expect(mounted.handles().some((handle) => handle.hasAttribute("data-current"))).toBe(false);
    expect(mounted.conversation.hasAttribute("data-custom")).toBe(false);
    expect(mounted.conversation.style.getPropertyValue("--dm-width")).toBe("");
    expect(mounted.status()?.textContent).toBe("");

    // A pane too narrow for the 848px handle budget hides both handles.
    mounted.report(847, 900);
    expect(mounted.handles()).toHaveLength(0);
    mounted.report(848, 900);
    expect(mounted.handles()).toHaveLength(2);
    expect(mounted.right()?.getAttribute("aria-valuemax")).toBe("720");
  });

  it("lights only the hovered side, follows the pointer, and clears on leave, touch, or release", () => {
    const mounted = mount({}, { paneWidth: 1124, flowWidth: 1076 });
    const right = mounted.right()!;
    const left = mounted.left()!;

    send(right, pointer("pointermove", 700, { clientY: 200 }));
    expect(mounted.viewEl.getAttribute("data-width-active")).toBe("hover");
    expect(right.getAttribute("data-current")).toBe("true");
    expect(left.getAttribute("data-current")).toBeNull();
    expect(right.style.getPropertyValue("--grip-y")).toBe("200px");
    expect(mounted.meter()?.textContent).not.toContain("Min");

    send(left, pointer("pointermove", 300, { clientY: 240 }));
    expect(left.getAttribute("data-current")).toBe("true");
    expect(right.getAttribute("data-current")).toBeNull();
    expect(left.style.getPropertyValue("--grip-y")).toBe("240px");

    send(left, pointer("pointermove", 300, { clientY: 240, pointerType: "touch" }));
    send(right, pointer("pointermove", 700, { clientY: 200, pointerType: "touch" }));
    expect(right.getAttribute("data-current")).toBeNull();

    send(left, pointer("pointerleave", 300));
    expect(mounted.viewEl.hasAttribute("data-width-active")).toBe(false);
    expect(mounted.handles().some((handle) => handle.hasAttribute("data-current"))).toBe(false);

    // A press and release without moving never turns into a drag or a write.
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    send(right, pointer("pointermove", 700, { clientY: 200 }));
    startDrag(right, 700, 200);
    endDrag(right, 700, 200);
    expect(mounted.viewEl.hasAttribute("data-width-active")).toBe(false);
    expect(mounted.handles().some((handle) => handle.hasAttribute("data-current"))).toBe(false);
    expect(document.body.classList.contains("dm-width-dragging")).toBe(false);
    expect(setItem).not.toHaveBeenCalled();
    expect(dmReadWidthPreference()).toBeNull();
  });

  it("drags both sides at twice the pointer movement, commits once, and hides feedback on release", () => {
    const mounted = mount({}, { paneWidth: 1124, flowWidth: 1076 });
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    const right = mounted.right()!;

    send(right, pointer("pointermove", 700, { clientY: 200 }));
    startDrag(right, 500, 100);
    expect(document.body.classList.contains("dm-width-dragging")).toBe(true);
    moveDrag(right, 510, 120);
    moveDrag(right, 520, 120);
    runFrames();
    expect(dmReadWidthPreview()).toBe(760);
    expect(mounted.conversation.getAttribute("data-custom")).toBe("");
    expect(mounted.conversation.style.getPropertyValue("--dm-width")).toBe("760px");
    expect(mounted.viewEl.getAttribute("data-width-active")).toBe("drag");
    expect(right.getAttribute("data-current")).toBe("true");
    expect(mounted.meter()?.textContent).toBe("760 px");
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBeNull();
    expect(setItem).not.toHaveBeenCalled();

    // The release coordinate is consumed before capture is released even when
    // no animation frame ran for that last move.
    endDrag(right, 550, 100);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("820");
    expect(dmReadWidthPreference()).toBe(820);
    expect(dmReadWidthPreview()).toBeNull();
    expect(mounted.conversation.getAttribute("data-custom")).toBe("");
    expect(mounted.conversation.style.getPropertyValue("--dm-width")).toBe("820px");
    expect(mounted.right()?.getAttribute("aria-valuenow")).toBe("820");
    expect(mounted.right()?.getAttribute("aria-valuetext")).toBe("820 pixels");
    expect(mounted.viewEl.hasAttribute("data-width-active")).toBe(false);
    expect(mounted.handles().some((handle) => handle.hasAttribute("data-current"))).toBe(false);
    expect(document.body.classList.contains("dm-width-dragging")).toBe(false);
    expect(setItem).toHaveBeenCalledTimes(1);
    expect(setItem).toHaveBeenCalledWith(DM_READ_WIDTH_STORAGE_KEY, "820");

    // The left handle mirrors the gesture: dragging left widens the column.
    const left = mounted.left()!;
    send(left, pointer("pointermove", 300, { clientY: 100 }));
    startDrag(left, 300, 100);
    moveDrag(left, 250, 100);
    runFrames();
    expect(dmReadWidthPreview()).toBe(920);
    expect(left.getAttribute("data-current")).toBe("true");
    expect(mounted.meter()?.textContent).toBe("920 px");
    endDrag(left, 250, 100);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("920");
    expect(mounted.conversation.style.getPropertyValue("--dm-width")).toBe("920px");
    expect(setItem).toHaveBeenCalledTimes(2);
    expect(mounted.viewEl.hasAttribute("data-width-active")).toBe(false);
  });

  it("does not write for jitter, pulling back to the start, or pushing past a bound", () => {
    const mounted = mount({}, { paneWidth: 1124, flowWidth: 1076 });
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    const right = mounted.right()!;

    // 1px jitter stays below the 2px threshold.
    startDrag(right, 500, 100);
    moveDrag(right, 501, 100);
    runFrames();
    endDrag(right, 501, 100);
    expect(setItem).not.toHaveBeenCalled();
    expect(dmReadWidthPreference()).toBeNull();
    expect(mounted.conversation.hasAttribute("data-custom")).toBe(false);

    // A drag that returns to its starting width cancels instead of writing.
    startDrag(right, 500, 100);
    moveDrag(right, 600, 100);
    runFrames();
    expect(dmReadWidthPreview()).toBe(920);
    endDrag(right, 500, 100);
    expect(setItem).not.toHaveBeenCalled();
    expect(dmReadWidthPreference()).toBeNull();
    expect(mounted.conversation.hasAttribute("data-custom")).toBe(false);
    expect(mounted.viewEl.hasAttribute("data-width-active")).toBe(false);
    cleanup();

    // Starting at the maximum and pulling outward clamps to the same value, so
    // there is no effective change to save.
    resetStore();
    localStorage.setItem(DM_READ_WIDTH_STORAGE_KEY, "996");
    setItem.mockClear();
    act(() => refreshDmReadWidthPreference());
    const atMax = mount({}, { paneWidth: 1124, flowWidth: 1076 });
    expect(atMax.conversation.style.getPropertyValue("--dm-width")).toBe("996px");
    const maxRight = atMax.right()!;
    startDrag(maxRight, 500, 100);
    moveDrag(maxRight, 700, 100);
    runFrames();
    expect(dmReadWidthPreview()).toBe(996);
    expect(atMax.meter()?.textContent).toContain("Max");
    endDrag(maxRight, 700, 100);
    expect(setItem).not.toHaveBeenCalled();
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("996");
    expect(atMax.conversation.style.getPropertyValue("--dm-width")).toBe("996px");
    cleanup();

    resetStore();
    localStorage.setItem(DM_READ_WIDTH_STORAGE_KEY, "640");
    setItem.mockClear();
    act(() => refreshDmReadWidthPreference());
    const atMin = mount({}, { paneWidth: 1124, flowWidth: 1076 });
    expect(atMin.conversation.style.getPropertyValue("--dm-width")).toBe("640px");
    const minRight = atMin.right()!;
    startDrag(minRight, 500, 100);
    moveDrag(minRight, 300, 100);
    runFrames();
    expect(dmReadWidthPreview()).toBe(640);
    expect(atMin.meter()?.textContent).toContain("Min");
    endDrag(minRight, 300, 100);
    expect(setItem).not.toHaveBeenCalled();
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("640");
    expect(atMin.conversation.style.getPropertyValue("--dm-width")).toBe("640px");
  });

  it("cancels a drag on Escape, blur, pointer cancel, lost capture, panel resize, and unmount", () => {
    const mounted = mount({}, { paneWidth: 1124, flowWidth: 1076 });
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    const right = mounted.right()!;

    const expectCancelled = () => {
      expect(dmReadWidthPreview()).toBeNull();
      expect(mounted.conversation.hasAttribute("data-custom")).toBe(false);
      expect(mounted.conversation.style.getPropertyValue("--dm-width")).toBe("");
      expect(mounted.viewEl.hasAttribute("data-width-active")).toBe(false);
      expect(document.body.classList.contains("dm-width-dragging")).toBe(false);
      expect(setItem).not.toHaveBeenCalled();
      expect(dmReadWidthPreference()).toBeNull();
    };
    const beginPreview = () => {
      startDrag(right, 500, 100);
      moveDrag(right, 550, 100);
      runFrames();
      expect(dmReadWidthPreview()).toBe(820);
      expect(mounted.conversation.style.getPropertyValue("--dm-width")).toBe("820px");
    };

    beginPreview();
    const escapeEvent = new KeyboardEvent("keydown", {
      key: "Escape",
      bubbles: true,
      cancelable: true,
    });
    const outerEscape = vi.fn();
    document.addEventListener("keydown", outerEscape, true);
    send(document, escapeEvent);
    document.removeEventListener("keydown", outerEscape, true);
    expect(escapeEvent.defaultPrevented).toBe(true);
    expect(outerEscape).not.toHaveBeenCalled();
    expectCancelled();

    beginPreview();
    send(window, new Event("blur"));
    expectCancelled();

    beginPreview();
    send(right, pointer("pointercancel", 550, { pointerId: 1 }));
    expectCancelled();

    beginPreview();
    send(right, pointer("lostpointercapture", 550, { pointerId: 1 }));
    expectCancelled();

    beginPreview();
    mounted.report(1100, 1076);
    expectCancelled();
    mounted.report(1124, 1076);

    beginPreview();
    act(() => cleanup());
    expect(dmReadWidthPreview()).toBeNull();
    expect(document.body.classList.contains("dm-width-dragging")).toBe(false);
    expect(setItem).not.toHaveBeenCalled();
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBeNull();
  });

  it("supports keyboard stepping, Home/End, Enter reset, and keyboard layout states", async () => {
    const mounted = mount();
    await waitFor(() => expect(mounted.stream.querySelector("article[data-message]")).toBeTruthy());
    mounted.report(1124, 1076);
    const right = mounted.right()!;
    const setItem = vi.spyOn(Storage.prototype, "setItem");

    Object.defineProperty(mounted.viewEl, "clientHeight", { configurable: true, value: 700 });
    mounted.viewEl.getBoundingClientRect = () => domRect(0, 700, 1124);
    let first = mounted.stream.querySelector<HTMLElement>("article[data-message]");
    while (first && first.parentElement !== mounted.stream) first = first.parentElement;
    expect(first).toBeTruthy();
    if (first) first.getBoundingClientRect = () => domRect(80, 40, 700);

    act(() => right.focus());
    expect(mounted.viewEl.getAttribute("data-width-active")).toBe("keyboard");
    expect(right.getAttribute("data-current")).toBe("true");
    expect(mounted.viewEl.hasAttribute("data-no-room")).toBe(false);
    expect(mounted.meter()?.textContent).toContain("720 px");
    expect(mounted.meter()?.textContent).toContain("Arrows resize · Enter resets");

    // Pointer hover never steals the keyboard focus ring.
    send(right, pointer("pointermove", 700, { clientY: 200 }));
    expect(mounted.viewEl.getAttribute("data-width-active")).toBe("keyboard");
    expect(right.getAttribute("data-current")).toBe("true");

    act(() => fireEvent.keyDown(right, { key: "ArrowRight" }));
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("728");
    expect(mounted.conversation.style.getPropertyValue("--dm-width")).toBe("728px");
    expect(right.getAttribute("aria-valuenow")).toBe("728");
    expect(right.getAttribute("aria-valuetext")).toBe("728 pixels");
    expect(mounted.viewEl.getAttribute("data-width-active")).toBe("keyboard");

    act(() => fireEvent.keyDown(right, { key: "ArrowRight", shiftKey: true }));
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("760");

    act(() => fireEvent.keyDown(right, { key: "ArrowLeft" }));
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("752");

    act(() => fireEvent.keyDown(right, { key: "Home" }));
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("640");
    expect(mounted.meter()?.textContent).toContain("Arrows resize · Enter resets");

    act(() => fireEvent.keyDown(right, { key: "End" }));
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("996");
    expect(mounted.meter()?.textContent).toContain("Arrows resize · Enter resets");
    expect(setItem).toHaveBeenCalledTimes(5);

    act(() => fireEvent.keyDown(right, { key: "ArrowRight", shiftKey: true }));
    expect(setItem).toHaveBeenCalledTimes(5);

    act(() => fireEvent.keyDown(right, { key: "ArrowRight", ctrlKey: true }));
    expect(setItem).toHaveBeenCalledTimes(5);

    act(() => fireEvent.keyDown(right, { key: "Enter" }));
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBeNull();
    expect(dmReadWidthPreference()).toBeNull();
    expect(right.getAttribute("aria-valuenow")).toBe("720");
    expect(right.getAttribute("aria-valuetext")).toBe("720 pixels, automatic");
    expect(mounted.meter()?.textContent).toContain("Arrows resize · Enter resets");
    expect(mounted.status()?.textContent).toBe("Automatic width restored.");

    // A short top margin suppresses the keyboard help line and leaves the value.
    act(() => right.blur());
    expect(mounted.viewEl.hasAttribute("data-width-active")).toBe(false);
    if (first) first.getBoundingClientRect = () => domRect(10, 40, 700);
    act(() => right.focus());
    expect(mounted.viewEl.hasAttribute("data-no-room")).toBe(true);
    expect(mounted.viewEl.getAttribute("data-width-active")).toBe("keyboard");
  });

  it("resets a stored width with double-click, and mouse dragging after keyboard clears the ring", () => {
    localStorage.setItem(DM_READ_WIDTH_STORAGE_KEY, "900");
    act(() => refreshDmReadWidthPreference());
    const mounted = mount({}, { paneWidth: 1124, flowWidth: 1076 });
    expect(mounted.conversation.getAttribute("data-custom")).toBe("");
    expect(mounted.conversation.style.getPropertyValue("--dm-width")).toBe("900px");
    expect(mounted.right()?.getAttribute("aria-valuenow")).toBe("900");
    expect(mounted.right()?.getAttribute("aria-valuetext")).toBe("900 pixels");

    const right = mounted.right()!;
    startDrag(right, 500, 100);
    endDrag(right, 500, 100);
    startDrag(right, 500, 100);
    endDrag(right, 500, 100);
    act(() => fireEvent.dblClick(right));
    expect(dmReadWidthPreference()).toBeNull();
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBeNull();
    expect(mounted.conversation.hasAttribute("data-custom")).toBe(false);
    expect(mounted.right()?.getAttribute("aria-valuenow")).toBe("720");
    expect(mounted.right()?.getAttribute("aria-valuetext")).toBe("720 pixels, automatic");
    expect(mounted.status()?.textContent).toBe("Automatic width restored.");

    act(() => right.focus());
    expect(mounted.viewEl.getAttribute("data-width-active")).toBe("keyboard");
    startDrag(right, 500, 100);
    moveDrag(right, 540, 100);
    runFrames();
    endDrag(right, 540, 100);
    expect(mounted.conversation.style.getPropertyValue("--dm-width")).toBe("800px");
    expect(mounted.viewEl.hasAttribute("data-width-active")).toBe(false);
    expect(right.getAttribute("data-current")).toBeNull();
    act(() => fireEvent.keyDown(right, { key: "ArrowRight" }));
    expect(mounted.viewEl.getAttribute("data-width-active")).toBe("keyboard");
    expect(mounted.conversation.style.getPropertyValue("--dm-width")).toBe("808px");
  });

  it("honors a stored preference and clamps it when the pane narrows without writing back", () => {
    localStorage.setItem(DM_READ_WIDTH_STORAGE_KEY, "1024");
    act(() => refreshDmReadWidthPreference());
    const mounted = mount();
    mounted.report(1604, 1556);
    expect(mounted.conversation.getAttribute("data-custom")).toBe("");
    expect(mounted.conversation.style.getPropertyValue("--dm-width")).toBe("1024px");
    expect(mounted.right()?.getAttribute("aria-valuemax")).toBe("1024");
    expect(mounted.right()?.getAttribute("aria-valuenow")).toBe("1024");
    expect(mounted.right()?.getAttribute("aria-valuetext")).toBe("1024 pixels");

    mounted.report(736, 688);
    expect(mounted.handles()).toHaveLength(0);
    expect(mounted.conversation.getAttribute("data-custom")).toBe("");
    expect(mounted.conversation.style.getPropertyValue("--dm-width")).toBe("688px");
    expect(dmReadWidthPreference()).toBe(1024);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("1024");

    mounted.report(613, 565);
    expect(mounted.handles()).toHaveLength(0);
    expect(mounted.conversation.style.getPropertyValue("--dm-width")).toBe("565px");
    expect(dmReadWidthPreference()).toBe(1024);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("1024");

    mounted.report(1604, 1556);
    expect(mounted.handles()).toHaveLength(2);
    expect(mounted.conversation.style.getPropertyValue("--dm-width")).toBe("1024px");
    expect(mounted.right()?.getAttribute("aria-valuenow")).toBe("1024");
  });

  it("keeps the phone layout free of handles and untouched desktop preferences", () => {
    localStorage.setItem(DM_READ_WIDTH_STORAGE_KEY, "900");
    act(() => refreshDmReadWidthPreference());
    const mounted = mount({}, { width: 390 });
    mounted.report(390, 358);
    expect(mounted.handles()).toHaveLength(0);
    expect(mounted.meter()).toBeNull();
    expect(mounted.viewEl.hasAttribute("data-width-active")).toBe(false);
    expect(mounted.conversation.hasAttribute("data-custom")).toBe(false);
    expect(mounted.conversation.style.getPropertyValue("--dm-width")).toBe("");
    expect(dmReadWidthPreference()).toBe(900);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("900");

    act(() => mounted.viewport.setWidth(320));
    mounted.report(320, 296);
    expect(mounted.handles()).toHaveLength(0);
    expect(mounted.conversation.hasAttribute("data-custom")).toBe(false);
    expect(mounted.conversation.style.getPropertyValue("--dm-width")).toBe("");

    // Returning to a desktop viewport reapplies the remembered width.
    act(() => mounted.viewport.setWidth(1440));
    mounted.report(1124, 1076);
    expect(mounted.handles()).toHaveLength(2);
    expect(mounted.conversation.style.getPropertyValue("--dm-width")).toBe("900px");
  });

  it("shows no handles on coarse pointers, Group chats, or Group Threads", async () => {
    localStorage.setItem(DM_READ_WIDTH_STORAGE_KEY, "900");
    act(() => refreshDmReadWidthPreference());
    const coarse = mount({}, { fine: false, paneWidth: 1124, flowWidth: 1076 });
    expect(coarse.handles()).toHaveLength(0);
    expect(coarse.conversation.getAttribute("data-custom")).toBe("");
    expect(coarse.conversation.style.getPropertyValue("--dm-width")).toBe("900px");
    expect(dmReadWidthPreference()).toBe(900);
    cleanup();

    resetStore();
    localStorage.setItem(DM_READ_WIDTH_STORAGE_KEY, "900");
    act(() => refreshDmReadWidthPreference());
    const group = testGroup();
    const grouped = mount(
      { group, conversationId: "g1", commands: threadCommands() },
      { paneWidth: 1124, flowWidth: 1076 },
    );
    expect(grouped.handles()).toHaveLength(0);
    expect(grouped.meter()).toBeNull();
    expect(grouped.conversation.hasAttribute("data-custom")).toBe(false);
    expect(grouped.conversation.style.getPropertyValue("--dm-width")).toBe("");
    expect(dmReadWidthPreference()).toBe(900);
    expect(dmReadWidthLayoutActive()).toBe(false);
    cleanup();

    resetStore();
    localStorage.setItem(DM_READ_WIDTH_STORAGE_KEY, "900");
    act(() => refreshDmReadWidthPreference());
    const threaded = mount(
      {
        group,
        conversationId: "g1",
        commands: threadCommands(),
        threadRequest: { group: "g1", thread: "t1", request: 1 },
        onClearThreadRequest: () => undefined,
      },
      { paneWidth: 1124, flowWidth: 1076 },
    );
    await waitFor(() =>
      expect(threaded.screen.getByRole("combobox", { name: "Reply in this Thread" })).toBeTruthy(),
    );
    expect(threaded.handles()).toHaveLength(0);
    expect(threaded.conversation.hasAttribute("data-custom")).toBe(false);
    expect(threaded.conversation.style.getPropertyValue("--dm-width")).toBe("");
    expect(dmReadWidthPreference()).toBe(900);
  });

  it("announces a denied save and keeps the dragged width in memory", () => {
    const mounted = mount({}, { paneWidth: 1124, flowWidth: 1076 });
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("storage denied");
    });
    const right = mounted.right()!;
    startDrag(right, 500, 100);
    moveDrag(right, 550, 100);
    runFrames();
    endDrag(right, 550, 100);
    expect(dmReadWidthPreference()).toBe(820);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBeNull();
    expect(mounted.conversation.style.getPropertyValue("--dm-width")).toBe("820px");
    expect(mounted.right()?.getAttribute("aria-valuetext")).toBe("820 pixels");
    expect(mounted.status()?.textContent).toBe("Width applies only to this visit.");
  });

  it("applies external storage changes and cancels an in-flight drag", () => {
    const mounted = mount({}, { paneWidth: 1124, flowWidth: 1076 });
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    const right = mounted.right()!;
    startDrag(right, 500, 100);
    moveDrag(right, 550, 100);
    runFrames();
    expect(dmReadWidthPreview()).toBe(820);

    localStorage.setItem(DM_READ_WIDTH_STORAGE_KEY, "880");
    setItem.mockClear();
    send(
      window,
      new StorageEvent("storage", {
        key: DM_READ_WIDTH_STORAGE_KEY,
        newValue: "880",
        storageArea: localStorage,
      }),
    );
    expect(dmReadWidthPreference()).toBe(880);
    expect(dmReadWidthPreview()).toBeNull();
    expect(mounted.conversation.style.getPropertyValue("--dm-width")).toBe("880px");
    expect(mounted.viewEl.hasAttribute("data-width-active")).toBe(false);
    expect(document.body.classList.contains("dm-width-dragging")).toBe(false);
    expect(setItem).not.toHaveBeenCalled();

    send(
      window,
      new StorageEvent("storage", {
        key: DM_READ_WIDTH_STORAGE_KEY,
        newValue: "920",
        storageArea: localStorage,
      }),
    );
    expect(mounted.conversation.style.getPropertyValue("--dm-width")).toBe("920px");
    expect(mounted.right()?.getAttribute("aria-valuenow")).toBe("920");
  });

  it("forwards wheel scrolling on the handles while leaving zoom chords alone", () => {
    const mounted = mount({}, { paneWidth: 1124, flowWidth: 1076 });
    const layout: StreamLayout = {
      scrollTop: 0,
      scrollHeight: 1000,
      clientHeight: 400,
      tops: {},
    };
    installStreamLayout(mounted.stream, layout);
    const right = mounted.right()!;

    const wheel = (init: WheelEventInit) =>
      new WheelEvent("wheel", { bubbles: true, cancelable: true, ...init });
    const pixel = wheel({ deltaY: 96, deltaMode: 0 });
    send(right, pixel);
    expect(pixel.defaultPrevented).toBe(true);
    expect(layout.scrollTop).toBe(96);

    send(right, wheel({ deltaY: 2, deltaMode: 1 }));
    expect(layout.scrollTop).toBe(128);

    send(right, wheel({ deltaY: 1, deltaMode: 2 }));
    expect(layout.scrollTop).toBe(528);

    const zoom = wheel({ deltaY: 50, deltaMode: 0, ctrlKey: true });
    send(right, zoom);
    expect(zoom.defaultPrevented).toBe(false);
    expect(layout.scrollTop).toBe(528);

    const empty = wheel({ deltaY: 0, deltaMode: 0 });
    send(right, empty);
    expect(empty.defaultPrevented).toBe(false);
  });

  it("keeps the bottom pinned while dragging when the reader was at the bottom", async () => {
    const mounted = mount({}, { paneWidth: 1124, flowWidth: 1076 });
    await waitFor(() =>
      expect(mounted.stream.querySelectorAll("article[data-message]")).toHaveLength(2),
    );
    const layout: StreamLayout = {
      scrollTop: 1600,
      scrollHeight: 2000,
      clientHeight: 400,
      tops: { m1: 100, m2: 700 },
      articleHeight: 80,
    };
    installStreamLayout(mounted.stream, layout);
    const right = mounted.right()!;
    startDrag(right, 500, 100);
    layout.scrollHeight = 2060;
    moveDrag(right, 550, 100);
    runFrames();
    expect(layout.scrollTop).toBe(2060);
    endDrag(right, 550, 100);
    expect(layout.scrollTop).toBe(2060);
  });

  it("anchors the first visible message row while dragging a long history", async () => {
    const mounted = mount({}, { paneWidth: 1124, flowWidth: 1076 });
    await waitFor(() =>
      expect(mounted.stream.querySelectorAll("article[data-message]")).toHaveLength(2),
    );
    const layout: StreamLayout = {
      scrollTop: 500,
      scrollHeight: 2000,
      clientHeight: 400,
      tops: { m1: 100, m2: 600 },
      articleHeight: 80,
    };
    installStreamLayout(mounted.stream, layout);
    const right = mounted.right()!;
    startDrag(right, 500, 100);
    // Narrowing the column reflows the first visible row 40px down.
    layout.tops.m2 = 640;
    moveDrag(right, 450, 100);
    runFrames();
    expect(layout.scrollTop).toBe(540);
    endDrag(right, 450, 100);
    expect(layout.scrollTop).toBe(540);
  });

  it("keeps the narrow action layout strictly below a 640px flow", async () => {
    const mounted = mount({}, { paneWidth: 1124, flowWidth: 640 });
    await waitFor(() =>
      expect(mounted.stream.querySelector('article[data-message="m2"]')).toBeTruthy(),
    );
    expect(mounted.screen.container.querySelector("[data-narrow]")).toBeNull();

    mounted.report(1124, 639);
    await waitFor(() =>
      expect(
        mounted.screen.container.querySelector("[data-narrow]")?.getAttribute("data-narrow"),
      ).toBe("true"),
    );

    mounted.report(1124, 641);
    await waitFor(() => expect(mounted.screen.container.querySelector("[data-narrow]")).toBeNull());
  });

  it("re-clamps instead of cancelling when only the flow width changes mid-drag", () => {
    const mounted = mount({}, { paneWidth: 1124, flowWidth: 1076 });
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    const right = mounted.right()!;
    startDrag(right, 500, 100);
    moveDrag(right, 600, 100);
    runFrames();
    expect(dmReadWidthPreview()).toBe(920);

    // A classic scrollbar appearing reduces F while P stays put: the drag
    // continues and the preview re-clamps to the new 900px maximum.
    mounted.report(1124, 900);
    expect(dmReadWidthPreview()).toBe(900);
    expect(mounted.conversation.style.getPropertyValue("--dm-width")).toBe("900px");
    expect(mounted.viewEl.getAttribute("data-width-active")).toBe("drag");
    expect(mounted.meter()?.textContent).toContain("900 px");

    mounted.report(1124, 1076);
    expect(dmReadWidthPreview()).toBe(920);
    endDrag(right, 600, 100);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("920");
    expect(setItem).toHaveBeenCalledTimes(1);
  });

  it("invalidates the measured layout on leaving a private chat and reports again on re-entry", () => {
    const mounted = mount({}, { paneWidth: 1124, flowWidth: 1076 });
    expect(dmReadWidthLayoutActive()).toBe(true);
    expect(dmReadWidthLayout()).toEqual({ paneWidth: 1124, flowWidth: 1076 });

    act(() => cleanup());
    expect(dmReadWidthLayoutActive()).toBe(false);
    expect(dmReadWidthLayout()).toEqual({ paneWidth: 0, flowWidth: 0 });

    const grouped = mount(
      { group: testGroup(), conversationId: "g1", commands: threadCommands() },
      { paneWidth: 1124, flowWidth: 1076 },
    );
    expect(dmReadWidthLayoutActive()).toBe(false);
    expect(grouped.handles()).toHaveLength(0);
    act(() => cleanup());

    const again = mount({}, { paneWidth: 704, flowWidth: 656 });
    expect(dmReadWidthLayoutActive()).toBe(true);
    expect(dmReadWidthLayout()).toEqual({ paneWidth: 704, flowWidth: 656 });
  });

  it("disables width controls for every inactive state", () => {
    const active = {
      group: false,
      retiring: false,
      screenOpen: false,
      openPage: false,
      pageDocked: false,
      selectionActive: false,
      picking: false,
    };
    expect(dmWidthControlsActive(active)).toBe(true);
    expect(dmWidthControlsActive({ ...active, group: true })).toBe(false);
    expect(dmWidthControlsActive({ ...active, retiring: true })).toBe(false);
    expect(dmWidthControlsActive({ ...active, screenOpen: true })).toBe(false);
    expect(dmWidthControlsActive({ ...active, openPage: true })).toBe(false);
    expect(dmWidthControlsActive({ ...active, openPage: true, pageDocked: true })).toBe(true);
    expect(dmWidthControlsActive({ ...active, selectionActive: true })).toBe(false);
    expect(dmWidthControlsActive({ ...active, picking: true })).toBe(false);
  });

  it("hides handles while retiring or when the screen panel is open", () => {
    const retiring = mount({ retiring: true }, { paneWidth: 1124, flowWidth: 1076 });
    expect(retiring.handles()).toHaveLength(0);
    expect(retiring.conversation.hasAttribute("data-custom")).toBe(false);
    cleanup();

    const screen = mount({ screenOpen: true }, { paneWidth: 1124, flowWidth: 1076 });
    expect(screen.handles()).toHaveLength(0);
    expect(screen.meter()).toBeNull();
  });

  it("hides handles during text selection and picking, then restores them", async () => {
    const mounted = mount({}, { paneWidth: 1124, flowWidth: 1076, touchLayout: true });
    await waitFor(() =>
      expect(mounted.stream.querySelector('article[data-message="m2"]')).toBeTruthy(),
    );
    const article = mounted.stream.querySelector<HTMLElement>('article[data-message="m2"]')!;
    const trigger = within(article).getByRole("button", { name: /message actions/i });
    act(() => fireEvent.click(trigger));
    const select = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>(
        '[data-message-menu-action="selectText"]',
      );
      if (!found) throw new Error("no Select text row");
      return found;
    });
    act(() => fireEvent.click(select));
    await waitFor(() =>
      expect(mounted.screen.container.querySelector("[data-selection-bar]")).toBeTruthy(),
    );
    expect(mounted.handles()).toHaveLength(0);

    const done = mounted.screen.container.querySelector<HTMLButtonElement>(
      '[data-selection-action="done"]',
    );
    expect(done).toBeTruthy();
    act(() => fireEvent.click(done!));
    await waitFor(() => expect(mounted.handles()).toHaveLength(2));

    const header = mounted.screen.container.querySelector<HTMLElement>("header")!;
    act(() => fireEvent.click(within(header).getByRole("button", { name: "More actions" })));
    const pick = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[data-phone-action="pick-message"]');
      if (!found) throw new Error("no picking guide");
      return found;
    });
    act(() => fireEvent.click(pick));
    await waitFor(() => expect(mounted.handles()).toHaveLength(0));

    act(() => fireEvent.click(within(header).getByRole("button", { name: "Cancel" })));
    await waitFor(() => expect(mounted.handles()).toHaveLength(2));
  });

  it("ignores hover and drag sequences while a non-modal message menu is open", async () => {
    const mounted = mount({}, { paneWidth: 1124, flowWidth: 1076 });
    await waitFor(() =>
      expect(mounted.stream.querySelector('article[data-message="m2"]')).toBeTruthy(),
    );
    const article = mounted.stream.querySelector<HTMLElement>('article[data-message="m2"]')!;
    const menuTrigger = within(article).getByRole("button", { name: "Message actions" });
    act(() => fireEvent.click(menuTrigger));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    const right = mounted.right()!;
    const left = mounted.left()!;

    send(right, pointer("pointermove", 700, { clientY: 200 }));
    send(left, pointer("pointermove", 300, { clientY: 200 }));
    expect(mounted.viewEl.hasAttribute("data-width-active")).toBe(false);
    expect(mounted.handles().some((handle) => handle.hasAttribute("data-current"))).toBe(false);

    startDrag(right, 500, 100);
    moveDrag(right, 550, 100);
    runFrames();
    expect(dmReadWidthPreview()).toBeNull();
    endDrag(right, 550, 100);
    expect(setItem).not.toHaveBeenCalled();
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBeNull();
    expect(mounted.conversation.hasAttribute("data-custom")).toBe(false);

    // The press that dismissed the menu cannot drag, but the next gesture can.
    send(right, pointer("pointermove", 700, { clientY: 200 }));
    startDrag(right, 500, 100);
    moveDrag(right, 550, 100);
    runFrames();
    expect(dmReadWidthPreview()).toBe(820);
    endDrag(right, 550, 100);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("820");
  });

  it("releases pointer capture on release and ignores the trailing lostpointercapture", () => {
    const mounted = mount({}, { paneWidth: 1124, flowWidth: 1076 });
    const right = mounted.right()!;
    const setCapture = vi.fn();
    const releaseCapture = vi.fn();
    Object.defineProperties(right, {
      setPointerCapture: { configurable: true, value: setCapture },
      releasePointerCapture: { configurable: true, value: releaseCapture },
      hasPointerCapture: { configurable: true, value: vi.fn(() => true) },
    });
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    startDrag(right, 500, 100);
    expect(setCapture).toHaveBeenCalledWith(1);
    moveDrag(right, 550, 100);
    runFrames();
    endDrag(right, 550, 100);
    expect(releaseCapture).toHaveBeenCalledWith(1);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("820");

    send(right, pointer("lostpointercapture", 550, { pointerId: 1 }));
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("820");
    expect(mounted.conversation.style.getPropertyValue("--dm-width")).toBe("820px");
    expect(setItem).toHaveBeenCalledTimes(1);
  });

  it("clears old announcements on successful changes and replays repeated restore text", async () => {
    const mounted = mount({}, { paneWidth: 1124, flowWidth: 1076 });
    const right = mounted.right()!;
    act(() => fireEvent.keyDown(right, { key: "Enter" }));
    // Already automatic: no change, so nothing is announced.
    expect(mounted.status()?.textContent).toBe("");
    act(() => fireEvent.keyDown(right, { key: "ArrowRight" }));
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("728");
    expect(mounted.status()?.textContent).toBe("");
    act(() => fireEvent.keyDown(right, { key: "Enter" }));
    expect(mounted.status()?.textContent).toBe("Automatic width restored.");
    act(() => fireEvent.keyDown(right, { key: "ArrowRight" }));
    expect(mounted.status()?.textContent).toBe("");
    act(() => fireEvent.keyDown(right, { key: "Enter" }));
    expect(mounted.status()?.textContent).toBe("Automatic width restored.");

    // Restore the same text without an intervening handle announcement.
    act(() => commitDmReadWidth(900));
    act(() => fireEvent.keyDown(right, { key: "Enter" }));
    expect(mounted.status()?.textContent).toBe("");
    await waitFor(() => expect(mounted.status()?.textContent).toBe("Automatic width restored."));
  });

  it("anchors the first visible subrow when the message starts above the viewport", async () => {
    const mounted = mount({}, { paneWidth: 1124, flowWidth: 1076 });
    await waitFor(() =>
      expect(mounted.stream.querySelectorAll("article[data-message]")).toHaveLength(2),
    );
    const layout: StreamLayout = {
      scrollTop: 500,
      scrollHeight: 2000,
      clientHeight: 400,
      tops: { m1: 100, m2: 400 },
      articleHeight: 400,
    };
    installStreamLayout(mounted.stream, layout);
    const article = mounted.stream.querySelector<HTMLElement>('article[data-message="m2"]')!;
    const row = document.createElement("div");
    row.className = "view-card__detail";
    article.appendChild(row);
    let reflow = 0;
    row.getBoundingClientRect = () => domRect(512 + reflow - layout.scrollTop, 28, 400);

    const right = mounted.right()!;
    startDrag(right, 500, 100);
    reflow = 40;
    moveDrag(right, 450, 100);
    runFrames();
    expect(layout.scrollTop).toBe(540);
    endDrag(right, 450, 100);
    expect(layout.scrollTop).toBe(540);
  });

  it("keeps the private layout across a retiring Group handoff and re-measures when the private chat returns", () => {
    const [privateRetiring, setPrivateRetiring] = createSignal(false);
    const [groupRetiring, setGroupRetiring] = createSignal(true);
    localStorage.setItem(DM_READ_WIDTH_STORAGE_KEY, "900");
    act(() => refreshDmReadWidthPreference());
    stubMatchMedia({
      width: 1440,
      queries: {
        [DM_FINE_POINTER_QUERY]: true,
        "(max-width: 900px), (hover: none), (pointer: coarse)": false,
      },
    });
    const ro = stubResizeObserver();
    const privateScreen = view({
      chat,
      messages: [
        message("Question", "user", "2026-01-01T00:00:00.000Z", "m1"),
        message("Answer", "bot", "2026-01-01T00:01:00.000Z", "m2"),
      ],
      retiring: () => privateRetiring(),
    });
    const groupScreen = view({
      group: testGroup(),
      conversationId: "g1",
      commands: threadCommands(),
      retiring: () => groupRetiring(),
    });
    const stream = privateScreen.container.querySelector<HTMLDivElement>("[data-chat-stream]")!;
    const viewEl = stream.parentElement!;
    const conversation = viewEl.parentElement!;
    Object.defineProperty(stream, "clientWidth", { configurable: true, value: 1076 });
    Object.defineProperty(conversation, "clientWidth", { configurable: true, value: 1124 });
    const report = (paneWidth: number, flowWidth: number) => {
      act(() => {
        ro.trigger(stream, [
          {
            target: conversation,
            contentRect: { width: paneWidth },
          } as unknown as ResizeObserverEntry,
          {
            target: stream,
            contentRect: { width: flowWidth },
          } as unknown as ResizeObserverEntry,
        ]);
      });
    };
    report(1124, 1076);
    expect(dmReadWidthLayoutActive()).toBe(true);
    expect(privateScreen.container.querySelectorAll("[data-edge]")).toHaveLength(2);
    expect(conversation.style.getPropertyValue("--dm-width")).toBe("900px");
    expect(groupScreen.container.querySelector("[data-edge]")).toBeNull();

    // The Group is active: the private layout is released and the Group clears.
    act(() => {
      setPrivateRetiring(true);
      setGroupRetiring(false);
    });
    expect(dmReadWidthLayoutActive()).toBe(false);
    expect(privateScreen.container.querySelectorAll("[data-edge]")).toHaveLength(0);

    // Within the handoff window the private Chat returns before the retiring
    // Group unmounts. Its token survives, and the unchanged node re-reports
    // its geometry when retiring flips back to false.
    act(() => {
      setPrivateRetiring(false);
      setGroupRetiring(true);
    });
    expect(dmReadWidthLayout()).toEqual({ paneWidth: 1124, flowWidth: 1076 });
    expect(dmReadWidthLayoutActive()).toBe(true);
    expect(privateScreen.container.querySelectorAll("[data-edge]")).toHaveLength(2);
    expect(conversation.getAttribute("data-custom")).toBe("");
    expect(conversation.style.getPropertyValue("--dm-width")).toBe("900px");

    act(() => previewDmReadWidth(820));
    expect(conversation.style.getPropertyValue("--dm-width")).toBe("820px");
    act(() => cancelDmReadWidthPreview());
    expect(conversation.style.getPropertyValue("--dm-width")).toBe("900px");

    const right = privateScreen.container.querySelector<HTMLElement>('[data-edge="right"]')!;
    startDrag(right, 500, 100);
    moveDrag(right, 520, 100);
    runFrames();
    endDrag(right, 520, 100);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("940");
    expect(conversation.style.getPropertyValue("--dm-width")).toBe("940px");
  });

  it("clears hover when a message menu opens and resumes hover after it closes", async () => {
    const mounted = mount({}, { paneWidth: 1124, flowWidth: 1076 });
    await waitFor(() =>
      expect(mounted.stream.querySelector('article[data-message="m2"]')).toBeTruthy(),
    );
    const right = mounted.right()!;
    send(right, pointer("pointermove", 700, { clientY: 200 }));
    expect(mounted.viewEl.getAttribute("data-width-active")).toBe("hover");
    expect(right.getAttribute("data-current")).toBe("true");

    const bubble = mounted.stream.querySelector<HTMLElement>(
      'article[data-message="m2"] [tabindex="-1"]',
    )!;
    act(() => fireEvent.contextMenu(bubble, { clientX: 40, clientY: 40 }));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    await waitFor(() => expect(mounted.viewEl.hasAttribute("data-width-active")).toBe(false));
    expect(right.hasAttribute("data-current")).toBe(false);

    act(() => {
      closeShortcutLayer();
    });
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
    await new Promise((resolve) => setTimeout(resolve, 0));
    send(right, pointer("pointermove", 700, { clientY: 200 }));
    expect(mounted.viewEl.getAttribute("data-width-active")).toBe("hover");
  });

  it("clears a stuck pointer suppression on window blur", async () => {
    const mounted = mount({}, { paneWidth: 1124, flowWidth: 1076 });
    await waitFor(() =>
      expect(mounted.stream.querySelector('article[data-message="m2"]')).toBeTruthy(),
    );
    act(() =>
      fireEvent.click(
        within(mounted.stream.querySelector<HTMLElement>('article[data-message="m2"]')!).getByRole(
          "button",
          { name: "Message actions" },
        ),
      ),
    );
    const menu = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="menu"]');
      if (!found) throw new Error("no open menu");
      return found;
    });
    send(menu, pointer("pointerdown", 40, { clientY: 40 }));
    send(window, new Event("blur"));
    act(() => {
      closeShortcutLayer();
    });
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
    await new Promise((resolve) => setTimeout(resolve, 0));
    send(mounted.right()!, pointer("pointermove", 700, { clientY: 200 }));
    expect(mounted.viewEl.getAttribute("data-width-active")).toBe("hover");
  });

  it("rolls back an in-flight drag when a menu opens and leaves Escape to the menu", async () => {
    localStorage.setItem(DM_READ_WIDTH_STORAGE_KEY, "900");
    act(() => refreshDmReadWidthPreference());
    const mounted = mount({}, { paneWidth: 1124, flowWidth: 1076 });
    await waitFor(() =>
      expect(mounted.stream.querySelector('article[data-message="m2"]')).toBeTruthy(),
    );
    const right = mounted.right()!;
    const releaseCapture = vi.fn();
    const hasCapture = vi.fn(() => true);
    Object.defineProperties(right, {
      setPointerCapture: { configurable: true, value: vi.fn() },
      releasePointerCapture: { configurable: true, value: releaseCapture },
      hasPointerCapture: { configurable: true, value: hasCapture },
    });
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    const removeItem = vi.spyOn(Storage.prototype, "removeItem");
    startDrag(right, 500, 100);
    moveDrag(right, 520, 100);
    runFrames();
    expect(dmReadWidthPreview()).toBe(940);
    expect(mounted.conversation.style.getPropertyValue("--dm-width")).toBe("940px");

    const bubble = mounted.stream.querySelector<HTMLElement>(
      'article[data-message="m2"] [tabindex="-1"]',
    )!;
    act(() => fireEvent.contextMenu(bubble, { clientX: 40, clientY: 40 }));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    await waitFor(() => expect(dmReadWidthPreview()).toBeNull());
    expect(releaseCapture).toHaveBeenCalledWith(1);
    expect(mounted.conversation.style.getPropertyValue("--dm-width")).toBe("900px");
    expect(mounted.viewEl.hasAttribute("data-width-active")).toBe(false);

    const escapeEvent = new KeyboardEvent("keydown", {
      key: "Escape",
      bubbles: true,
      cancelable: true,
    });
    const topLayer = vi.fn();
    document.addEventListener("keydown", topLayer, true);
    send(document, escapeEvent);
    document.removeEventListener("keydown", topLayer, true);
    expect(escapeEvent.defaultPrevented).toBe(false);
    expect(topLayer).toHaveBeenCalledTimes(1);
    act(() => {
      closeShortcutLayer();
    });
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
    endDrag(right, 520, 100);
    expect(setItem).not.toHaveBeenCalled();
    expect(removeItem).not.toHaveBeenCalled();
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("900");
    await new Promise((resolve) => setTimeout(resolve, 0));

    startDrag(right, 500, 100);
    moveDrag(right, 520, 100);
    runFrames();
    endDrag(right, 520, 100);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("940");
  });

  it("rolls back an in-flight drag when an expanded Widget or fullscreen App takes over, then restores", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(
        async () => new Response("<!doctype html><html><body>card</body></html>", { status: 200 }),
      ),
    );
    const files = {
      wf1: fileOf({
        id: "wf1",
        chat: "h1",
        name: "widget.html",
        media_type: "text/html",
        size: 128,
        author: { kind: "bot", id: "b1" },
      }),
      af1: fileOf({
        id: "af1",
        chat: "h1",
        name: "app.html",
        media_type: "text/html",
        size: 128,
        author: { kind: "bot", id: "b1" },
      }),
    };
    const widgetMessage = {
      ...message("", "bot", "2026-01-01T00:01:00.000Z", "m2"),
      card: { kind: "widget", file: "wf1", input: { title: "Rollout", height: 200, theme: "app" } },
    };
    const widget = mount(
      {
        messages: [message("Question", "user", "2026-01-01T00:00:00.000Z", "m1"), widgetMessage],
        files,
      },
      { paneWidth: 1124, flowWidth: 1076 },
    );
    const expand = await waitFor(() => widget.screen.getByRole("button", { name: "Expand" }));
    const right = widget.right()!;
    const releaseCapture = vi.fn();
    Object.defineProperties(right, {
      setPointerCapture: { configurable: true, value: vi.fn() },
      releasePointerCapture: { configurable: true, value: releaseCapture },
      hasPointerCapture: { configurable: true, value: vi.fn(() => true) },
    });
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    startDrag(right, 500, 100);
    moveDrag(right, 520, 100);
    runFrames();
    expect(dmReadWidthPreview()).toBe(760);
    act(() => fireEvent.click(expand));
    await waitFor(() =>
      expect(widget.screen.getByRole("button", { name: "Close expanded view" })).toBeTruthy(),
    );
    await waitFor(() => expect(widget.viewEl.hasAttribute("data-width-active")).toBe(false));
    expect(dmReadWidthPreview()).toBeNull();
    expect(releaseCapture).toHaveBeenCalledWith(1);
    expect(setItem).not.toHaveBeenCalled();
    endDrag(right, 520, 100);
    expect(setItem).not.toHaveBeenCalled();
    expect(widget.conversation.hasAttribute("data-custom")).toBe(false);
    send(right, pointer("pointermove", 700, { clientY: 200 }));
    expect(widget.viewEl.hasAttribute("data-width-active")).toBe(false);

    act(() => fireEvent.click(widget.screen.getByRole("button", { name: "Close expanded view" })));
    await waitFor(() => expect(widget.handles()).toHaveLength(2));
    await new Promise((resolve) => setTimeout(resolve, 0));
    const nextRight = widget.right()!;
    startDrag(nextRight, 500, 100);
    moveDrag(nextRight, 520, 100);
    runFrames();
    endDrag(nextRight, 520, 100);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("760");
    cleanup();

    resetStore();
    const appMessage = {
      ...message("", "bot", "2026-01-01T00:01:00.000Z", "m2"),
      card: { kind: "app", file: "af1", input: {} },
    };
    const app = mount(
      {
        messages: [message("Question", "user", "2026-01-01T00:00:00.000Z", "m1"), appMessage],
        files,
      },
      { paneWidth: 1124, flowWidth: 1076 },
    );
    const fullscreen = await waitFor(() => app.screen.getByRole("button", { name: "Fullscreen" }));
    const appRight = app.right()!;
    const appRelease = vi.fn();
    Object.defineProperties(appRight, {
      setPointerCapture: { configurable: true, value: vi.fn() },
      releasePointerCapture: { configurable: true, value: appRelease },
      hasPointerCapture: { configurable: true, value: vi.fn(() => true) },
    });
    startDrag(appRight, 500, 100);
    moveDrag(appRight, 520, 100);
    runFrames();
    expect(dmReadWidthPreview()).toBe(760);
    act(() => fireEvent.click(fullscreen));
    await waitFor(() =>
      expect(app.screen.getByRole("button", { name: "Exit fullscreen" })).toBeTruthy(),
    );
    await waitFor(() => expect(app.viewEl.hasAttribute("data-width-active")).toBe(false));
    expect(dmReadWidthPreview()).toBeNull();
    expect(appRelease).toHaveBeenCalledWith(1);
    endDrag(appRight, 520, 100);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBeNull();
    send(appRight, pointer("pointermove", 700, { clientY: 200 }));
    expect(app.viewEl.hasAttribute("data-width-active")).toBe(false);

    act(() => fireEvent.click(app.screen.getByRole("button", { name: "Exit fullscreen" })));
    await waitFor(() => expect(app.handles()).toHaveLength(2));
    await new Promise((resolve) => setTimeout(resolve, 0));
    const nextAppRight = app.right()!;
    startDrag(nextAppRight, 500, 100);
    moveDrag(nextAppRight, 520, 100);
    runFrames();
    endDrag(nextAppRight, 520, 100);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("760");
  });

  it("requires two valid handle clicks for double-click reset and guards wheel, focus, and key paths", async () => {
    localStorage.setItem(DM_READ_WIDTH_STORAGE_KEY, "900");
    act(() => refreshDmReadWidthPreference());
    const mounted = mount({}, { paneWidth: 1124, flowWidth: 1076 });
    await waitFor(() =>
      expect(mounted.stream.querySelector('article[data-message="m2"]')).toBeTruthy(),
    );
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    const removeItem = vi.spyOn(Storage.prototype, "removeItem");
    const right = mounted.right()!;
    const left = mounted.left()!;

    // Open the menu, then double-click the right handle. The first press only
    // dismisses the menu, so the trailing dblclick must not delete the value.
    act(() =>
      fireEvent.click(
        within(mounted.stream.querySelector<HTMLElement>('article[data-message="m2"]')!).getByRole(
          "button",
          { name: "Message actions" },
        ),
      ),
    );
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    startDrag(right, 500, 100);
    endDrag(right, 500, 100);
    startDrag(right, 500, 100);
    endDrag(right, 500, 100);
    act(() => fireEvent.dblClick(right));
    expect(removeItem).not.toHaveBeenCalled();
    expect(setItem).not.toHaveBeenCalled();
    expect(dmReadWidthPreference()).toBe(900);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("900");

    // The next independent drag is not swallowed.
    startDrag(right, 500, 100);
    moveDrag(right, 520, 100);
    runFrames();
    endDrag(right, 520, 100);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("940");
    setItem.mockClear();

    // Two valid right-handle clicks reset the stored value and delete once.
    startDrag(right, 500, 100);
    endDrag(right, 500, 100);
    startDrag(right, 500, 100);
    endDrag(right, 500, 100);
    act(() => fireEvent.dblClick(right));
    expect(removeItem).toHaveBeenCalledTimes(1);
    expect(dmReadWidthPreference()).toBeNull();
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBeNull();
    expect(mounted.status()?.textContent).toBe("Automatic width restored.");
    removeItem.mockClear();

    // The left handle follows the same two-click rule.
    act(() => commitDmReadWidth(900));
    startDrag(left, 500, 100);
    endDrag(left, 500, 100);
    startDrag(left, 500, 100);
    endDrag(left, 500, 100);
    act(() => fireEvent.dblClick(left));
    expect(removeItem).toHaveBeenCalledTimes(1);
    expect(dmReadWidthPreference()).toBeNull();

    // Wheel, focus, and key paths ignore an open menu.
    act(() => commitDmReadWidth(900));
    act(() =>
      fireEvent.click(
        within(mounted.stream.querySelector<HTMLElement>('article[data-message="m2"]')!).getByRole(
          "button",
          { name: "Message actions" },
        ),
      ),
    );
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    setItem.mockClear();
    removeItem.mockClear();
    const wheel = new WheelEvent("wheel", { deltaY: 40, bubbles: true, cancelable: true });
    send(right, wheel);
    expect(wheel.defaultPrevented).toBe(false);
    act(() => right.focus());
    act(() => fireEvent.keyDown(right, { key: "ArrowRight" }));
    act(() => fireEvent.keyDown(right, { key: "Enter" }));
    expect(setItem).not.toHaveBeenCalled();
    expect(removeItem).not.toHaveBeenCalled();
    expect(dmReadWidthPreference()).toBe(900);
    act(() => {
      closeShortcutLayer();
    });
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
    await new Promise((resolve) => setTimeout(resolve, 0));
    act(() => fireEvent.keyDown(right, { key: "ArrowRight" }));
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("908");
  });

  it("suppresses delayed touch and secondary-button focus while keeping Tab and keyboard stepping", async () => {
    const mounted = mount({}, { paneWidth: 1124, flowWidth: 1076 });
    const right = mounted.right()!;
    send(right, pointer("pointerdown", 500, { clientY: 100, pointerType: "touch" }));
    send(right, pointer("pointerup", 500, { clientY: 100, pointerType: "touch" }));
    await new Promise((resolve) => setTimeout(resolve, 0));
    const matches = vi.spyOn(right, "matches").mockReturnValue(false);
    act(() => right.focus());
    expect(mounted.viewEl.hasAttribute("data-width-active")).toBe(false);
    expect(right.hasAttribute("data-current")).toBe(false);
    act(() => fireEvent.keyDown(right, { key: "ArrowRight" }));
    expect(mounted.viewEl.getAttribute("data-width-active")).toBe("keyboard");
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("728");
    matches.mockRestore();
    act(() => right.blur());

    // Secondary-button focus is suppressed too, while Tab focus shows the ring.
    send(right, pointer("pointerdown", 500, { clientY: 100, button: 2, buttons: 2 }));
    act(() => right.focus());
    expect(mounted.viewEl.hasAttribute("data-width-active")).toBe(false);
    act(() => right.blur());
    act(() => right.focus());
    expect(mounted.viewEl.getAttribute("data-width-active")).toBe("keyboard");
    act(() => right.blur());
    send(right, pointer("pointermove", 700, { clientY: 200 }));
    expect(mounted.viewEl.getAttribute("data-width-active")).toBe("hover");
  });

  it("keeps an external preview when a non-dragging ChatView unmounts", () => {
    const mounted = mount({}, { paneWidth: 1124, flowWidth: 1076 });
    act(() => previewDmReadWidth(820));
    expect(dmReadWidthPreview()).toBe(820);
    act(() => cleanup());
    expect(dmReadWidthPreview()).toBe(820);
    act(() => cancelDmReadWidthPreview());
  });
});
