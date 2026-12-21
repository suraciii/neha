import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import type { Rule } from "postcss";
import { describe, expect, it } from "vitest";
import { parseSheet } from "@/test/cssAudit";

const path = "pages/chat/ui/ChatView.css";
const sheet = parseSheet(path, readFileSync(resolve(process.cwd(), "src", path), "utf8"));

const normalize = (selector: string) => selector.replace(/\s+/g, " ").trim();

function declarationsOf(rule: Rule): Map<string, string> {
  return new Map(
    (rule.nodes ?? [])
      .filter((node) => node.type === "decl")
      .map((node) => [node.prop, node.value.trim()]),
  );
}

function rulesWhere(matches: (rule: Rule) => boolean): Rule[] {
  const rules: Rule[] = [];
  sheet.root.walkRules((rule) => {
    if (matches(rule)) rules.push(rule);
  });
  return rules;
}

function ruleFor(matches: (rule: Rule) => boolean): Rule {
  const [rule] = rulesWhere(matches);
  if (!rule) throw new Error("missing CSS rule");
  return rule;
}

describe("ChatView stylesheet", () => {
  it("keeps every round phone header IconButton on the row's 40px height", () => {
    const selectors = [".chat__back", ".chat__group-more"];
    const matches = rulesWhere((rule) => {
      if (!rule.selectors.every((selector) => selectors.includes(selector))) return false;
      const media = rule.parent;
      return media?.type === "atrule" && /max-width:\s*560px/.test(media.params);
    });
    expect(matches).toHaveLength(1);
    const rule = matches[0];
    if (!rule) throw new Error("missing phone header icon rule");
    // The round IconButtons inherit the tablet's 44px circle; the phone band
    // steps them down to the same height as the identity pill and the
    // attention/stop/screen controls beside them.
    for (const selector of selectors) {
      expect(rule.selectors, selector).toContain(selector);
    }
    const declarations = declarationsOf(rule);
    expect(declarations.get("width")).toBe("var(--h-ctl-md)");
    expect(declarations.get("height")).toBe("var(--h-ctl-md)");

    const identity = declarationsOf(
      ruleFor(
        (candidate) =>
          candidate.selectors.includes(".chat__identity") &&
          candidate.parent?.type === "atrule" &&
          /max-width:\s*560px/.test(candidate.parent.params),
      ),
    );
    expect(identity.get("height")).toBe("40px");
  });

  it("keeps the phone header on one row and sizes the single Chat More control", () => {
    const phoneRules = rulesWhere(
      (rule) =>
        rule.parent?.type === "atrule" &&
        /max-width:\s*560px/.test(rule.parent.params) &&
        rule.selectors.some((selector) => selector === ".chat__head" || selector === ".chat__more"),
    );
    const head = phoneRules.find((rule) => rule.selectors.includes(".chat__head"));
    if (!head) throw new Error("missing phone header rule");
    expect(declarationsOf(head).get("flex-wrap")).toBe("nowrap");
    const more = phoneRules.find((rule) => rule.selectors.includes(".chat__more"));
    if (!more) throw new Error("missing phone More rule");
    expect(declarationsOf(more).get("width")).toBe("var(--h-ctl-md)");
    expect(declarationsOf(more).get("height")).toBe("var(--h-ctl-md)");
  });

  it("keeps the phone Group header name readable and hides its description", () => {
    const phoneRules = rulesWhere(
      (rule) => rule.parent?.type === "atrule" && /max-width:\s*560px/.test(rule.parent.params),
    );
    const hiddenDescription = rulesWhere(
      (rule) =>
        rule.selectors.includes(".chat__head--group .chat__group-description") &&
        declarationsOf(rule).get("display") === "none",
    );
    expect(hiddenDescription).toHaveLength(1);
    expect(hiddenDescription[0]?.parent).toMatchObject({
      type: "atrule",
      params: expect.stringMatching(/max-width:\s*560px/),
    });
    const phoneDescription = phoneRules.find((rule) =>
      rule.selectors.includes(".chat__head--group .chat__group-description"),
    );
    if (!phoneDescription) throw new Error("missing phone Group description rule");
    expect(declarationsOf(phoneDescription).get("display")).toBe("none");

    const phoneName = phoneRules.find(
      (rule) => rule.selectors.includes(".chat__name") && declarationsOf(rule).has("min-width"),
    );
    if (!phoneName) throw new Error("missing phone .chat__name width floor");
    expect(declarationsOf(phoneName).get("min-width")).toBe("var(--h-ctl-md)");
  });

  it("keeps only an idle phone composer's placeholder on one line", () => {
    const empty = rulesWhere(
      (rule) =>
        rule.selectors.includes(".composer--idle .composer__input:placeholder-shown") &&
        rule.parent?.type === "atrule" &&
        /max-width:\s*560px/.test(rule.parent.params),
    );
    expect(empty).toHaveLength(1);
    const declarations = declarationsOf(empty[0] as Rule);
    expect(declarations.get("white-space")).toBe("nowrap");
    expect(declarations.get("overflow")).toBe("hidden");
    expect(declarations.get("text-overflow")).toBe("ellipsis");
    // Blocked, waiting, and long-status prompts keep their wrapping.
    expect(
      rulesWhere(
        (rule) =>
          rule.selectors.includes(".composer__input:placeholder-shown") &&
          !rule.selectors.includes(".composer--idle .composer__input:placeholder-shown"),
      ),
    ).toEqual([]);
  });

  it("folds a shared Bot's explicit read-only Model value on a phone only", () => {
    const folded = declarationsOf(
      ruleFor(
        (rule) =>
          rule.selectors.includes(
            ".composer .chat-model__value--readonly:not(.chat-model__value--compact)",
          ) &&
          rule.parent?.type === "atrule" &&
          /max-width:\s*560px/.test(rule.parent.params),
      ),
    );
    expect(folded.get("width")).toBe("var(--h-ctl-md)");
    expect(folded.get("padding-inline")).toBe("0");
    const single = declarationsOf(
      ruleFor(
        (rule) =>
          rule.selectors.includes(
            ".chat--single .composer .chat-model__value--readonly:not(.chat-model__value--compact)",
          ) &&
          rule.parent?.type === "atrule" &&
          /max-width:\s*560px/.test(rule.parent.params),
      ),
    );
    expect(single.get("width")).toBe("var(--h-ctl-lg)");
    const icon = declarationsOf(
      ruleFor(
        (rule) =>
          rule.selectors.some(
            (selector) =>
              normalize(selector) ===
              normalize(
                ".composer .chat-model__value--readonly:not(.chat-model__value--compact) .chat-model__value-readonly-icon",
              ),
          ) &&
          rule.parent?.type === "atrule" &&
          /max-width:\s*560px/.test(rule.parent.params),
      ),
    );
    expect(icon.get("display")).toBe("block");
    expect(icon.get("width")).toBe("18px");
    expect(icon.get("height")).toBe("18px");
    const hidden = rulesWhere(
      (rule) =>
        rule.parent?.type === "atrule" &&
        /max-width:\s*560px/.test(rule.parent.params) &&
        declarationsOf(rule).get("display") === "none" &&
        rule.selectors.some((selector) =>
          normalize(selector).startsWith(
            ".composer .chat-model__value--readonly:not(.chat-model__value--compact) .chat-model__value-",
          ),
        ),
    );
    expect(hidden.flatMap((rule) => rule.selectors.map(normalize)).sort()).toEqual([
      ".composer .chat-model__value--readonly:not(.chat-model__value--compact) .chat-model__mark",
      ".composer .chat-model__value--readonly:not(.chat-model__value--compact) .chat-model__value-text",
    ]);
    // Desktop still hides the fold icon and shows the text capsule.
    expect(
      declarationsOf(
        ruleFor((rule) => rule.selectors.includes(".chat-model__value-readonly-icon")),
      ).get("display"),
    ).toBe("none");
  });

  it("keeps a single Chat's compact read-only Model value a round 44px", () => {
    const compact = declarationsOf(
      ruleFor((rule) => rule.selectors.includes(".chat--single .chat-model__value--compact")),
    );
    expect(compact.get("width")).toBe("var(--h-ctl-lg)");
    expect(compact.get("height")).toBe("var(--h-ctl-lg)");
    const base = declarationsOf(
      ruleFor((rule) => rule.selectors.includes(".chat-model__value--compact")),
    );
    expect(base.get("width")).toBe("var(--h-ctl-md)");
    expect(base.get("height")).toBe("var(--h-ctl-md)");
  });

  it("lets the composer pill own the focus ring instead of stacking a second one", () => {
    const input = declarationsOf(
      ruleFor((rule) => rule.selectors.includes(".composer:focus-within .composer__input")),
    );
    // The pill draws --elev-composer-focus; the bare textarea suppresses both
    // the browser outline and the shared focus-visible ring.
    expect(input.get("outline")).toBe("none");
    expect(input.get("box-shadow")).toBe("none");
  });

  it("centres the narrow quiet identity through the grid without a sideways shift", () => {
    // The phone quiet header centres the identity pill with equal flexible
    // side columns. A translateX offset on the pill would move the Bot's name
    // off the screen's centre line (smoke-browser checks the name's centre
    // within 1px of the viewport centre).
    const shifted = rulesWhere(
      (rule) =>
        rule.selectors.some((selector) =>
          selector.includes(".chat__head--quiet .chat__identity"),
        ) && declarationsOf(rule).has("transform"),
    );
    expect(shifted, "the quiet identity is centred by its grid, not a transform").toEqual([]);
  });

  it("lifts the narrow identity pill with the shared elevation and a forced-colors edge", () => {
    const identity = declarationsOf(
      ruleFor(
        (candidate) =>
          candidate.selectors.includes(".chat__identity") &&
          candidate.parent?.type === "atrule" &&
          /max-width:\s*900px/.test(candidate.parent.params) &&
          declarationsOf(candidate).has("box-shadow"),
      ),
    );
    expect(identity.get("border")).toBe("0");
    expect(identity.get("box-shadow")).toBe("var(--elev-composer)");
    // A shadow is stripped in Windows High Contrast, so the narrow floating
    // pill still needs an outline to keep its control edge visible there.
    const forced = declarationsOf(
      ruleFor(
        (candidate) =>
          candidate.selectors.includes(".chat__identity") &&
          candidate.parent?.type === "atrule" &&
          /forced-colors:\s*active/.test(candidate.parent.params) &&
          /max-width:\s*900px/.test(candidate.parent.params),
      ),
    );
    expect(forced.get("outline")).toBe("1px solid CanvasText");
  });

  it("leaves the composer hint's hidden shape to the shared .sr-only class", () => {
    const rules = rulesWhere((rule) =>
      rule.selectors.some((selector) => selector.includes(".composer__hint")),
    );
    // The hint used to redeclare the visually hidden properties locally; the
    // shared .sr-only class now owns them for every such element.
    expect(rules.flatMap((rule) => [...declarationsOf(rule).keys()])).toEqual([]);
  });

  it("sizes only the single-chat composer above the shared pill and token", () => {
    // Measured in Chromium: the pill was 44/48 with 36/40 inner controls; the
    // 48/52 single-line target belongs to a single Chat only, so a Group and a
    // Thread keep the base scale and the global --h-composer token is never
    // redefined here.
    const pillRules = rulesWhere(
      (rule) =>
        rule.selectors.some((selector) => selector.endsWith(".composer__pill")) &&
        declarationsOf(rule).has("min-height"),
    );
    const basePill = pillRules.find((rule) =>
      rule.selectors.every((selector) => !selector.includes(".chat--single")),
    );
    const singlePill = pillRules.find((rule) =>
      rule.selectors.some((selector) => selector.includes(".chat--single")),
    );
    if (!basePill || !singlePill) throw new Error("missing composer pill height rules");
    expect(declarationsOf(basePill).get("min-height")).toBe("var(--h-composer)");
    expect(declarationsOf(singlePill).get("min-height")).toBe(
      "calc(var(--h-composer) + var(--sp-1))",
    );
    expect(singlePill.selectors).toEqual([".chat--single .composer__pill"]);
    expect(rulesWhere((rule) => [...declarationsOf(rule).keys()].includes("--h-composer"))).toEqual(
      [],
    );
  });
});
