// The client's user-facing copy promises calm, plain sentences and no
// exclamation marks. The catalogs are the copy both entry points render, so
// checking every loaded value is the one authoritative guard.
import { describe, expect, it } from "vitest";

import { catalogs, loadAllCatalogs } from "@/shared/i18n";

describe("the client copy", () => {
  it("never uses an exclamation mark in either language", async () => {
    await Promise.all([loadAllCatalogs("en-US"), loadAllCatalogs("zh-CN")]);
    expect(Object.keys(catalogs["en-US"]).length).toBeGreaterThan(1000);
    expect(Object.keys(catalogs["zh-CN"]).length).toBeGreaterThan(1000);
    const violations: string[] = [];
    for (const [locale, catalog] of Object.entries(catalogs)) {
      for (const [key, value] of Object.entries(catalog)) {
        if (/[!！]/.test(value)) violations.push(`${locale} ${key}: ${value}`);
      }
    }
    expect(violations).toEqual([]);
  });
});
