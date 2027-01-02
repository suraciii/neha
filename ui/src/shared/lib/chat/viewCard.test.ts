import { describe, expect, it } from "vitest";
import type { Card } from "@/shared/api";
import { VIEW_CARD_KIND, viewCardPlainText, viewCardReference } from "./viewCard";

const FIRST_IMAGE = "11111111-1111-4111-8111-111111111111";
const SECOND_IMAGE = "22222222-2222-4222-8222-222222222222";
const THIRD_IMAGE = "33333333-3333-4333-8333-333333333333";
const FOURTH_IMAGE = "44444444-4444-4444-8444-444444444444";

function cardOf(input: unknown): Card {
  return {
    kind: VIEW_CARD_KIND,
    file: null,
    input,
    result: null,
    csp: null,
  };
}

describe("view Card parser", () => {
  it("reads linked detail rows, drops unsafe URLs, and keeps a tone only beside a value", () => {
    const parsed = viewCardReference(
      cardOf({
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
          { kind: "detail", label: "Read later", note: "5 min", url: "mailto:team@example.com" },
          { kind: "detail", label: "Broken", value: "still visible", url: "javascript:alert(1)" },
          { kind: "detail", label: "Plain web", value: "n/a", url: "http://example.com/x" },
          { kind: "detail", label: "Toned", value: "ok", tone: "danger" },
          { kind: "detail", label: "Lazy tone", tone: "success" },
        ],
      }),
    );

    expect(parsed?.body).toEqual([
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
        note: "5 min",
        url: "mailto:team@example.com",
      },
      { kind: "detail", label: "Broken", value: "still visible" },
      { kind: "detail", label: "Plain web", value: "n/a" },
      { kind: "detail", label: "Toned", value: "ok", tone: "danger" },
      { kind: "detail", label: "Lazy tone" },
    ]);
  });

  it("accepts and preserves the warning tone on metric, detail, and meter nodes", () => {
    const parsed = viewCardReference(
      cardOf({
        title: "Quota",
        body: [
          { kind: "metric", label: "Remaining", value: "5%", tone: "warning" },
          { kind: "detail", label: "Limit", value: "5%", tone: "warning" },
          { kind: "meter", label: "Used", value: 95, max: 100, tone: "warning" },
          { kind: "detail", label: "No value", tone: "warning" },
        ],
      }),
    );

    expect(parsed?.body).toEqual([
      { kind: "metric", label: "Remaining", value: "5%", tone: "warning" },
      { kind: "detail", label: "Limit", value: "5%", tone: "warning" },
      { kind: "meter", label: "Used", value: 95, max: 100, tone: "warning" },
      { kind: "detail", label: "No value" },
    ]);
  });

  it("counts at most four valid UUID images across rows, tabs, and folds", () => {
    const parsed = viewCardReference(
      cardOf({
        title: "Receipts",
        body: [
          { kind: "image", file_id: FIRST_IMAGE, alt: "  Checkout page  ", caption: " Before " },
          {
            kind: "row",
            items: [
              { kind: "image", file_id: SECOND_IMAGE },
              { kind: "image", file_id: THIRD_IMAGE, alt: "Receipt" },
            ],
          },
          { kind: "fold", title: "One more", body: [{ kind: "image", file_id: FOURTH_IMAGE }] },
          { kind: "image", file_id: "55555555-5555-4555-8555-555555555555" },
          { kind: "image", file_id: "not-a-uuid" },
        ],
      }),
    );

    expect(parsed?.body).toHaveLength(3);
    expect(parsed?.body[0]).toEqual({
      kind: "image",
      file_id: FIRST_IMAGE,
      alt: "Checkout page",
      caption: "Before",
    });
    const row = parsed?.body[1];
    expect(row?.kind === "row" ? row.items : []).toEqual([
      { kind: "image", file_id: SECOND_IMAGE },
      { kind: "image", file_id: THIRD_IMAGE, alt: "Receipt" },
    ]);
    const fold = parsed?.body[2];
    expect(fold?.kind === "fold" ? fold.body : []).toEqual([
      { kind: "image", file_id: FOURTH_IMAGE },
    ]);
  });

  it("keeps a well-formed link action and skips a refused one", () => {
    const parsed = viewCardReference(
      cardOf({
        title: "Links",
        body: [{ kind: "divider" }],
        actions: [
          { kind: "link", label: "Open Hacker News", url: "https://news.ycombinator.com/" },
          { kind: "link", label: "Internal", url: "http://example.com/" },
          { kind: "copy", label: "Copy", text: "body" },
        ],
      }),
    );

    expect(parsed?.actions).toEqual([
      { kind: "link", label: "Open Hacker News", url: "https://news.ycombinator.com/" },
      { kind: "copy", label: "Copy", text: "body" },
    ]);
  });
});

describe("view Card plain text", () => {
  it("renders optional detail values, URLs, image labels, and keeps footer links out", () => {
    const card = cardOf({
      title: "Today",
      subtitle: "Five stories",
      body: [
        {
          kind: "detail",
          label: "Story",
          value: "512 points",
          note: "Top",
          url: "https://news.ycombinator.com/item?id=1",
        },
        { kind: "detail", label: "Read", note: "5 min" },
        { kind: "detail", label: "Bare" },
        { kind: "image", file_id: FIRST_IMAGE, caption: "Checkout page" },
        { kind: "image", file_id: SECOND_IMAGE, alt: "Receipt" },
        { kind: "image", file_id: THIRD_IMAGE },
        {
          kind: "row",
          items: [
            { kind: "detail", label: "Left", value: "1", url: "https://example.com/left" },
            { kind: "badge", label: "New" },
          ],
        },
        {
          kind: "fold",
          title: "More",
          body: [{ kind: "image", file_id: FOURTH_IMAGE, caption: "Inside" }],
        },
      ],
      actions: [{ kind: "link", label: "Open Hacker News", url: "https://news.ycombinator.com/" }],
    });

    expect(viewCardPlainText(card)).toBe(
      [
        "Today",
        "Five stories",
        "- Story: 512 points (Top) — https://news.ycombinator.com/item?id=1",
        "- Read (5 min)",
        "- Bare",
        "- [Image: Checkout page]",
        "- [Image: Receipt]",
        "- [Image]",
        "Left: 1 — https://example.com/left · [New]",
        "[More]",
        "  - [Image: Inside]",
      ].join("\n"),
    );
  });

  it("renders a row of images as separate image lines", () => {
    const card = cardOf({
      title: "Before and after",
      body: [
        {
          kind: "row",
          items: [
            { kind: "image", file_id: FIRST_IMAGE, alt: "Before" },
            { kind: "image", file_id: SECOND_IMAGE, alt: "After" },
          ],
        },
      ],
    });

    expect(viewCardPlainText(card)).toBe(
      ["Before and after", "- [Image: Before]", "- [Image: After]"].join("\n"),
    );
  });

  it("refuses raw whitespace in URLs and rolls back image budget for dropped containers", () => {
    const parsed = viewCardReference(
      cardOf({
        title: "Parity",
        body: [
          { kind: "detail", label: "Spaces", url: "https://example.com/a b" },
          // A malformed 1-item row drops its image and must not consume the 4-image budget.
          { kind: "row", items: [{ kind: "image", file_id: FIRST_IMAGE }] },
          { kind: "image", file_id: FIRST_IMAGE },
          { kind: "image", file_id: SECOND_IMAGE },
          { kind: "image", file_id: THIRD_IMAGE },
          { kind: "image", file_id: FOURTH_IMAGE },
        ],
        actions: [{ kind: "link", label: "Spaces", url: "https://example.com/a b" }],
      }),
    );

    expect(parsed).not.toBeNull();
    expect(parsed?.body[0]).toEqual({ kind: "detail", label: "Spaces" });
    expect(parsed?.body.filter((node) => node.kind === "image")).toHaveLength(4);
    expect(parsed?.actions).toBeUndefined();
  });
});

describe("Task Status Card summaries and plain text", () => {
  it("summarizes and copies task_ref, task_list, and task_detail payloads tolerantly", async () => {
    const { cardSummary, cardPlainText } = await import("./viewCard");
    const ref = {
      kind: "task_ref",
      input: { task: "t", group: "g", thread: "m", title: "Ship login", state: "ready" },
    } as unknown as Card;
    expect(cardSummary(ref)).toBe("Ship login");
    expect(cardPlainText(ref)).toBe("Ship login");

    const list = {
      kind: "task_list",
      input: {
        title: "Release train",
        items: [
          { kind: "task", task: "t", group: "g", thread: "m", title: "Ship login", state: "ready" },
          { kind: "thread", group: "g", thread: "m2", title: "Check docs" },
        ],
        preserve_order: false,
      },
    } as unknown as Card;
    expect(cardSummary(list)).toBe("Release train");
    expect(cardPlainText(list)).toBe("Release train\n- Ship login\n- Check docs");

    const detail = {
      kind: "task_detail",
      input: {
        task: "t",
        group: "g",
        thread: "m",
        state: "failed",
        completed: [{ text: "Wrote the migration" }],
        next_steps: [{ owner: "user", text: "Retry deploy" }],
        failure: { reason: "Tests failed" },
      },
    } as unknown as Card;
    expect(cardSummary(detail)).toBe("Tests failed");
    expect(cardPlainText(detail)).toBe("Tests failed\n- Wrote the migration\n- Retry deploy");

    const nextOnly = {
      kind: "task_detail",
      input: {
        task: "t",
        group: "g",
        thread: "m",
        state: "blocked",
        completed: [],
        next_steps: [
          { owner: "user", text: "Approve the release" },
          { owner: "external", text: "Wait for CI" },
        ],
      },
    } as unknown as Card;
    expect(cardSummary(nextOnly)).toBe("Approve the release");

    const emptyList = {
      kind: "task_list",
      input: { title: "Private heading", items: [], preserve_order: false },
    } as unknown as Card;
    expect(cardSummary(emptyList)).toBe("");
    expect(cardPlainText(emptyList)).toBeUndefined();

    const malformed = {
      kind: "task_list",
      input: { title: 7, items: "nope" },
    } as unknown as Card;
    expect(cardSummary(malformed)).toBe("");
    expect(cardPlainText(malformed)).toBeUndefined();
  });
});
