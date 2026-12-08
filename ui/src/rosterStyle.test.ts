// The roster's stylesheet contract: the geometry the reference fixes (the
// two-line row, the 32px picture, the soft selected pill with no dividers, the
// search field pill and the quiet foot) is stated here so a quiet change to a
// number fails a fast test. The values are measured live in a browser as well;
// jsdom has no layout, so the stylesheet itself is what this test can check.
import type { Rule } from "postcss";
import { describe, expect, it } from "vitest";

import { declarations, declValue, findRules, readAllSheets } from "@/test/cssAudit";

const sheets = readAllSheets();

function css(path: string): string {
  const sheet = sheets.find((candidate) => candidate.path === path);
  if (!sheet) throw new Error(`no ${path}`);
  return sheet.css;
}

function exactRule(found: Rule[], selector: string): Rule {
  const rule = found.find((candidate) => candidate.selector.trim() === selector);
  if (!rule) throw new Error(`no ${selector} rule`);
  return rule;
}

function rule(path: string, selector: string): Rule {
  return exactRule(findRules(selector, { path }), selector);
}

function sharedRule(path: string, selector: string): Rule {
  const found = findRules(selector, { path });
  if (!found[0]) throw new Error(`no ${selector} rule`);
  return found[0];
}

function declaration(rule: Rule, property: string): string {
  const value = declValue(rule, property);
  if (value === undefined) throw new Error(`no ${property} declaration`);
  return value;
}

function body(rule: Rule): string {
  return declarations(rule)
    .map((node) => node.toString())
    .join(";");
}

const styles = "app/shell/Roster.css";
const avatar = "shared/ui/BotAvatar/BotAvatar.css";
const primitives = "shared/styles/primitives.css";

describe("the roster", () => {
  it("draws a Bot row as two lines with the reference's compact height", () => {
    const row = rule(styles, ".roster__row");
    expect(declaration(row, "min-height")).toBe("48px");
    expect(declaration(row, "padding")).toBe("6px 10px");
    expect(declaration(row, "border-radius")).toBe("var(--r-md)");
    // The row is a soft pill, not a bordered or divided line. The one-line
    // anatomy itself is behaviour, so App.roster asserts it against the DOM.
    expect(body(row)).not.toMatch(/(?:^|;)\s*border(?:-(?:top|bottom|left|right))?:/);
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

  it("draws the state dot's 2px cutout ring in the surface under the picture", () => {
    // The ring is the surface the picture stands on, so a light die never
    // swallows the dot; the selected row spends its own soft fill.
    expect(declaration(rule(avatar, ".bav__dot"), "box-shadow")).toBe(
      "0 0 0 2px var(--dot-cutout, var(--sidebar))",
    );
    expect(declaration(rule(avatar, ".bav"), "--dot-cutout")).toBe("var(--bav-ground)");
    expect(declaration(rule(styles, ".roster__row.is-active .bav"), "--dot-cutout")).toBe(
      "var(--accent-soft)",
    );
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
    expect(body(rule(styles, ".roster__foot"))).not.toMatch(
      /(?:^|;)\s*border(?:-(?:top|bottom|left|right))?:/,
    );
    expect(declaration(rule(styles, ".roster__plugins"), "width")).toBe("100%");
    expect(declaration(rule(styles, ".roster__plugins"), "color")).toBe("var(--ink-2)");
  });

  it("leaves language and device push controls out of the roster", () => {
    expect(css(styles)).not.toContain(".locale-switch--head");
    expect(css(styles)).not.toContain(".locale-switch--foot");
    expect(css(styles)).not.toContain(".roster__quiet");
    expect(css(styles)).not.toContain(".notify__panel");
  });

  it("keeps a visible, bordered … row action on a phone", () => {
    // The long press and the context menu are not discoverable on a touch
    // screen, so the phone row keeps the action in place.
    const action = rule(styles, ".roster__row-more--always");
    expect(declaration(action, "opacity")).toBe("1");
    expect(declaration(action, "pointer-events")).toBe("auto");
    expect(declaration(action, "border")).toBe("1px solid var(--line)");
    // The row keeps room for the action beside the time.
    expect(
      declaration(
        rule(styles, ".roster__item:has(> .roster__row-more--always) > .roster__row"),
        "padding-inline-end",
      ),
    ).toBe("56px");
  });
});

describe("the roster's Group pictures", () => {
  it("keeps one fixed composite tile on the Bot picture's axis", () => {
    const pictures = rule(primitives, ".member-pictures");
    expect(declaration(pictures, "--mp-size")).toBe("32px");
    expect(declaration(pictures, "width")).toBe("var(--mp-size)");
    expect(declaration(pictures, "height")).toBe("var(--mp-size)");
    // The Chat header's picture follows the 26px Bot picture it sits beside.
    expect(declaration(rule(primitives, ".member-pictures--sm"), "--mp-size")).toBe("26px");
  });

  it("sizes every tile child above the standalone Avatar and BotAvatar", () => {
    // A single class plus `> *` ties the Avatar's own class; the composite
    // names both classes so its 15px cell always wins.
    const tile = sharedRule(primitives, ".member-pictures.member-pictures--tiles > *");
    expect(declaration(tile, "width")).toBe("var(--mp-cell)");
    expect(declaration(tile, "height")).toBe("var(--mp-cell)");
    expect(
      declaration(sharedRule(primitives, ".member-pictures.member-pictures--single > *"), "width"),
    ).toBe("var(--mp-size)");
  });

  it("fills a 2x2 mosaic for three or four members", () => {
    // The mosaic and trio share one grid; findRules carries the grouped arm.
    const mosaic = findRules(".member-pictures--tiles", { path: primitives })[0];
    if (!mosaic) throw new Error("no .member-pictures--tiles rule");
    expect(declaration(mosaic, "grid-template-columns")).toBe("repeat(2, var(--mp-cell))");
    expect(declaration(mosaic, "grid-template-rows")).toBe("repeat(2, var(--mp-cell))");
    expect(declaration(mosaic, "gap")).toBe("var(--mp-gap)");
    // The third of three centres under the first two rather than leaving a
    // corner empty.
    expect(
      declaration(rule(primitives, ".member-pictures--trio > :nth-child(3)"), "grid-column"),
    ).toBe("1 / -1");
  });

  it("separates two members with the 2px surface cutout and clips a tile", () => {
    expect(declaration(rule(primitives, ".member-pictures--pair > *"), "box-shadow")).toBe(
      "0 0 0 2px var(--mp-ground)",
    );
    const tile = rule(primitives, ".member-pictures .bav");
    expect(declaration(tile, "overflow")).toBe("hidden");
    expect(declaration(tile, "border-radius")).toBe("50%");
  });

  it("shows an empty Group at the empty Chat's own picture size", () => {
    expect(declaration(rule(primitives, ".chat__empty-avatar .member-pictures"), "--mp-size")).toBe(
      "40px",
    );
    const phone = findRules(".chat__empty-avatar .member-pictures", {
      path: primitives,
      media: "(max-width: 900px)",
    })[0];
    if (!phone) throw new Error("no phone empty-Group rule");
    expect(declaration(phone, "--mp-size")).toBe("48px");
  });
});

describe("the roster's Groups heading", () => {
  it("sets the list apart with quiet text and no divider", () => {
    const heading = rule(styles, ".roster__group-heading");
    expect(declaration(heading, "color")).toBe("var(--ink-4)");
    expect(declaration(heading, "font-size")).toBe("var(--text-sm)");
    expect(body(heading)).not.toMatch(/(?:^|;)\s*border/);
  });
});
