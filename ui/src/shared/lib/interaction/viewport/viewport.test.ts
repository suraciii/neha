import { createRoot, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import { stubMatchMedia } from "@/test/browserEnv";
import { createFinePointer, FINE_POINTER_QUERY, watchViewportHeight } from "./viewport";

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

describe("the fine pointer query", () => {
  it("subscribes to a fine, hovering pointer and follows its change event", () => {
    const media = stubMatchMedia({ queries: { [FINE_POINTER_QUERY]: true } });
    let fine!: () => boolean;
    const dispose = createRoot((stop) => {
      fine = createFinePointer();
      return stop;
    });
    expect(FINE_POINTER_QUERY).toBe("(pointer: fine) and (hover: hover)");
    expect(fine()).toBe(true);
    flush(() => media.setQuery(FINE_POINTER_QUERY, false));
    expect(fine()).toBe(false);
    flush(() => media.setQuery(FINE_POINTER_QUERY, true));
    expect(fine()).toBe(true);
    dispose();
    expect(media.listenerCount(FINE_POINTER_QUERY)).toBe(0);
  });

  it("starts coarse when the query does not match", () => {
    stubMatchMedia({ queries: { [FINE_POINTER_QUERY]: false } });
    let fine!: () => boolean;
    const dispose = createRoot((stop) => {
      fine = createFinePointer();
      return stop;
    });
    expect(fine()).toBe(false);
    dispose();
  });

  it("defaults to fine when matchMedia is unavailable, matching the desktop viewport", () => {
    const original = Object.getOwnPropertyDescriptor(window, "matchMedia");
    Reflect.deleteProperty(window, "matchMedia");
    try {
      let fine!: () => boolean;
      const dispose = createRoot((stop) => {
        fine = createFinePointer();
        return stop;
      });
      expect(fine()).toBe(true);
      dispose();
    } finally {
      if (original) Object.defineProperty(window, "matchMedia", original);
    }
  });
});
