import { render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

import LiveAvatar from "./LiveAvatar";
import { bodyTransform, hashSeed, liveFrame } from "./liveMotion";

vi.mock("./geometry", () => ({
  loadGeometry: () => Promise.resolve({}),
  geometryPaths: () => ["M0 0 L128 0 L128 128 Z"],
}));

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("the live avatar with 3D geometry", () => {
  it("keeps the 128-box eye pair and transform when a frame skips path generation", async () => {
    const frames: FrameRequestCallback[] = [];
    vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
      frames.push(callback);
      return 1;
    });
    vi.stubGlobal("cancelAnimationFrame", () => undefined);
    const now = vi.spyOn(performance, "now").mockReturnValue(1000);
    const view = render(() => <LiveAvatar name="Ada" shape="sparkle" state="idle" />);
    await Promise.resolve();
    await Promise.resolve();

    const body = view.container.querySelector("[data-live-body]");
    const mask = view.container.querySelector("mask");
    const eye = view.container.querySelector("[data-live-eye]");
    expect(view.container.querySelector("svg")?.getAttribute("data-live-geometry")).toBe("true");
    expect(mask?.getAttribute("width")).toBe("128");
    expect(eye?.getAttribute("width")).toBe("11");
    expect(eye?.getAttribute("height")).toBe("24");

    const first = liveFrame("idle", 0, hashSeed("Ada"));
    expect(body?.getAttribute("transform")).toBe(bodyTransform("", 64, 1, { ...first, rotate: 0 }));

    now.mockReturnValue(1016);
    frames.at(-1)?.(1016);
    const second = liveFrame("idle", 0.016, hashSeed("Ada"));
    expect(body?.getAttribute("transform")).toBe(
      bodyTransform("", 64, 1, { ...second, rotate: 0 }),
    );
  });
});
