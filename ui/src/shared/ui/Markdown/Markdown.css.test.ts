import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import type { Rule } from "postcss";
import { describe, expect, it } from "vitest";
import { parseSheet } from "@/test/cssAudit";

const path = "shared/ui/Markdown/Markdown.css";
const sheet = parseSheet(path, readFileSync(resolve(process.cwd(), "src", path), "utf8"));

function declarationsOf(rule: Rule): Map<string, string> {
  return new Map(
    (rule.nodes ?? [])
      .filter((node) => node.type === "decl")
      .map((node) => [node.prop, node.value.trim()]),
  );
}

function rulesInMedia(pattern: RegExp): Rule[] {
  const rules: Rule[] = [];
  sheet.root.walkAtRules("media", (media) => {
    if (!pattern.test(media.params)) return;
    media.walkRules((rule) => {
      rules.push(rule);
    });
  });
  return rules;
}

function ruleFor(rules: Rule[], selector: string): Rule {
  const rule = rules.find((candidate) => candidate.selectors.includes(selector));
  if (!rule) throw new Error(`missing CSS rule ${selector}`);
  return rule;
}

describe("Markdown stylesheet", () => {
  it("keeps prose links inline with a hairline underline and a quiet globe", () => {
    const rules: Rule[] = [];
    sheet.root.walkRules((rule) => {
      rules.push(rule);
    });
    const link = declarationsOf(ruleFor(rules, ".md-link"));
    expect(link.get("display")).not.toBe("inline-flex");
    expect(link.get("color")).toBe("var(--ink)");
    expect(link.get("text-decoration")).toBe("underline");
    expect(link.get("text-decoration-color")).toBe("var(--line-strong)");
    expect(link.get("text-underline-offset")).toBe("2px");
    expect(link.get("border-radius")).toBe("4px");

    const hover = declarationsOf(ruleFor(rules, ".md-link:hover"));
    expect(hover.get("background")).toBe("var(--ink-hover-soft)");
    expect(hover.get("text-decoration-color")).toBe("var(--ink)");

    // The selector outranks Icon.css's `.icon` size rule in the same layer.
    const globe = declarationsOf(ruleFor(rules, ".icon.md-link__icon"));
    expect(globe.get("display")).toBe("inline-block");
    expect(globe.get("width")).toBe("0.9em");
    expect(globe.get("height")).toBe("0.9em");
    expect(globe.get("margin-inline-end")).toBe("0.25em");
    expect(globe.get("vertical-align")).toBe("-0.12em");
    expect(globe.get("color")).toBe("var(--ink-3)");
  });

  it("draws the copy button's focus ring on the button, not the code frame", () => {
    const rules = rulesInMedia(/forced-colors:\s*none/);
    const copy = declarationsOf(ruleFor(rules, ".md-code__copy:focus-visible"));
    expect(copy.get("outline")).toBe("none");
    expect(copy.get("box-shadow")).toBe("var(--focus-ring)");

    const frame = declarationsOf(ruleFor(rules, ".md-code:has(pre:focus-visible)"));
    expect(frame.get("box-shadow")).toBe("var(--focus-ring)");
    const code = declarationsOf(ruleFor(rules, ".md-code pre:focus-visible"));
    expect(code.get("box-shadow")).toBe("none");

    // The frame no longer takes over the copy button's ring.
    expect(
      rules.some((rule) =>
        rule.selectors.some((selector) => selector.includes(":has(.md-code__copy:focus-visible)")),
      ),
    ).toBe(false);
  });

  it("leaves room inside the clipped frame for the copy button's focus ring", () => {
    let headRule: Rule | undefined;
    sheet.root.walkRules((rule) => {
      if (rule.selectors.includes(".md-code__head")) headRule = rule;
    });
    expect(headRule).toBeTruthy();
    const head = declarationsOf(headRule as Rule);
    // The outer block clips to its rounded corners, so the copy button must
    // sit at least one 4px spacing step inside the top and right edges.
    expect(head.get("padding")).toBe("var(--sp-1) var(--sp-1) var(--sp-1) 12px");
  });

  it("keeps the forced-colors outline on both focus stops", () => {
    const rules = rulesInMedia(/forced-colors:\s*active/);
    for (const selector of [
      ".md-code__copy:focus-visible",
      ".md-code pre:focus-visible",
      ".md-visual__toggle:focus-visible",
      ".md-visual__stage:focus-visible",
      ".md-visual__source:focus-visible",
    ]) {
      const rule = ruleFor(rules, selector);
      expect(declarationsOf(rule).get("outline"), selector).toBe("2px solid Highlight");
    }
  });

  it("mirrors the clipped-frame focus ring rules on visual frames", () => {
    const rules = rulesInMedia(/forced-colors:\s*none/);
    const toggle = declarationsOf(ruleFor(rules, ".md-visual__toggle:focus-visible"));
    expect(toggle.get("outline")).toBe("none");
    expect(toggle.get("box-shadow")).toBe("var(--focus-ring)");

    const stageFrame = declarationsOf(
      ruleFor(rules, ".md-visual:has(.md-visual__stage:focus-visible)"),
    );
    expect(stageFrame.get("box-shadow")).toBe("var(--focus-ring)");
    const stage = declarationsOf(ruleFor(rules, ".md-visual__stage:focus-visible"));
    expect(stage.get("box-shadow")).toBe("none");
  });
});
