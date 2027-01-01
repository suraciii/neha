import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Card, FileSummary } from "@/shared/api";
import { resetTooltipModality } from "@/shared/ui/Tooltip";
import ViewCard from "./ViewCard";
import { VIEW_CARD_KIND, viewCardReference } from "./viewCardReference";

const FIRST_IMAGE = "11111111-1111-4111-8111-111111111111";
const SECOND_IMAGE = "22222222-2222-4222-8222-222222222222";
const THIRD_IMAGE = "33333333-3333-4333-8333-333333333333";

function blockRange(
  css: string,
  marker: string,
): { start: number; inner: string; end: number } | null {
  const markerAt = css.indexOf(marker);
  if (markerAt < 0) return null;
  const open = css.indexOf("{", markerAt);
  if (open < 0) return null;
  let depth = 0;
  for (let index = open; index < css.length; index += 1) {
    if (css[index] === "{") depth += 1;
    else if (css[index] === "}") {
      depth -= 1;
      if (depth === 0) {
        return { start: markerAt, inner: css.slice(open + 1, index), end: index + 1 };
      }
    }
  }
  return null;
}

// jsdom applies @media but not @container; unwrap the wide-card container
// block and drop the narrow one so computed styles match a wide desktop card.
function wideCardCss(): string {
  const tokens = readFileSync(resolve("src/shared/styles/tokens.css"), "utf8");
  const reset = readFileSync(resolve("src/shared/styles/reset.css"), "utf8");
  const detail = readFileSync(resolve("src/shared/ui/DetailRow/DetailRow.css"), "utf8");
  let view = readFileSync(resolve("src/widgets/answer-cards/ui/ViewCard.css"), "utf8");
  const narrow = blockRange(view, "@container (max-width: 440px)");
  if (narrow) view = view.slice(0, narrow.start) + view.slice(narrow.end);
  const wide = blockRange(view, "@container (width > 440px)");
  if (wide) view = view.slice(0, wide.start) + wide.inner + view.slice(wide.end);
  return `${tokens}\n${reset}\n${detail}\n${view}`;
}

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
  it("marks only linked details with a short value and a note for the two-line wide layout", () => {
    const style = document.createElement("style");
    style.textContent = wideCardCss();
    document.head.appendChild(style);
    render(() => (
      <div class="chat--single">
        <div class="chat__last-block chat__last-block--card">
          <ViewCard
            card={cardOf({
              title: "Projects",
              body: [
                {
                  kind: "detail",
                  label: "Short row",
                  value: "Go",
                  note: "Primary language",
                  url: "https://example.com/go",
                },
                {
                  kind: "detail",
                  label: "No note",
                  value: "Rust",
                  url: "https://example.com/rust",
                },
                {
                  kind: "detail",
                  label: "No link",
                  value: "Python",
                  note: "Primary language",
                },
                {
                  kind: "detail",
                  label: "Long value",
                  value: "Approved by the committee",
                  note: "Primary language",
                  url: "https://example.com/long",
                },
                {
                  kind: "detail",
                  label: "Multiline",
                  value: "First line\nSecond line",
                  note: "Primary language",
                  url: "https://example.com/lines",
                },
                {
                  kind: "detail",
                  label: "Blank",
                  value: "   ",
                  note: "Primary language",
                  url: "https://example.com/blank",
                },
                {
                  kind: "detail",
                  label: "Monthly cost",
                  value: "$4,200",
                  note: "Billing",
                  url: "https://example.com/cost",
                },
                {
                  kind: "detail",
                  label: "Growth",
                  value: "+18.4%",
                  note: "Quarter",
                  url: "https://example.com/growth",
                },
                {
                  kind: "detail",
                  label: "Score",
                  value: "512 points",
                  note: "Top",
                  url: "https://example.com/score",
                },
                {
                  kind: "detail",
                  label: "Semantic",
                  value: "Active",
                  note: "Live",
                  url: "https://example.com/active",
                  tone: "success",
                },
                {
                  kind: "detail",
                  label: "Owner",
                  value: "Rina",
                  note: "Reviewer",
                  url: "https://example.com/owner",
                },
                {
                  kind: "detail",
                  label: "Budget",
                  value: "4,200 元",
                  note: "Billing",
                  url: "https://example.com/yuan",
                },
                {
                  kind: "detail",
                  label: "Points",
                  value: "512 分",
                  note: "Rank",
                  url: "https://example.com/fen",
                },
                {
                  kind: "detail",
                  label: "Full-width growth",
                  value: "18.4％",
                  note: "Quarter",
                  url: "https://example.com/fullwidth",
                },
                {
                  kind: "detail",
                  label: "Throughput",
                  value: "500 MB/s",
                  note: "Network",
                  url: "https://example.com/throughput",
                },
                {
                  kind: "detail",
                  label: "Retries",
                  value: "120 次",
                  note: "Today",
                  url: "https://example.com/retries",
                },
                {
                  kind: "detail",
                  label: "Monthly",
                  value: "$4,200 / mo",
                  note: "Plan",
                  url: "https://example.com/monthly",
                },
                {
                  kind: "detail",
                  label: "State",
                  value: "正常",
                  note: "Live",
                  url: "https://example.com/normal",
                },
                {
                  kind: "detail",
                  label: "Done",
                  value: "已完成",
                  note: "Task",
                  url: "https://example.com/done",
                },
                {
                  kind: "detail",
                  label: "Risk",
                  value: "Blocked",
                  note: "Needs owner",
                  url: "https://example.com/blocked",
                  tone: "danger",
                },
                {
                  kind: "detail",
                  label: "Twenty-two",
                  value: "abcdefghijklmnopqrstuv",
                  note: "Boundary",
                  url: "https://example.com/22",
                },
                {
                  kind: "detail",
                  label: "Twenty-three",
                  value: "abcdefghijklmnopqrstuvw",
                  note: "Boundary",
                  url: "https://example.com/23",
                },
              ],
            })}
          />
        </div>
      </div>
    ));

    const row = (label: string) => {
      const labelEl = screen.getByText(label);
      const found =
        labelEl.closest<HTMLElement>("a") ?? labelEl.parentElement?.parentElement ?? null;
      if (!found) throw new Error(`missing detail row for ${label}`);
      return found;
    };
    const valueText = (label: string) => {
      const found = [...row(label).querySelectorAll("span")].at(-1);
      if (!found) throw new Error(`missing value text for ${label}`);
      return found;
    };
    const valueBox = (label: string) => {
      const found = valueText(label).parentElement;
      if (!found) throw new Error(`missing value box for ${label}`);
      return found;
    };
    expect(row("Short row")?.classList.contains("view-card__detail--two-line")).toBe(true);
    expect(row("Short row")?.classList.contains("view-card__detail--link")).toBe(true);
    expect(row("Short row")?.textContent).toContain("Primary language");
    expect(row("No note")?.classList.contains("view-card__detail--two-line")).toBe(false);
    expect(row("No link")?.classList.contains("view-card__detail--two-line")).toBe(false);
    expect(row("Long value")?.classList.contains("view-card__detail--two-line")).toBe(false);
    expect(row("Multiline")?.classList.contains("view-card__detail--two-line")).toBe(false);
    expect(row("Blank")?.classList.contains("view-card__detail--two-line")).toBe(false);
    expect(row("Monthly cost")?.classList.contains("view-card__detail--two-line")).toBe(false);
    expect(row("Growth")?.classList.contains("view-card__detail--two-line")).toBe(false);
    expect(row("Score")?.classList.contains("view-card__detail--two-line")).toBe(false);
    expect(row("Semantic")?.classList.contains("view-card__detail--two-line")).toBe(false);
    expect(row("Owner")?.classList.contains("view-card__detail--two-line")).toBe(true);
    for (const numeric of [
      "Monthly cost",
      "Growth",
      "Score",
      "Budget",
      "Points",
      "Full-width growth",
      "Throughput",
      "Retries",
      "Monthly",
      "Risk",
    ]) {
      expect(row(numeric)?.classList.contains("view-card__detail--two-line"), numeric).toBe(false);
      expect(getComputedStyle(row(numeric)).gridTemplateAreas, numeric).toBe("none");
      expect(getComputedStyle(valueBox(numeric)).textAlign, numeric).toBe("end");
      expect(getComputedStyle(valueText(numeric)).fontSize, numeric).toBe("14px");
    }
    for (const short of ["Short row", "Owner", "State", "Done", "Twenty-two"]) {
      expect(row(short)?.classList.contains("view-card__detail--two-line"), short).toBe(true);
      expect(getComputedStyle(row(short)).gridTemplateAreas, short).toBe(
        '"label value" "note note"',
      );
      expect(getComputedStyle(valueBox(short)).textAlign, short).toBe("start");
      expect(getComputedStyle(valueText(short)).fontSize, short).toBe("13px");
    }
    expect(getComputedStyle(valueText("Owner")).color).toBe("rgb(82, 82, 82)");
    expect(getComputedStyle(valueText("State")).color).toBe("rgb(82, 82, 82)");
    expect(getComputedStyle(valueText("Monthly cost")).color).toBe("rgb(10, 10, 10)");
    expect(getComputedStyle(valueText("Semantic")).color).toBe("rgb(22, 111, 48)");
    expect(getComputedStyle(valueText("Risk")).color).toBe("rgb(180, 35, 24)");
    expect(row("Twenty-three")?.classList.contains("view-card__detail--two-line")).toBe(false);
    style.remove();
  });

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
    render(() => (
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
