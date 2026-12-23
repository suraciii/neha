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
  it("keeps the phone Group header on one row with a readable name and no description", () => {
    const phoneRules = rulesWhere(
      (rule) => rule.parent?.type === "atrule" && /max-width:\s*560px/.test(rule.parent.params),
    );
    const head = phoneRules.find((rule) => rule.selectors.includes(".chat__head"));
    if (!head) throw new Error("missing phone header rule");
    expect(declarationsOf(head).get("flex-wrap")).toBe("nowrap");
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

  it("places the queued hint above an expanded Activity panel in the live jobline", () => {
    // The hint spans the full row under the summary; the panel starts one row
    // below it, so opening the details never pushes the hint to the bottom or
    // squeezes it into the trailing Stop tracks.
    const hint = declarationsOf(
      ruleFor((rule) =>
        rule.selectors.some(
          (selector) =>
            normalize(selector) ===
            normalize(".chat__jobline--activity > .activity > .activity__queue-hint"),
        ),
      ),
    );
    expect(hint.get("grid-column")).toBe("1 / -1");
    expect(hint.get("grid-row")).toBe("2");
    const panel = declarationsOf(
      ruleFor((rule) =>
        rule.selectors.some(
          (selector) =>
            normalize(selector) ===
            normalize(".chat__jobline--activity > .activity > .activity__panel"),
        ),
      ),
    );
    expect(panel.get("grid-column")).toBe("1 / -1");
    expect(panel.get("grid-row")).toBe("3");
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

  it("centres a single Chat's identity with equal grid sides and no sideways shift", () => {
    // The name must be allowed to shrink between symmetric action tracks.
    const head = declarationsOf(
      ruleFor(
        (rule) =>
          rule.selectors.includes(".chat--single .chat__head") &&
          declarationsOf(rule).get("display") === "grid",
      ),
    );
    expect(head.get("grid-template-columns")).toBe(
      "var(--chat-side-track) minmax(0, auto) var(--chat-side-track)",
    );
    // A wait, off-screen audio and More together must not consume both
    // sides of a 320px Chat. Bound the controls by the column, not the window.
    const end = declarationsOf(
      ruleFor((rule) => rule.selectors.includes(".chat--single .chat__head-end")),
    );
    expect(head.get("container-type")).toBe("inline-size");
    expect(end.get("max-width")).toMatch(/50cqi - /);
    expect(end.get("flex-wrap")).toBe("wrap");
    const shifted = rulesWhere(
      (rule) =>
        rule.selectors.some((selector) => selector.includes(".chat--single .chat__identity")) &&
        declarationsOf(rule).has("transform"),
    );
    expect(shifted, "the identity is centred by its grid, not a transform").toEqual([]);
  });

  it("draws the single Chat desktop name as a capsule around the 28px picture", () => {
    const name = declarationsOf(
      ruleFor(
        (rule) =>
          rule.selectors.includes(".chat--single .chat__name") &&
          rule.parent?.type === "atrule" &&
          /width > 900px/.test(rule.parent.params) &&
          declarationsOf(rule).has("min-height"),
      ),
    );
    expect(name.get("min-height")).toBe("var(--h-ctl-md)");
    expect(name.get("border")).toBe("1px solid var(--line)");
    expect(name.get("border-radius")).toBe("var(--r-pill)");
    const avatar = declarationsOf(
      ruleFor(
        (rule) =>
          rule.selectors.includes(".chat--single .chat__avatar .bav") &&
          rule.parent?.type === "atrule" &&
          /width > 900px/.test(rule.parent.params),
      ),
    );
    expect(avatar.get("--bav-size")).toBe("28px");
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
});
