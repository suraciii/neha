import { afterEach, describe, expect, it, vi } from "vitest";

import { watchViewportHeight } from "./viewport";

interface FakeViewport {
  height: number;
  offsetTop: number;
  addEventListener: (type: string, listener: () => void) => void;
  removeEventListener: (type: string, listener: () => void) => void;
}

const originalVisualViewport = Object.getOwnPropertyDescriptor(window, "visualViewport");

afterEach(() => {
  if (originalVisualViewport) {
    Object.defineProperty(window, "visualViewport", originalVisualViewport);
  } else {
    Reflect.deleteProperty(window, "visualViewport");
  }
});

describe("the viewport height", () => {
  it("follows the visual viewport and removes it on cleanup", () => {
    const listeners = new Map<string, () => void>();
    const viewport: FakeViewport = {
      height: 640,
      offsetTop: 0,
      addEventListener: (type, listener) => listeners.set(type, listener),
      removeEventListener: vi.fn(),
    };
    Object.defineProperty(window, "visualViewport", {
      configurable: true,
      value: viewport,
    });

    const stop = watchViewportHeight();
    expect(document.documentElement.style.getPropertyValue("--viewport-height")).toBe("640px");
    expect(document.documentElement.style.getPropertyValue("--viewport-top")).toBe("0px");

    viewport.height = 360;
    viewport.offsetTop = 24;
    listeners.get("resize")?.();
    expect(document.documentElement.style.getPropertyValue("--viewport-height")).toBe("360px");
    expect(document.documentElement.style.getPropertyValue("--viewport-top")).toBe("24px");

    viewport.height = 320;
    viewport.offsetTop = 12;
    listeners.get("scroll")?.();
    expect(document.documentElement.style.getPropertyValue("--viewport-height")).toBe("320px");
    expect(document.documentElement.style.getPropertyValue("--viewport-top")).toBe("12px");

    stop();
    expect(document.documentElement.style.getPropertyValue("--viewport-height")).toBe("");
    expect(document.documentElement.style.getPropertyValue("--viewport-top")).toBe("");
    expect(viewport.removeEventListener).toHaveBeenCalledWith("resize", expect.any(Function));
    expect(viewport.removeEventListener).toHaveBeenCalledWith("scroll", expect.any(Function));

    Reflect.deleteProperty(window, "visualViewport");
  });

  it("falls back to the window height without a visual viewport", () => {
    Object.defineProperty(window, "visualViewport", {
      configurable: true,
      value: undefined,
    });

    const stop = watchViewportHeight();
    expect(document.documentElement.style.getPropertyValue("--viewport-height")).toBe(
      `${window.innerHeight}px`,
    );
    expect(document.documentElement.style.getPropertyValue("--viewport-top")).toBe("0px");
    stop();
    expect(document.documentElement.style.getPropertyValue("--viewport-top")).toBe("");
  });
});
