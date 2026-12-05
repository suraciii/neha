// The roster's stylesheet contract: the geometry the reference fixes (the
// two-line row, the 32px picture, the soft selected pill with no dividers, the
// search field pill and the quiet foot) is stated here so a quiet change to a
// number fails a fast test. The values are measured live in a browser as well;
// jsdom has no layout, so the stylesheet itself is what this test can check.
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
  const pattern = new RegExp(`(?:^|\\n)${escaped} \\{`, "g");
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
  const start = css.indexOf(`${selector} {`);
  if (start < 0) throw new Error(`no ${selector} rule`);
  const open = css.indexOf("{", start);
  const close = css.indexOf("}", open);
  return css.slice(open + 1, close);
}

function declaration(body: string, property: string): string {
  const match = body.match(new RegExp(`(?:^|;|\\s)${property}:\\s*([^;]+);`));
  if (!match?.[1]) throw new Error(`no ${property} declaration`);
  return match[1].trim();
}

const styles = read("src", "app", "styles.css");
const avatar = read("src", "shared", "ui", "BotAvatar", "BotAvatar.css");

describe("the roster", () => {
  it("draws a Bot row as two lines with the reference's compact height", () => {
    const row = rule(styles, ".roster__row");
    expect(declaration(row, "min-height")).toBe("48px");
    expect(declaration(row, "padding")).toBe("6px 10px");
    expect(declaration(row, "border-radius")).toBe("var(--r-md)");
    // The row is a soft pill, not a bordered or divided line. The one-line
    // anatomy itself is behaviour, so App.roster asserts it against the DOM.
    expect(row).not.toMatch(/(?:^|;)\s*border(?:-(?:top|bottom|left|right))?:/);
  });

  it("draws the selected row as a soft filled pill and the hover as a lift", () => {
    expect(declaration(rule(styles, ".roster__row.is-active"), "background")).toBe(
      "var(--accent-soft)",
    );
    expect(declaration(rule(styles, ".roster__row:hover"), "background")).toBe(
      "var(--ink-hover-soft)",
    );
  });

  it("carries the picture at the roster size", () => {
    // The row's picture takes the component's medium default (App.roster asserts
    // the row's mark), so this checks the size that default names.
    expect(declaration(rule(avatar, ".bav--md"), "--bav-size")).toBe("32px");
    // The extracted desktop still is inline SVG, not a muted initial or a photo.
    expect(declaration(rule(avatar, ".bav-c--blue"), "--bav-fill")).toBe("var(--bav-c-blue)");
    expect(declaration(rule(avatar, ".bav__art > svg"), "width")).toBe("100%");
  });

  it("sets name, preview, and time on the reference's steps", () => {
    const name = rule(styles, ".roster__name");
    expect(declaration(name, "font-size")).toBe("var(--text-md)");
    expect(declaration(name, "font-weight")).toBe("500");
    expect(declaration(name, "color")).toBe("var(--ink)");

    const time = rule(styles, ".roster__time");
    expect(declaration(time, "color")).toBe("var(--ink-4)");
    expect(declaration(time, "font-size")).toBe("var(--text-sm)");
    expect(declaration(time, "margin-left")).toBe("auto");

    const preview = rule(styles, ".roster__preview");
    expect(declaration(preview, "color")).toBe("var(--ink-3)");
    expect(declaration(sharedRule(styles, ".roster__preview"), "font-size")).toBe("var(--text-sm)");
  });

  it("names a shared Bot's owner beside its name without widening the row", () => {
    // A Bot the reader does not own carries its owner's name as a badge. The
    // badge takes no room the name could use, and elides on its own.
    const badge = rule(styles, ".roster__badge");
    expect(declaration(badge, "flex")).toBe("none");
    expect(declaration(badge, "max-width")).toBe("45%");
    expect(declaration(badge, "overflow")).toBe("hidden");
    expect(declaration(badge, "text-overflow")).toBe("ellipsis");
    expect(declaration(badge, "white-space")).toBe("nowrap");
  });

  it("draws the search entry as a field pill", () => {
    const search = rule(styles, ".roster__search");
    expect(declaration(search, "height")).toBe("34px");
    expect(declaration(search, "border-radius")).toBe("var(--r-sm)");
    expect(declaration(search, "background")).toBe("var(--sunken)");
    expect(declaration(search, "font-size")).toBe("var(--text-md)");
  });

  it("gives the roster no dividers and one quiet foot", () => {
    // The reference divides no part of the sidebar with a rule.
    expect(rule(styles, ".roster__foot")).not.toMatch(
      /(?:^|;)\s*border(?:-(?:top|bottom|left|right))?:/,
    );
    expect(declaration(rule(styles, ".roster__plugins"), "width")).toBe("100%");
    expect(declaration(rule(styles, ".roster__plugins"), "color")).toBe("var(--ink-2)");
  });

  it("leaves language and device push controls out of the roster", () => {
    expect(styles).not.toContain(".locale-switch--head");
    expect(styles).not.toContain(".locale-switch--foot");
    expect(styles).not.toContain(".roster__quiet");
    expect(styles).not.toContain(".notify__panel");
  });
});

describe("the roster's Groups heading", () => {
  it("sets the list apart with quiet text and no divider", () => {
    const heading = rule(styles, ".roster__group-heading");
    expect(declaration(heading, "color")).toBe("var(--ink-4)");
    expect(declaration(heading, "font-size")).toBe("var(--text-sm)");
    expect(heading).not.toMatch(/(?:^|;)\s*border/);
  });
});
