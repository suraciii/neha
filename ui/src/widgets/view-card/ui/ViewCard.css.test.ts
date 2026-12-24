import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import type { AtRule, Rule } from "postcss";
import { describe, expect, it } from "vitest";
import { parseSheet } from "@/test/cssAudit";

const viewCardSheet = parseSheet(
  "widgets/view-card/ui/ViewCard.css",
  readFileSync(resolve(process.cwd(), "src/widgets/view-card/ui/ViewCard.css"), "utf8"),
);
const detailRowSheet = parseSheet(
  "shared/ui/DetailRow/DetailRow.css",
  readFileSync(resolve(process.cwd(), "src/shared/ui/DetailRow/DetailRow.css"), "utf8"),
);

function rulesFor(sheet: ReturnType<typeof parseSheet>, selector: string): Rule[] {
  const rules: Rule[] = [];
  sheet.root.walkRules((rule) => {
    if (rule.selectors.includes(selector)) rules.push(rule);
  });
  return rules;
}

function ruleFor(sheet: ReturnType<typeof parseSheet>, selector: string): Rule {
  const rule = rulesFor(sheet, selector)[0];
  if (!rule) throw new Error(`missing CSS rule ${selector}`);
  return rule;
}

function declarationsOf(rule: Rule): Map<string, string> {
  return new Map(
    (rule.nodes ?? [])
      .filter((node) => node.type === "decl")
      .map((node) => [node.prop, node.value.trim()]),
  );
}

function containerOf(rule: Rule): string | null {
  let parent = rule.parent;
  while (parent && parent.type !== "root") {
    if (parent.type === "atrule" && (parent as AtRule).name === "container") {
      return (parent as AtRule).params;
    }
    parent = parent.parent;
  }
  return null;
}

describe("ViewCard stylesheet", () => {
  it("keeps linked detail rows quiet until hover and gives a value-less link a trailing arrow column", () => {
    const link = declarationsOf(ruleFor(detailRowSheet, "a.detail-row--link"));
    expect(link.get("text-decoration")).toBe("none");
    expect(link.get("color")).toBe("inherit");
    const label = declarationsOf(
      ruleFor(detailRowSheet, "a.detail-row--link:hover .detail-row__label"),
    );
    expect(label.get("text-decoration")).toBe("underline");

    const card = declarationsOf(ruleFor(viewCardSheet, ".view-card"));
    expect(card.get("--line-strong")).toBe("var(--control-line)");

    const detail = declarationsOf(ruleFor(viewCardSheet, ".view-card__detail"));
    expect(detail.get("grid-template-columns")).toBe("minmax(120px, 50%) minmax(0, 1fr)");

    const row = declarationsOf(ruleFor(viewCardSheet, ".view-card__detail--link"));
    expect(row.get("padding")).toBe("var(--sp-2) var(--sp-1)");
    const adjacentLinks = declarationsOf(
      ruleFor(viewCardSheet, ".view-card__detail--link + .view-card__detail"),
    );
    expect(adjacentLinks.get("margin-top")).toBe("calc(-1 * var(--gap-item))");
    const hover = declarationsOf(ruleFor(viewCardSheet, ".view-card__detail--link:hover"));
    expect(hover.get("background")).toBe("var(--ink-hover-soft)");
    const success = declarationsOf(
      ruleFor(viewCardSheet, ".view-card__detail--success .detail-row__value"),
    );
    expect(success.get("color")).toBe("var(--success)");
    const danger = declarationsOf(
      ruleFor(viewCardSheet, ".view-card__detail--danger .detail-row__value"),
    );
    expect(danger.get("color")).toBe("var(--danger)");

    // The arrow stays beside the label on a phone: the 440px container query
    // restates the trailing auto column instead of collapsing to one column.
    const valueLess = rulesFor(
      viewCardSheet,
      ".view-card__detail--novalue.view-card__detail--link",
    );
    expect(valueLess).toHaveLength(2);
    for (const rule of valueLess) {
      expect(declarationsOf(rule).get("grid-template-columns")).toBe("minmax(0, 1fr) auto");
    }
    expect(valueLess.some((rule) => containerOf(rule)?.includes("max-width: 440px"))).toBe(true);
  });

  it("caps only the image at 280px and keeps the thumbnail button on the shared control geometry", () => {
    const image = declarationsOf(ruleFor(viewCardSheet, ".view-card__image"));
    expect(image.get("max-height")).toBe("280px");
    expect(image.get("display")).toBe("block");

    const button = declarationsOf(ruleFor(viewCardSheet, ".view-card__image-btn"));
    expect([...button.keys()].sort()).toEqual(
      [
        "background",
        "border",
        "border-radius",
        "cursor",
        "min-height",
        "overflow",
        "padding",
        "width",
      ].sort(),
    );
    expect(button.get("cursor")).toBe("zoom-in");
    expect(button.get("min-height")).toBe("var(--h-ctl-sm)");
    expect(button.get("border")).toBe("1px solid var(--line)");
    expect(button.get("border-radius")).toBe("var(--r-md)");
    expect(button.get("background")).toBe("var(--sunken)");
    expect(rulesFor(viewCardSheet, ".view-card__image-btn:focus-visible")).toHaveLength(0);
  });
});
