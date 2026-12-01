// @vitest-environment node
import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import { BOT_SHAPES } from "./BotAvatar";
import { bodyName } from "./geometry";

interface GeometryModule {
  Qk(name: string): unknown;
  KA(
    config: unknown,
    rotation: { yaw: number; pitch: number; roll: number },
    size: number,
  ): unknown;
  qI(geometry: unknown): string[];
}

async function loadAsset(): Promise<GeometryModule> {
  const source = readFileSync(
    new URL("../../../../public/geometry/grok-geometry.js", import.meta.url),
    "utf8",
  );
  const data = `data:text/javascript;base64,${Buffer.from(source).toString("base64")}`;
  return (await import(/* @vite-ignore */ data)) as GeometryModule;
}

describe("the extracted 3D geometry asset", () => {
  it("projects every body this layer supports", async () => {
    const geometry = await loadAsset();
    const supported = BOT_SHAPES.filter((shape) => shape !== "blob" && shape !== "pumpkin");
    expect(supported).toHaveLength(24);
    for (const shape of supported) {
      const config = geometry.Qk(bodyName(shape));
      expect(config, shape).not.toBeNull();
      const paths = geometry.qI(geometry.KA(config, { yaw: 12, pitch: 6, roll: -4 }, 128));
      expect(paths[0], shape).toMatch(/^M/);
      expect(paths[0], shape).not.toContain("NaN");
    }
  });
});
