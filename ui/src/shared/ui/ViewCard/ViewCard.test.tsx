import { fireEvent, render, screen } from "@solidjs/testing-library";
import { describe, expect, it, vi } from "vitest";
import type { Card } from "@/shared/api";
import { VIEW_CARD_KIND, ViewCard, viewCardReference } from "./index";

function cardOf(input: unknown): Card {
  return {
    kind: VIEW_CARD_KIND,
    file: null,
    input,
    result: null,
    csp: null,
  };
}

describe("ViewCard", () => {
  it("renders all nine primitives and handles local tab switching and fold disclosure", async () => {
    const onPrompt = vi.fn();
    const card = cardOf({
      title: "Q3 Plan Summary",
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
                { kind: "meter", label: "Budget used", value: 62, max: 100, value_text: "62%" },
              ],
            },
            {
              label: "Risks",
              body: [
                { kind: "badge", label: "Low risk", tone: "success" },
                { kind: "text", text: "Verify **90-day** retention.", muted: true },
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

    const view = render(() => <ViewCard card={card} onPrompt={onPrompt} />);

    expect(screen.getByText("Q3 Plan Summary")).toBeTruthy();
    expect(screen.getByText("50-person team estimate")).toBeTruthy();
    expect(screen.getByText("$4,200")).toBeTruthy();
    expect(screen.getByText("Hosted Compute")).toBeTruthy();
    expect(screen.getByRole("progressbar", { name: "Budget used" })).toBeTruthy();

    // Switch tab locally via keyboard and pointer on TabBar's named tablist.
    const tablist = screen.getByRole("tablist", { name: "Q3 Plan Summary" });
    await fireEvent.keyDown(tablist, { key: "ArrowRight" });
    expect(screen.getByText("Low risk")).toBeTruthy();
    expect(screen.getByText("90-day")).toBeTruthy();
    expect(screen.getByRole("tabpanel").getAttribute("tabindex")).toBe("0");

    // Open fold locally via Disclosure summary trigger.
    const foldDetails = view.container.querySelector<HTMLDetailsElement>(".view-card__fold");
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
      ],
    });

    render(() => <ViewCard card={card} />);

    expect(screen.queryByRole("button", { name: "Follow up" })).toBeNull();
    expect(screen.getByRole("button", { name: "Copy status" })).toBeTruthy();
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
