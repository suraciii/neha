import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import type { Rule } from "postcss";
import { describe, expect, it } from "vitest";
import { parseSheet } from "@/test/cssAudit";

const path = "pages/chat/ui/ComputerPanel.css";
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

describe("ComputerPanel stylesheet", () => {
  it("caps only the last Run's title at two lines in its compact type", () => {
    const recent = declarationsOf(ruleFor(".computer__work--recent .computer__ongoing-title"));
    expect(recent.get("display")).toBe("-webkit-box");
    expect(recent.get("-webkit-box-orient")).toBe("vertical");
    expect(recent.get("-webkit-line-clamp")).toBe("2");
    expect(recent.get("line-clamp")).toBe("2");
    expect(recent.get("overflow")).toBe("hidden");
    // Current work keeps wrapping in full so a failed or waiting state stays readable.
    expect(declarationsOf(ruleFor(".computer__ongoing-title")).has("-webkit-line-clamp")).toBe(
      false,
    );
  });

  it("keeps a long Computer state inside a bounded, wrapping column", () => {
    // The 320px panel gives the state word a bounded track and lets it wrap,
    // so a long SSH reason cannot squeeze the machine name column out of it.
    const head = declarationsOf(ruleFor(".computer__machine-head"));
    expect(head.get("grid-template-columns")).toBe("auto minmax(0, 1fr) fit-content(50%)");
    const state = declarationsOf(ruleFor(".computer__machine-state"));
    expect(state.get("white-space")).toBe("normal");
    expect(state.get("text-align")).toBe("end");
    expect(state.get("overflow-wrap")).toBe("anywhere");
    const text = declarationsOf(ruleFor(".computer__machine-state-text"));
    expect(text.get("min-width")).toBe("0");
    expect(text.get("overflow-wrap")).toBe("anywhere");
  });
});
