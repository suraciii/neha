import { afterEach, describe, expect, it, vi } from "vitest";
import { createRowPressScope, LONG_PRESS_MS } from "./rowPress";

function makeRow(): HTMLButtonElement {
  const button = document.createElement("button");
  button.type = "button";
  document.body.append(button);
  return button;
}

function touchPointer(
  type: string,
  options: { x?: number; y?: number; pointerId?: number; isPrimary?: boolean } = {},
): PointerEvent {
  const event = new MouseEvent(type, {
    bubbles: true,
    cancelable: true,
    clientX: options.x ?? 20,
    clientY: options.y ?? 20,
  });
  Object.defineProperties(event, {
    pointerId: { value: options.pointerId ?? 1 },
    pointerType: { value: "touch" },
    isPrimary: { value: options.isPrimary ?? true },
  });
  return event as unknown as PointerEvent;
}

function bindTo(
  row: HTMLButtonElement,
  handlers: ReturnType<ReturnType<typeof createRowPressScope>["row"]>["handlers"],
) {
  row.addEventListener("click", (e) =>
    handlers.onClick(e as unknown as MouseEvent & { currentTarget: HTMLButtonElement }),
  );
  row.addEventListener("mousedown", (e) =>
    handlers.onMouseDown(e as unknown as MouseEvent & { currentTarget: HTMLButtonElement }),
  );
  row.addEventListener("pointerdown", (e) =>
    handlers.onPointerDown(e as unknown as PointerEvent & { currentTarget: HTMLButtonElement }),
  );
  row.addEventListener("pointermove", (e) => handlers.onPointerMove(e as PointerEvent));
  row.addEventListener("pointerup", () => handlers.onPointerUp());
  row.addEventListener("pointercancel", () => handlers.onPointerCancel());
  row.addEventListener("pointerleave", () => handlers.onPointerLeave());
  row.addEventListener("contextmenu", (e) =>
    handlers.onContextMenu(e as unknown as MouseEvent & { currentTarget: HTMLButtonElement }),
  );
  row.addEventListener("keydown", (e) =>
    handlers.onKeyDown(e as unknown as KeyboardEvent & { currentTarget: HTMLButtonElement }),
  );
}

afterEach(() => {
  vi.useRealTimers();
  document.body.replaceChildren();
});

describe("createRowPressScope", () => {
  it("opens a desktop mouse contextmenu at the pointer and keyboard menu at null point", () => {
    const scope = createRowPressScope();
    const row = makeRow();
    const onActivate = vi.fn();
    const onOpenMenu = vi.fn();
    bindTo(row, scope.row({ onActivate, onOpenMenu }).handlers);

    const ctx = new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
      button: 2,
      clientX: 112,
      clientY: 240,
    });
    row.dispatchEvent(ctx);
    expect(ctx.defaultPrevented).toBe(true);
    expect(onOpenMenu).toHaveBeenCalledWith(row, { x: 112, y: 240 });

    const key = new KeyboardEvent("keydown", {
      bubbles: true,
      cancelable: true,
      key: "F10",
      shiftKey: true,
    });
    row.dispatchEvent(key);
    expect(key.defaultPrevented).toBe(true);
    expect(onOpenMenu).toHaveBeenLastCalledWith(row, null);

    row.click();
    expect(onActivate).toHaveBeenCalledTimes(1);
    scope.dispose();
  });

  it("handles Android early contextmenu before 500ms without double-opening or navigating on release", () => {
    vi.useFakeTimers();
    const scope = createRowPressScope();
    const row = makeRow();
    const onActivate = vi.fn();
    const onOpenMenu = vi.fn();
    bindTo(row, scope.row({ onActivate, onOpenMenu }).handlers);

    row.dispatchEvent(touchPointer("pointerdown", { x: 30, y: 40 }));
    vi.advanceTimersByTime(420);
    expect(onOpenMenu).not.toHaveBeenCalled();

    // Android Chrome emits contextmenu before our 500ms timer fires.
    const ctx = new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
      clientX: 30,
      clientY: 40,
    });
    row.dispatchEvent(ctx);
    expect(ctx.defaultPrevented).toBe(true);
    expect(onOpenMenu).toHaveBeenCalledTimes(1);
    expect(onOpenMenu).toHaveBeenCalledWith(row, null);

    // Passing the original 500ms mark must not fire a second open.
    vi.advanceTimersByTime(200);
    expect(onOpenMenu).toHaveBeenCalledTimes(1);

    // Releasing the finger fires mousedown + click; both must be suppressed.
    row.dispatchEvent(touchPointer("pointerup", { x: 30, y: 40 }));
    const mousedown = new MouseEvent("mousedown", { bubbles: true, cancelable: true });
    row.dispatchEvent(mousedown);
    expect(mousedown.defaultPrevented).toBe(true);

    const click = new MouseEvent("click", { bubbles: true, cancelable: true });
    row.dispatchEvent(click);
    expect(click.defaultPrevented).toBe(true);
    expect(onActivate).not.toHaveBeenCalled();
    scope.dispose();
  });

  it("suppresses Android contextmenu arriving right after the 500ms timer opens the sheet", () => {
    vi.useFakeTimers();
    const scope = createRowPressScope();
    const row = makeRow();
    const onActivate = vi.fn();
    const onOpenMenu = vi.fn();
    bindTo(row, scope.row({ onActivate, onOpenMenu }).handlers);

    row.dispatchEvent(touchPointer("pointerdown", { x: 40, y: 50 }));
    vi.advanceTimersByTime(LONG_PRESS_MS);
    expect(onOpenMenu).toHaveBeenCalledTimes(1);
    expect(onOpenMenu).toHaveBeenCalledWith(row, null);

    // Late synthetic contextmenu must be prevented and must not reopen or overwrite point.
    const lateCtx = new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
      clientX: 40,
      clientY: 50,
    });
    row.dispatchEvent(lateCtx);
    expect(lateCtx.defaultPrevented).toBe(true);
    expect(onOpenMenu).toHaveBeenCalledTimes(1);

    // Trailing click is still suppressed; a subsequent fresh mouse right-click works normally.
    row.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
    expect(onActivate).not.toHaveBeenCalled();

    const mouseDown = new MouseEvent("pointerdown", { bubbles: true, cancelable: true });
    Object.defineProperty(mouseDown, "pointerType", { value: "mouse" });
    row.dispatchEvent(mouseDown);
    const desktopCtx = new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
      button: 2,
      clientX: 90,
      clientY: 120,
    });
    row.dispatchEvent(desktopCtx);
    expect(desktopCtx.defaultPrevented).toBe(true);
    expect(onOpenMenu).toHaveBeenCalledTimes(2);
    expect(onOpenMenu).toHaveBeenLastCalledWith(row, { x: 90, y: 120 });
    scope.dispose();
  });

  it("cancels a pending long-press on scroll, blur, outside pointerdown, or drag > 10px", () => {
    vi.useFakeTimers();
    const scope = createRowPressScope();
    const row = makeRow();
    const other = makeRow();
    const onOpenMenu = vi.fn();
    bindTo(row, scope.row({ onActivate: vi.fn(), onOpenMenu }).handlers);

    // Scroll cancels.
    row.dispatchEvent(touchPointer("pointerdown"));
    vi.advanceTimersByTime(250);
    window.dispatchEvent(new Event("scroll"));
    vi.advanceTimersByTime(300);
    expect(onOpenMenu).not.toHaveBeenCalled();

    // Window blur cancels.
    row.dispatchEvent(touchPointer("pointerdown"));
    vi.advanceTimersByTime(250);
    window.dispatchEvent(new Event("blur"));
    vi.advanceTimersByTime(300);
    expect(onOpenMenu).not.toHaveBeenCalled();

    // Outside document pointerdown cancels.
    row.dispatchEvent(touchPointer("pointerdown"));
    vi.advanceTimersByTime(250);
    other.dispatchEvent(touchPointer("pointerdown", { pointerId: 2 }));
    vi.advanceTimersByTime(300);
    expect(onOpenMenu).not.toHaveBeenCalled();

    // Dragging beyond 10px cancels.
    row.dispatchEvent(touchPointer("pointerdown", { x: 20, y: 20 }));
    row.dispatchEvent(touchPointer("pointermove", { x: 35, y: 20 }));
    vi.advanceTimersByTime(LONG_PRESS_MS);
    expect(onOpenMenu).not.toHaveBeenCalled();

    scope.dispose();
  });

  it("respects enabled() and cleans up pending timers on dispose()", () => {
    vi.useFakeTimers();
    const scope = createRowPressScope();
    const row = makeRow();
    const onOpenMenu = vi.fn();
    let enabled = false;
    bindTo(row, scope.row({ enabled: () => enabled, onActivate: vi.fn(), onOpenMenu }).handlers);

    row.dispatchEvent(touchPointer("pointerdown"));
    vi.advanceTimersByTime(LONG_PRESS_MS);
    expect(onOpenMenu).not.toHaveBeenCalled();

    const ctx = new MouseEvent("contextmenu", { bubbles: true, cancelable: true, button: 2 });
    row.dispatchEvent(ctx);
    expect(ctx.defaultPrevented).toBe(false);
    expect(onOpenMenu).not.toHaveBeenCalled();

    enabled = true;
    row.dispatchEvent(touchPointer("pointerdown"));
    scope.dispose();
    vi.advanceTimersByTime(LONG_PRESS_MS);
    expect(onOpenMenu).not.toHaveBeenCalled();
  });
});
