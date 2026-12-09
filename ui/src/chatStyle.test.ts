// The Chat surface's stylesheet contract: the geometry the reference fixes
// (bubble width, padding and radius, the centred time groups, the reading
// column, the single-line pill and its circular send control, the in-chat card
// shells) is stated here so a quiet change to a number fails a fast test. The
// values are measured live in a browser as well; jsdom has no layout, so the
// stylesheet itself is what this test can check.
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

function rule(path: string, selector: string): Rule {
  const found = findRules(selector, { path }).filter(
    (candidate) => mediaQueries(candidate).length === 0,
  );
  return exactRule(found, selector);
}

// A selector may share its rule with another, and a file may state it twice
// (the base rule and a media override), so the property picks the rule meant.
function ruleWith(path: string, selector: string, property: string): Rule {
  const found = findRules(selector, { path }).filter(
    (candidate) => declValue(candidate, property) !== undefined,
  );
  if (!found[0]) throw new Error(`no ${selector} rule with ${property}`);
  return found[0];
}

function media(path: string, query: string, selector: string): Rule {
  const found = findRules(selector, { path, media: query });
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

const view = "pages/chat/ui/ChatView.css";
const component = [
  read("src", "pages", "chat", "ui", "ChatView.tsx"),
  read("src", "pages", "chat", "ui", "chat", "ChatHeader.tsx"),
  read("src", "pages", "chat", "ui", "chat", "MessageTimeline.tsx"),
].join("\n");
const markdown = "shared/ui/Markdown/Markdown.css";
const approvals = "pages/chat/ui/ApprovalCard.css";
const activity = "pages/chat/ui/ActivityCard.css";
const activityTab = "pages/chat/ui/botPanel/ActivityTab.css";
const pageViewer = "pages/chat/ui/PageViewer.css";
const taskCard = "shared/ui/TaskCard/TaskCard.css";

describe("the turn's actions and the composer's mode", () => {
  it("floats the actions without ever changing the turn's height", () => {
    const bar = rule(view, ".chat__turn-actions");
    expect(declaration(bar, "position")).toBe("absolute");
    expect(declaration(bar, "opacity")).toBe("0");
    expect(declaration(bar, "pointer-events")).toBe("none");
    expect(body(bar)).not.toMatch(/(?:^|;)\s*(?:height|min-height|margin):/);
    const shown = ruleWith(view, ".chat__turn:hover .chat__turn-actions", "opacity");
    expect(declaration(shown, "opacity")).toBe("1");
    expect(body(shown)).not.toMatch(/(?:^|;)\s*(?:height|min-height|margin):/);
    // A focused action reveals the bar too, so the keyboard can reach it.
    expect(
      declaration(
        ruleWith(view, ".chat__turn:focus-within .chat__turn-actions", "opacity"),
        "opacity",
      ),
    ).toBe("1");
    // The old reply control grew on hover; it is gone.
    expect(css(view)).not.toContain(".chat__turn:hover .chat__reply");
    expect(declaration(media(view, "(max-width: 900px)", ".chat__turn-actions"), "opacity")).toBe(
      "1",
    );
    expect(declaration(media(view, "(max-width: 900px)", ".chat__turn-action"), "min-height")).toBe(
      "40px",
    );
    expect(declaration(media(view, "(max-width: 900px)", ".chat__turn-actions"), "position")).toBe(
      "static",
    );
    // A User's bar takes the empty start of the line; a Bot's takes the end.
    const userBar = rule(view, ".chat__turn--user .chat__turn-actions");
    expect(declaration(userBar, "left")).toBe("0");
    expect(declaration(userBar, "right")).toBe("auto");
  });

  it("keeps a Group turn's bar clear of a one-line bubble", () => {
    // The bar floats at the end of the author line. The line reserves at least
    // the bar's height (its 24px action targets plus the bar's 1px edges), so
    // the bar never reaches a one-line bubble below it.
    const bar = rule(view, ".chat__turn-actions");
    expect(declaration(bar, "position")).toBe("absolute");
    expect(declaration(bar, "top")).toBe("0");
    const action = Number.parseFloat(declaration(rule(view, ".chat__turn-action"), "min-height"));
    const line = Number.parseFloat(declaration(rule(view, ".chat__author-line"), "min-height"));
    expect(line).toBeGreaterThanOrEqual(action + 2);
    // The bar follows the bubble in the stream, so a phone's flow order puts it
    // below the Message rather than between the author line and the bubble.
    const body = component.indexOf('<div class="chat__body">');
    const actions = component.indexOf('<div class="chat__turn-actions">');
    expect(body).toBeGreaterThan(-1);
    expect(actions).toBeGreaterThan(body);
  });

  it("puts a Task card on the reading column and sizes its label column", () => {
    expect(declaration(rule(taskCard, ".task-card"), "width")).toBe(
      "min(100%, var(--measure-read))",
    );
    expect(declaration(rule(taskCard, ".task-card__label"), "grid-template-columns")).toBe(
      "minmax(64px, max-content) minmax(0, 1fr)",
    );
  });
});

describe("the Group header with an open Thread", () => {
  it("wraps only what no longer fits and keeps the Group's name readable", () => {
    const head = media(view, "(max-width: 1280px)", ".chat--thread .chat__head--group");
    expect(declaration(head, "flex-wrap")).toBe("wrap");
    expect(
      declaration(media(view, "(max-width: 1280px)", ".chat--thread .chat__titles"), "flex"),
    ).toBe("1 1 auto");
  });
});

describe("the opt-in Run details entries", () => {
  it("reveals a reply entry beside the bubble with opacity only and keeps its phone target", () => {
    const bubbleRow = rule(view, ".chat__bubble-row");
    expect(declaration(bubbleRow, "flex-direction")).toBe("row");
    expect(declaration(bubbleRow, "align-items")).toBe("flex-end");
    expect(declaration(rule(view, ".chat__turn--user .chat__bubble-row"), "justify-content")).toBe(
      "flex-end",
    );
    const actions = rule(view, ".chat__bot-actions");
    expect(declaration(actions, "flex")).toBe("none");
    expect(declaration(actions, "opacity")).toBe("0");
    expect(declaration(actions, "pointer-events")).toBe("none");
    expect(body(actions)).not.toMatch(/(?:^|;)\s*(?:height|min-height|margin):/);
    const actionsShown = ruleWith(view, ".chat__turn:hover .chat__bot-actions", "opacity");
    expect(declaration(actionsShown, "opacity")).toBe("1");
    expect(body(actionsShown)).not.toMatch(/(?:^|;)\s*(?:height|min-height|margin|padding):/);
    expect(
      declaration(
        ruleWith(view, ".chat__turn:focus-within .chat__bot-actions", "opacity"),
        "opacity",
      ),
    ).toBe("1");
    // A Card-only Bot turn renders no bubble; keep its opt-in Run entry out of
    // flow on wide columns so the hidden row reserves no blank height above the
    // Card, and restore static flow on phones.
    const bubbleless = rule(
      view,
      ":where(.chat__bubble-row:not(:has(.chat__bubble))) .chat__bot-actions",
    );
    expect(declaration(bubbleless, "position")).toBe("absolute");
    expect(declaration(media(view, "(max-width: 900px)", ".chat__bot-actions"), "position")).toBe(
      "static",
    );
    const entry = rule(view, ".chat__run-entry");
    expect(declaration(entry, "opacity")).toBe("0");
    expect(declaration(entry, "pointer-events")).toBe("none");
    const shown = ruleWith(view, ".chat__turn:hover .chat__run-entry", "opacity");
    expect(declaration(shown, "opacity")).toBe("1");
    expect(body(shown)).not.toMatch(/(?:^|;)\s*(?:height|min-height|margin|padding):/);
    expect(
      declaration(
        ruleWith(view, ".chat__turn:focus-within .chat__run-entry", "opacity"),
        "opacity",
      ),
    ).toBe("1");
    expect(
      declaration(media(view, "(max-width: 900px)", ".chat__bubble-row"), "flex-direction"),
    ).toBe("column");
    expect(
      declaration(
        media(view, "(max-width: 900px)", ".chat__turn--user .chat__bubble-row"),
        "align-items",
      ),
    ).toBe("flex-end");
    const phone = media(view, "(max-width: 900px)", ".chat__run-entry");
    expect(declaration(phone, "position")).toBe("static");
    expect(declaration(phone, "opacity")).toBe("1");
    expect(declaration(phone, "min-height")).toBe("40px");
  });

  it("keeps Activity and Recent runs row actions at the touch floor", () => {
    expect(declaration(rule(activity, ".activity__details"), "min-height")).toBe("40px");
    expect(declaration(rule(activityTab, ".bot-recent-runs__row"), "min-height")).toBe("40px");
    expect(
      declaration(
        rule(activityTab, ".bot-recent-runs__retry,\n.bot-recent-runs__more"),
        "min-height",
      ),
    ).toBe("40px");
  });
});

describe("the Chat conversation surface", () => {
  it("draws every turn as one bubble with no tail and no per-Message border", () => {
    const bubble = rule(view, ".chat__bubble");
    expect(declaration(bubble, "max-width")).toBe("82%");
    expect(declaration(bubble, "padding")).toBe("12px 16px");
    expect(declaration(bubble, "border-radius")).toBe("var(--r-bubble)");
    expect(declaration(bubble, "background")).toBe("var(--accent-wash)");
    expect(body(bubble)).not.toMatch(/(?:^|;)\s*border:/);
    // The User's end is ink, which turns over into a light bubble in the dark
    // theme; both bubbles keep the same corner and padding.
    const user = rule(view, ".chat__bubble--user");
    expect(declaration(user, "background")).toBe("var(--ink)");
    expect(declaration(user, "color")).toBe("var(--bg)");
  });

  it("renders Message Markdown inside the bubble's existing measure", () => {
    expect(declaration(rule(view, ".chat__text--markdown"), "white-space")).toBe("normal");
    const code = rule(markdown, ".md-code");
    expect(declaration(code, "border-radius")).toBe("10px");
    expect(declaration(code, "background")).toBe("var(--raised)");
    const copy = rule(markdown, ".md-code__copy");
    expect(declaration(copy, "width")).toBe("40px");
    expect(declaration(copy, "height")).toBe("40px");
    const table = rule(markdown, ".md-table");
    expect(declaration(table, "overflow-x")).toBe("auto");
    expect(declaration(table, "border-radius")).toBe("10px");
    expect(declaration(rule(markdown, ".md-inline-code"), "font")).toContain("13px");
    // Markdown never widens the Message: the bubble's shared measure remains.
    expect(declaration(rule(view, ".chat__bubble"), "max-width")).toBe("82%");
  });

  it("keeps the reading column and the reference's bubble share", () => {
    expect(declaration(rule(view, ".chat"), "--chat-read")).toBe("720px");
    const row = ruleWith(view, ".chat-row", "width");
    expect(declaration(row, "width")).toBe("min(100%, var(--chat-read))");
    // Grok Bot's airy bubble takes ~82% of the reading column so long Markdown
    // replies breathe without spanning edge to edge.
    const bubble = declaration(rule(view, ".chat__bubble"), "max-width");
    const share = Number.parseInt(bubble, 10);
    expect(share).toBeGreaterThanOrEqual(79);
    expect(share).toBeLessThanOrEqual(84);
    // A phone widens the bubble against the narrow column; the spec states it.
    expect(declaration(media(view, "(max-width: 560px)", ".chat__bubble"), "max-width")).toBe(
      "86%",
    );
  });

  it("lands at the newest Message without animating the initial scroll", () => {
    // The stream's programmatic foot placement is a landing, not a transition.
    // CSS smooth scrolling also animates `scrollTop` assignments, so a long
    // Chat visibly runs from its first Message to its newest on every open.
    expect(body(rule(view, ".chat__stream"))).not.toMatch(/scroll-behavior:\s*smooth/);
  });

  it("keeps the composer in the stream's reading column at every width", () => {
    // One gutter token drives both the stream's padding and the composer's
    // width, so the pill's edges are the row's edges wherever the column caps.
    const chat = rule(view, ".chat");
    expect(declaration(chat, "--chat-read")).toBe("720px");
    expect(declaration(chat, "--chat-gutter")).toBe("24px");
    expect(declaration(rule(view, ".chat__stream"), "padding")).toBe(
      "22px var(--chat-gutter) 16px",
    );
    expect(declaration(rule(view, ".composer"), "width")).toBe(
      "min(calc(100% - 2 * var(--chat-gutter)), var(--chat-read))",
    );
    const row = ruleWith(view, ".chat-row", "width");
    expect(declaration(row, "width")).toBe("min(100%, var(--chat-read))");
    // The narrow band moves the one gutter token, and the composer keeps the
    // shared width expression instead of its own margin.
    const narrow = media(view, "(max-width: 900px)", ".chat");
    expect(declaration(narrow, "--chat-gutter")).toBe("14px");
    expect(declaration(media(view, "(max-width: 900px)", ".chat__stream"), "padding")).toBe(
      "28px var(--chat-gutter) 6px",
    );
    // No second copy of the width math survives in the file.
    expect(css(view)).not.toContain("100% - 40px");
    expect(css(view)).not.toContain("calc(100% - 24px)");
  });

  it("states a span's time once, centred and quiet", () => {
    const group = rule(view, ".chat__day,\n.chat__time");
    expect(declaration(group, "justify-content")).toBe("center");
    expect(declaration(group, "color")).toBe("var(--ink-time)");
    expect(declaration(group, "font-size")).toBe("var(--text-sm)");
    // The Chat's author label stays available to assistive technology without
    // taking a visible row; Group author rows have their own layout.
    expect(declaration(rule(view, ".chat__author-sr"), "clip")).toBe("rect(0 0 0 0)");
  });

  it("keeps one quiet header line over the stream", () => {
    const head = rule(view, ".chat__head");
    expect(declaration(head, "min-height")).toBe("52px");
    // The header's line starts and ends on the reading column's edges, so the
    // Bot's identity lines up with the first bubble and the controls with the
    // composer's end.
    expect(declaration(head, "padding-inline")).toBe(
      "max(var(--chat-gutter), calc((100% - var(--chat-read)) / 2))",
    );
    // The reference draws no rule between the header and the stream, and no
    // second line under the name: the Computer lives in the panels.
    expect(body(head)).not.toMatch(/(?:^|;)\s*border(?:-(?:top|bottom))?:/);
    expect(component).not.toContain("chat__sub");
    const title = rule(view, ".chat__titles h1");
    expect(declaration(title, "font-size")).toBe("var(--text-md)");
    expect(declaration(title, "font-weight")).toBe("500");
    // The screen toggle is a quiet 32px icon-only control in the wide header;
    // the phone band restores its pill and word.
    const toggle = rule(view, ".chat__screen");
    expect(declaration(toggle, "width")).toBe("32px");
    expect(declaration(toggle, "height")).toBe("32px");
    // A quiet glyph button: no edge, no fill until it is hovered or open.
    expect(declaration(toggle, "border")).toBe("0");
    expect(declaration(toggle, "background")).toBe("transparent");
    expect(declaration(rule(view, ".chat__screen-long"), "display")).toBe("none");
    // Every pill in the line stands at the reference's 28px bar step, the
    // Subagent pill included, so the controls sit flush with each other.
    const background = rule(view, ".chat__background");
    expect(declaration(background, "height")).toBe("var(--h-pill-bar)");
    expect(declaration(background, "padding")).toBe("0 8px");
    // The waiting pill is the one solid-ink control with inverse words and no
    // edge in either theme.
    const attention = rule(view, ".chat__attention");
    expect(declaration(attention, "height")).toBe("28px");
    expect(declaration(attention, "border")).toBe("none");
    expect(declaration(attention, "background")).toBe("var(--ink)");
    expect(declaration(attention, "color")).toBe("var(--attention-ink)");
    // The Subagent pill's glyph and count badge are the phone's narrow shape:
    // above the phone band the words say the same thing.
    expect(declaration(ruleWith(view, ".chat__background-glyph", "display"), "display")).toBe(
      "none",
    );
    expect(declaration(ruleWith(view, ".chat__background-count", "display"), "display")).toBe(
      "none",
    );
  });

  it("draws the Bot's picture and name as one quiet details control", () => {
    // One focus target opens the details panel: the picture leads the name, and
    // a quiet chevron says the line opens a surface rather than being text.
    const name = rule(view, ".chat__name");
    expect(declaration(name, "display")).toBe("inline-flex");
    expect(declaration(name, "align-items")).toBe("center");
    expect(declaration(name, "gap")).toBe("8px");
    expect(declaration(name, "border-radius")).toBe("var(--r-sm)");
    const words = rule(view, ".chat__name-text");
    expect(declaration(words, "display")).toBe("block");
    expect(declaration(words, "text-overflow")).toBe("ellipsis");
    expect(declaration(words, "white-space")).toBe("nowrap");
    const chevron = rule(view, ".chat__name-chev");
    expect(declaration(chevron, "flex")).toBe("none");
    expect(declaration(chevron, "width")).toBe("15px");
    expect(declaration(chevron, "height")).toBe("15px");
    expect(declaration(chevron, "color")).toBe("var(--ink-4)");
    expect(component).toContain('class="chat__name-chev"');
    // The picture is part of the control, not a target of its own.
    expect(component).toContain('<span class="chat__avatar">');
    expect(component).not.toContain('<button class="chat__avatar"');
  });

  it("points an empty Chat's first line and prompts at the composer", () => {
    // The start state sits on the reading column's centre, at the foot of the
    // stream just above the composer, so the prompts lead into the field.
    const empty = ruleWith(view, ".chat__empty", "flex");
    expect(declaration(empty, "flex")).toBe("1 0 auto");
    expect(declaration(empty, "justify-content")).toBe("flex-end");
    expect(declaration(empty, "align-items")).toBe("center");
    expect(declaration(empty, "text-align")).toBe("center");
    // A long Bot name wraps instead of running out of the column.
    const heading = rule(view, ".chat__empty h2");
    expect(declaration(heading, "overflow-wrap")).toBe("anywhere");
    const chips = rule(view, ".chat__empty .chips");
    expect(declaration(chips, "justify-content")).toBe("center");
    expect(declaration(chips, "margin-top")).toBe("var(--sp-4)");
    // A phone keeps the start state close to its composer too.
    expect(declaration(media(view, "(max-width: 900px)", ".chat__empty"), "padding")).toBe(
      "var(--sp-5) 0 10px",
    );
  });

  it("spaces a turn by who wrote it, and holds the cards apart", () => {
    // The reference puts consecutive same-author bubbles 4px apart and opens
    // about 16px where the author changes. The stream's own gap is gone, so
    // the rows carry the spacing and the cards keep the author-change beat.
    expect(declaration(rule(view, ".chat__stream"), "gap")).toBe("0");
    expect(declaration(ruleWith(view, ".chat-row", "margin-top"), "margin-top")).toBe("16px");
    const same = findRules(".chat-row--bot + .chat-row--bot", { path: view })[0];
    if (!same) throw new Error("no consecutive Bot row rule");
    expect(declaration(same, "margin-top")).toBe("4px");
    expect(same.selector).toContain(".chat-row--user + .chat-row--user");
    expect(declaration(rule(view, ".chat__stream > :first-child"), "margin-top")).toBe("0");
    expect(component).toContain("chat-row--bot");
    expect(component).toContain("chat-row--user");
  });

  it("draws the composer as one pill with a circular ink send control", () => {
    const pill = rule(view, ".composer__pill");
    expect(declaration(pill, "border-radius")).toBe("25px");
    expect(declaration(pill, "align-items")).toBe("flex-end");
    expect(declaration(pill, "border")).toBe("1px solid var(--control-line)");
    expect(declaration(pill, "background")).toBe("var(--raised)");
    // The field grows inside the pill instead of adding rows to a card.
    expect(declaration(rule(view, ".composer__input"), "field-sizing")).toBe("content");
    const send = rule(view, ".btn.composer__send");
    expect(declaration(send, "border-radius")).toBe("50%");
    expect(declaration(send, "width")).toBe("36px");
    // A disabled send is the quiet surface, not a faded black circle.
    const disabled = rule(view, ".btn.composer__send:disabled");
    expect(declaration(disabled, "opacity")).toBe("1");
    expect(declaration(disabled, "background")).toBe("var(--sunken)");
    expect(declaration(disabled, "color")).toBe("var(--ink-4)");
    // The keyboard hint is for assistive tech; the pill shows no copy beside
    // its controls.
    expect(declaration(rule(view, ".composer__hint"), "clip")).toBe("rect(0 0 0 0)");
    // A phone's primary controls meet the touch floor.
    expect(declaration(media(view, "(max-width: 900px)", ".btn.composer__send"), "width")).toBe(
      "40px",
    );
    // The 561-900 band keeps the `+` circle beside the field.
    expect(declaration(media(view, "(max-width: 900px)", ".composer__attach"), "width")).toBe(
      "44px",
    );
    // The 560px band folds the `+` into the one pill at the touch floor.
    expect(declaration(media(view, "(max-width: 560px)", ".composer__attach"), "width")).toBe(
      "40px",
    );
  });

  it("gives the in-chat cards the reference's inline card shell", () => {
    for (const [name, path] of [
      ["approval", approvals],
      ["activity", activity],
    ] as const) {
      const shell = rule(path, name === "approval" ? ".approval" : ".activity");
      expect(declaration(shell, "background"), `${name} surface`).toBe("var(--raised)");
      expect(declaration(shell, "border"), `${name} border`).toBe("1px solid var(--line)");
      expect(declaration(shell, "border-radius"), `${name} corner`).toBe("var(--r-xl)");
    }
  });

  it("raises the compaction mark to the desktop control step", () => {
    // The mark is a control: it keeps the 32px step rather than the height of
    // its own text line.
    expect(declaration(rule(view, ".chat__compacted"), "min-height")).toBe("32px");
  });

  it("sizes image File previews with a definite width so file-only bubbles align flush", () => {
    // A percentage inside `min(100%, 320px)` lets the 4:3 preview's max-height
    // inflate a shrink-to-fit bubble past 320px, leaving a transparent gap on
    // right-aligned User turns. A definite 320px width capped by max-width: 100%
    // keeps the bubble tight at wide viewports and still shrinks on phones.
    const preview = rule(pageViewer, ".file-card--preview");
    expect(declaration(preview, "width")).toBe("320px");
    expect(declaration(preview, "max-width")).toBe("100%");
  });

  it("lets a Question option grow with a wrapped answer", () => {
    // A choice that wraps keeps its leading instead of clipping the second line
    // against the control step, and never falls under the 40px target.
    const option = rule(approvals, ".question__option");
    expect(declaration(option, "height")).toBe("auto");
    expect(declaration(option, "min-height")).toBe("var(--h-ctl-md)");
    expect(declaration(option, "padding")).toBe("8px 12px");
    expect(declaration(option, "line-height")).toBe("1.4");
  });
});
