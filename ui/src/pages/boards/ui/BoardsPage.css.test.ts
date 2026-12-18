import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import type { Rule } from "postcss";
import { describe, expect, it } from "vitest";
import { parseSheet } from "@/test/cssAudit";

const path = "pages/boards/ui/BoardsPage.css";
const sheet = parseSheet(path, readFileSync(resolve(process.cwd(), "src", path), "utf8"));

function phoneRules(): Rule[] {
  const rules: Rule[] = [];
  sheet.root.walkAtRules("media", (media) => {
    if (!/max-width:\s*560px/.test(media.params)) return;
    media.walkRules((rule) => {
      rules.push(rule);
    });
  });
  return rules;
}

function declarationsOf(rule: Rule): Map<string, string> {
  return new Map(
    (rule.nodes ?? [])
      .filter((node) => node.type === "decl")
      .map((node) => [node.prop, node.value.trim()]),
  );
}

function ruleFor(rules: Rule[], selector: string): Rule {
  const rule = rules.find((candidate) => candidate.selectors.includes(selector));
  if (!rule) throw new Error(`missing CSS rule ${selector}`);
  return rule;
}

describe("BoardsPage stylesheet", () => {
  it("centres the phone Filter circle's glyph inside its 40px button", () => {
    const rules = phoneRules();
    const toggle = declarationsOf(
      ruleFor(rules, ".board-view__bar-actions .board-lanes__filter-toggle"),
    );
    expect(toggle.get("width")).toBe("var(--h-ctl-md)");
    expect(toggle.get("padding")).toBe("0");
    // A circular chip with its word hidden centres the icon; the flex default
    // would pin the glyph to the circle's left inner edge.
    expect(toggle.get("justify-content")).toBe("center");
    expect(toggle.get("gap")).toBe("0");
    const label = declarationsOf(
      ruleFor(rules, ".board-view__bar-actions .board-lanes__filter-toggle span"),
    );
    expect(label.get("display")).toBe("none");
  });
});
