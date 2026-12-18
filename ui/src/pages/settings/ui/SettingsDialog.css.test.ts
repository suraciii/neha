import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import type { Rule } from "postcss";
import { describe, expect, it } from "vitest";
import { parseSheet } from "@/test/cssAudit";

const path = "pages/settings/ui/SettingsDialog.css";
const sheet = parseSheet(path, readFileSync(resolve(process.cwd(), "src", path), "utf8"));

function phoneRules(): Rule[] {
  const rules: Rule[] = [];
  sheet.root.walkAtRules("media", (media) => {
    if (!/max-width:\s*900px/.test(media.params)) return;
    media.walkRules((rule) => {
      rules.push(rule);
    });
  });
  return rules;
}

function declarationsOf(rule: Rule | undefined): Map<string, string> {
  return new Map(
    (rule?.nodes ?? [])
      .filter((node) => node.type === "decl")
      .map((node) => [node.prop, node.value.trim()]),
  );
}

function minHeightFor(selector: string): string | undefined {
  let value: string | undefined;
  for (const rule of phoneRules()) {
    if (!rule.selectors.includes(selector)) continue;
    const declarations = declarationsOf(rule);
    if (declarations.has("min-height")) value = declarations.get("min-height");
  }
  return value;
}

function closeMarginRules(): Rule[] {
  const rules: Rule[] = [];
  sheet.root.walkRules((rule) => {
    if (rule.selectors.includes(".settings > .dialog__head .dialog__close")) rules.push(rule);
  });
  return rules;
}

describe("SettingsDialog stylesheet", () => {
  it("gives the phone Settings navigation rows the same 48px height", () => {
    // Both a section button and a footer link keep the 48px touch row; the
    // link used to stay at the 40px control step beside the 48px section.
    expect(minHeightFor(".settings__item")).toBe("48px");
    expect(minHeightFor(".settings__nav-link")).toBe("48px");
  });

  it("keeps only Back borderless on the phone head and leaves Close to DialogShell", () => {
    const rules = phoneRules();
    const back = rules.find((rule) =>
      rule.selectors.includes(".settings > .dialog__head .settings__back"),
    );
    expect(declarationsOf(back).get("border")).toBe("0");
    const strippedClose = rules.filter(
      (rule) =>
        rule.selectors.some((selector) => selector.includes(".dialog__close")) &&
        declarationsOf(rule).has("border"),
    );
    expect(strippedClose).toEqual([]);
  });

  it("clears the extra Close gap on the phone head so it matches the other sheets", () => {
    // The desktop head keeps the 16px gap that separates Close from the title
    // actions; the phone head already gaps its controls and lets Close sit on
    // the same track as Plugins and Search.
    expect(
      closeMarginRules().map((rule) => declarationsOf(rule).get("margin-inline-start")),
    ).toEqual(["var(--sp-4)", "0"]);
  });
});
