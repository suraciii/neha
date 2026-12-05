// The shared style primitives: the two content measures, the neutral link, the
// icon-only control, the FilterChip's selected state, the Badge geometry, the
// status dots, the Bot rule chips, and the TabPill. These values are the base
// every surface reuses, so a quiet change to one fails a fast test. jsdom has
// no layout, so the stylesheet itself is what this test can check.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

const ui = process.cwd();

function read(...parts: string[]): string {
  return readFileSync(resolve(ui, ...parts), "utf8");
}

// The declarations of one exact style rule. A selector may share a rule with
// another, so the match must stand alone: it starts its line and the line does
// not end in a comma.
function rule(css: string, selector: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const pattern = new RegExp(`(?:^|\\n)\\s*${escaped} \\{`, "g");
  for (let match = pattern.exec(css); match !== null; match = pattern.exec(css)) {
    let cursor = match.index - 1;
    while (cursor >= 0 && css[cursor] === "\n") cursor -= 1;
    if (css[cursor] === ",") continue;
    const open = css.indexOf("{", match.index);
    const close = css.indexOf("}", open);
    return css.slice(open + 1, close);
  }
  throw new Error(`no ${selector} rule`);
}

// The declarations of the first rule a selector appears in, including a rule
// it shares with another selector.
function sharedRule(css: string, selector: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const start = new RegExp(`(?:^|\\n)\\s*${escaped}(?=\\s*[,{])`).exec(css);
  if (start === null) throw new Error(`no ${selector} rule`);
  const open = css.indexOf("{", start.index);
  const close = css.indexOf("}", open);
  return css.slice(open + 1, close);
}

function declaration(body: string, property: string): string {
  const match = body.match(new RegExp(`(?:^|;|\\s)${property}:\\s*([^;]+);`));
  if (!match?.[1]) throw new Error(`no ${property} declaration`);
  return match[1].trim();
}

// The declarations of one rule inside the media block that holds it. A file
// may hold several blocks for one query, so each is tried in turn.
function media(css: string, query: string, selector: string, shared = false): string {
  let from = 0;
  while (true) {
    const start = css.indexOf(`@media ${query} {`, from);
    if (start < 0) throw new Error(`no ${query} media block holds ${selector}`);
    const open = css.indexOf("{", start);
    let depth = 1;
    let end = open + 1;
    while (depth > 0 && end < css.length) {
      if (css[end] === "{") depth += 1;
      if (css[end] === "}") depth -= 1;
      end += 1;
    }
    const block = css.slice(open, end);
    try {
      return shared ? sharedRule(block, selector) : rule(block, selector);
    } catch {
      from = end;
    }
  }
}

const styles = read("src", "app", "styles.css");
const groupBoard = read("src", "shared", "ui", "GroupBoard", "GroupBoard.css");
const taskList = read("src", "shared", "ui", "TaskList", "TaskList.css");
const taskCard = read("src", "shared", "ui", "TaskCard", "TaskCard.css");
const standing = read("src", "pages", "chat", "ui", "BotStandingWork.css");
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
    expect(declaration(button, "width")).toBe("36px");
    expect(declaration(button, "height")).toBe("36px");
    expect(declaration(button, "min-height")).toBe("36px");
    const phone = media(styles, PHONE, ".btn--icon-only");
    expect(declaration(phone, "min-width")).toBe("40px");
    expect(declaration(phone, "min-height")).toBe("40px");
  });

  it("gives every FilterChip the same selected state", () => {
    const chip = rule(styles, ".chip--button");
    expect(declaration(chip, "min-height")).toBe("32px");
    const chosen = sharedRule(styles, ".chip--button.is-active");
    expect(declaration(chosen, "background")).toBe("var(--accent-soft)");
    expect(declaration(chosen, "border-color")).toBe("var(--line-strong)");
    expect(declaration(chosen, "color")).toBe("var(--ink)");
    expect(declaration(chosen, "font-weight")).toBe("500");
    // The pressed form of a chip carries the same state.
    expect(styles).toContain('.chip--button[aria-pressed="true"]');
    // The chosen rule follows hover, or the pointer that chose it would win.
    expect(styles.indexOf(".chip--button:hover")).toBeGreaterThan(-1);
    expect(styles.indexOf(".chip--button.is-active,")).toBeGreaterThan(
      styles.indexOf(".chip--button:hover"),
    );
    // U1 removed the plugin page's local override; the library and Bot panel
    // tabs keep their own pill rule until their own slices migrate them.
    expect(styles).not.toContain(".plugin-filters .chip--button.is-active");
    expect(styles).not.toMatch(/\.bot-library__filter\s*\{/);
    // A phone chip keeps its finger target.
    expect(declaration(media(styles, PHONE, ".chip--button"), "min-height")).toBe("40px");
  });

  it("draws a Badge at the shared 24px step", () => {
    const badge = sharedRule(styles, ".badge");
    expect(declaration(badge, "height")).toBe("24px");
    expect(declaration(badge, "padding")).toBe("0 8px");
    expect(declaration(badge, "border-radius")).toBe("999px");
    expect(declaration(badge, "font-size")).toBe("var(--text-sm)");
  });

  it("keeps the status pills that live with their component at 24px too", () => {
    const state = rule(taskCard, ".task-card__state");
    expect(declaration(state, "height")).toBe("24px");
    expect(declaration(state, "padding")).toBe("0 8px");
    const status = sharedRule(standing, ".standing-work__status");
    expect(declaration(status, "height")).toBe("24px");
    expect(declaration(status, "padding")).toBe("0 8px");
    const host = rule(styles, ".host__badge");
    expect(declaration(host, "height")).toBe("24px");
    expect(declaration(host, "padding")).toBe("0 var(--sp-2)");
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
    expect(declaration(pill, "min-height")).toBe("34px");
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
    expect(declaration(media(styles, PHONE, ".tab-pill"), "min-height")).toBe("40px");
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
    expect(groupBoard).not.toContain("760px");
    expect(declaration(rule(taskList, ".task-list"), "width")).toBe(
      "min(100%, var(--measure-read))",
    );
    expect(taskList).not.toContain("760px");
  });
});
