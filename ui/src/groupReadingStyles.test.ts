import postcss from "postcss";
import { describe, expect, it } from "vitest";
import { readAllSheets, type Sheet } from "@/test/cssAudit";

const sheets = readAllSheets();

function sheet(pathSuffix: string): Sheet {
  const found = sheets.find((entry) => entry.path.endsWith(pathSuffix));
  if (!found) throw new Error(`missing stylesheet ${pathSuffix}`);
  return found;
}

function normalize(value: string): string {
  return value.trim().replace(/\s+/g, " ");
}

function selectorsOf(rule: postcss.Rule): string[] {
  return postcss.list.comma(rule.selector).map(normalize);
}

function declarations(rule: postcss.Rule, prop: string): string[] {
  return (rule.nodes ?? [])
    .filter((node): node is postcss.Declaration => node.type === "decl" && node.prop === prop)
    .map((node) => normalize(node.value));
}

function rulesIn(root: postcss.Root | postcss.AtRule): postcss.Rule[] {
  const rules: postcss.Rule[] = [];
  root.walkRules((rule) => {
    rules.push(rule);
  });
  return rules;
}

function insideAtRule(rule: postcss.Rule, atRule: postcss.AtRule | undefined): boolean {
  if (atRule === undefined) return false;
  let parent: postcss.Node | undefined = rule.parent;
  while (parent !== undefined) {
    if (parent === atRule) return true;
    parent = parent.parent;
  }
  return false;
}

function addValue(map: Map<string, Set<string>>, selector: string, value: string): void {
  const existing = map.get(selector) ?? new Set<string>();
  existing.add(value);
  map.set(selector, existing);
}

describe("Group Threads and Board follow-up styles", () => {
  it("keeps every round() line-height fallback on the same line-height token", () => {
    for (const pathSuffix of [
      "pages/chat/ui/GroupThreads.css",
      "widgets/task-lanes/ui/BoardLanes.css",
    ]) {
      const current = sheet(pathSuffix);
      let fallbackAtRule: postcss.AtRule | undefined;
      current.root.walkAtRules("supports", (atRule) => {
        if (normalize(atRule.params) === "not (line-height: round(nearest, 1em, 1px))") {
          fallbackAtRule = atRule;
        }
      });
      expect(fallbackAtRule, `${pathSuffix} @supports fallback`).toBeTruthy();

      const expected = new Map<string, Set<string>>();
      const fallback = new Map<string, Set<string>>();
      current.root.walkRules((rule) => {
        if (insideAtRule(rule, fallbackAtRule)) {
          for (const selector of selectorsOf(rule)) {
            for (const value of declarations(rule, "line-height")) {
              addValue(fallback, selector, value);
            }
          }
          return;
        }
        for (const value of declarations(rule, "line-height")) {
          const match = value.match(
            /^round\(nearest, 1em \* (var\(--lh-[a-z]+\)), var\(--sp-1\)\)$/,
          );
          if (match?.[1] === undefined) continue;
          for (const selector of selectorsOf(rule)) addValue(expected, selector, match[1]);
        }
      });

      expect(expected.size, `${pathSuffix} round() selectors`).toBeGreaterThan(0);
      for (const [selector, lineHeights] of expected) {
        expect(fallback.get(selector), `${pathSuffix} fallback for ${selector}`).toEqual(
          lineHeights,
        );
      }
    }
  });

  it("shares one gutter-page axis between the narrow Canceled summary and its cards", () => {
    const board = sheet("widgets/task-lanes/ui/BoardLanes.css");
    const containers: postcss.AtRule[] = [];
    board.root.walkAtRules("container", (atRule) => {
      if (normalize(atRule.params).includes("width < 880px")) containers.push(atRule);
    });
    expect(containers.length).toBeGreaterThan(0);
    const rules = containers.flatMap((container) => rulesIn(container));
    const find = (selector: string) =>
      rules.filter((rule) => selectorsOf(rule).includes(normalize(selector)));

    const canceled = find(".board-lanes--group-reading .board-lanes__canceled");
    expect(canceled.flatMap((rule) => declarations(rule, "padding"))).toEqual(["0"]);

    const summary = find(".board-lanes--group-reading .board-lanes__canceled > summary");
    expect(summary.flatMap((rule) => declarations(rule, "padding"))).toEqual([
      "0 var(--gutter-page)",
    ]);

    for (const selector of [
      '.board-lanes--group-reading .board-lanes__lane[data-lane="done"] .board-lanes__card',
      ".board-lanes--group-reading .board-lanes__canceled .board-lanes__card",
    ]) {
      const card = rules.filter((rule) => selectorsOf(rule).includes(normalize(selector)));
      expect(card.flatMap((rule) => declarations(rule, "width"))).toEqual([
        "calc(100% - 2 * var(--gutter-page))",
      ]);
      expect(card.flatMap((rule) => declarations(rule, "margin-inline"))).toEqual([
        "var(--gutter-page)",
      ]);
    }

    const divider = find(
      ".board-lanes--group-reading .board-lanes__canceled .board-lanes__stack > li + li::before",
    );
    expect(divider.flatMap((rule) => declarations(rule, "left"))).toEqual(["var(--gutter-page)"]);
    expect(divider.flatMap((rule) => declarations(rule, "right"))).toEqual(["var(--gutter-page)"]);
  });

  it("styles the Waiting dot outside the Board subtree so the portaled menu draws it", () => {
    const board = sheet("widgets/task-lanes/ui/BoardLanes.css");
    const rules = rulesIn(board.root);
    const backgrounds = (selector: string) =>
      rules
        .filter((rule) => selectorsOf(rule).includes(normalize(selector)))
        .flatMap((rule) => declarations(rule, "background"));

    expect(backgrounds(".board-lanes__dot")).toContain("var(--ink)");
    expect(backgrounds(".board-lanes__dot--waiting")).toContain("var(--warning-bar)");
    expect(backgrounds(".board-lanes__dot")).toContain("CanvasText");
    expect(backgrounds(".board-lanes__dot--waiting")).toContain("Highlight");
    expect(
      rules.some(
        (rule) =>
          selectorsOf(rule).includes(".board-lanes__dot") &&
          declarations(rule, "width").includes("var(--sp-2)") &&
          declarations(rule, "height").includes("var(--sp-2)"),
      ),
    ).toBe(true);
  });

  it("merges the shared done and canceled Group Board styles while keeping their differences", () => {
    const board = sheet("widgets/task-lanes/ui/BoardLanes.css");
    const rules = rulesIn(board.root);
    const done = (part: string) =>
      normalize(`.board-lanes--group-reading .board-lanes__lane[data-lane="done"] ${part}`);
    const canceled = (part: string) =>
      normalize(`.board-lanes--group-reading .board-lanes__canceled ${part}`);
    const shared = (part: string) =>
      rules.some((rule) => {
        const selectors = selectorsOf(rule);
        return selectors.includes(done(part)) && selectors.includes(canceled(part));
      });

    for (const part of [
      ".board-lanes__stack",
      ".board-lanes__stack > li",
      ".board-lanes__stack > li + li::before",
      ".board-lanes__card",
      ".board-lanes__card-copy",
      ".board-lanes__card-name",
    ]) {
      expect(shared(part), `shared done/canceled rule for ${part}`).toBe(true);
    }

    const doneName = rules.filter((rule) =>
      selectorsOf(rule).includes(done(".board-lanes__card-name")),
    );
    expect(doneName.flatMap((rule) => declarations(rule, "white-space"))).toContain("normal");
    const canceledName = rules.filter((rule) =>
      selectorsOf(rule).includes(canceled(".board-lanes__card-name")),
    );
    expect(canceledName.flatMap((rule) => declarations(rule, "white-space"))).toContain("nowrap");
    expect(canceledName.flatMap((rule) => declarations(rule, "text-overflow"))).toContain(
      "ellipsis",
    );
    const doneStack = rules.filter((rule) =>
      selectorsOf(rule).includes(done(".board-lanes__stack")),
    );
    expect(doneStack.flatMap((rule) => declarations(rule, "margin-top"))).toContain(
      "var(--gap-cluster)",
    );
  });
});
