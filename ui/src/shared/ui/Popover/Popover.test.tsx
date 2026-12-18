import { cleanup, render, waitFor } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

import Popover from "./Popover";

const originalInnerWidth = Object.getOwnPropertyDescriptor(window, "innerWidth");
const originalInnerHeight = Object.getOwnPropertyDescriptor(window, "innerHeight");

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  vi.restoreAllMocks();
  if (originalInnerWidth) Object.defineProperty(window, "innerWidth", originalInnerWidth);
  if (originalInnerHeight) Object.defineProperty(window, "innerHeight", originalInnerHeight);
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
});
