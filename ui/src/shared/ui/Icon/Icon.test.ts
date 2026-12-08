import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import { describe, expect, it } from "vitest";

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
    expect(source).not.toMatch(/\|\s*(?:string|any)\b/);
  });

  it("matches the sprite symbols in both directions", () => {
    const sprite = spriteNames().sort();
    const union = unionNames().sort();
    expect(sprite.length).toBeGreaterThan(0);
    expect(union).toEqual(sprite);
  });
});
