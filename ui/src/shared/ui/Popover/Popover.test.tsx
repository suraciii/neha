import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

import { stubResizeObserver } from "@/test/browserEnv";
import Popover from "./Popover";

const originalInnerWidth = Object.getOwnPropertyDescriptor(window, "innerWidth");
const originalInnerHeight = Object.getOwnPropertyDescriptor(window, "innerHeight");
const originalVisualViewport = Object.getOwnPropertyDescriptor(window, "visualViewport");

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  if (originalInnerWidth) Object.defineProperty(window, "innerWidth", originalInnerWidth);
  if (originalInnerHeight) Object.defineProperty(window, "innerHeight", originalInnerHeight);
  if (originalVisualViewport) {
    Object.defineProperty(window, "visualViewport", originalVisualViewport);
  } else {
    Reflect.deleteProperty(window, "visualViewport");
  }
});

function rect(width: number, height: number, top: number, left: number): DOMRect {
  return {
    width,
    height,
    top,
    left,
    right: left + width,
    bottom: top + height,
    x: left,
    y: top,
    toJSON: () => ({}),
  } as DOMRect;
}

describe("Popover", () => {
  it.each([
    [160, 114],
    [12, 50],
  ])("places a hint above at y=%i only if it fits", async (top, expected) => {
    const anchor = document.createElement("button");
    document.body.append(anchor);
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      return this === anchor ? rect(40, 32, top, 100) : rect(100, 40, 0, 0);
    });
    render(() => (
      <Popover anchor={anchor} placement="above-if-fits" open onClose={() => undefined}>
        <span>Hint</span>
      </Popover>
    ));
    await waitFor(() =>
      expect(screen.getByText("Hint").parentElement?.style.top).toBe(`${expected}px`),
    );
  });

  it("flips above the anchor when the space below is tight", async () => {
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1440 });
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      return this.className.includes("popover") ? rect(100, 120, 0, 0) : rect(40, 32, 700, 600);
    });
    const anchor = document.createElement("button");
    document.body.append(anchor);
    render(() => (
      <Popover anchor={anchor} open={true} onClose={() => undefined}>
        <p>Menu</p>
      </Popover>
    ));
    // 700 - 6 - 120 = 574: the panel sits above the anchor.
    await waitFor(() => {
      const panel = document.querySelector<HTMLElement>(".popover");
      expect(panel && Number.parseFloat(panel.style.top)).toBe(574);
    });
  });

  it("clamps inside the viewport and narrows to the phone width", async () => {
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 390 });
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      return this.className.includes("popover") ? rect(300, 100, 0, 0) : rect(40, 32, 100, 4);
    });
    const anchor = document.createElement("button");
    document.body.append(anchor);
    render(() => (
      <Popover anchor={anchor} open={true} onClose={() => undefined}>
        <p>Menu</p>
      </Popover>
    ));
    await waitFor(() => {
      const panel = document.querySelector<HTMLElement>(".popover");
      expect(panel?.style.left).toBe("12px");
      expect(panel?.style.maxWidth).toBe("366px");
    });
  });

  it("keeps a caller's minimum width inside a 320px viewport", async () => {
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 320 });
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      return this.className.includes("popover") ? rect(296, 100, 0, 0) : rect(40, 32, 700, 600);
    });
    const anchor = document.createElement("button");
    document.body.append(anchor);
    render(() => (
      <Popover anchor={anchor} open={true} minWidth={320} maxWidth={420} onClose={() => undefined}>
        <p>Menu</p>
      </Popover>
    ));
    // 320 - 12 - 12 = 296: the caller's minimum yields to the viewport gutter
    // rather than spilling past the right edge.
    await waitFor(() => {
      const panel = document.querySelector<HTMLElement>(".popover");
      if (!panel) throw new Error("no popover");
      expect(panel.style.minWidth).toBe("296px");
      expect(panel.style.maxWidth).toBe("296px");
      expect(Number.parseFloat(panel.style.minWidth)).toBeLessThanOrEqual(320 - 24);
    });
  });

  it("anchors above the composer and caps the panel with the room above, not its own clamp", async () => {
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 715 });
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 390 });
    let anchor = rect(366, 48, 640, 12);
    // The browser clamps the panel's border box to the inline max-height, so a
    // placement that reads the box back sees the clamp as the content height.
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      if (!this.classList.contains("popover")) return anchor;
      const cap = Number.parseFloat(this.style.maxHeight);
      return rect(300, Number.isFinite(cap) ? Math.min(460, cap) : 460, 0, 0);
    });
    vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockReturnValue(460);
    const resizeObserver = stubResizeObserver();
    const marker = document.createElement("button");
    document.body.append(marker);
    render(() => (
      <Popover
        anchor={marker}
        open={true}
        onClose={() => undefined}
        align="end"
        placement="above"
        gap={8}
        maxWidth={336}
      >
        <div>Menu</div>
      </Popover>
    ));
    await waitFor(() => {
      const panel = document.querySelector<HTMLElement>(".popover");
      // 640 - 8 - 460: the natural content sits above the anchor at full height.
      expect(panel && Number.parseFloat(panel.style.top)).toBe(172);
    });
    // With a 450px viewport the keyboard-like shrink leaves 390 - 8 - 12 = 370
    // above: the panel clamps there and the footer stays inside.
    anchor = rect(366, 48, 390, 12);
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 450 });
    window.dispatchEvent(new Event("resize"));
    await waitFor(() => {
      const panel = document.querySelector<HTMLElement>(".popover");
      expect(panel?.style.maxHeight).toBe("370px");
      expect(panel && Number.parseFloat(panel.style.top)).toBe(12);
      expect(panel?.style.getPropertyValue("--popover-available-height")).toBe("370px");
    });
    // The observer watches both the panel (so children added later still
    // re-place it) and the single content child (so inner growth is seen
    // without reading the clamped outer box back).
    const panel = document.querySelector<HTMLElement>(".popover");
    expect(resizeObserver.instances[0]?.targets).toEqual([panel, panel?.firstElementChild]);
    // A content-box resize after the clamp must not read the clamp back and
    // flip the panel out of its clamped position.
    for (let round = 0; round < 3; round += 1) {
      resizeObserver.trigger();
      await Promise.resolve();
    }
    expect(panel?.style.maxHeight).toBe("370px");
    expect(panel && Number.parseFloat(panel.style.top)).toBe(12);
    // A shorter keyboard viewport caps the panel once more: 300 - 8 - 12 = 280,
    // with no second height to bounce between.
    anchor = rect(366, 48, 300, 12);
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 360 });
    window.dispatchEvent(new Event("resize"));
    await waitFor(() => {
      expect(panel?.style.maxHeight).toBe("280px");
      expect(panel && Number.parseFloat(panel.style.top)).toBe(12);
    });
    for (let round = 0; round < 3; round += 1) {
      resizeObserver.trigger();
      await Promise.resolve();
    }
    expect(panel?.style.maxHeight).toBe("280px");
    expect(panel && Number.parseFloat(panel.style.top)).toBe(12);
    // Growing the viewport again restores the full content height in one step.
    anchor = rect(366, 48, 640, 12);
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 715 });
    window.dispatchEvent(new Event("resize"));
    await waitFor(() => {
      expect(panel?.style.maxHeight).toBe("");
      expect(panel && Number.parseFloat(panel.style.top)).toBe(172);
    });
  });

  it("opens at the pointer with a 2px gap and clamps inside the viewport", async () => {
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 390 });
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      return this.className.includes("popover") ? rect(300, 100, 0, 0) : rect(40, 32, 100, 4);
    });
    const anchor = document.createElement("button");
    document.body.append(anchor);
    render(() => (
      <Popover anchor={anchor} point={{ x: 370, y: 300 }} open={true} onClose={() => undefined}>
        <p>Menu</p>
      </Popover>
    ));
    await waitFor(() => {
      const panel = document.querySelector<HTMLElement>(".popover");
      // 370 + 2: the pointer is followed, and the right edge yields to the gutter.
      expect(panel && Number.parseFloat(panel.style.top)).toBe(302);
      expect(panel && Number.parseFloat(panel.style.left)).toBe(78);
    });
  });

  it("flips a pointer-placed menu above the pointer when the bottom is tight", async () => {
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1440 });
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      return this.className.includes("popover") ? rect(140, 120, 0, 0) : rect(40, 32, 100, 4);
    });
    const anchor = document.createElement("button");
    document.body.append(anchor);
    render(() => (
      <Popover anchor={anchor} point={{ x: 200, y: 750 }} open={true} onClose={() => undefined}>
        <p>Menu</p>
      </Popover>
    ));
    await waitFor(() => {
      const panel = document.querySelector<HTMLElement>(".popover");
      // 750 - 2 - 120: the panel sits above the pointer rather than off-screen.
      expect(panel && Number.parseFloat(panel.style.top)).toBe(628);
    });
  });

  it("closes a pointer-placed menu on scroll, except for its own scroll area", async () => {
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1440 });
    const closed = vi.fn();
    const anchor = document.createElement("button");
    document.body.append(anchor);
    render(() => (
      <Popover anchor={anchor} point={{ x: 40, y: 40 }} open={true} onClose={closed}>
        <div>Menu</div>
      </Popover>
    ));
    await waitFor(() => expect(document.querySelector(".popover")).toBeTruthy());
    const panel = document.querySelector<HTMLElement>(".popover");
    if (!panel) throw new Error("no popover");
    // A tall menu's own scroll stays usable; a page scroll closes the menu.
    panel.dispatchEvent(new Event("scroll"));
    expect(closed).not.toHaveBeenCalled();
    window.dispatchEvent(new Event("scroll"));
    expect(closed).toHaveBeenCalledWith("outside");
  });

  it("still follows scroll for an anchor-placed menu", async () => {
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1440 });
    const closed = vi.fn();
    const anchor = document.createElement("button");
    document.body.append(anchor);
    render(() => (
      <Popover anchor={anchor} open={true} onClose={closed}>
        <div>Menu</div>
      </Popover>
    ));
    await waitFor(() => expect(document.querySelector(".popover")).toBeTruthy());
    window.dispatchEvent(new Event("scroll"));
    expect(closed).not.toHaveBeenCalled();
  });

  it("closes a pointer-placed menu when the anchor itself is pressed, but keeps anchor-placed triggers exempt", async () => {
    const pointerClosed = vi.fn();
    const anchor = document.createElement("button");
    document.body.append(anchor);
    render(() => (
      <Popover anchor={anchor} point={{ x: 40, y: 40 }} open={true} onClose={pointerClosed}>
        <div>Menu</div>
      </Popover>
    ));
    await waitFor(() => expect(document.querySelector(".popover")).toBeTruthy());
    anchor.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true }));
    expect(pointerClosed).toHaveBeenCalledWith("outside");
    cleanup();

    const anchorClosed = vi.fn();
    const trigger = document.createElement("button");
    document.body.append(trigger);
    render(() => (
      <Popover anchor={trigger} open={true} onClose={anchorClosed}>
        <div>Menu</div>
      </Popover>
    ));
    await waitFor(() => expect(document.querySelector(".popover")).toBeTruthy());
    trigger.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true }));
    expect(anchorClosed).not.toHaveBeenCalled();
  });

  it("closes on an outside touchstart when pointerdown is not delivered", async () => {
    const closed = vi.fn();
    const anchor = document.createElement("button");
    const outside = document.createElement("button");
    document.body.append(anchor, outside);
    render(() => (
      <Popover anchor={anchor} open={true} onClose={closed} role="dialog">
        <div>Menu</div>
      </Popover>
    ));
    await screen.findByRole("dialog");
    fireEvent.touchStart(outside);
    expect(closed).toHaveBeenCalledWith("outside");
  });

  it("closes once for one touch press and still dismisses a later gesture", async () => {
    const closed = vi.fn();
    const anchor = document.createElement("button");
    const outside = document.createElement("button");
    document.body.append(anchor, outside);
    render(() => (
      <Popover anchor={anchor} open={true} onClose={closed} role="dialog">
        <div>Menu</div>
      </Popover>
    ));
    await screen.findByRole("dialog");
    const touchPress = () => {
      const press = new MouseEvent("pointerdown", { bubbles: true });
      Object.defineProperty(press, "pointerType", { value: "touch" });
      fireEvent(outside, press);
    };
    touchPress();
    fireEvent.touchStart(outside);
    expect(closed).toHaveBeenCalledTimes(1);
    touchPress();
    expect(closed).toHaveBeenCalledTimes(2);
  });

  it("keeps an anchored panel open when a drag starts inside its input and releases outside", async () => {
    const closed = vi.fn();
    const anchor = document.createElement("button");
    document.body.append(anchor);
    render(() => (
      <Popover anchor={anchor} open={true} onClose={closed} role="dialog">
        <input aria-label="Draft" />
      </Popover>
    ));
    const panel = await screen.findByRole("dialog");
    const field = within(panel).getByRole("textbox", { name: "Draft" });
    fireEvent.pointerDown(field);
    fireEvent.mouseDown(field);
    fireEvent.click(document.body);
    expect(closed).not.toHaveBeenCalled();
  });

  it("keeps a long-press sheet open when its release delivers mousedown and click to the row", async () => {
    const closed = vi.fn();
    const row = document.createElement("button");
    document.body.append(row);
    render(() => (
      <Popover anchor={row} open={true} sheet={true} role="dialog" onClose={closed}>
        <div>Sheet</div>
      </Popover>
    ));
    await screen.findByRole("dialog");
    fireEvent.mouseDown(row);
    fireEvent.click(row);
    expect(closed).not.toHaveBeenCalled();
  });

  it("catches outside taps on a transparent scrim for an anchored panel", async () => {
    const closed = vi.fn();
    const anchor = document.createElement("button");
    document.body.append(anchor);
    render(() => (
      <Popover anchor={anchor} open={true} backdrop="transparent" role="dialog" onClose={closed}>
        <div>Menu</div>
      </Popover>
    ));
    const panel = await screen.findByRole("dialog");
    const scrim = panel.previousElementSibling as HTMLElement | null;
    if (!scrim) throw new Error("no transparent backdrop");
    expect(scrim.classList.contains("popover-scrim")).toBe(true);
    expect(scrim.classList.contains("popover-scrim--transparent")).toBe(true);
    expect(scrim.getAttribute("aria-hidden")).toBe("true");
    fireEvent.click(scrim);
    expect(closed).toHaveBeenCalledWith("outside");
  });

  it("clamps inside window.visualViewport when a mobile keyboard shrinks the visible height", async () => {
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 844 });
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 390 });
    const listeners = new Map<string, Set<() => void>>();
    const vv = {
      width: 390,
      height: 460,
      offsetTop: 0,
      offsetLeft: 0,
      addEventListener: (type: string, cb: () => void) => {
        const set = listeners.get(type) ?? new Set();
        set.add(cb);
        listeners.set(type, set);
      },
      removeEventListener: (type: string, cb: () => void) => {
        listeners.get(type)?.delete(cb);
      },
    };
    Object.defineProperty(window, "visualViewport", { configurable: true, value: vv });
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      return this.className.includes("popover") ? rect(220, 160, 0, 0) : rect(40, 40, 380, 12);
    });
    const anchor = document.createElement("button");
    document.body.append(anchor);
    render(() => (
      <Popover anchor={anchor} open={true} onClose={() => undefined}>
        <div>Menu</div>
      </Popover>
    ));
    // Anchor bottom is 420; belowSpace inside 460px visualViewport is only 22px,
    // so the 160px panel must flip above (380 - 6 - 160 = 214) instead of hiding
    // behind the soft keyboard.
    await waitFor(() => {
      const panel = document.querySelector<HTMLElement>(".popover");
      expect(panel && Number.parseFloat(panel.style.top)).toBe(214);
    });

    // When the soft keyboard closes and visualViewport grows again, the resize
    // listener repositions the panel below the anchor (420 + 6 = 426).
    vv.height = 844;
    for (const cb of listeners.get("resize") ?? []) cb();
    await waitFor(() => {
      const panel = document.querySelector<HTMLElement>(".popover");
      expect(panel && Number.parseFloat(panel.style.top)).toBe(426);
    });
  });

  it("renders sheet mode with a scrim, omits inline positioning, syncs focus owner, and absorbs scrim taps", async () => {
    const modal = document.createElement("div");
    modal.dataset.focusOwner = "modal-1";
    const anchor = document.createElement("button");
    modal.append(anchor);
    document.body.append(modal);
    const closed = vi.fn();

    render(() => (
      <Popover
        anchor={anchor}
        point={{ x: 100, y: 120 }}
        open={true}
        sheet={true}
        role="menu"
        label="Sheet actions"
        minWidth={200}
        maxWidth={280}
        onClose={closed}
      >
        <div>Sheet menu</div>
      </Popover>
    ));

    const panel = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="menu"]');
      if (!found) throw new Error("no sheet popover");
      return found;
    });
    const scrim = panel.previousElementSibling as HTMLElement | null;
    if (!scrim) throw new Error("no popover scrim");
    expect(scrim.classList.contains("popover-scrim")).toBe(true);
    expect(scrim.getAttribute("aria-hidden")).toBe("true");
    expect(scrim.nextElementSibling).toBe(panel);
    expect(panel.classList.contains("popover--sheet")).toBe(true);
    expect(panel.dataset.focusOwner).toBe("modal-1");
    expect(panel.style.left).toBe("");
    expect(panel.style.top).toBe("");
    expect(panel.style.minWidth).toBe("");
    expect(panel.style.maxWidth).toBe("");
    expect(panel.style.maxHeight).toBe("");

    // Scrolling the window must neither close nor write inline coordinates onto a sheet.
    window.dispatchEvent(new Event("scroll"));
    expect(closed).not.toHaveBeenCalled();
    expect(panel.style.left).toBe("");
    expect(panel.style.top).toBe("");

    // Pressing the scrim prevents default/propagation directly on the scrim
    // node (before reaching document.body) without closing early on
    // pointerdown, then closes on click so nothing underneath is activated.
    const bodyPointerDown = vi.fn();
    const bodyClick = vi.fn();
    document.body.addEventListener("pointerdown", bodyPointerDown);
    document.body.addEventListener("click", bodyClick);
    try {
      const down = new MouseEvent("pointerdown", { bubbles: true, cancelable: true });
      scrim.dispatchEvent(down);
      expect(down.defaultPrevented).toBe(true);
      expect(bodyPointerDown).not.toHaveBeenCalled();
      expect(closed).not.toHaveBeenCalled();

      const click = new MouseEvent("click", { bubbles: true, cancelable: true });
      scrim.dispatchEvent(click);
      expect(bodyClick).not.toHaveBeenCalled();
      expect(closed).toHaveBeenCalledTimes(1);
      expect(closed).toHaveBeenCalledWith("outside");
    } finally {
      document.body.removeEventListener("pointerdown", bodyPointerDown);
      document.body.removeEventListener("click", bodyClick);
    }
  });
});
