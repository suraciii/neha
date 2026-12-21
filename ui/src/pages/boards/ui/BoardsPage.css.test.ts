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

  it("gives the Board head room for the title and keeps the filter above the scrolling lanes", () => {
    const rules: Rule[] = [];
    sheet.root.walkRules((rule) => {
      rules.push(rule);
    });
    const titleRow = declarationsOf(ruleFor(rules, ".board-view .page__title-row"));
    expect(titleRow.get("flex-wrap")).toBe("wrap");
    const label = declarationsOf(ruleFor(rules, ".board-view .board-scope__label"));
    expect(label.get("white-space")).toBe("normal");
    expect(label.get("overflow-wrap")).toBe("anywhere");

    const bar = declarationsOf(ruleFor(rules, ".board-view__bar"));
    expect(bar.get("flex-wrap")).toBe("wrap");
    expect(declarationsOf(ruleFor(rules, ".board-view__bar .task-filter")).get("flex")).toBe(
      "1 0 100%",
    );
    const body = declarationsOf(ruleFor(rules, '.board-view[data-tab="tasks"] .board-view__body'));
    expect(body.get("padding-top")).toBe("0");

    // The safe request summary stays visible at 320px: a narrow viewport may
    // move the callout but may never hide the cue.
    const hiddenCue: string[] = [];
    const compactLabels: string[] = [];
    sheet.root.walkAtRules("media", (media) => {
      if (!/max-width:\s*360px/.test(media.params)) return;
      media.walkRules((rule) => {
        if (
          rule.selectors.some((selector) => selector.includes(".board-view__request-cue")) &&
          declarationsOf(rule).get("display") === "none"
        ) {
          hiddenCue.push(media.params);
        }
        const declarations = declarationsOf(rule);
        if (
          rule.selectors.some((selector) =>
            selector.includes(".board-view__request-label-short"),
          ) &&
          declarations.get("display") === "inline"
        ) {
          compactLabels.push("short");
        }
        if (
          rule.selectors.some((selector) => selector.includes(".board-view__request-label-full")) &&
          declarations.get("display") === "none"
        ) {
          compactLabels.push("full");
        }
      });
    });
    expect(hiddenCue).toEqual([]);
    // A 320px head shortens the request label instead of dropping the safe
    // summary that follows it.
    expect(compactLabels.sort()).toEqual(["full", "short"]);
  });
});
