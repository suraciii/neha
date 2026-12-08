// The structural invariants the design system promises, checked against the
// CSS AST rather than a browser: one token table behind every var(), one
// elevation choice per rule, the type floor, and one set of primitive heights.
import type { Declaration } from "postcss";
import { describe, expect, it } from "vitest";

import {
  customProps,
  declValue,
  type FlatRule,
  findRules,
  flatten,
  readAllSheets,
} from "@/test/cssAudit";

const sheets = readAllSheets();
const flat: FlatRule[] = sheets.flatMap((sheet) => flatten(sheet));

const VAR_READ = /var\(\s*(--[\w-]+)\s*([,)])/g;

function allDeclarations(): Declaration[] {
  const declarations: Declaration[] = [];
  for (const sheet of sheets) {
    sheet.root.walkDecls((node) => {
      declarations.push(node);
    });
  }
  return declarations;
}

function resolved(property: string, value: string, tokens: Record<string, string>): string {
  const seen = new Set<string>();
  let current = value.trim();
  while (current.startsWith("var(") && !seen.has(current)) {
    seen.add(current);
    const name = current.match(/^var\(\s*(--[\w-]+)/)?.[1];
    if (!name || tokens[name] === undefined) return current;
    current = tokens[name].trim();
  }
  return current;
}

function sizeBelowFloor(value: string, tokens: Record<string, string>): string | null {
  const actual = resolved("font-size", value, tokens);
  const px = actual.match(/^(\d+(?:\.\d+)?)px$/);
  if (px && Number(px[1]) < 13) return actual;
  const em = actual.match(/^(\d*\.?\d+)em$/);
  if (em && Number(em[1]) < 0.93) return actual;
  const pct = actual.match(/^(\d+(?:\.\d+)?)%$/);
  if (pct && Number(pct[1]) < 93) return actual;
  return null;
}

describe("the stylesheet invariants", () => {
  it("declares every custom property a rule reads without a fallback", () => {
    const declarations = allDeclarations();
    const defined = new Set(
      declarations.filter((node) => node.prop.startsWith("--")).map((node) => node.prop),
    );
    const missing: string[] = [];
    for (const declaration of declarations) {
      for (const match of declaration.value.matchAll(VAR_READ)) {
        const name = match[1] ?? "";
        if (match[2] === ")" && !defined.has(name)) {
          missing.push(`${declaration.source?.input.file ?? "?"}: ${declaration.parent} = ${name}`);
        }
      }
    }
    expect(missing).toEqual([]);
  });

  it("uses a border or a shadow on a rule, never both", () => {
    const findings: string[] = [];
    for (const entry of flat) {
      const exempt = entry.selectors.every(
        (selector) => /:focus-visible/.test(selector) || selector.includes(".bav__dot"),
      );
      if (exempt) continue;
      const border = entry.declarations.some(
        (declaration) =>
          declaration.prop.startsWith("border") &&
          !declaration.prop.includes("radius") &&
          !["0", "none", "transparent"].includes(declaration.value.trim()),
      );
      const shadow = entry.declarations.some(
        (declaration) => declaration.prop === "box-shadow" && declaration.value !== "none",
      );
      if (border && shadow) findings.push(`${entry.path} :: ${entry.selectors.join(", ")}`);
    }
    expect(findings).toEqual([]);
  });

  it("keeps every functional font size at the 13px floor", () => {
    const tokens = customProps(":root");
    const findings: string[] = [];
    for (const declaration of allDeclarations()) {
      if (declaration.prop !== "font-size") continue;
      const below = sizeBelowFloor(declaration.value, tokens);
      if (below) findings.push(`${declaration.source?.input.file ?? "?"} :: ${below}`);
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
      /\.(?:host__badge|standing-work__status|standing-work__outcome|task-card__state|task-card__tag|task-list__tag|screen__state|roster__badge)\b/;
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

  it("closes Bot Markdown heading tracking under Chinese", () => {
    const overrides = findRules(/html\[lang="zh-CN"\]/, {
      path: "shared/styles/overrides.css",
    });
    const tracked = overrides.filter(
      (rule) =>
        rule.selectors.join(", ").includes(".md-heading") &&
        declValue(rule, "letter-spacing") === "0",
    );
    expect(tracked.length).toBeGreaterThan(0);
  });

  it("keeps a link-button free of the anchor underline", () => {
    const links = findRules(/^a\.btn$/, { path: "shared/styles/reset.css" });
    expect(links.length).toBeGreaterThan(0);
    expect(links.some((rule) => declValue(rule, "text-decoration") === "none")).toBe(true);
  });
});
