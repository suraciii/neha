import { describe, expect, it } from "vitest";

import { bodyName, geometryPaths, loadGeometry } from "./geometry";

describe("the 3D body geometry adapter", () => {
  it("maps the product names onto the desktop renderer's bodies", () => {
    expect(bodyName("blob")).toBe("sphere");
    expect(bodyName("flower")).toBe("starFlower");
    expect(bodyName("heart")).toBe("heartChubby");
    expect(bodyName("star")).toBe("star6");
    expect(bodyName("sparkle")).toBe("sparkle");
  });

  it("does not fetch the desktop bundle in tests", async () => {
    await expect(loadGeometry()).resolves.toBeNull();
    expect(geometryPaths("sparkle", { yaw: 0, pitch: 0, roll: 0 })).toBeNull();
  });
});
