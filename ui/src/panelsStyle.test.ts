// The wide surfaces' stylesheet contract: the geometry the reference fixes for
// the Computer panel, the Bot's details panel, the Settings sheet, the search
// rows, the New Bot sheet, the account popover, and the App Card shell is
// stated here so a quiet change to a number fails a fast test. The values are
// measured live in a browser as well; jsdom has no layout, so the stylesheet
// itself is what this test can check.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import type { Rule } from "postcss";
import { describe, expect, it } from "vitest";

import { declarations, declValue, findRules, mediaQueries, readAllSheets } from "@/test/cssAudit";

const ui = process.cwd();

function read(...parts: string[]): string {
  return readFileSync(resolve(ui, ...parts), "utf8");
}

const sheets = readAllSheets();
const allCss = sheets.map((sheet) => sheet.css).join("\n");

// Style rules are read through the PostCSS AST.
function exactRule(found: Rule[], selector: string): Rule {
  const rule = found.find((candidate) => candidate.selector.trim() === selector);
  if (!rule) throw new Error(`no ${selector} rule`);
  return rule;
}

function rule(path: string | undefined, selector: string): Rule {
  // A phone-only rule may reuse a base selector; the base contract is the
  // unlayered-in-media one, so a media-scoped candidate never answers for it.
  const found = findRules(selector, { path }).filter(
    (candidate) => mediaQueries(candidate).length === 0,
  );
  return exactRule(found, selector);
}

function declaration(rule: Rule, property: string): string {
  const value = declValue(rule, property);
  if (value === undefined) throw new Error(`no ${property} declaration`);
  return value;
}

function media(path: string, query: string, selector: string): Rule {
  const found = findRules(selector, { path, media: query });
  return exactRule(found, selector);
}

function body(rule: Rule): string {
  return declarations(rule)
    .map((node) => node.toString())
    .join(";");
}

function sourceLine(rule: Rule): number {
  const line = rule.source?.start?.line;
  if (line === undefined) throw new Error("the rule has no source line");
  return line;
}

// A restyled rule carries tokens, never a literal colour: one rule list draws
// both themes.
function expectTokensOnly(rule: Rule, what: string) {
  expect(body(rule), `${what} carries no raw colour`).not.toMatch(/#[0-9a-f]{3,8}\b|rgba?\(/i);
}

const styles: string | undefined = undefined;
const computerCss = "pages/chat/ui/ComputerPanel.css";
const runCss = "pages/chat/ui/RunDetailsView.css";
const computer = read("src", "pages", "chat", "ui", "ComputerPanel.tsx");
const botPanel = read("src", "pages", "chat", "ui", "BotPanel.tsx");
const settings = read("src", "pages", "settings", "ui", "SettingsDialog.tsx");
const preferences = read("src", "pages", "settings", "ui", "settings", "PreferencesSection.tsx");
const computers = read("src", "pages", "settings", "ui", "settings", "ComputersSection.tsx");
const spaceComputers = read(
  "src",
  "pages",
  "settings",
  "ui",
  "settings",
  "SpaceComputersSection.tsx",
);
const authenticator = read("src", "shared", "account", "AccountAuthenticator.tsx");
const invitations = read("src", "pages", "settings", "ui", "settings", "InvitationsSection.tsx");
const inlineConfirm = read("src", "shared", "ui", "InlineConfirm", "InlineConfirm.tsx");
const search = read("src", "pages", "search", "ui", "SearchDialog.tsx");
const appCard = read("src", "pages", "chat", "ui", "AppCard.tsx");
const libraryCss = "pages/library/ui/LibraryPage.css";

describe("the Chat's Computer panel", () => {
  it("draws a compact head over the screen frame and its caption", () => {
    // The panel is the reference's right column: one 52px header aligned with
    // the Chat header, then the horizontal Computer card with a 16:10 thumb.
    expect(declaration(rule(computerCss, ".computer__head"), "min-height")).toBe(
      "var(--h-head-chat)",
    );
    const title = rule(computerCss, ".computer__title");
    expect(declaration(title, "font-size")).toBe("var(--text-sm)");
    expect(declaration(title, "font-weight")).toBe("500");
    expect(declaration(title, "color")).toBe("var(--ink-3)");

    // The preview card pairs a raised card with a 16:10 sunken thumbnail.
    const screen = rule(computerCss, ".computer__screen");
    expect(declaration(screen, "border-radius")).toBe("var(--r-lg)");
    expect(declaration(screen, "background")).toBe("var(--raised)");
    const thumb = rule(computerCss, ".computer__thumb");
    expect(declaration(thumb, "border-radius")).toBe("var(--r-sm)");
    expect(declaration(thumb, "background")).toBe("var(--sunken)");
    expect(declaration(thumb, "aspect-ratio")).toBe("16 / 10");

    // The honest caption under the card is start-aligned and balanced.
    const note = rule(computerCss, ".computer__note");
    expect(declaration(note, "text-align")).toBe("start");
    expect(declaration(note, "font-size")).toBe("var(--text-sm)");
    expect(declaration(note, "color")).toBe("var(--ink-4)");
  });

  it("draws quiet section labels over hairline rows on the body step", () => {
    const label = rule(computerCss, ".computer__section");
    expect(declaration(label, "font-size")).toBe("var(--text-sm)");
    expect(declaration(label, "font-weight")).toBe("500");
    expect(declaration(label, "color")).toBe("var(--ink-4)");

    // The facts are hairline rows, not a card: the row list opens with a rule
    // and each following row repeats it.
    expect(declaration(rule(computerCss, ".computer__facts"), "border-top")).toBe(
      "1px solid var(--line)",
    );
    expect(declaration(rule(computerCss, ".computer__fact + .computer__fact"), "border-top")).toBe(
      "1px solid var(--line)",
    );
    expect(declaration(rule(computerCss, ".computer__fact"), "padding")).toBe("8px 0");
    const labelCell = rule(computerCss, ".computer__fact dt");
    expect(declaration(labelCell, "font-size")).toBe("var(--text-sm)");
    expect(declaration(labelCell, "color")).toBe("var(--ink-4)");
    const valueCell = rule(computerCss, ".computer__fact dd");
    expect(declaration(valueCell, "font-size")).toBe("var(--text-sm)");
    expect(declaration(valueCell, "color")).toBe("var(--ink-2)");

    // The section label names the group above the rows, and the work section
    // keeps its own.
    expect(computer).toContain('<h3 class="computer__section">{t("computer.panel.details")}</h3>');
    expect(computer).toContain('t("computer.work.title")');
  });

  it("offers one quiet Local Watch action and no fake preview", () => {
    // The card never embeds a viewer. The 16:10 frame is the Screen's own
    // entry, and Watch opens the same surface for a remote Local screen; the
    // frame buffer client is loaded only on demand.
    expect(computer).toContain('class="computer__screen computer__screen--button"');
    expect(computer).toContain('class="btn btn--quiet computer__watch"');
    for (const forbidden of ["<a ", "<input", "<video", "<canvas", "<img"]) {
      expect(computer, `the panel holds no ${forbidden}`).not.toContain(forbidden);
    }
    // The preview is a control: it carries the pointer and a visible focus
    // ring rather than looking like a static frame.
    const preview = rule(computerCss, ".computer__screen--button");
    expect(declaration(preview, "cursor")).toBe("pointer");
    const focus = findRules(".computer__screen--button:focus-visible", { path: computerCss })[0];
    if (!focus) throw new Error("no preview focus rule");
    expect(body(focus)).toContain("outline");
    expect(declaration(rule(computerCss, ".computer"), "border-left")).toBe(
      "1px solid var(--line)",
    );
  });
});

describe("the Run details reader", () => {
  it("covers the main area on a wide viewport and a scrim-backed sheet on a phone", () => {
    const reader = rule(runCss, ".run-details");
    expect(declaration(reader, "position")).toBe("absolute");
    expect(declaration(reader, "inset")).toBe("0");
    expect(declaration(reader, "z-index")).toBe("var(--z-overlay)");

    const phone = media(runCss, "(max-width: 900px)", ".run-details");
    expect(declaration(phone, "position")).toBe("fixed");
    expect(declaration(phone, "background")).toBe("var(--scrim)");
    const head = media(runCss, "(max-width: 900px)", ".run-details__head");
    expect(declaration(head, "border-radius")).toBe("20px 20px 0 0");
    expect(declaration(head, "background")).toBe("var(--raised)");
    expect(
      declaration(media(runCss, "(max-width: 900px)", ".run-details__body"), "background"),
    ).toBe("var(--raised)");
  });

  it("keeps the Step chevron and its expanded turn on a phone", () => {
    // The phone band used to hide the action row's chevron; the expanded state
    // now shows through at every width.
    expect(findRules(".run-details__chev", { path: runCss, media: /560/ })).toEqual([]);
    const expanded = findRules('.run-details__toggle[aria-expanded="true"] .run-details__chev', {
      path: runCss,
    })[0];
    if (!expanded) throw new Error("no expanded chevron rule");
    expect(declaration(expanded, "transform")).toBe("rotate(180deg)");
  });
});

describe("the Bot details panel", () => {
  it("keeps the head compact with a small semibold name", () => {
    const head = rule(styles, ".page__head");
    expect(declaration(head, "min-height")).toBe("var(--h-head-page)");
    expect(declaration(head, "padding")).toBe("8px 20px");
    const name = rule(styles, ".bot-panel .page__titles h1");
    expect(declaration(name, "font-size")).toBe("var(--text-lg)");
    expect(declaration(name, "font-weight")).toBe("600");
  });

  it("draws the five or six tabs with the shared quiet pill", () => {
    // No underline: the chosen tab is the selected pill V3's roster uses.
    expect(body(rule(styles, ".bot-panel__tabs"))).not.toMatch(/border-bottom/);
    const tab = rule(styles, ".tab-pill");
    expect(declaration(tab, "border-radius")).toBe("var(--r-sm)");
    expect(declaration(tab, "font-size")).toBe("var(--text-md)");
    expect(body(tab)).not.toMatch(/border-bottom/);
    const selected = findRules('.tab-pill[aria-selected="true"]', { path: styles })[0];
    if (!selected) throw new Error("no selected tab rule");
    expect(declaration(selected, "background")).toBe("var(--accent-soft)");
    expect(declaration(selected, "color")).toBe("var(--ink)");
    // The tablist is the panel's own; its buttons keep the role the arrow keys
    // move along.
    expect(botPanel).toContain('role="tablist"');
    expect(botPanel).toContain('role="tab"');
    expect(botPanel).toContain('class="tab-pill"');
    expect(botPanel).toContain("onTabKey(event, index())");
  });

  it("draws small section titles over label-value rows with hairlines", () => {
    const title = rule(styles, ".bot-section__title");
    expect(declaration(title, "font-size")).toBe("var(--text-lg)");
    expect(declaration(title, "font-weight")).toBe("600");

    expect(declaration(rule(styles, ".detail-row"), "padding")).toBe("12px 0");
    expect(declaration(rule(styles, ".detail-row + .detail-row"), "border-top")).toBe(
      "1px solid var(--line)",
    );
    const label = rule(styles, ".detail-row__label");
    expect(declaration(label, "font-size")).toBe("var(--text-md)");
    expect(declaration(label, "font-weight")).toBe("500");
    const note = rule(styles, ".detail-row__note");
    expect(declaration(note, "font-size")).toBe("var(--text-sm)");
    expect(declaration(note, "color")).toBe("var(--ink-4)");
    expect(declaration(rule(styles, ".detail-row__value"), "font-size")).toBe("var(--text-md)");
    expect(declaration(rule(styles, ".detail-row"), "grid-template-columns")).toBe(
      "minmax(120px, 42%) minmax(0, 1fr)",
    );
    expect(declaration(rule(styles, ".detail-row__value"), "justify-self")).toBe("end");
  });
});

describe("the Settings dialog", () => {
  it("draws a small semibold title and a quiet list on the white sheet", () => {
    const title = rule(styles, ".dialog__title");
    expect(declaration(title, "font-size")).toBe("var(--text-lg)");
    expect(declaration(title, "font-weight")).toBe("600");

    const nav = rule(styles, ".settings__nav");
    expect(declaration(nav, "background")).toBe("var(--raised)");
    expect(declaration(nav, "border-right")).toBe("1px solid var(--line)");
    const item = rule(styles, ".settings__item");
    expect(declaration(item, "font-size")).toBe("var(--text-md)");
    expect(declaration(item, "border-radius")).toBe("var(--r-sm)");
    const chosen = rule(styles, ".settings__item.is-active");
    expect(declaration(chosen, "background")).toBe("var(--accent-soft)");
    // Every section keeps an icon beside its quiet label.
    expect(settings).toContain('<Icon name={entry.icon} size="sm" />');
    expect(declaration(rule(styles, ".settings-section__title"), "font-weight")).toBe("600");
  });

  it("puts a footer's one action at the end", () => {
    // The modifier and the base rule share a specificity, so the modifier only
    // wins the cascade when it follows the base rule.
    expect(sourceLine(rule(styles, ".panel__foot"))).toBeLessThan(
      sourceLine(rule(styles, ".panel__foot--end")),
    );
    expect(declaration(rule(styles, ".panel__foot--end"), "justify-content")).toBe("flex-end");
  });

  it("keeps the sheet's rows on the body step with hairlines", () => {
    const row = rule(styles, ".row");
    expect(declaration(row, "padding")).toBe("12px 0");
    expect(declaration(rule(styles, ".row + .row"), "border-top")).toBe("1px solid var(--line)");
    expect(declaration(rule(styles, ".row__name"), "font-size")).toBe("var(--text-md)");
    expect(declaration(rule(styles, ".row__meta"), "color")).toBe("var(--ink-4)");
    // The Preferences choices stay radios on the row's own line.
    expect(preferences).toContain('type="radio"');
  });

  it("keeps row actions and command controls on the 40px touch floor", () => {
    expect(declaration(rule(styles, ".row-action"), "min-height")).toBe("40px");
    expect(declaration(rule(styles, ".command-snippet__copy"), "min-height")).toBe("40px");
    expect(declaration(rule(styles, ".command-snippet__code"), "white-space")).toBe("pre-wrap");
  });

  it("draws one custom checkbox box inside a 40px target", () => {
    expect(declaration(rule(styles, ".check"), "min-height")).toBe("40px");
    expect(declaration(rule(styles, ".check"), "min-width")).toBe("40px");
    const box = rule(styles, ".check input");
    expect(declaration(box, "appearance")).toBe("none");
    expect(declaration(box, "width")).toBe("18px");
    expect(declaration(box, "height")).toBe("18px");
    expect(declaration(box, "border")).toBe("1.5px solid var(--control-line)");
    expect(declaration(box, "border-radius")).toBe("4px");
    expect(declaration(rule(styles, ".check input:checked"), "background")).toBe("var(--ink)");
  });

  it("flattens enrollment and invitation answers into hairline groups", () => {
    const invite = rule(styles, ".invite");
    expect(declaration(invite, "border-top")).toBe("1px solid var(--line)");
    expect(declaration(invite, "border-bottom")).toBe("1px solid var(--line)");
    expect(declaration(invite, "border-radius")).toBe("0");
    expect(declaration(invite, "background")).toBe("transparent");
    expect(body(invite)).not.toMatch(/box-shadow/);
    // The class stays as a test hook even though it no longer draws a card.
    expect(authenticator).toContain('class="invite settings-account__block"');
    expect(invitations).toContain('class="invite"');
  });

  it("removes obsolete variants and gives every changed action an explicit variant", () => {
    expect(allCss).not.toContain(".row--model");
    expect(declaration(rule(styles, ".row-action--danger"), "color")).toBe("var(--danger)");
    expect(allCss).not.toContain(".panel__title");
    for (const source of [computers, spaceComputers, authenticator, invitations, inlineConfirm]) {
      expect(source).not.toMatch(/class="btn"/);
    }
  });
});

describe("the Search surface", () => {
  it("draws results as hairline rows under quiet kind headings", () => {
    expect(declaration(rule(styles, ".search__results > li + li"), "border-top")).toBe(
      "1px solid var(--line)",
    );
    const row = rule(styles, ".search__row");
    expect(body(row)).not.toMatch(/(?:^|;)\s*border-radius:/);
    expect(declaration(row, "padding")).toBe("10px 8px");
    const title = rule(styles, ".search__row-title");
    expect(declaration(title, "font-size")).toBe("var(--text-md)");
    expect(declaration(title, "font-weight")).toBe("500");
    const meta = rule(styles, ".search__row-meta");
    expect(declaration(meta, "font-size")).toBe("var(--text-sm)");
    expect(declaration(meta, "color")).toBe("var(--ink-4)");
    const heading = rule(styles, ".search__heading");
    expect(declaration(heading, "font-size")).toBe("var(--text-sm)");
    expect(declaration(heading, "font-weight")).toBe("500");

    // A row carries the kind, place, author, and time: the one meta line the
    // surface already drew stays.
    expect(search).toContain('<span class="search__row-meta">{meta(group.kind, result)}</span>');
    expect(search).toContain('<span class="search__row-title">');
  });
});

describe("the New Bot dialog and the account popover", () => {
  it("gives the New Bot form the medium dialog measure and the ink primary", () => {
    const form = rule(styles, ".dialog--md");
    expect(declaration(form, "width")).toBe("min(100%, 520px)");
    expect(declaration(form, "height")).toBe("auto");
    expect(declaration(rule(styles, ".dialog"), "border-radius")).toBe("var(--r-xl)");
    expect(declaration(rule(styles, ".dialog"), "box-shadow")).toBe("var(--dialog-shadow)");
    expect(body(form)).not.toMatch(/(?:^|;)\s*border:/);
    // The sheet opens over the list: one soft shadow, no second edge.
    expect(declaration(rule(styles, ".btn--primary"), "background")).toBe("var(--ink)");
  });

  it("draws the account menu as the reference's soft popover", () => {
    const menu = rule(styles, ".roster__menu");
    expect(declaration(menu, "border-radius")).toBe("var(--r-sm)");
    expect(declaration(menu, "box-shadow")).toBe("var(--shadow-pop)");
    expect(body(menu)).not.toMatch(/(?:^|;)\s*border:/);
    expect(declaration(rule(styles, ".roster__menu-item"), "font-size")).toBe("var(--text-sm)");
  });
});

describe("the App Card shell", () => {
  it("adopts the raised hairline card with the 14px corner", () => {
    const card = rule(styles, ".app-card");
    expect(declaration(card, "background")).toBe("var(--raised)");
    expect(declaration(card, "border")).toBe("1px solid var(--line)");
    expect(declaration(card, "border-radius")).toBe("var(--r-xl)");
    // A kind the client cannot show keeps the same shell.
    const placeholder = rule(styles, ".card-placeholder");
    expect(declaration(placeholder, "border-radius")).toBe("var(--r-xl)");
    expect(declaration(placeholder, "background")).toBe("var(--raised)");
    // The Card's own document paints inside the shell; the wrapper owns only
    // the edge and the surface. Its class also carries the display mode, so the
    // same element is both the inline Card and the fullscreen surface.
    expect(appCard).toContain("ref={container}");
    expect(appCard).toContain("app-card--fullscreen");
    expect(appCard).toContain('class="app-card__frame"');
  });
});

describe("the Plugins page", () => {
  it("draws one management head over one scroll shell", () => {
    const head = rule(libraryCss, ".library__head");
    expect(declaration(head, "min-height")).toBe("56px");
    expect(declaration(head, "border-bottom")).toBe("1px solid var(--line)");

    // One body owns the scroll, so a detail, Manual add, and the install flow
    // cannot clip or go full-bleed.
    expect(declaration(rule(libraryCss, ".library-scroll"), "overflow-y")).toBe("auto");
    expect(declaration(rule(libraryCss, ".library-scroll"), "min-height")).toBe("0");
    expect(declaration(rule(libraryCss, ".library-scroll__column"), "width")).toBe(
      "min(100% - 2 * var(--gutter-page), var(--measure-wide))",
    );
    expect(declaration(rule(libraryCss, ".library-scroll__column--read"), "width")).toBe(
      "min(100% - 2 * var(--gutter-page), var(--measure-read))",
    );

    // A section heading takes the column's full width: no second indentation.
    const section = rule(libraryCss, ".library-section__head");
    expect(declaration(section, "width")).toBe("100%");
    expect(declaration(section, "margin")).toBe("0");

    // The surface under the head is a pass-through: one body scroller only.
    expect(body(rule(libraryCss, ".library"))).not.toMatch(/overflow/);
    const scrollers = findRules(/.*/, { path: libraryCss })
      .flatMap(declarations)
      .filter((node) => node.prop === "overflow-y" && node.value === "auto");
    expect(scrollers).toHaveLength(1);
  });

  it("draws Discover as a two-column card directory", () => {
    expect(declaration(rule(libraryCss, ".plugin-grid"), "grid-template-columns")).toBe(
      "repeat(2, minmax(0, 1fr))",
    );
    const card = rule(libraryCss, ".plugin-card");
    expect(declaration(card, "border")).toBe("1px solid var(--line)");
    expect(declaration(card, "border-radius")).toBe("var(--r-lg)");
    expect(declaration(card, "background")).toBe("var(--raised)");
    expect(body(card)).not.toContain("box-shadow");
    expect(declaration(rule(libraryCss, ".plugin-card__description"), "-webkit-line-clamp")).toBe(
      "2",
    );
  });

  it("keeps the package page's marks tight and its long lists folded", () => {
    expect(declaration(rule(libraryCss, ".package-detail__badges"), "gap")).toBe("var(--sp-2)");
    expect(declaration(rule(libraryCss, ".package-detail__server-toggle"), "min-height")).toBe(
      "40px",
    );
    expect(declaration(rule(libraryCss, ".package-detail__skill > summary"), "min-height")).toBe(
      "40px",
    );
    // The Bot control is the shared check row, not a private switch.
    expect(libraryCss).not.toContain(".plugin-switch__");
  });
});

describe("the Group members sheet", () => {
  it("separates members with hairlines and keeps Threads above the list", () => {
    expect(
      declaration(rule(styles, ".group-members__row + .group-members__row"), "border-top"),
    ).toBe("1px solid var(--line)");
    expect(declaration(rule(styles, ".group-members__links"), "justify-content")).toBe("flex-end");
  });
});

describe("the details rows", () => {
  it("caps the label column, not the label, so a long word never breaks", () => {
    expect(declaration(rule(styles, ".detail-row"), "grid-template-columns")).toBe(
      "minmax(120px, 42%) minmax(0, 1fr)",
    );
    expect(body(rule(styles, ".detail-row__head"))).not.toContain("max-width");
  });
});

describe("both themes", () => {
  it("draws every restyled surface from tokens alone", () => {
    const surfaces = [
      ["Computer panel", computerCss, [".computer", ".computer__screen", ".computer__note"]],
      ["Bot details panel", styles, [".detail-row", ".tab-pill"]],
      [
        "Settings",
        styles,
        [
          ".settings__nav",
          ".settings__item.is-active",
          ".row__name",
          ".check input",
          ".check input:checked",
          ".row-action--danger",
        ],
      ],
      ["Search", styles, [".search__row", ".search__row-meta"]],
      ["New Bot", styles, [".dialog--md"]],
      ["Account menu", styles, [".roster__menu"]],
      ["App Card", styles, [".app-card", ".card-placeholder"]],
    ] as const;
    for (const [name, css, selectors] of surfaces) {
      for (const selector of selectors)
        expectTokensOnly(rule(css, selector), `${name} ${selector}`);
    }
  });
});

describe("management contract details", () => {
  it("keeps labels sentence-case and Settings blocks flat", () => {
    expect(body(rule(styles, ".page-card__kind"))).not.toMatch(/text-transform:\s*uppercase/);
    expect(body(rule(styles, ".fact__label"))).not.toMatch(/text-transform:\s*uppercase/);
    expect(body(rule(styles, ".model-metadata__editor"))).not.toMatch(/border-radius|background/);
    expect(declaration(rule(styles, ".model-metadata__editor"), "border-top")).toBe(
      "1px solid var(--line)",
    );
  });

  it("uses the shared measures and compact controls", () => {
    expect(declaration(rule(styles, ".settings__pane"), "max-width")).toBe("var(--measure-read)");
    expect(declaration(rule(styles, ".search__select"), "height")).toBe("32px");
    // One standard button height serves every row action now; no local patch.
    expect(declaration(rule(styles, ".btn"), "min-height")).toBe("var(--h-ctl-md)");
    expect(body(rule(styles, ".inline-confirm--neutral"))).toContain("var(--line)");
  });
});
