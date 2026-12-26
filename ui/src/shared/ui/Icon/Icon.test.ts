import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import { describe, expect, it } from "vitest";

import type { IconName } from "./Icon";

// A typed icon name is a compile-time promise, so the union and the sprite the
// client draws must name exactly the same set. Adding a symbol without the
// union, or the reverse, fails here.
function spriteNames(): string[] {
  const sprite = readFileSync(resolve(process.cwd(), "public", "sprite.svg"), "utf8");
  return [...sprite.matchAll(/<symbol[^>]*\bid="i-([^"]+)"/g)].flatMap((match) =>
    match[1] ? [match[1]] : [],
  );
}

function unionNames(): string[] {
  const source = readFileSync(resolve(process.cwd(), "src/shared/ui/Icon/Icon.tsx"), "utf8");
  return [...source.matchAll(/^\s*\|\s*"([^"]+)"/gm)].flatMap((match) =>
    match[1] ? [match[1]] : [],
  );
}

describe("the typed Icon names", () => {
  it("stays a closed union instead of widening to string", () => {
    const source = readFileSync(resolve(process.cwd(), "src/shared/ui/Icon/Icon.tsx"), "utf8");
    const block = source.match(/export type IconName =([\s\S]*?);/)?.[1] ?? "";
    expect(block).not.toBe("");
    expect(block).not.toMatch(/\b(?:string|any)\b/);
    // Every arm, including the first, is a quoted literal.
    expect(block.trim()).toMatch(/^\|\s*"[^"]+"(?:\s*\|\s*"[^"]+")*$/);

    // Compile-time gate: a widened union makes `string extends IconName` true,
    // and the `T extends false` constraint then fails `tsc`.
    const closed = <T extends false>(): void => undefined;
    closed<string extends IconName ? true : false>();
  });

  it("matches the sprite symbols in both directions", () => {
    const sprite = spriteNames().sort();
    const union = unionNames().sort();
    expect(sprite.length).toBeGreaterThan(0);
    expect(union).toEqual(sprite);
  });

  it("defines a matching Icon.css rule for every IconSize variant", () => {
    const source = readFileSync(resolve(process.cwd(), "src/shared/ui/Icon/Icon.tsx"), "utf8");
    const css = readFileSync(resolve(process.cwd(), "src/shared/ui/Icon/Icon.css"), "utf8");
    const sizeLine = source.match(/export type IconSize\s*=\s*([^;]+);/)?.[1] ?? "";
    const sizes = [...sizeLine.matchAll(/"([^"]+)"/g)].flatMap((match) =>
      match[1] ? [match[1]] : [],
    );
    expect(sizes).toEqual(["xs", "sm", "md", "lg"]);
    for (const size of sizes) {
      expect(css).toContain(`.icon--${size}`);
    }
  });
});
