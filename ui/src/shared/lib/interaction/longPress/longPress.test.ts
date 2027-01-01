import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  attachLongPress,
  LONG_PRESS_HOLDING_ATTRIBUTE,
  LONG_PRESS_LOCK_ATTRIBUTE,
  type LongPressController,
  type LongPressTarget,
} from "./longPress";

function pointerEvent(
  type: string,
  init: {
    pointerType?: string;
    pointerId?: number;
    isPrimary?: boolean;
    clientX?: number;
    clientY?: number;
    button?: number;
  } = {},
): MouseEvent {
  const event = new MouseEvent(type, {
    bubbles: true,
    cancelable: true,
    button: init.button ?? 0,
    clientX: init.clientX ?? 20,
    clientY: init.clientY ?? 20,
  });
  Object.defineProperties(event, {
    pointerType: { value: init.pointerType ?? "touch" },
    pointerId: { value: init.pointerId ?? 1 },
    isPrimary: { value: init.isPrimary ?? true },
  });
  return event;
}

function clickEvent(
  init: { clientX?: number; clientY?: number; detail?: number } = {},
): MouseEvent {
  return new MouseEvent("click", {
    bubbles: true,
    cancelable: true,
    detail: init.detail ?? 1,
    clientX: init.clientX ?? 20,
    clientY: init.clientY ?? 20,
  });
}

describe("attachLongPress", () => {
  let clock = 0;
  let element: HTMLDivElement;
  let child: HTMLParagraphElement;
  let controller: LongPressController | null = null;
  let onTrigger: ReturnType<
    typeof vi.fn<(target: LongPressTarget, event: PointerEvent | null) => void>
  >;
  let vibrate: ReturnType<typeof vi.fn<() => void>>;
  let blocked = false;

  function target(event: PointerEvent): LongPressTarget {
    return {
      element,
      eventTarget: event.target instanceof Element ? event.target : element,
      paragraph: child,
    };
  }

  function install(overrides: Partial<Parameters<typeof attachLongPress>[0]> = {}) {
    controller = attachLongPress({
      resolve: (event) => target(event),
      onTrigger,
      now: () => clock,
      vibrate,
      isBlocked: () => blocked,
      ...overrides,
    });
    return controller;
  }

  function advance(ms: number) {
    clock += ms;
    vi.advanceTimersByTime(ms);
  }

  function down(init: Parameters<typeof pointerEvent>[1] = {}) {
    const event = pointerEvent("pointerdown", init);
    document.body.dispatchEvent(event);
    return event;
  }

  function move(clientX: number, clientY: number, init: Parameters<typeof pointerEvent>[1] = {}) {
    const event = pointerEvent("pointermove", { clientX, clientY, ...init });
    document.body.dispatchEvent(event);
    return event;
  }

  function up(init: Parameters<typeof pointerEvent>[1] = {}) {
    const event = pointerEvent("pointerup", init);
    document.body.dispatchEvent(event);
    return event;
  }

  beforeEach(() => {
    vi.useFakeTimers();
    clock = 0;
    blocked = false;
    onTrigger = vi.fn();
    vibrate = vi.fn();
    document.body.replaceChildren();
    element = document.createElement("div");
    child = document.createElement("p");
    child.textContent = "Long press this paragraph";
    element.append(child);
    document.body.append(element);
  });

  afterEach(() => {
    controller?.dispose();
    controller = null;
    vi.useRealTimers();
    document.body.replaceChildren();
    window.getSelection()?.removeAllRanges();
  });

  it("waits 180ms for the press and opens at 450ms while the finger is down", () => {
    install();
    down();
    expect(element.hasAttribute(LONG_PRESS_LOCK_ATTRIBUTE)).toBe(true);
    expect(element.hasAttribute(LONG_PRESS_HOLDING_ATTRIBUTE)).toBe(false);

    advance(179);
    expect(element.hasAttribute(LONG_PRESS_HOLDING_ATTRIBUTE)).toBe(false);
    advance(1);
    expect(element.hasAttribute(LONG_PRESS_HOLDING_ATTRIBUTE)).toBe(true);

    advance(269);
    expect(onTrigger).not.toHaveBeenCalled();
    advance(1);
    expect(onTrigger).toHaveBeenCalledTimes(1);
    expect(onTrigger.mock.calls[0]?.[0]).toMatchObject({ element, paragraph: child });
    expect(onTrigger.mock.calls[0]?.[1]).toBeNull();
    expect(element.hasAttribute(LONG_PRESS_LOCK_ATTRIBUTE)).toBe(false);
    expect(element.hasAttribute(LONG_PRESS_HOLDING_ATTRIBUTE)).toBe(false);
    expect(vibrate).toHaveBeenCalledTimes(1);
    expect(vibrate).toHaveBeenCalledWith();
  });

  it("opens on a pointerup that crosses 450ms when the timer has not fired yet", () => {
    install();
    down();
    clock = 460;
    const event = up();
    expect(onTrigger).toHaveBeenCalledTimes(1);
    expect(onTrigger.mock.calls[0]?.[1]).toBe(event);
    vi.advanceTimersByTime(500);
    expect(onTrigger).toHaveBeenCalledTimes(1);
  });

  it("ignores mouse and pen pointers and non-primary touches", () => {
    install();
    down({ pointerType: "mouse" });
    advance(500);
    down({ pointerType: "pen" });
    advance(500);
    down({ isPrimary: false });
    advance(500);
    expect(onTrigger).not.toHaveBeenCalled();
    expect(element.hasAttribute(LONG_PRESS_LOCK_ATTRIBUTE)).toBe(false);
  });

  it("keeps an 8px drift eligible and cancels once a move exceeds 8px, even back again", () => {
    install();
    down({ clientX: 20, clientY: 20 });
    const diagonal = Math.hypot(8, 0);
    move(20 + diagonal, 20);
    advance(450);
    expect(onTrigger).toHaveBeenCalledTimes(1);
    onTrigger.mockClear();

    element.removeAttribute(LONG_PRESS_LOCK_ATTRIBUTE);
    down({ clientX: 20, clientY: 20 });
    move(20 + 9, 20);
    expect(element.hasAttribute(LONG_PRESS_LOCK_ATTRIBUTE)).toBe(false);
    move(20, 20);
    advance(500);
    expect(onTrigger).not.toHaveBeenCalled();
  });

  it("cancels an early release, a second touch, pointercancel, scroll, blur, and selection", () => {
    install();
    down();
    up();
    advance(500);
    expect(onTrigger).not.toHaveBeenCalled();

    down({ pointerId: 1 });
    down({ pointerId: 2, isPrimary: false });
    advance(500);
    expect(onTrigger).not.toHaveBeenCalled();

    down();
    document.body.dispatchEvent(pointerEvent("pointercancel"));
    advance(500);
    expect(onTrigger).not.toHaveBeenCalled();

    down();
    document.dispatchEvent(new Event("scroll"));
    advance(500);
    expect(onTrigger).not.toHaveBeenCalled();

    down();
    window.dispatchEvent(new Event("blur"));
    advance(500);
    expect(onTrigger).not.toHaveBeenCalled();

    down();
    const range = document.createRange();
    range.selectNodeContents(child);
    const selection = window.getSelection();
    selection?.removeAllRanges();
    selection?.addRange(range);
    document.dispatchEvent(new Event("selectionchange"));
    advance(500);
    expect(onTrigger).not.toHaveBeenCalled();
  });

  it("yields controls, links, code, tables, quotes, files, and cards to their own gestures", () => {
    install();
    for (const tag of ["button", "a", "pre", "code", "table", "blockquote", "img", "input"]) {
      const node = document.createElement(tag);
      if (tag === "a") node.setAttribute("href", "#x");
      if (tag === "input") node.setAttribute("type", "text");
      element.append(node);
      const event = pointerEvent("pointerdown");
      node.dispatchEvent(event);
      advance(500);
      expect(onTrigger, tag).not.toHaveBeenCalled();
      node.remove();
    }
    const card = document.createElement("div");
    card.className = "view-card";
    const inner = document.createElement("span");
    card.append(inner);
    element.append(card);
    inner.dispatchEvent(pointerEvent("pointerdown"));
    advance(500);
    expect(onTrigger).not.toHaveBeenCalled();
  });

  it("blocks when an input is focused or composition is active, and when the caller blocks", () => {
    install();
    const input = document.createElement("input");
    document.body.append(input);
    input.focus();
    down();
    advance(500);
    expect(onTrigger).not.toHaveBeenCalled();

    input.blur();
    document.dispatchEvent(new Event("compositionstart"));
    down();
    advance(500);
    expect(onTrigger).not.toHaveBeenCalled();
    document.dispatchEvent(new Event("compositionend"));

    blocked = true;
    down();
    advance(500);
    expect(onTrigger).not.toHaveBeenCalled();
  });

  it("narrows the trailing guard when a committed touch is cancelled", () => {
    install();
    down({ clientX: 30, clientY: 30 });
    advance(450);
    expect(onTrigger).toHaveBeenCalledTimes(1);
    document.body.dispatchEvent(pointerEvent("pointercancel", { pointerId: 1 }));

    advance(100);
    const inside = new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
      clientX: 30,
      clientY: 30,
    });
    child.dispatchEvent(inside);
    expect(inside.defaultPrevented).toBe(true);

    advance(700);
    const after = new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
      clientX: 30,
      clientY: 30,
    });
    child.dispatchEvent(after);
    expect(after.defaultPrevented).toBe(false);
  });

  it("prevents only the consumed release's compatibility mousedown from moving Sheet focus", () => {
    install();
    const scrim = document.createElement("div");
    document.body.append(scrim);
    const mouseDown = (clientX = 20, button = 0) =>
      scrim.dispatchEvent(
        new MouseEvent("mousedown", {
          bubbles: true,
          cancelable: true,
          clientX,
          clientY: 20,
          button,
        }),
      );

    down();
    advance(450);
    expect(mouseDown()).toBe(true); // The finger is still down.
    up();
    expect(mouseDown(80)).toBe(true);
    expect(mouseDown(20, 2)).toBe(true);
    expect(mouseDown(21)).toBe(false);
    expect(scrim.dispatchEvent(clickEvent({ detail: 0, clientX: 0, clientY: 0 }))).toBe(true);
    expect(scrim.dispatchEvent(clickEvent())).toBe(false);

    // A fresh touch or physical mouse press starts a separate interaction,
    // even at the same point and within the trailing event window.
    down({ pointerId: 2 });
    up({ pointerId: 2 });
    expect(mouseDown()).toBe(true);
    down();
    advance(450);
    up();
    down({ pointerType: "mouse" });
    expect(mouseDown()).toBe(true);
    down();
    advance(450);
    up();
    advance(650);
    expect(mouseDown()).toBe(true);
  });

  it("prevents the claimed context menu and only intercepts the release's trailing click", () => {
    install();
    down({ clientX: 30, clientY: 30 });
    const during = new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
      clientX: 30,
      clientY: 30,
    });
    child.dispatchEvent(during);
    expect(during.defaultPrevented).toBe(true);

    advance(450);
    const release = up({ clientX: 30, clientY: 30 });
    expect(release.type).toBe("pointerup");

    const trailing = clickEvent({ clientX: 32, clientY: 31, detail: 1 });
    document.body.dispatchEvent(trailing);
    expect(trailing.defaultPrevented).toBe(true);

    const far = clickEvent({ clientX: 90, clientY: 30, detail: 1 });
    document.body.dispatchEvent(far);
    expect(far.defaultPrevented).toBe(false);

    // A new independent press releases the guard immediately.
    down({ clientX: 30, clientY: 30 });
    const afterNextPress = clickEvent({ clientX: 30, clientY: 30, detail: 1 });
    document.body.dispatchEvent(afterNextPress);
    expect(afterNextPress.defaultPrevented).toBe(false);
  });
});
