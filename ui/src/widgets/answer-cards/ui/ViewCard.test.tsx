import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Card, FileSummary } from "@/shared/api";
import { resetTooltipModality } from "@/shared/ui/Tooltip";
import { declValue, findRules, readAllSheets } from "@/test/cssAudit";
import ViewCard from "./ViewCard";
import { VIEW_CARD_KIND, viewCardReference } from "./viewCardReference";

const FIRST_IMAGE = "11111111-1111-4111-8111-111111111111";
const SECOND_IMAGE = "22222222-2222-4222-8222-222222222222";
const THIRD_IMAGE = "33333333-3333-4333-8333-333333333333";

function cardOf(input: unknown): Card {
  return {
    kind: VIEW_CARD_KIND,
    file: null,
    input,
    result: null,
    csp: null,
  };
}

function fileOf(id: string, name: string): FileSummary {
  return {
    id,
    chat: "c1",
    name,
    media_type: "image/png",
    size: 2048,
    sha256: "ab".repeat(32),
    author: { kind: "user", id: "u1" },
    at: "2026-01-01T00:00:00.000Z",
    seq: "1",
  };
}

function filesOf(...files: FileSummary[]): Record<string, FileSummary> {
  return Object.fromEntries(files.map((file) => [file.id, file]));
}

function iconHref(scope: ParentNode, name: string): string | null {
  return scope.querySelector(`use[href$="#i-${name}"]`)?.getAttribute("href") ?? null;
}

function ancestorWithClass(element: Element, className: string): HTMLElement | null {
  let current: Element | null = element;
  while (current !== null) {
    if (current instanceof HTMLElement && current.classList.contains(className)) return current;
    current = current.parentElement;
  }
  return null;
}

function descendantWithClass(root: Element | null, className: string): HTMLElement | null {
  if (!root) return null;
  for (const child of root.children) {
    if (!(child instanceof HTMLElement)) continue;
    if (child.classList.contains(className)) return child;
    const nested = descendantWithClass(child, className);
    if (nested) return nested;
  }
  return null;
}

function descendantsWithClass(root: Element | null, className: string): HTMLElement[] {
  if (!root) return [];
  const found: HTMLElement[] = [];
  for (const child of root.children) {
    if (!(child instanceof HTMLElement)) continue;
    if (child.classList.contains(className)) found.push(child);
    found.push(...descendantsWithClass(child, className));
  }
  return found;
}

function metric(label: string, value: string, note?: string) {
  return { kind: "metric" as const, label, value, ...(note === undefined ? {} : { note }) };
}

afterEach(() => {
  resetTooltipModality();
  cleanup();
  document.body.replaceChildren();
  Reflect.deleteProperty(navigator, "clipboard");
});

describe("ViewCard", () => {
  it("renders all nine primitives and handles local tab switching and fold disclosure", async () => {
    const onPrompt = vi.fn();
    const card = cardOf({
      title: "Q3 Plan Summary 👨‍💻",
      subtitle: "50-person team estimate",
      body: [
        {
          kind: "row",
          items: [
            { kind: "metric", label: "Monthly", value: "$4,200", note: "-18%", tone: "success" },
            { kind: "metric", label: "Migration", value: "2 weeks" },
          ],
        },
        { kind: "divider" },
        {
          kind: "tabs",
          items: [
            {
              label: "Breakdown",
              body: [
                { kind: "detail", label: "Hosted Compute", value: "$2,800" },
                { kind: "meter", label: "Budget used", value: 120, max: 100 },
                {
                  kind: "fold",
                  title: "Tab fold",
                  body: [{ kind: "text", text: "Kept across tab switches." }],
                },
              ],
            },
            {
              label: "Risks",
              body: [
                { kind: "badge", label: "Low risk", tone: "success" },
                { kind: "text", text: "# Heading\n\nVerify **90-day** retention.", muted: true },
              ],
            },
          ],
        },
        {
          kind: "fold",
          title: "Assumptions",
          body: [{ kind: "text", text: "200 runs/day at 12k tokens." }],
        },
      ],
      actions: [
        { kind: "prompt", text: "Generate a Q3 Page" },
        { kind: "copy", label: "Copy summary", text: "Monthly $4,200 (-18%)" },
      ],
    });

    const [activeCard, setActiveCard] = createSignal<Card>(card);
    const view = render(() => <ViewCard card={activeCard()} onPrompt={onPrompt} />);

    expect(screen.getByText("Q3 Plan Summary 👨‍💻")).toBeTruthy();
    expect(screen.getByText("50-person team estimate")).toBeTruthy();
    expect(screen.getByText("$4,200")).toBeTruthy();
    expect(screen.getByText("Hosted Compute")).toBeTruthy();
    const progress = screen.getByRole("progressbar", { name: "Budget used" });
    expect(progress.getAttribute("aria-valuetext")).toBe("120 / 100");

    // Open fold inside Tab 0, switch to Tab 1 via keyboard, verify heading level (h4, not h2),
    // and confirm refreshing with a structurally equal card preserves tab selection and fold state.
    const tabFold = view.container.querySelector<HTMLDetailsElement>(
      ".view-card__tabpanel .view-card__fold",
    );
    const tabFoldSummary = tabFold?.querySelector("summary");
    if (!tabFold || !tabFoldSummary) throw new Error("missing tab fold");
    await fireEvent.click(tabFoldSummary);
    expect(tabFold.open).toBe(true);

    const tablist = screen.getByRole("tablist", { name: "Q3 Plan Summary 👨‍💻" });
    await fireEvent.keyDown(tablist, { key: "ArrowRight" });
    expect(screen.getByText("Low risk")).toBeTruthy();
    expect(screen.getByText("90-day")).toBeTruthy();
    expect(screen.getByRole("heading", { level: 4, name: "Heading" })).toBeTruthy();

    // Structurally equal card refresh keeps Tab 1 active and Tab 0's fold open.
    setActiveCard(structuredClone(card));
    expect(screen.getByRole("tab", { name: "Risks" }).getAttribute("aria-selected")).toBe("true");
    await fireEvent.click(screen.getByRole("tab", { name: "Breakdown" }));
    expect(tabFold.open).toBe(true);

    // Open outer fold locally via Disclosure summary trigger.
    const outerFolds = view.container.querySelectorAll<HTMLDetailsElement>(
      ".view-card__body > .view-card__fold",
    );
    const foldDetails = outerFolds[0];
    const foldTrigger = foldDetails?.querySelector("summary");
    expect(foldDetails?.open).toBe(false);
    expect(foldTrigger?.getAttribute("aria-expanded")).toBe("false");
    if (!foldTrigger) throw new Error("missing fold summary");
    await fireEvent.click(foldTrigger);
    expect(foldDetails?.open).toBe(true);
    expect(foldTrigger.getAttribute("aria-expanded")).toBe("true");
    expect(screen.getByText("200 runs/day at 12k tokens.")).toBeTruthy();

    // Prompt action fills composer with exact visible text.
    await fireEvent.click(screen.getByRole("button", { name: "Generate a Q3 Page" }));
    expect(onPrompt).toHaveBeenCalledWith("Generate a Q3 Page");

    // Copy action writes the payload to the clipboard and announces feedback.
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });
    await fireEvent.click(screen.getByRole("button", { name: "Copy summary" }));
    expect(writeText).toHaveBeenCalledWith("Monthly $4,200 (-18%)");
  });

  it("hides prompt actions on read-only surfaces while keeping copy actions", () => {
    const card = cardOf({
      title: "Archived summary",
      body: [{ kind: "detail", label: "Status", value: "Done" }],
      actions: [
        { kind: "prompt", text: "Follow up" },
        { kind: "copy", label: "Copy status", text: "Done" },
        { kind: "link", label: "Open archive", url: "https://example.com/archive" },
      ],
    });

    render(() => <ViewCard card={card} />);

    expect(screen.queryByRole("button", { name: "Follow up" })).toBeNull();
    expect(screen.getByRole("button", { name: "Copy status" })).toBeTruthy();
    expect(screen.getByRole("link", { name: "Open archive" })).toBeTruthy();
  });

  it("tolerantly skips unknown future node kinds and falls back when no known nodes remain", () => {
    const forward = cardOf({
      title: "Future Card",
      future_field: true,
      body: [
        { kind: "sparkline", points: [1, 2, 3] },
        {
          kind: "fold",
          title: "Outer",
          body: [
            {
              kind: "tabs",
              items: [
                { label: "A", body: [{ kind: "divider" }] },
                { label: "B", body: [{ kind: "divider" }] },
              ],
            },
          ],
        },
        { kind: "detail", label: "Fallback", value: "Kept", extra: 1 },
      ],
      actions: [
        { kind: "future_action", label: "Skip me" },
        { kind: "copy", label: "Keep me", text: "ok" },
      ],
    });
    const parsed = viewCardReference(forward);
    expect(parsed).not.toBeNull();
    expect(parsed?.body).toHaveLength(1);
    expect(parsed?.body[0]).toEqual({ kind: "detail", label: "Fallback", value: "Kept" });
    expect(parsed?.actions).toEqual([{ kind: "copy", label: "Keep me", text: "ok" }]);

    // Non-bare Cards carrying external metadata (server) fall back to placeholder.
    const nonBare: Card = {
      ...cardOf({ title: "Spoofed", body: [{ kind: "divider" }] }),
      server: "mcp-server",
    };
    expect(viewCardReference(nonBare)).toBeNull();

    const invalid = cardOf({
      title: "Only unknown",
      body: [{ kind: "sparkline", points: [1, 2, 3] }],
    });
    expect(viewCardReference(invalid)).toBeNull();
  });
});

describe("ViewCard details and actions", () => {
  it("makes a linked detail row one anchor with a trailing arrow and degrades refused URLs quietly", () => {
    render(() => (
      <ViewCard
        card={cardOf({
          title: "Today",
          body: [
            {
              kind: "detail",
              label: "Launch notes",
              value: "512 points",
              note: "Top",
              url: "https://news.ycombinator.com/item?id=1",
              tone: "success",
            },
            {
              kind: "detail",
              label: "Read later",
              url: "https://example.com/reading",
            },
            {
              kind: "detail",
              label: "Broken",
              value: "still visible",
              url: "javascript:alert(1)",
            },
            { kind: "detail", label: "Standalone" },
          ],
        })}
      />
    ));

    const linked = screen.getByRole("link", { name: /Launch notes/ });
    expect(linked.tagName).toBe("A");
    expect(linked.classList.contains("detail-row")).toBe(true);
    expect(linked.classList.contains("detail-row--link")).toBe(true);
    expect(linked.classList.contains("view-card__detail--link")).toBe(true);
    expect(linked.classList.contains("view-card__detail--success")).toBe(true);
    expect(linked.getAttribute("href")).toBe("https://news.ycombinator.com/item?id=1");
    expect(linked.getAttribute("target")).toBe("_blank");
    expect(linked.getAttribute("rel")).toBe("noopener noreferrer");
    // The destination is a shared tooltip, never a native title attribute.
    expect(linked.getAttribute("title")).toBeNull();
    expect(iconHref(linked, "arrow-up-right")).toBe("/sprite.svg#i-arrow-up-right");
    expect(linked.querySelector(".view-card__detail-arrow")?.getAttribute("aria-hidden")).toBe(
      "true",
    );
    expect(linked.textContent).toContain("512 points");

    // No value + URL keeps a single content column with the arrow in a trailing auto column.
    const valueLess = screen.getByRole("link", { name: /Read later/ });
    expect(valueLess.classList.contains("view-card__detail--novalue")).toBe(true);
    expect(valueLess.querySelector(".view-card__detail-text")).toBeNull();
    expect(
      iconHref(valueLess.querySelector(".detail-row__value") ?? valueLess, "arrow-up-right"),
    ).toBe("/sprite.svg#i-arrow-up-right");

    // A refused URL falls back to the plain two-column row with no arrow.
    const refused = screen.getByText("still visible").closest(".detail-row");
    expect(refused?.tagName).toBe("DIV");
    expect(refused?.classList.contains("detail-row--link")).toBe(false);
    expect(iconHref(refused ?? document, "arrow-up-right")).toBeNull();

    // A detail with neither a value nor a URL renders one column and no empty value cell.
    const standalone = screen.getByText("Standalone").closest(".detail-row");
    expect(standalone?.tagName).toBe("DIV");
    expect(standalone?.classList.contains("view-card__detail--novalue")).toBe(true);
    expect(standalone?.querySelector(".detail-row__value")).toBeNull();

    // Keyboard focus reveals the destination URL through the shared tooltip.
    fireEvent.keyDown(document, { key: "Tab" });
    linked.focus();
    flush();
    const tooltip = document.querySelector<HTMLElement>('[role="tooltip"]');
    expect(tooltip?.textContent).toBe("https://news.ycombinator.com/item?id=1");
    expect(linked.getAttribute("aria-describedby")).toBe(tooltip?.id);
    fireEvent.blur(linked);
    flush();
    expect(document.querySelector('[role="tooltip"]')).toBeNull();
  });

  it("uses a real button anchor for a link action and a non-external icon for a prompt", () => {
    const onPrompt = vi.fn();
    render(() => (
      <ViewCard
        card={cardOf({
          title: "Actions",
          body: [{ kind: "detail", label: "Status", value: "Ready" }],
          actions: [
            { kind: "prompt", text: "Generate report" },
            { kind: "copy", label: "Copy summary", text: "Ready" },
            {
              kind: "link",
              label: "Open Hacker News",
              url: "https://news.ycombinator.com/",
            },
          ],
        })}
        onPrompt={onPrompt}
      />
    ));

    const link = screen.getByRole("link", { name: "Open Hacker News" });
    expect(link.tagName).toBe("A");
    expect(link.classList.contains("btn")).toBe(true);
    expect(link.getAttribute("href")).toBe("https://news.ycombinator.com/");
    expect(link.getAttribute("target")).toBe("_blank");
    expect(link.getAttribute("rel")).toBe("noopener noreferrer");
    expect(iconHref(link, "arrow-up-right")).toBe("/sprite.svg#i-arrow-up-right");

    const prompt = screen.getByRole("button", { name: "Generate report" });
    expect(prompt.tagName).toBe("BUTTON");
    expect(iconHref(prompt, "message")).toBe("/sprite.svg#i-message");
    expect(iconHref(prompt, "arrow-up-right")).toBeNull();

    const copy = screen.getByRole("button", { name: "Copy summary" });
    expect(iconHref(copy, "copy")).toBe("/sprite.svg#i-copy");
  });
});

describe("ViewCard automatic layout", () => {
  it("groups maximal top-level runs of two to four metrics and never regroups explicit containers", () => {
    const view = render(() => (
      <ViewCard
        card={cardOf({
          title: "Groups",
          body: [
            metric("A", "1"),
            metric("B", "2"),
            { kind: "text", text: "Break" },
            metric("C", "3"),
            metric("D", "4"),
            metric("E", "5"),
            { kind: "detail", label: "Detail break", value: "x" },
            metric("F", "6"),
            metric("G", "7"),
            metric("H", "8"),
            metric("I", "9"),
            { kind: "divider" },
            metric("Five 1", "1"),
            metric("Five 2", "2"),
            metric("Five 3", "3"),
            metric("Five 4", "4"),
            metric("Five 5", "5"),
            { kind: "divider" },
            metric("Solo", "10"),
            { kind: "row", items: [metric("R1", "1"), metric("R2", "2")] },
            { kind: "fold", title: "More", body: [metric("F1", "1"), metric("F2", "2")] },
            {
              kind: "tabs",
              items: [
                { label: "One", body: [metric("T1", "1"), metric("T2", "2")] },
                { label: "Two", body: [{ kind: "divider" }] },
              ],
            },
          ],
        })}
      />
    ));

    const groups = [...view.container.querySelectorAll<HTMLElement>("[data-wide-layout]")];
    expect(groups).toHaveLength(3);
    expect(groups[0]?.classList.contains("view-card__metrics")).toBe(true);
    expect(
      groups.map((group) => ({
        count: group.getAttribute("data-count"),
        wideLayout: group.getAttribute("data-wide-layout"),
        wideColumns: group.getAttribute("data-wide-columns"),
        narrowLayout: group.getAttribute("data-narrow-layout"),
        narrowColumns: group.getAttribute("data-narrow-columns"),
        notes: group.getAttribute("data-notes"),
      })),
    ).toEqual([
      {
        count: "2",
        wideLayout: "tiles",
        wideColumns: "2",
        narrowLayout: "tiles",
        narrowColumns: "2",
        notes: "0",
      },
      {
        count: "3",
        wideLayout: "tiles",
        wideColumns: "3",
        narrowLayout: "rows",
        narrowColumns: "1",
        notes: "0",
      },
      {
        count: "4",
        wideLayout: "tiles",
        wideColumns: "4",
        narrowLayout: "tiles",
        narrowColumns: "2",
        notes: "0",
      },
    ]);

    // A single metric, a five-metric run, and explicit row/fold/tab items never
    // get a top-level metrics group.
    for (const label of ["Solo", "10", "Five 3", "R1", "F1", "T1"]) {
      expect(screen.getByText(label).closest("[data-wide-layout]")).toBeNull();
    }
  });

  it("switches metric groups between tiles, rows, and stack using text weight thresholds", () => {
    const longNote = "当前窗口 2027-01-02 00:19 CST 重置";
    const [body, setBody] = createSignal<unknown[]>([
      metric("剩余额度", "5%", longNote),
      metric("已用额度", "95%", longNote),
      metric("本月额度", "100%", longNote),
      metric("下月额度", "100%", longNote),
    ]);
    const view = render(() => <ViewCard card={cardOf({ title: "Weights", body: body() })} />);
    const attrs = () => {
      const group = view.container.querySelector<HTMLElement>("[data-wide-layout]");
      if (!group) throw new Error("missing metrics group");
      return {
        wideLayout: group.getAttribute("data-wide-layout"),
        wideColumns: group.getAttribute("data-wide-columns"),
        narrowLayout: group.getAttribute("data-narrow-layout"),
        narrowColumns: group.getAttribute("data-narrow-columns"),
        notes: group.getAttribute("data-notes"),
      };
    };

    // Wide tiles (2x2) because notes fit the wide 36-weight cap, while the
    // narrow branch falls back to rows above 14.
    expect(attrs()).toEqual({
      wideLayout: "tiles",
      wideColumns: "2",
      narrowLayout: "rows",
      narrowColumns: "1",
      notes: "1",
    });

    // A long Chinese label also falls back to rows in both branches.
    flush(() =>
      setBody([
        metric("这是一个非常非常长的中文标签超过十四个重量", "5%"),
        metric("另一个同样很长的中文标签也超过十四个重量", "2%"),
      ]),
    );
    expect(attrs()).toEqual({
      wideLayout: "rows",
      wideColumns: "1",
      narrowLayout: "rows",
      narrowColumns: "1",
      notes: "0",
    });

    // A value over eight weight units uses the stacked variant instead of rows.
    flush(() => setBody([metric("A", "123456789"), metric("B", "1")]));
    expect(attrs()).toEqual({
      wideLayout: "stack",
      wideColumns: "1",
      narrowLayout: "stack",
      narrowColumns: "1",
      notes: "0",
    });
  });

  it("marks only a trailing top-level muted text as a footnote", () => {
    const [body, setBody] = createSignal<unknown[]>([
      { kind: "text", text: "Intro" },
      { kind: "text", text: "Middle", muted: true },
      { kind: "text", text: "Source", muted: true },
    ]);
    const view = render(() => <ViewCard card={cardOf({ title: "Notes", body: body() })} />);
    const footnotes = (labels: string[]) =>
      labels.map((label) => {
        const wrapper = ancestorWithClass(screen.getByText(label), "view-card__text");
        if (!wrapper) throw new Error(`missing text wrapper for ${label}`);
        return wrapper.classList.contains("view-card__footnote");
      });

    expect(footnotes(["Intro", "Middle", "Source"])).toEqual([false, false, true]);

    flush(() => setBody([{ kind: "text", text: "Only muted", muted: true }]));
    expect(footnotes(["Only muted"])).toEqual([false]);

    flush(() =>
      setBody([
        { kind: "text", text: "Intro" },
        { kind: "text", text: "Middle", muted: true },
        { kind: "detail", label: "After", value: "x" },
      ]),
    );
    expect(footnotes(["Intro", "Middle"])).toEqual([false, false]);
  });

  it("wraps consecutive details, badges short notes, and marks prose rows", () => {
    const longNote = "这是一条超过十个重量单位的说明文字";
    const view = render(() => (
      <ViewCard
        card={cardOf({
          title: "Plan",
          body: [
            { kind: "detail", label: "Decision", value: "A", note: "待拍板" },
            { kind: "detail", label: "Owner", value: "Ada", note: "推荐 A" },
            { kind: "detail", label: "Long note", value: "B", note: longNote },
            { kind: "detail", label: "Prose", value: "A descriptive value", note: "Short" },
            { kind: "detail", label: "Toned", value: "5%", note: "Short", tone: "warning" },
            { kind: "detail", label: "No value", note: "Short" },
            { kind: "detail", label: "Plain", value: "C" },
          ],
        })}
      />
    ));

    const rowOf = (label: string) => {
      const row = ancestorWithClass(screen.getByText(label), "detail-row");
      if (!row) throw new Error(`missing row for ${label}`);
      return row;
    };
    const noteOf = (label: string) => descendantWithClass(rowOf(label), "detail-row__note");
    const noteBadge = (label: string) => descendantWithClass(rowOf(label), "badge");

    const details = ancestorWithClass(screen.getByText("Decision"), "view-card__details");
    expect(details).not.toBeNull();
    for (const label of ["Decision", "Owner", "Long note", "Prose", "Toned", "No value", "Plain"]) {
      expect(rowOf(label).parentElement).toBe(details);
    }

    expect(noteBadge("Decision")?.textContent).toBe("待拍板");
    expect(noteBadge("Decision")?.classList.contains("badge--subtle")).toBe(true);
    expect(noteBadge("Owner")?.textContent).toBe("推荐 A");
    expect(noteBadge("Long note")).toBeNull();
    expect(noteOf("Long note")?.textContent).toBe(longNote);
    expect(noteBadge("Prose")).toBeTruthy();

    expect(rowOf("Prose").classList.contains("view-card__detail--prose")).toBe(true);
    expect(rowOf("Toned").classList.contains("view-card__detail--prose")).toBe(false);
    expect(rowOf("Toned").classList.contains("view-card__detail--warning")).toBe(true);
    expect(rowOf("No value").classList.contains("view-card__detail--prose")).toBe(false);
    expect(noteBadge("No value")).toBeTruthy();
    expect(rowOf("Plain").classList.contains("view-card__detail--prose")).toBe(false);
  });

  it("renders warning tones on metric values, detail values, and meters", () => {
    render(() => (
      <ViewCard
        card={cardOf({
          title: "Warnings",
          body: [
            { kind: "metric", label: "Quota", value: "5%", tone: "warning" },
            { kind: "detail", label: "Limit", value: "5%", tone: "warning" },
            {
              kind: "meter",
              label: "Used",
              value: 95,
              max: 100,
              value_text: "95%",
              tone: "warning",
            },
          ],
        })}
      />
    ));

    const metric = ancestorWithClass(screen.getByText("Quota"), "view-card__metric");
    const metricValue = descendantWithClass(metric, "view-card__metric-value");
    expect(metricValue?.classList.contains("view-card__metric-value--warning")).toBe(true);
    const detail = ancestorWithClass(screen.getByText("Limit"), "detail-row");
    expect(detail?.classList.contains("view-card__detail--warning")).toBe(true);
    const meter = screen.getByRole("progressbar", { name: "Used" });
    expect(meter.classList.contains("meter--warning")).toBe(true);
  });

  it("wraps ISO dates inside metric notes without changing the original characters", () => {
    const note = "当前窗口 2027-01-02 00:19 CST 重置，下次 2027-01-09";
    render(() => (
      <ViewCard
        card={cardOf({
          title: "Quota",
          body: [{ kind: "metric", label: "Remaining", value: "5%", note }],
        })}
      />
    ));

    const metric = ancestorWithClass(screen.getByText("Remaining"), "view-card__metric");
    const noteElement = descendantWithClass(metric, "view-card__metric-note");
    const dates = descendantsWithClass(noteElement, "view-card__metric-note-date").map(
      (element) => element.textContent,
    );
    expect(dates).toEqual(["2027-01-02", "2027-01-09"]);
    expect(noteElement?.textContent).toBe(note);
  });
});

describe("ViewCard styles", () => {
  it("keeps the phone shell radius, forced-colors group outline, and warning ink rules", () => {
    const sheets = readAllSheets();
    const path = "widgets/answer-cards/ui/ViewCard.css";

    const phone = findRules(
      ".view-card",
      { path, layer: "primitives", media: /max-width:\s*560px/ },
      sheets,
    );
    expect(phone.map((rule) => declValue(rule, "border-radius"))).toEqual(["var(--r-card-phone)"]);

    const forced = findRules(
      ".view-card__metrics",
      { path, layer: "primitives", media: /forced-colors:\s*active/ },
      sheets,
    );
    expect(forced.map((rule) => declValue(rule, "outline"))).toEqual(["1px solid CanvasText"]);

    const metricWarning = findRules(".view-card__metric-value--warning", { path }, sheets);
    expect(metricWarning.map((rule) => declValue(rule, "color"))).toEqual(["var(--warning)"]);
    const detailWarning = findRules(
      ".view-card__detail--warning .detail-row__value",
      { path },
      sheets,
    );
    expect(detailWarning.map((rule) => declValue(rule, "color"))).toEqual(["var(--warning)"]);

    const fold = findRules(".view-card__fold", { path }, sheets);
    expect(fold.map((rule) => declValue(rule, "border-top"))).toContain(
      "1px solid var(--line-soft)",
    );

    const noteBadge = findRules(
      ".detail-row__note .badge",
      { path: "shared/ui/Badge/Badge.css" },
      sheets,
    );
    expect(noteBadge.map((rule) => declValue(rule, "height"))).toEqual(["auto"]);
    expect(noteBadge.map((rule) => declValue(rule, "min-height"))).toEqual(["var(--h-badge)"]);
  });
});

describe("ViewCard images", () => {
  it("renders authorized inline thumbnails, captions, and one stepping lightbox with the real file name", async () => {
    const view = render(() => (
      <ViewCard
        card={cardOf({
          title: "Checkout",
          body: [
            {
              kind: "image",
              file_id: FIRST_IMAGE,
              alt: "Checkout page",
              caption: "Before ordering",
            },
            { kind: "image", file_id: SECOND_IMAGE, alt: "Receipt" },
          ],
        })}
        files={filesOf(fileOf(FIRST_IMAGE, "checkout.png"), fileOf(SECOND_IMAGE, "receipt.jpg"))}
      />
    ));

    const triggers = [
      ...view.container.querySelectorAll<HTMLButtonElement>(".view-card__image-btn"),
    ];
    expect(triggers).toHaveLength(2);
    const firstImage = triggers[0]?.querySelector<HTMLImageElement>(".view-card__image");
    expect(firstImage?.getAttribute("src")).toBe(`/api/files/${FIRST_IMAGE}?inline=1&thumb=md`);
    expect(firstImage?.getAttribute("alt")).toBe("Checkout page");
    expect(view.container.querySelector(".view-card__image-caption")?.textContent).toBe(
      "Before ordering",
    );
    expect(triggers[0]?.getAttribute("aria-label")).toBe("View image 1 of 2: checkout.png");
    expect(triggers[1]?.getAttribute("aria-label")).toBe("View image 2 of 2: receipt.jpg");

    const secondTrigger = triggers[1];
    if (!secondTrigger) throw new Error("missing second image trigger");
    flush(() => fireEvent.click(secondTrigger, { detail: 1 }));
    const dialog = await waitFor(() => screen.getByRole("dialog"));
    expect(dialog.querySelector("img")?.getAttribute("src")).toBe(
      `/api/files/${SECOND_IMAGE}?inline=1`,
    );
    expect(dialog.querySelector(".file-lightbox__counter")?.textContent).toBe("2 of 2");
    expect(screen.getByRole("heading", { name: "receipt.jpg" })).toBeTruthy();

    flush(() => fireEvent.keyDown(document, { key: "ArrowLeft" }));
    expect(dialog.querySelector("img")?.getAttribute("src")).toBe(
      `/api/files/${FIRST_IMAGE}?inline=1`,
    );
    expect(dialog.querySelector(".file-lightbox__counter")?.textContent).toBe("1 of 2");
    expect(within(dialog).getByText("Before ordering")).toBeTruthy();

    await fireEvent.click(screen.getByRole("button", { name: "Close image" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(triggers[1]));
  });

  it("labels images from their caption, alt, then the quiet fallback when no File metadata arrives", () => {
    const view = render(() => (
      <ViewCard
        card={cardOf({
          title: "Receipts",
          body: [
            { kind: "image", file_id: FIRST_IMAGE, caption: "Receipt", alt: "Alt receipt" },
            { kind: "image", file_id: SECOND_IMAGE, alt: "After" },
            { kind: "image", file_id: THIRD_IMAGE },
          ],
        })}
      />
    ));

    const labels = [
      ...view.container.querySelectorAll<HTMLButtonElement>(".view-card__image-btn"),
    ].map((trigger) => trigger.getAttribute("aria-label"));
    expect(labels).toEqual([
      "View image 1 of 3: Receipt",
      "View image 2 of 3: After",
      "View image 3 of 3: Card image",
    ]);
  });

  it("replaces a broken image with a quiet placeholder while keeping its caption", () => {
    const view = render(() => (
      <ViewCard
        card={cardOf({
          title: "Checkout",
          body: [
            {
              kind: "image",
              file_id: FIRST_IMAGE,
              alt: "Checkout page",
              caption: "Before ordering",
            },
          ],
        })}
        files={filesOf(fileOf(FIRST_IMAGE, "checkout.png"))}
      />
    ));

    const image = view.container.querySelector<HTMLImageElement>(".view-card__image");
    if (!image) throw new Error("missing card image");
    flush(() => fireEvent.error(image));

    expect(view.container.querySelector(".view-card__image-btn")).toBeNull();
    const placeholder = view.container.querySelector(".view-card__image-unavailable");
    expect(placeholder?.textContent).toContain("Image unavailable");
    expect(iconHref(placeholder ?? document, "image")).toBe("/sprite.svg#i-image");
    expect(view.container.querySelector(".view-card__image-caption")?.textContent).toBe(
      "Before ordering",
    );
  });

  it("drops a broken image from the lightbox gallery and remaining image counts", async () => {
    const view = render(() => (
      <ViewCard
        card={cardOf({
          title: "Checkout",
          body: [
            { kind: "image", file_id: FIRST_IMAGE, alt: "Checkout page" },
            { kind: "image", file_id: SECOND_IMAGE, alt: "Receipt" },
          ],
        })}
        files={filesOf(fileOf(FIRST_IMAGE, "checkout.png"), fileOf(SECOND_IMAGE, "receipt.jpg"))}
      />
    ));

    const images = view.container.querySelectorAll<HTMLImageElement>(".view-card__image");
    const first = images[0];
    if (!first) throw new Error("missing first image");
    flush(() => fireEvent.error(first));

    const remaining = view.container.querySelectorAll<HTMLButtonElement>(".view-card__image-btn");
    expect(remaining).toHaveLength(1);
    const trigger = remaining[0];
    if (!trigger) throw new Error("missing remaining image trigger");
    expect(trigger.getAttribute("aria-label")).toBe("View image receipt.jpg");

    flush(() => fireEvent.click(trigger, { detail: 1 }));
    const dialog = await waitFor(() => screen.getByRole("dialog"));
    expect(dialog.querySelector("img")?.getAttribute("src")).toBe(
      `/api/files/${SECOND_IMAGE}?inline=1`,
    );
    expect(dialog.querySelector(".file-lightbox__counter")).toBeNull();
    expect(screen.queryByRole("button", { name: "Previous image" })).toBeNull();
  });

  it("resets broken-image failures and closes the lightbox when props.card changes", async () => {
    const [card, setCard] = createSignal(
      cardOf({
        title: "First card",
        body: [
          { kind: "image", file_id: FIRST_IMAGE, alt: "First" },
          { kind: "image", file_id: SECOND_IMAGE, alt: "Second" },
        ],
      }),
    );
    const view = render(() => (
      <ViewCard
        card={card()}
        files={filesOf(fileOf(FIRST_IMAGE, "first.png"), fileOf(SECOND_IMAGE, "second.png"))}
      />
    ));

    const firstImg = view.container.querySelector<HTMLImageElement>(".view-card__image");
    if (!firstImg) throw new Error("missing first image");
    flush(() => fireEvent.error(firstImg));
    const remainingBtn = view.container.querySelector<HTMLButtonElement>(".view-card__image-btn");
    if (!remainingBtn) throw new Error("missing second image button");
    flush(() => fireEvent.click(remainingBtn, { detail: 1 }));
    await waitFor(() => expect(screen.getByRole("dialog")).toBeTruthy());

    // Swapping to a new Card clears the prior failure for FIRST_IMAGE and closes the lightbox.
    flush(() =>
      setCard(
        cardOf({
          title: "Second card",
          body: [{ kind: "image", file_id: FIRST_IMAGE, alt: "Recovered" }],
        }),
      ),
    );
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(view.container.querySelector(".view-card__image-unavailable")).toBeNull();
    expect(view.container.querySelectorAll(".view-card__image-btn")).toHaveLength(1);
  });

  it("uses the compact list measure only for a flat list of short details", () => {
    const field = { kind: "detail", label: "色彩空间", value: "sRGB" };
    const details = [field, { kind: "divider" }, { kind: "detail", label: "Copies", value: "12" }];
    const [body, setBody] = createSignal<unknown[]>(details);
    render(() => <ViewCard card={cardOf({ title: "Delivery", body: body() })} />);
    const compact = () =>
      screen.getByRole("region", { name: "Delivery" }).hasAttribute("data-detail-list");
    expect(compact()).toBe(true);
    for (const extra of [
      { ...field, value: "Convert to a different profile before printing" },
      { kind: "image", file_id: FIRST_IMAGE },
      { kind: "row", items: [field, { kind: "metric", label: "Cost", value: "$16" }] },
      { kind: "meter", label: "Ink", value: 30, max: 100 },
      { kind: "fold", title: "More", body: [field] },
      {
        kind: "tabs",
        items: [
          { label: "Print", body: [field] },
          { label: "Web", body: [field] },
        ],
      },
      { kind: "text", text: "| Year | Cost |\n| --- | --- |\n| 2026 | $16 |" },
    ]) {
      flush(() => setBody([...details, extra]));
      expect(compact(), extra.kind).toBe(false);
    }
  });

  it("marks only short plain detail rows inline for narrow containers", () => {
    const view = render(() => (
      <ViewCard
        card={cardOf({
          title: "Weather",
          body: [
            { kind: "detail", label: "温度", value: "14°C / 8°C" },
            { kind: "detail", label: "Wind", value: "NE 12 km/h" },
            { kind: "detail", label: "With note", value: "Short", note: "Extra context" },
            {
              kind: "detail",
              label: "Forecast link",
              value: "Open",
              url: "https://example.com/weather",
            },
            {
              kind: "detail",
              label: "Summary",
              value: "A long descriptive forecast sentence that should stack on mobile screens",
            },
          ],
        })}
        files={{}}
      />
    ));

    const rowOf = (label: string) => {
      const el = screen.getByText(label).parentElement?.parentElement;
      if (!el) throw new Error(`missing row for ${label}`);
      return el;
    };
    expect(rowOf("温度").classList.contains("view-card__detail--inline")).toBe(true);
    expect(rowOf("Wind").classList.contains("view-card__detail--inline")).toBe(true);
    expect(rowOf("With note").classList.contains("view-card__detail--inline")).toBe(false);
    expect(rowOf("Forecast link").classList.contains("view-card__detail--inline")).toBe(false);
    expect(rowOf("Summary").classList.contains("view-card__detail--inline")).toBe(false);
  });
});
