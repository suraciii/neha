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
  it("keeps the safe request summary visible at 320px", () => {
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
