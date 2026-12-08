// The shared style primitives: the two content measures, the neutral link, the
// icon-only control, the FilterChip's selected state, the Badge geometry, the
// status dots, the Bot rule chips, and the TabPill. These values are the base
// every surface reuses, so a quiet change to one fails a fast test. jsdom has
// no layout, so the stylesheet itself is what this test can check.
import type { Rule } from "postcss";
import { describe, expect, it } from "vitest";

import { declValue, findRules, mediaQueries, readAllSheets } from "@/test/cssAudit";

const sheets = readAllSheets();
const allCss = sheets.map((sheet) => sheet.css).join("\n");

function css(path: string): string {
  const sheet = sheets.find((candidate) => candidate.path === path);
  if (!sheet) throw new Error(`no ${path}`);
  return sheet.css;
}

function exactRule(found: Rule[], selector: string): Rule {
  const expected = selector.trim().replace(/\s+/g, " ");
  const rule = found.find(
    (candidate) => candidate.selector.trim().replace(/\s+/g, " ") === expected,
  );
  if (!rule) throw new Error(`no ${selector} rule`);
  return rule;
}

function rule(path: string | undefined, selector: string): Rule {
  const found = findRules(selector, { path }).filter(
    (candidate) => mediaQueries(candidate).length === 0,
  );
  return exactRule(found, selector);
}

function sharedRule(path: string | undefined, selector: string): Rule {
  const found = findRules(selector, { path }).filter(
    (candidate) => mediaQueries(candidate).length === 0,
  );
  if (!found[0]) throw new Error(`no ${selector} rule`);
  return found[0];
}

function declaration(rule: Rule, property: string): string {
  const value = declValue(rule, property);
  if (value === undefined) throw new Error(`no ${property} declaration`);
  return value;
}

function media(path: string | undefined, query: string, selector: string): Rule {
  const found = findRules(selector, { path, media: query });
  return exactRule(found, selector);
}

function sourceLine(rule: Rule): number {
  const line = rule.source?.start?.line;
  if (line === undefined) throw new Error("the rule has no source line");
  return line;
}

const styles: string | undefined = undefined;
const groupBoard = "shared/ui/GroupBoard/GroupBoard.css";
const taskList = "shared/ui/TaskList/TaskList.css";
const taskCard = "shared/ui/TaskCard/TaskCard.css";
const standing = "pages/chat/ui/BotStandingWork.css";
const PHONE = "(max-width: 900px)";

describe("the shared primitives", () => {
  it("states the two content measures and the page gutter once", () => {
    const root = rule(styles, ":root");
    expect(declaration(root, "--measure-read")).toBe("720px");
    expect(declaration(root, "--measure-wide")).toBe("960px");
    expect(declaration(root, "--gutter-page")).toBe("24px");
    // The phone tightens the gutter; the measures themselves do not move.
    expect(declaration(media(styles, PHONE, ":root"), "--gutter-page")).toBe("14px");
  });

  it("keeps a link neutral and underlined instead of the browser's blue", () => {
    const link = rule(styles, "a");
    expect(declaration(link, "color")).toBe("inherit");
    expect(declaration(link, "text-decoration-color")).toBe("var(--line-strong)");
    expect(declaration(link, "text-underline-offset")).toBe("3px");
  });

  it("draws the icon-only control as one square, not a tall rectangle", () => {
    const button = rule(styles, ".btn--icon-only");
    expect(declaration(button, "width")).toBe("var(--h-ctl-sm)");
    expect(declaration(button, "height")).toBe("var(--h-ctl-sm)");
    expect(declaration(button, "min-height")).toBe("var(--h-ctl-sm)");
    const phone = media(styles, PHONE, ".btn--icon-only");
    expect(declaration(phone, "min-width")).toBe("40px");
    expect(declaration(phone, "min-height")).toBe("40px");
  });

  it("gives every FilterChip the same selected state", () => {
    const chip = rule(styles, ".chip--button");
    expect(declaration(chip, "min-height")).toBe("var(--h-ctl-sm)");
    const selected = sharedRule(styles, ".chip--button.is-active");
    expect(declaration(selected, "background")).toBe("var(--accent-soft)");
    expect(declaration(selected, "border-color")).toBe("var(--line-strong)");
    expect(declaration(selected, "color")).toBe("var(--ink)");
    expect(declaration(selected, "font-weight")).toBe("500");
    // The pressed form of a chip carries the same state.
    expect(findRules('.chip--button[aria-pressed="true"]').length).toBeGreaterThan(0);
    // The chosen rule follows hover, or the pointer that chose it would win.
    const hover = rule(styles, ".chip--button:hover");
    const chosen = sharedRule(styles, ".chip--button.is-active");
    expect(sourceLine(hover)).toBeLessThan(sourceLine(chosen));
    // U1 removed the plugin page's local override; the library and Bot panel
    // tabs keep their own pill rule until their own slices migrate them.
    expect(allCss).not.toContain(".plugin-filters .chip--button.is-active");
    expect(allCss).not.toMatch(/\.bot-library__filter\s*\{/);
    // A phone chip keeps its finger target.
    expect(declaration(media(styles, PHONE, ".chip--button"), "min-height")).toBe(
      "var(--h-ctl-md)",
    );
  });

  it("draws a Badge at the shared 24px step", () => {
    const badge = sharedRule(styles, ".badge");
    expect(declaration(badge, "height")).toBe("var(--h-badge)");
    expect(declaration(badge, "padding")).toBe("0 8px");
    expect(declaration(badge, "border-radius")).toBe("var(--r-pill)");
    expect(declaration(badge, "font-size")).toBe("var(--text-sm)");
    // A Badge in a vertical flex or grid container keeps its own width instead
    // of stretching to the column.
    expect(declaration(badge, "width")).toBe("fit-content");
    expect(declaration(badge, "max-width")).toBe("100%");
  });

  it("sizes the three dialog measures once, with no surface override", () => {
    // Share is the medium measure and Delete the compact one; no page class
    // may pin its own width over the shell's step.
    expect(declaration(rule(styles, ".dialog--sm"), "width")).toBe("min(100%, 440px)");
    expect(declaration(rule(styles, ".dialog--md"), "width")).toBe("min(100%, 520px)");
    expect(declaration(rule(styles, ".dialog--lg"), "width")).toBe("min(100%, 1000px)");
    expect(findRules(".dialog.page-share", { path: styles })).toEqual([]);
    expect(findRules(".dialog.page-viewer__confirm", { path: styles })).toEqual([]);
  });

  it("sizes the page Back and dialog Close from the one 32px control step", () => {
    // The desktop square the two heads share; the phone's floating 44px circle
    // lives in the single narrow-viewport band and is pinned by mobileStyle.
    for (const selector of [".page__back", ".dialog__close"]) {
      const control = rule(styles, selector);
      expect(declaration(control, "width"), `${selector} width`).toBe("var(--h-ctl-sm)");
      expect(declaration(control, "height"), `${selector} height`).toBe("var(--h-ctl-sm)");
      expect(declaration(control, "border-radius"), `${selector} corner`).toBe("var(--r-sm)");
    }
  });

  it("sizes every status pill from the Badge primitive, never privately", () => {
    // The component sheets keep their own colour and placement rules, but the
    // 24px height is the Badge's alone now.
    for (const [path, selector] of [
      [taskCard, ".task-card__state"],
      [standing, ".standing-work__status"],
      [styles, ".host__badge"],
    ] as const) {
      const local = findRules(selector, { path })[0];
      if (!local) throw new Error(`no ${selector}`);
      expect(declValue(local, "height"), selector).toBeUndefined();
      expect(declValue(local, "min-height"), selector).toBeUndefined();
    }
    expect(declaration(sharedRule(styles, ".badge"), "height")).toBe("var(--h-badge)");
  });

  it("tells connected and attention apart", () => {
    // Connected spends the success mark; attention keeps the ink audience and
    // an outline of its own, so the two never read as the same chip.
    expect(declaration(rule(styles, ".state--done .dot"), "background")).toBe("var(--success)");
    const done = rule(styles, ".state--done");
    expect(declaration(done, "border")).toBe("1px solid var(--line-strong)");
    const attention = rule(styles, ".state--attention");
    expect(declaration(attention, "background")).toBe("var(--attention-soft)");
    expect(declaration(attention, "border")).toBe("1px solid var(--attention-line)");
  });

  it("distinguishes an automatic allow from a rule that asks", () => {
    const allow = rule(styles, ".chip--allow");
    expect(declaration(allow, "background")).toBe("var(--accent-soft)");
    expect(declaration(allow, "color")).toBe("var(--ink)");
    const ask = rule(styles, ".chip--ask");
    expect(declaration(ask, "background")).toBe("transparent");
    expect(declaration(ask, "color")).toBe("var(--ink-2)");
  });

  it("keeps one TabPill geometry and flips its count on the chosen pill", () => {
    const pill = rule(styles, ".tab-pill");
    expect(declaration(pill, "min-height")).toBe("var(--h-tab)");
    expect(declaration(pill, "padding")).toBe("0 var(--sp-3)");
    expect(declaration(pill, "border-radius")).toBe("var(--r-sm)");
    expect(declaration(pill, "font-size")).toBe("var(--text-md)");
    expect(declaration(pill, "font-weight")).toBe("500");
    expect(declaration(sharedRule(styles, ".tab-pill.is-active"), "background")).toBe(
      "var(--accent-soft)",
    );
    expect(declaration(sharedRule(styles, ".tab-pill.is-active .chip__count"), "background")).toBe(
      "var(--raised)",
    );
    expect(declaration(media(styles, PHONE, ".tab-pill"), "min-height")).toBe("var(--h-ctl-md)");
  });

  it("aligns the in-chat banner and the shared list columns", () => {
    expect(declaration(rule(styles, ".banner--inchat"), "width")).toBe(
      "min(100% - 2 * var(--gutter-page), var(--measure-read))",
    );
    expect(declaration(rule(groupBoard, ".group-board__head"), "width")).toBe(
      "min(100%, var(--measure-read))",
    );
    expect(declaration(rule(groupBoard, ".group-board__empty"), "width")).toBe(
      "min(100%, var(--measure-read))",
    );
    expect(css(groupBoard)).not.toContain("760px");
    expect(declaration(rule(taskList, ".task-list"), "width")).toBe(
      "min(100%, var(--measure-read))",
    );
    expect(css(taskList)).not.toContain("760px");
  });
});
