import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import type { Rule } from "postcss";
import { describe, expect, it } from "vitest";
import { parseSheet } from "@/test/cssAudit";

const path = "pages/chat/ui/BotPanel.css";
const sheet = parseSheet(path, readFileSync(resolve(process.cwd(), "src", path), "utf8"));

function declarationsOf(rule: Rule): Map<string, string> {
  return new Map(
    (rule.nodes ?? [])
      .filter((node) => node.type === "decl")
      .map((node) => [node.prop, node.value.trim()]),
  );
}

function rulesFor(selector: string): Rule[] {
  const rules: Rule[] = [];
  sheet.root.walkRules((rule) => {
    if (rule.selectors.includes(selector)) rules.push(rule);
  });
  return rules;
}

function ruleFor(selector: string): Rule {
  const [rule] = rulesFor(selector);
  if (!rule) throw new Error(`missing CSS rule ${selector}`);
  return rule;
}

describe("BotPanel stylesheet", () => {
  it("keeps the focus ring unclipped in the scrolling Model lists", () => {
    // --sp-1 is 4px, one spare pixel beyond the shared ring's 3.5px spread.
    const list = declarationsOf(ruleFor(".bot-model__list")).get("padding") ?? "";
    expect(list.split(/\s+/)[0]).toBe("var(--sp-1)");
    expect(declarationsOf(ruleFor(".bot-model__levels")).get("padding")).toBe("var(--sp-1)");
  });

  it("leaves the hidden native radio's shape to the shared .sr-only class", () => {
    expect(rulesFor(".bot-model__radio")).toEqual([]);
  });
});
