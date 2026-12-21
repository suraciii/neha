// @vitest-environment node

import fs from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { isConsoleAddress } from "./consolePath";

interface ParityFixture {
  console_paths: Array<{ path: string; is_console: boolean }>;
}

const fixturePath = path.resolve(
  import.meta.dirname,
  "../../../../../crates/neha/fixtures/cross-runtime-parity.json",
);
const fixture = JSON.parse(fs.readFileSync(fixturePath, "utf8")) as ParityFixture;

describe("isConsoleAddress cross-runtime parity", () => {
  it("matches every console_paths vector from the shared golden fixture", () => {
    expect(fixture.console_paths.length).toBeGreaterThan(0);
    for (const entry of fixture.console_paths) {
      expect(isConsoleAddress(entry.path), entry.path).toBe(entry.is_console);
    }
  });
});
