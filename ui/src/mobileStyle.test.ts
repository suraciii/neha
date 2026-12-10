// The phone composition's stylesheet contract: the floating Chat header and
// composer, the reference's mobile bubble and card geometry, the white roster
// home surface, the centred sign-in page, the rounded sheets, and the desktop
// composition they leave alone. jsdom has no layout, so the stylesheet itself
// is the contract this fast test checks; the same values are measured live in a
// browser.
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

function media(path: string | undefined, query: string, selector: string, shared = false): Rule {
  const found = findRules(selector, { path, media: query });
  if (shared) {
    if (!found[0]) throw new Error(`no ${query} media block holds ${selector}`);
    return found[0];
  }
  return exactRule(found, selector);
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

const styles: string | undefined = undefined;
const chat = "pages/chat/ui/ChatView.css";
const library = "pages/library/ui/LibraryPage.css";
const chatView = [
  read("src", "pages", "chat", "ui", "ChatView.tsx"),
  read("src", "pages", "chat", "ui", "chat", "ChatHeader.tsx"),
  read("src", "pages", "chat", "ui", "chat", "ChatScreen.tsx"),
  read("src", "pages", "chat", "ui", "chat", "MessageTimeline.tsx"),
  read("src", "pages", "chat", "ui", "chat", "Composer.tsx"),
  read("src", "pages", "chat", "ui", "chat", "ChatOverlays.tsx"),
].join("\n");
const approval = "pages/chat/ui/ApprovalCard.css";
const activity = "pages/chat/ui/ActivityCard.css";
const authShell = read("src", "shared", "authentication", "AuthShell.tsx");
const auth = authShell + read("src", "shared", "authentication", "LoginView.tsx");
const panel = read("src", "pages", "chat", "ui", "BotPanel.tsx");
const screenPanel = read("src", "pages", "chat", "ui", "ScreenPanel.tsx");
const takeover = read("src", "pages", "chat", "ui", "TakeoverCard.tsx");

const PHONE = "(max-width: 900px)";
const SMALL = "(max-width: 560px)";

describe("the phone Chat header", () => {
  it("floats a Back circle and the Bot's name pill over the white ground", () => {
    const head = media(chat, PHONE, ".chat__head");
    // No bar: the controls are the floating surfaces.
    expect(declaration(head, "border-bottom")).toBe("0");
    expect(declaration(head, "background")).toBe("transparent");
    expect(declaration(head, "padding")).toBe("8px var(--chat-gutter) 6px");

    const back = media(chat, PHONE, ".chat__back");
    expect(declaration(back, "width")).toBe("44px");
    expect(declaration(back, "height")).toBe("44px");
    expect(declaration(back, "border-radius")).toBe("50%");
    expect(declaration(back, "border")).toBe("1px solid var(--line)");
    expect(declaration(back, "background")).toBe("var(--raised)");

    const identity = media(chat, PHONE, ".chat__identity");
    expect(declaration(identity, "display")).toBe("flex");
    expect(declaration(identity, "height")).toBe("44px");
    expect(declaration(identity, "border-radius")).toBe("999px");
    expect(declaration(identity, "border")).toBe("1px solid var(--line)");
    expect(declaration(identity, "background")).toBe("var(--raised)");
    // Navigation keeps its target geometry: Back cannot shrink when the name
    // is long.
    expect(declaration(back, "flex")).toBe("none");
    expect(declaration(back, "min-width")).toBe("44px");
    expect(declaration(back, "min-height")).toBe("44px");
    // The picture, name, and chevron are one button that covers the whole inner
    // pill, so the pill is one target between Back and the controls.
    const name = media(chat, PHONE, ".chat__name");
    expect(declaration(name, "display")).toBe("flex");
    expect(declaration(name, "flex")).toBe("1");
    expect(declaration(name, "min-width")).toBe("0");
    expect(declaration(name, "min-height")).toBe("44px");
    expect(declaration(name, "padding")).toBe("0 14px 0 6px");
    expect(declaration(name, "border-radius")).toBe("999px");
    const titles = media(chat, PHONE, ".chat__titles");
    expect(declaration(titles, "display")).toBe("flex");
    expect(declaration(titles, "align-self")).toBe("stretch");
    expect(declaration(titles, "min-width")).toBe("0");
    // The words truncate inside the pill instead of pushing the controls.
    expect(declaration(rule(chat, ".chat__name-text"), "text-overflow")).toBe("ellipsis");
    expect(declaration(rule(chat, ".chat__name-chev"), "flex")).toBe("none");
    for (const control of [".chat__attention", ".chat__state", ".chat__stop"]) {
      expect(declaration(sharedRule(chat, control), "flex")).toBe("none");
    }
    // The pill's picture takes the reference's 32px size and the name the
    // body title step at medium weight.
    expect(declaration(media(chat, PHONE, ".chat__avatar .bav"), "--bav-size")).toBe("32px");
    const title = media(chat, PHONE, ".chat__titles h1");
    expect(declaration(title, "font-size")).toBe("var(--text-lg)");
    expect(declaration(title, "font-weight")).toBe("500");
    // The heading is a flex row taller than its words when the identity pill
    // grows; the unavailable Bot's static title centres instead of riding the
    // top edge.
    expect(declaration(title, "align-items")).toBe("center");

    // The wide header keeps the compact line it always drew: the wrapper
    // generates no box above the phone band.
    expect(declaration(rule(chat, ".chat__identity"), "display")).toBe("contents");
    // The phone header carries no Computer line either: the facts live in the
    // Bot's details panel and the Computer panel.
    expect(chatView).not.toContain("chat__sub");
  });

  it("draws the waiting, working, failed, and Stop controls as floating pills", () => {
    for (const selector of [".chat__state", ".chat__stop"]) {
      const floating = media(chat, PHONE, selector, true);
      expect(declaration(floating, "height"), `${selector} height`).toBe("40px");
      expect(declaration(floating, "background"), `${selector} surface`).toBe("var(--raised)");
      expect(declaration(floating, "border"), `${selector} edge`).toBe("1px solid var(--line)");
    }
    // The Attention control is the one filled pill on the phone's quiet row:
    // solid ink with the inverse glyph, at the same 40px geometry.
    const attention = media(chat, PHONE, ".chat__attention");
    expect(declaration(attention, "border")).toBe("0");
    expect(declaration(attention, "background")).toBe("var(--ink)");
    expect(declaration(attention, "color")).toBe("var(--attention-ink)");
    expect(declaration(media(chat, PHONE, ".chat__attention", true), "height")).toBe("40px");
    // A phone has room for a glyph, not for the words: the accessible name
    // keeps saying what the control does.
    for (const selector of [".chat__attention", ".chat__state", ".chat__stop"]) {
      expect(declaration(media(chat, SMALL, selector, true), "width"), `${selector} circle`).toBe(
        "40px",
      );
    }
    for (const selector of [
      ".chat__attention-long",
      ".chat__attention-short",
      ".chat__state-long",
      ".chat__stop-label",
    ]) {
      expect(declaration(media(chat, SMALL, selector, true), "display"), `${selector} hidden`).toBe(
        "none",
      );
    }
    // Every control the phone floats exists in the header the component draws.
    for (const selector of [
      "chat__back",
      "chat__attention",
      "chat__state",
      "chat__stop",
      "chat__name",
    ]) {
      expect(chatView).toContain(selector);
    }
  });

  it("tightens the phone header to the 40px touch floor", () => {
    // The 561-900 band keeps the reference's 44px floating shapes; a phone
    // tightens them to the same 40px the state controls already use, so the
    // header stops outweighing the stream above it.
    const head = media(chat, SMALL, ".chat__head");
    expect(declaration(head, "gap")).toBe("4px");
    expect(declaration(head, "padding")).toBe("6px var(--chat-gutter) 4px");

    const back = media(chat, SMALL, ".chat__back");
    expect(declaration(back, "width")).toBe("40px");
    expect(declaration(back, "height")).toBe("40px");
    expect(declaration(back, "min-width")).toBe("40px");
    expect(declaration(back, "min-height")).toBe("40px");

    const identity = media(chat, SMALL, ".chat__identity");
    expect(declaration(identity, "height")).toBe("40px");
    const name = media(chat, SMALL, ".chat__name");
    expect(declaration(name, "min-height")).toBe("40px");
    expect(declaration(name, "padding")).toBe("0 12px 0 5px");
    // The picture steps down with the pill; the name keeps its type step.
    expect(declaration(media(chat, SMALL, ".chat__avatar .bav"), "--bav-size")).toBe("28px");
    expect(declaration(media(chat, PHONE, ".chat__titles h1"), "font-size")).toBe("var(--text-lg)");
  });
});

describe("the phone screen", () => {
  it("floats its toggle with the header controls", () => {
    // The wide header draws the toggle as a quiet 32px icon alone; the phone
    // band gives it the floating pill and its word back.
    const wide = rule(chat, ".chat__screen");
    expect(declaration(wide, "width")).toBe("32px");
    expect(declaration(wide, "height")).toBe("32px");
    expect(declaration(wide, "border")).toBe("0");
    expect(declaration(wide, "background")).toBe("transparent");
    expect(declaration(rule(chat, ".chat__screen-long"), "display")).toBe("none");
    // At the phone band the Busy 320px line wraps instead of dropping the
    // Screen control: the chip keeps its 40px glyph.
    expect(declaration(media(chat, SMALL, ".chat__head"), "flex-wrap")).toBe("wrap");
    expect(declaration(media(chat, SMALL, ".chat__screen", true), "width")).toBe("40px");
    expect(declaration(media(chat, SMALL, ".chat__screen-long", true), "display")).toBe("none");
    expect(chatView).toContain("chat__screen");
    expect(chatView).toContain("chat__screen-long");
  });

  it("gives the phone a full-viewport screen room with thumb-sized controls", () => {
    // The room is one surface above the Chat on a phone, clear of the device's
    // safe areas, instead of a card inside the stream.
    const room = sharedRule(styles, ".screen.screen--room");
    expect(declaration(room, "position")).toBe("fixed");
    expect(declaration(room, "inset")).toBe("0");
    expect(declaration(room, "z-index")).toBe("var(--z-overlay)");
    expect(declaration(room, "height")).toContain("var(--viewport-height");
    expect(declaration(sharedRule(styles, ".screen--room .screen__head"), "min-height")).toBe(
      "56px",
    );
    expect(declaration(sharedRule(styles, ".screen--room .screen__head"), "padding")).toContain(
      "var(--safe-top)",
    );
    expect(declaration(sharedRule(styles, ".screen--room .screen__foot"), "padding")).toContain(
      "var(--safe-bottom)",
    );

    // The picture owns the room between the head and the foot, clips its own
    // zoomed stage, and keeps the browser's own gestures off it.
    const viewport = rule(styles, ".screen__viewport");
    expect(declaration(viewport, "overflow")).toBe("hidden");
    expect(declaration(viewport, "touch-action")).toBe("none");
    expect(declaration(sharedRule(styles, ".screen--room .screen__viewport"), "flex")).toContain(
      "1",
    );
    expect(declaration(rule(styles, ".screen__stage"), "transform-origin")).toBe("0 0");

    // The zoom and fit controls take the phone's 44px step.
    expect(declaration(rule(styles, ".screen--room .screen__tool"), "width")).toBe("44px");
    expect(declaration(rule(styles, ".screen--room .screen__tool"), "height")).toBe("44px");
    expect(declaration(rule(styles, ".screen--room .screen__fit"), "height")).toBe("44px");

    // The phone stylesheet leaves the card's gutter and corner to the room,
    // and keeps the fallback card's close and retry controls at 40px.
    const roomCard = media(chat, PHONE, ".screen.screen--room");
    expect(declaration(roomCard, "margin")).toBe("0");
    expect(declaration(roomCard, "border")).toBe("0");
    expect(declaration(roomCard, "border-radius")).toBe("0");
    expect(declaration(media(chat, PHONE, ".screen__close"), "width")).toBe("40px");
    expect(declaration(media(chat, PHONE, ".screen__retry"), "min-height")).toBe("40px");

    for (const selector of [
      "screen--room",
      "screen__viewport",
      "screen__stage",
      "screen__foot",
      "screen__tools",
      "screen__fit",
      "screen__back",
    ]) {
      expect(screenPanel).toContain(selector);
    }
  });

  it("gives the takeover Card the phone's card shell and 40px actions", () => {
    // The Card reuses the Approval Card's raised shell and actions, so the
    // phone card contract covers it.
    expect(takeover).toContain("approval");
    expect(takeover).toContain("approval__actions");
    expect(declaration(media(approval, PHONE, ".approval"), "border-radius")).toBe("16px");
    expect(declaration(media(approval, PHONE, ".approval__actions .btn", true), "min-height")).toBe(
      "40px",
    );
  });
});

describe("the phone composer", () => {
  it("draws one phone pill with the +, field, and send inside", () => {
    const pill = media(chat, SMALL, ".composer__pill");
    expect(declaration(pill, "display")).toBe("flex");
    expect(declaration(pill, "min-height")).toBe("48px");
    expect(declaration(pill, "padding")).toBe("4px 4px 4px 6px");
    expect(declaration(pill, "border")).toBe("1px solid var(--control-line)");
    expect(declaration(pill, "border-radius")).toBe("999px");
    expect(declaration(pill, "background")).toBe("var(--raised)");
    // The pill is the field's one edge, so focus moves to the pill.
    expect(declaration(media(chat, SMALL, ".composer__pill:focus-within"), "border-color")).toBe(
      "var(--accent-2)",
    );
    // The Model capsule beside the pill must not paint the field's focus ring:
    // only a press inside the pill's own subtree lights it.
    expect(() => media(chat, SMALL, ".composer:focus-within .composer__pill")).toThrow();

    const field = media(chat, SMALL, ".composer__field");
    expect(declaration(field, "display")).toBe("flex");
    expect(declaration(field, "min-height")).toBe("0");
    expect(declaration(field, "padding")).toBe("0");
    expect(declaration(field, "border")).toBe("0");
    expect(declaration(field, "background")).toBe("transparent");

    const attach = media(chat, SMALL, ".composer__attach");
    expect(declaration(attach, "width")).toBe("40px");
    expect(declaration(attach, "height")).toBe("40px");
    expect(declaration(attach, "border")).toBe("0");
    expect(declaration(attach, "background")).toBe("transparent");

    const send = media(chat, SMALL, ".btn.composer__send");
    expect(declaration(send, "width")).toBe("40px");
    expect(declaration(send, "height")).toBe("40px");
    expect(declaration(send, "padding")).toBe("1px");
    expect(declaration(send, "background-clip")).toBe("content-box");

    // The component stylesheet loads after the global floor, so the composer
    // states its own phone size.
    expect(declaration(media(chat, PHONE, ".composer__input"), "font-size")).toBe("16px");
    // The field grows with the lines the User writes inside the pill.
    expect(declaration(rule(chat, ".composer__input"), "field-sizing")).toBe("content");
    // The wide composer keeps one pill around both controls.
    expect(declaration(rule(chat, ".composer__field"), "display")).toBe("contents");
    // The captions float above the pill only when there is something to say.
    expect(chatView).toContain('class="composer__pending"');
    expect(chatView).toContain('class="composer__queue"');
    expect(chatView).toContain('class="attachment"');
    expect(chatView).not.toContain("composer__mode");
  });
});

describe("the phone conversation geometry", () => {
  it("takes the reference's rounder bubbles and tighter turn gap", () => {
    const narrow = media(chat, PHONE, ".chat");
    expect(declaration(narrow, "--chat-gap")).toBe("8px");
    expect(declaration(narrow, "--r-bubble")).toBe("24px");
    expect(declaration(media(chat, PHONE, ".chat__bubble"), "padding")).toBe("12px 16px");
    // The 561-900 band holds the iOS reference's ~84% share and a 560px
    // viewport and narrower keeps the existing 86%.
    expect(declaration(media(chat, PHONE, ".chat__bubble"), "max-width")).toBe("84%");
    expect(declaration(media(chat, SMALL, ".chat__bubble"), "max-width")).toBe("86%");
    // The wide geometry keeps its plush Grok Bot padding and bubble corner.
    expect(declaration(rule(chat, ".chat__bubble"), "padding")).toBe("12px 16px");
    expect(declaration(rule(chat, ".chat__bubble"), "border-radius")).toBe("var(--r-bubble)");
  });

  it("gives the inline cards the reference's 16px phone corner", () => {
    expect(declaration(media(approval, PHONE, ".approval"), "border-radius")).toBe("16px");
    expect(declaration(media(activity, PHONE, ".activity"), "border-radius")).toBe("16px");
    expect(declaration(media(styles, PHONE, ".file-card"), "border-radius")).toBe("16px");
    // The wide card shell keeps the 14px corner.
    expect(declaration(rule(approval, ".approval"), "border-radius")).toBe("var(--r-xl)");
    expect(declaration(rule(activity, ".activity"), "border-radius")).toBe("var(--r-xl)");
  });

  it("keeps the 561–900 band's + circle beside the pill field", () => {
    const pill = media(chat, PHONE, ".composer__pill");
    expect(declaration(pill, "border")).toBe("0");
    expect(declaration(pill, "background")).toBe("transparent");

    const field = media(chat, PHONE, ".composer__field");
    expect(declaration(field, "min-height")).toBe("44px");
    expect(declaration(field, "border")).toBe("1px solid var(--control-line)");
    expect(declaration(field, "background")).toBe("var(--raised)");
    expect(declaration(media(chat, PHONE, ".composer__field:focus-within"), "outline")).toBe(
      "2px solid var(--ink)",
    );
    expect(() => media(chat, PHONE, ".composer:focus-within .composer__field")).toThrow();

    const attach = media(chat, PHONE, ".composer__attach");
    expect(declaration(attach, "width")).toBe("44px");
    expect(declaration(attach, "height")).toBe("44px");
    expect(declaration(attach, "border")).toBe("1px solid var(--line)");
    expect(declaration(media(chat, PHONE, ".btn.composer__send"), "width")).toBe("40px");
  });

  it("keeps a Question Card on the Bot bubble's measure", () => {
    expect(declaration(rule(approval, ".question"), "max-width")).toBe("82%");
    expect(declaration(media(approval, PHONE, ".question"), "max-width")).toBe("84%");
    expect(declaration(media(approval, SMALL, ".question"), "max-width")).toBe("86%");
  });
});

describe("the phone roster", () => {
  it("is the white home surface with one floating search pill", () => {
    const roster = media(styles, PHONE, ".roster");
    expect(declaration(roster, "background")).toBe("var(--raised)");
    expect(declaration(roster, "border-right")).toBe("0");
    const search = media(styles, PHONE, ".roster__search");
    expect(declaration(search, "height")).toBe("44px");
    expect(declaration(search, "border-radius")).toBe("999px");
    const head = media(styles, PHONE, ".roster__head");
    expect(declaration(head, "padding")).toBe("var(--sp-1) var(--sp-3) var(--sp-2)");
    const foot = media(styles, PHONE, ".roster__foot");
    expect(declaration(foot, "padding")).toBe("2px 12px 10px");
    // The shell owns the inset once, so every surface inside it — including
    // setup and package details — clears the same notch and home indicator.
    const app = rule(styles, ".app");
    expect(declaration(app, "padding")).toBe(
      "var(--safe-top) var(--safe-right) var(--safe-bottom) var(--safe-left)",
    );
  });

  it("keeps the reference's taller rows and the white ground under their pictures", () => {
    const row = media(styles, PHONE, ".roster__row");
    expect(declaration(row, "min-height")).toBe("56px");
    expect(declaration(row, "padding")).toBe("8px 12px");
    expect(declaration(row, "border-radius")).toBe("var(--r-lg)");
    expect(declaration(row, "gap")).toBe("12px");
    // The state mark's ring takes the white ground the row now stands on.
    expect(declaration(media(styles, PHONE, ".roster__row .bav"), "--bav-ground")).toBe(
      "var(--raised)",
    );
    // Every medium dialog (the New Bot form among them) is the phone's bottom
    // sheet through the DialogShell measure.
    expect(declaration(media(styles, PHONE, ".dialog--md", true), "align-self")).toBe("end");
    // A shared Bot's owner badge shares the row's line with the time, so on
    // the narrowest phone it keeps to the room the name can spare.
    expect(declaration(media(styles, SMALL, ".roster__badge"), "max-width")).toBe("40%");
    // The wide roster keeps its sidebar ground and its rule.
    expect(declaration(rule(styles, ".roster"), "background")).toBe("var(--sidebar)");
    expect(declaration(rule(styles, ".roster"), "border-right")).toBe("1px solid var(--line)");
  });

  it("does not reserve New Bot room for the removed roster controls", () => {
    const newBot = media(styles, PHONE, ".roster__new", true);
    expect(body(newBot)).not.toMatch(/(?:^|;)\s*margin-inline-start:/);
    expect(allCss).not.toContain(".locale-switch--head");
    expect(allCss).not.toContain(".locale-switch--foot");
  });
});

describe("the phone sign-in page", () => {
  it("pins the entry bar to the top and centres the content under it", () => {
    // The page is still the centred composition, but the entry bar is its
    // first surface: the page adds no gutter around the bar, so its hairline
    // spans the viewport, and the content below owns the safe gutter.
    const page = media("shared/styles/primitives.css", PHONE, ".auth");
    expect(declaration(page, "display")).toBe("flex");
    expect(declaration(page, "flex-direction")).toBe("column");
    expect(declaration(page, "align-items")).toBe("center");
    const bar = media("shared/authentication/auth.css", PHONE, ".auth");
    expect(declaration(bar, "justify-content")).toBe("flex-start");
    expect(declaration(bar, "gap")).toBe("0");
    expect(declaration(bar, "padding")).toBe("0");

    const head = media("shared/authentication/auth.css", PHONE, ".auth__head");
    expect(declaration(head, "flex")).toBe("none");
    // The bar keeps the device's top inset: the controls never sit under a
    // status bar or notch.
    const headPadding = declaration(head, "padding").replace(/\s+/g, " ");
    expect(headPadding).toBe(
      "calc(14px + var(--safe-top)) calc(16px + var(--safe-right)) 14px calc(16px + var(--safe-left))",
    );
    // The full-width bar and its hairline are the shared entry-head rule; the
    // phone override only moves the gutter into the bar itself.
    expect(declaration(rule(styles, ".auth__head"), "width")).toBe("100%");
    expect(declaration(rule("shared/styles/primitives.css", ".auth__head"), "border-bottom")).toBe(
      "1px solid var(--line-soft)",
    );
    const main = media("shared/authentication/auth.css", PHONE, ".auth__main");
    expect(declaration(main, "flex")).toBe("1");
    expect(declaration(main, "justify-content")).toBe("center");
    expect(declaration(main, "padding")).toContain("var(--safe-right)");
    expect(declaration(main, "padding")).toContain("var(--safe-bottom)");
    expect(declaration(main, "padding")).toContain("var(--safe-left)");
    expect(declaration(media("shared/styles/primitives.css", PHONE, ".auth__main"), "gap")).toBe(
      "var(--sp-4)",
    );

    const title = media(styles, PHONE, ".auth__copy h1");
    expect(declaration(title, "font-size")).toBe("var(--text-lg)");
    expect(declaration(title, "color")).toBe("var(--ink-3)");
    expect(declaration(title, "font-weight")).toBe("400");
    expect(declaration(media(styles, PHONE, ".auth__lede", true), "display")).toBe("none");
    expect(declaration(media(styles, PHONE, ".auth__points", true), "display")).toBe("none");
    // The wide page keeps the same full-width head and centred 440px column.
    expect(declaration(rule(styles, ".auth"), "flex-direction")).toBe("column");
    expect(declaration(rule(styles, ".auth__head"), "width")).toBe("100%");
    expect(declaration(rule(styles, ".auth__card"), "width")).toBe("min(100%, 440px)");
  });

  it("draws the form as the reference's one ink pill on the bare ground", () => {
    const card = media(styles, PHONE, ".auth__card");
    expect(declaration(card, "border")).toBe("0");
    expect(declaration(card, "background")).toBe("transparent");
    expect(declaration(card, "padding")).toBe("0");
    const input = media(styles, PHONE, ".auth .input");
    expect(declaration(input, "height")).toBe("48px");
    expect(declaration(input, "border-radius")).toBe("999px");
    expect(declaration(input, "font-size")).toBe("16px");
    const primary = media(styles, PHONE, ".auth__card .btn--wide");
    expect(declaration(primary, "min-height")).toBe("50px");
    expect(declaration(primary, "border-radius")).toBe("999px");
    // The primary action is the ink surface the token list draws.
    expect(declaration(rule(styles, ".btn--primary"), "background")).toBe("var(--ink)");
    // An error stays a readable line above the action.
    expect(auth).toContain('role="alert"');
    expect(auth).toContain("form__error");
  });

  it("keeps the floating pictures inside fixed bands below the entry bar", () => {
    // The decoration is two fixed bands in the content column: the top band
    // sits between the entry bar and the mark, the bottom band after the card.
    // Every picture is painted inside its own band, so the bands' order is the
    // guarantee — nothing can rise above the bar or cover the form's action,
    // whatever height the card takes.
    expect(declaration(rule(styles, ".auth__decor"), "display")).toBe("none");
    const decor = media("shared/authentication/auth.css", PHONE, ".auth__decor");
    expect(declaration(decor, "display")).toBe("block");
    expect(declaration(decor, "position")).toBe("relative");
    expect(declaration(decor, "flex")).toBe("none");
    expect(declaration(decor, "width")).toBe("100%");
    expect(declaration(decor, "pointer-events")).toBe("none");
    expect(declaration(decor, "height")).toBe("76px");
    expect(
      declaration(media("shared/authentication/auth.css", PHONE, ".auth__decor--bottom"), "height"),
    ).toBe("74px");
    expect(
      declaration(
        media("shared/authentication/auth.css", PHONE, ".auth__decor .auth__shape"),
        "position",
      ),
    ).toBe("absolute");
    // The decoration sits in its own stacking context under the page content,
    // so the form and its action always paint and answer their own press.
    expect(declaration(media("shared/styles/primitives.css", PHONE, ".auth"), "isolation")).toBe(
      "isolate",
    );
    expect(declaration(decor, "z-index")).toBe("-1");

    // Every offset is a plain pixel distance from its band edge, and each
    // picture fits inside the band it belongs to: a percentage or an outward
    // offset would let a picture leave the band.
    type Shape = {
      size: number;
      left?: { value: number; unit: "%" | "px" };
      right?: { value: number; unit: "%" | "px" };
    };
    const shapes: Shape[] = [];
    for (const band of ["top", "bottom"] as const) {
      const indices = band === "top" ? [1, 2, 3] : [4, 5, 6];
      for (const index of indices) {
        const shapeRule = media(
          "shared/authentication/auth.css",
          PHONE,
          `.auth__decor--${band} .auth__shape--${index}`,
        );
        const shapeBody = body(shapeRule);
        const size = declaration(shapeRule, "--bav-size");
        expect(size).toMatch(/^\d+px$/);
        const horizontal = (name: "left" | "right") => {
          const match = shapeBody.match(new RegExp(`(?:^|;|\\s)${name}:\\s*([-\\d.]+)(%|px)`));
          const value = match?.[1];
          const unit = match?.[2];
          if (value === undefined || unit === undefined) return undefined;
          return { value: Number.parseFloat(value), unit: unit as "%" | "px" };
        };
        if (band === "top") {
          expect(shapeBody).not.toMatch(/(?:^|;|\s)top:/);
          const offset = declaration(shapeRule, "bottom");
          expect(offset).toMatch(/^\d+px$/);
          expect(Number.parseFloat(offset) + Number.parseFloat(size)).toBeLessThanOrEqual(76);
          shapes.push({
            size: Number.parseFloat(size),
            left: horizontal("left"),
            right: horizontal("right"),
          });
        } else {
          expect(shapeBody).not.toMatch(/(?:^|;|\s)bottom:/);
          const offset = declaration(shapeRule, "top");
          expect(offset).toMatch(/^\d+px$/);
          expect(Number.parseFloat(offset) + Number.parseFloat(size)).toBeLessThanOrEqual(74);
          shapes.push({
            size: Number.parseFloat(size),
            left: horizontal("left"),
            right: horizontal("right"),
          });
        }
      }
    }
    expect(shapes).toHaveLength(6);

    // At the measured phone widths each band is the page width less the 16px
    // content gutter, and every picture stays inside the viewport.
    for (const width of [390, 430]) {
      const band = width - 32;
      for (const shape of shapes) {
        const left =
          shape.left !== undefined
            ? shape.left.unit === "%"
              ? (band * shape.left.value) / 100
              : shape.left.value
            : shape.right === undefined
              ? 0
              : shape.right.unit === "%"
                ? band - (band * shape.right.value) / 100 - shape.size
                : band - shape.right.value - shape.size;
        expect(left, `${width}px picture inside the page`).toBeGreaterThanOrEqual(0);
        expect(left + shape.size, `${width}px picture inside the page`).toBeLessThanOrEqual(width);
      }
    }

    // A short phone keeps the form's room: the decoration steps aside.
    expect(
      declaration(
        media(styles, "(max-width: 900px) and (max-height: 820px)", ".auth__decor"),
        "display",
      ),
    ).toBe("none");

    // The component draws the head first and the shapes as two hidden bands
    // inside the content column, holding no control.
    const authBody = authShell.slice(authShell.indexOf("return ("));
    expect(authBody.match(/class="auth__decor auth__decor--top" aria-hidden="true"/g)).toHaveLength(
      1,
    );
    expect(
      authBody.match(/class="auth__decor auth__decor--bottom" aria-hidden="true"/g),
    ).toHaveLength(1);
    expect(authBody).not.toMatch(/auth__decor[^>]*>[^<]*<button/);
    expect(authBody.match(/<BotAvatar /g)).toHaveLength(6);
    const headAt = authBody.indexOf('class="auth__head"');
    const mainAt = authBody.indexOf('class="auth__main"');
    const topAt = authBody.indexOf("auth__decor--top");
    const bottomAt = authBody.indexOf("auth__decor--bottom");
    expect(headAt).toBeGreaterThanOrEqual(0);
    expect(headAt).toBeLessThan(mainAt);
    expect(mainAt).toBeLessThan(topAt);
    expect(bottomAt).toBeGreaterThan(mainAt);
    // Reduced motion stops the float with every other animation.
    expect(allCss).toContain("@media (prefers-reduced-motion: reduce)");
  });
});

describe("the phone sheets", () => {
  it("keeps every row action on the 40px touch floor", () => {
    expect(declaration(media(styles, PHONE, ".row-action"), "min-height")).toBe("40px");
  });

  it("rise over a scrim with rounded top corners and a floating pill header", () => {
    const layer = media(styles, PHONE, ".dialog-layer");
    expect(declaration(layer, "padding")).toContain("var(--safe-top)");
    expect(declaration(layer, "padding")).toContain("var(--safe-right)");
    expect(declaration(layer, "padding")).toContain("var(--safe-bottom)");
    expect(declaration(layer, "padding")).toContain("var(--safe-left)");
    expect(declaration(layer, "background")).toBe("var(--scrim)");
    const dialog = media(styles, PHONE, ".dialog");
    expect(declaration(dialog, "border-radius")).toBe("20px 20px 0 0");
    expect(declaration(dialog, "height")).toBe("100%");
    expect(declaration(dialog, "box-shadow")).toBe("none");
    expect(declaration(media(styles, PHONE, ".dialog__head"), "border-bottom")).toBe("0");
    const title = media(styles, PHONE, ".dialog__title");
    expect(declaration(title, "height")).toBe("44px");
    expect(declaration(title, "border-radius")).toBe("999px");
    expect(declaration(title, "border")).toBe("1px solid var(--line)");
    expect(declaration(title, "background")).toBe("var(--raised)");
    expect(declaration(title, "font-size")).toBe("var(--text-title)");
    // The sheet's Close and the Settings pane's Back share the floating 44px
    // circle, so the pane keeps one step at a time with a finger's target.
    const circle = media(styles, PHONE, ".settings__back", true);
    expect(declaration(circle, "width")).toBe("44px");
    expect(declaration(circle, "height")).toBe("44px");
    expect(declaration(circle, "border-radius")).toBe("50%");
    expect(declaration(circle, "border")).toBe("1px solid var(--line)");
    expect(declaration(circle, "background")).toBe("var(--raised)");
    const sectionTitle = media(styles, PHONE, ".settings-section__title", true);
    expect(body(sectionTitle)).not.toMatch(/display:\s*none/);
    expect(declaration(sectionTitle, "position")).toBe("absolute");
    expect(declaration(sectionTitle, "clip")).toBe("rect(0 0 0 0)");
  });

  it("keeps the phone Back and Close circles above the generic icon rule", () => {
    // Both controls are IconButtons on a phone; the generic `.icon-btn`
    // rule follows the same specificity, so the circle must be declared
    // after it in source order, or the composed control computes 40px with
    // square corners. Compare the real AST rules under the phone query.
    const icon = findRules(".icon-btn", { path: "shared/styles/primitives.css", media: PHONE })[0];
    const close = findRules(".dialog__close", {
      path: "shared/styles/primitives.css",
      media: PHONE,
    })[0];
    if (!icon || !close) throw new Error("no phone icon or close rule");
    const circle = close.nodes?.find(
      (node) => node.type === "decl" && node.prop === "border-radius" && node.value === "50%",
    );
    if (!circle) throw new Error("the phone close is not the circle");
    expect(close.source?.start?.line ?? 0).toBeGreaterThan(icon.source?.start?.line ?? 0);
  });

  it("draws the page Back and the dialog Close as one floating phone circle", () => {
    // The shared page head and every dialog share the navigation step: the
    // 32px desktop square becomes the phone's raised 44px circle.
    for (const selector of [".page__back", ".dialog__close"]) {
      // One shared rule names both controls; findRules carries the grouped arm.
      const circle = media(styles, PHONE, selector, true);
      expect(declaration(circle, "width"), `${selector} width`).toBe("44px");
      expect(declaration(circle, "height"), `${selector} height`).toBe("44px");
      expect(declaration(circle, "border-radius"), `${selector} shape`).toBe("50%");
      expect(declaration(circle, "border"), `${selector} edge`).toBe("1px solid var(--line)");
      expect(declaration(circle, "background"), `${selector} surface`).toBe("var(--raised)");
      // The desktop step is still the 32px square with the 8px corner.
      const square = rule(styles, selector);
      expect(declaration(square, "width"), `${selector} desktop width`).toBe("var(--h-ctl-sm)");
      expect(declaration(square, "height"), `${selector} desktop height`).toBe("var(--h-ctl-sm)");
      expect(declaration(square, "border-radius"), `${selector} desktop shape`).toBe("var(--r-sm)");
    }
  });

  it("gives the Bot details pane the same white sheet and floating head", () => {
    const pane = media(styles, PHONE, ".bot-panel");
    expect(declaration(pane, "border-radius")).toBe("20px 20px 0 0");
    expect(declaration(pane, "background")).toBe("var(--raised)");
    expect(declaration(media(styles, PHONE, ".bot-panel .page__head"), "border-bottom")).toBe("0");
    expect(declaration(media(styles, PHONE, ".bot-panel .page__head"), "background")).toBe(
      "transparent",
    );
    const back = media(styles, PHONE, ".bot-panel .page__back");
    expect(declaration(back, "width")).toBe("44px");
    expect(declaration(back, "border-radius")).toBe("50%");
    expect(declaration(back, "background")).toBe("var(--raised)");
    const identity = media(styles, PHONE, ".bot-panel .page__identity");
    expect(declaration(identity, "height")).toBe("44px");
    expect(declaration(identity, "flex")).toBe("0 1 auto");
    expect(declaration(identity, "max-width")).toBe("100%");
    expect(declaration(identity, "border-radius")).toBe("999px");
    expect(declaration(identity, "background")).toBe("var(--raised)");
    const tabs = media(styles, PHONE, ".bot-panel__tabs");
    expect(declaration(tabs, "flex-wrap")).toBe("nowrap");
    expect(declaration(tabs, "overflow-x")).toBe("auto");
    expect(declaration(media(styles, PHONE, ".bot-panel .page__identity .bav"), "--bav-size")).toBe(
      "32px",
    );
    // The wide details pane keeps one compact line: the wrapper makes no box.
    expect(declaration(rule(styles, ".page__identity"), "display")).toBe("contents");
    // The pane's small title and its 44px pill survive the phone band.
    expect(declaration(rule(styles, ".bot-panel .page__titles h1"), "font-size")).toBe(
      "var(--text-lg)",
    );
    expect(panel).toContain('class="page__identity"');
    // The Library's filters and pins keep a finger's target under the tabs.
    expect(declaration(media(styles, PHONE, ".chip--button"), "min-height")).toBe(
      "var(--h-ctl-md)",
    );
    expect(declaration(media(styles, PHONE, ".bot-library__item"), "min-height")).toBe("44px");
    expect(declaration(media(styles, PHONE, ".bot-library__pin"), "width")).toBe("44px");
  });
});

describe("the phone Page viewer", () => {
  it("keeps 40px row actions under the shared page head", () => {
    // The head is PageHeader now: its Back is the shared circle, and the
    // viewer only owns the owner's row actions.
    expect(declaration(media(styles, PHONE, ".page-viewer__action"), "min-height")).toBe("40px");
    expect(declaration(media(styles, PHONE, ".page-viewer__action"), "width")).toBe("40px");
  });

  it("covers the main area on a wide viewport and the whole screen on a phone", () => {
    const viewer = rule(styles, ".page-viewer");
    // The roster stays beside the Page on a wide screen, so the viewer covers
    // the main area rather than the client.
    expect(declaration(viewer, "position")).toBe("absolute");
    expect(declaration(viewer, "inset")).toBe("0");
    expect(declaration(viewer, "z-index")).toBe("var(--z-overlay)");
    const phoneViewer = media(styles, PHONE, ".page-viewer");
    expect(declaration(phoneViewer, "position")).toBe("fixed");
    // The notch and the home indicator stay clear at every width; the phone
    // band adds the side insets its floating surfaces use.
    expect(declaration(rule(styles, ".page-viewer__head"), "padding")).toContain("var(--safe-top)");
    // The phone head states its whole padding once: the floating 44px Back
    // circle draws its ring outside itself, so the top edge leaves it room.
    const phoneHead = media(styles, PHONE, ".page-viewer__head");
    for (const inset of ["safe-top", "safe-right", "safe-left"]) {
      expect(declaration(phoneHead, "padding"), `phone head ${inset}`).toContain(`var(--${inset})`);
    }
    expect(declaration(rule(styles, ".page-viewer__body"), "padding-bottom")).toContain(
      "var(--safe-bottom)",
    );
    // The phone head keeps the title's room by making the owner's controls
    // icons.
    expect(declaration(media(styles, PHONE, ".page-viewer__action-label"), "display")).toBe("none");
    // The title takes the room the actions leave, and the meta line clips on
    // one line instead of colliding with the owner's controls at 320px.
    const titles = rule(styles, ".page-viewer__head .page__titles");
    expect(declaration(titles, "flex")).toBe("1 1 0");
    expect(declaration(titles, "min-width")).toBe("0");
    expect(declaration(titles, "overflow")).toBe("hidden");
    const meta = rule(styles, ".page-viewer__meta");
    expect(declaration(meta, "white-space")).toBe("nowrap");
    expect(declaration(meta, "overflow")).toBe("hidden");
    expect(declaration(meta, "text-overflow")).toBe("ellipsis");
    // The viewer is an overlay the Chat renders beneath, not a route: the Chat
    // column stays on the page while the Page is open.
    expect(chatView).toContain("<Show when={openPage()}>");
  });

  it("keeps setup and package details inside the shell's single safe area", () => {
    // Neither surface has a header inset of its own: both render inside .app,
    // so the shell's padding is their only and authoritative avoidance.
    expect(body(rule(styles, ".setup"))).not.toMatch(/safe-area-inset/);
    expect(body(rule(library, ".library__head"))).not.toMatch(/safe-area-inset/);
    expect(body(rule(styles, ".group-sheet__form"))).not.toMatch(/safe-area-inset/);
    expect(body(rule(chat, ".composer"))).not.toMatch(/safe-area-inset/);
    expect(body(rule(chat, ".chat__head"))).not.toMatch(/safe-area-inset/);
    // The four tokens are the shell's insets. The two standalone surfaces
    // (the Chat ground and the device page) own their insets because they are
    // not inside the shell; no other slice may add a fifth, however small.
    const allowed = new Set([
      "shared/styles/tokens.css",
      "pages/chat/ui/ChatView.css",
      "shared/terminal/terminal.css",
    ]);
    const occurrences = readAllSheets().flatMap(({ path, css: sheet }) =>
      [...sheet.matchAll(/env\(safe-area-inset/g)].map(() => path),
    );
    expect(new Set(occurrences)).toEqual(allowed);
    expect(occurrences).toHaveLength(7);
    expect(occurrences.filter((path) => path === "shared/styles/tokens.css")).toHaveLength(4);
  });
});

describe("the phone Plugins rows", () => {
  it("keeps a row's text and action beside its 40px icon slot", () => {
    const selector =
      ".library__row:has(> .plugin-row__icon, > .plugin-row__glyph) > .library__server";
    expect(declaration(media(library, PHONE, selector, true), "flex")).toBe(
      "1 1 calc(100% - 52px)",
    );
    const actions = media(
      library,
      PHONE,
      ".library__row:has(> .plugin-row__icon, > .plugin-row__glyph) > .library__actions",
    );
    expect(declaration(actions, "flex")).toBe("0 0 calc(100% - 52px)");
    expect(declaration(actions, "margin-left")).toBe("52px");
  });
});

describe("the phone Chat header's remaining controls", () => {
  it("keeps the Bot name's floor and collapses Subagent to one circle", () => {
    // The Bot's name never collapses into an ellipsis at 390px or 320px: the
    // identity pill keeps a readable floor and grows into the line's spare room.
    const identity = media(chat, SMALL, ".chat__identity");
    expect(declaration(identity, "min-width")).toBe("112px");
    expect(declaration(identity, "flex")).toBe("1 1 auto");

    // The Subagent control is one 40px circle of glyph and count at the phone's
    // touch floor instead of a clipped sentence.
    const pill = media(chat, SMALL, ".chat__background");
    expect(declaration(pill, "width")).toBe("40px");
    expect(declaration(pill, "min-width")).toBe("40px");
    expect(declaration(pill, "padding")).toBe("0");
    expect(declaration(media(chat, PHONE, ".chat__background"), "height")).toBe("40px");
    expect(declaration(media(chat, SMALL, ".chat__background-glyph"), "display")).toBe(
      "inline-flex",
    );
    const badge = media(chat, SMALL, ".chat__background-count");
    expect(declaration(badge, "display")).toBe("grid");
    expect(declaration(badge, "position")).toBe("absolute");
    // The words stay in the document for assistive technology, so the circle
    // keeps a name while the badge carries the count.
    const label = media(chat, SMALL, ".chat__background-label");
    expect(declaration(label, "position")).toBe("absolute");
    expect(declaration(label, "clip-path")).toBe("inset(50%)");
    for (const part of [
      "chat__background-glyph",
      "chat__background-count",
      "chat__background-label",
    ]) {
      expect(chatView).toContain(part);
    }
  });

  it("gives the Group switch the full row and the overflow a standard circle", () => {
    // No empty track at either end of the three labels.
    expect(declaration(media(chat, SMALL, ".chat__group-view"), "width")).toBe("100%");
    expect(declaration(media(chat, SMALL, ".chat__group-view"), "flex-basis")).toBe("100%");
    // The three children share the track across the whole phone band, not only
    // at the narrowest width: the 561-900 segment keeps the same equal step.
    expect(declaration(media(chat, PHONE, ".chat__group-view-button"), "flex")).toBe("1 1 0");

    const more = media(chat, PHONE, ".chat__group-more");
    expect(declaration(more, "width")).toBe("40px");
    expect(declaration(more, "height")).toBe("40px");
    expect(declaration(more, "border")).toBe("1px solid var(--line)");
    expect(declaration(more, "border-radius")).toBe("50%");
    expect(declaration(more, "background")).toBe("var(--raised)");
  });

  it("raises the compaction mark to the phone touch floor", () => {
    expect(declaration(media(chat, PHONE, ".chat__compacted"), "min-height")).toBe("40px");
  });

  it("keeps the Activity card's words off its phone edge", () => {
    expect(declaration(media(activity, SMALL, ".activity__reason", true), "padding-right")).toBe(
      "12px",
    );
    expect(declaration(media(activity, SMALL, ".activity__details", true), "padding-right")).toBe(
      "12px",
    );
  });
});
