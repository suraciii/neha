// The structural invariants the design system promises, checked against the
// CSS AST rather than a browser: one token table behind every var(), one
// elevation choice per rule, the type floor, and one set of primitive heights.
import { describe, expect, it } from "vitest";

import {
  customProps,
  declValue,
  type FlatRule,
  findRules,
  flatten,
  readAllSheets,
} from "@/test/cssAudit";

const flat: FlatRule[] = readAllSheets().flatMap((sheet) => flatten(sheet));

describe("the stylesheet invariants", () => {
  it("declares every custom property a rule reads without a fallback", () => {
    const defined = new Set<string>();
    for (const entry of flat) {
      for (const declaration of entry.declarations) {
        if (declaration.prop.startsWith("--")) defined.add(declaration.prop);
      }
    }
    const missing: string[] = [];
    for (const entry of flat) {
      for (const declaration of entry.declarations) {
        for (const match of declaration.value.matchAll(/var\(\s*(--[a-z0-9-]+)\s*([,)])/g)) {
          const name = match[1] ?? "";
          if (match[2] === ")" && !defined.has(name)) {
            missing.push(`${entry.path} :: ${entry.selectors.join(", ")} = ${name}`);
          }
        }
      }
    }
    expect(missing).toEqual([]);
  });

  it("uses a border or a shadow on a rule, never both", () => {
    const findings: string[] = [];
    for (const entry of flat) {
      const selector = entry.selectors.join(", ");
      if (/:focus-visible/.test(selector) || selector.includes(".bav__dot")) continue;
      const border = entry.declarations.some(
        (declaration) =>
          /^border(?:-(?:top|right|bottom|left|width|color))?$/.test(declaration.prop) &&
          !["0", "none", "transparent"].includes(declaration.value.trim()),
      );
      const shadow = entry.declarations.some(
        (declaration) => declaration.prop === "box-shadow" && declaration.value !== "none",
      );
      if (border && shadow) findings.push(`${entry.path} :: ${selector}`);
    }
    expect(findings).toEqual([]);
  });

  it("keeps every functional font size at the 13px floor", () => {
    const findings: string[] = [];
    for (const entry of flat) {
      for (const declaration of entry.declarations) {
        if (declaration.prop !== "font-size") continue;
        const value = declaration.value.trim();
        const px = value.match(/^(\d+(?:\.\d+)?)px$/);
        const em = value.match(/^(\d*\.?\d+)em$/);
        const pct = value.match(/^(\d+(?:\.\d+)?)%$/);
        if (px && Number(px[1]) < 13)
          findings.push(`${entry.path} :: ${entry.selectors} = ${value}`);
        if (em && Number(em[1]) < 0.93)
          findings.push(`${entry.path} :: ${entry.selectors} = ${value}`);
        if (pct && Number(pct[1]) < 93)
          findings.push(`${entry.path} :: ${entry.selectors} = ${value}`);
      }
    }
    expect(findings).toEqual([]);
  });

  it("keeps the primitive dimensions to one token table", () => {
    const tokens = customProps(":root");
    expect(tokens["--h-badge"]).toBe("24px");
    expect(tokens["--h-pill-bar"]).toBe("28px");
    expect(tokens["--h-ctl-sm"]).toBe("32px");
    expect(tokens["--h-tab"]).toBe("34px");
    expect(tokens["--h-ctl-md"]).toBe("40px");
    expect(tokens["--h-ctl-lg"]).toBe("44px");
    expect(tokens["--h-head-chat"]).toBe("52px");
    expect(tokens["--h-head-page"]).toBe("56px");

    // A private badge or status pill may not invent its own size: that is how
    // thirteen chip shapes grew back after the last pass.
    const privatePill =
      /\.(?:host__badge|standing-work__status|task-card__state|task-card__tag|task-list__tag|screen__state|roster__badge)\b/;
    const findings: string[] = [];
    for (const entry of flat) {
      const selector = entry.selectors.join(", ");
      if (!privatePill.test(selector)) continue;
      for (const declaration of entry.declarations) {
        if (/^(?:min-)?height$/.test(declaration.prop)) {
          findings.push(`${entry.path} :: ${selector} ${declaration.prop}`);
        }
      }
    }
    expect(findings).toEqual([]);
  });

  it("keeps the status pill on the badge height token", () => {
    const pill = findRules(".state-pill", { path: "shared/styles/primitives.css" });
    expect(pill.length).toBeGreaterThan(0);
    for (const rule of pill) expect(declValue(rule, "height")).toBe("var(--h-badge)");
  });
});
