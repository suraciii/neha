import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { BotTemplateStatusResult, Card } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import {
  BOT_TEMPLATE_CARD_KIND,
  type BotTemplateCardReference,
  type BotTemplateSummary,
} from "../../model/botTemplate";
import BotTemplateCard from "./BotTemplateCard";

const DIGEST = "a".repeat(64);

function summary(overrides: Partial<BotTemplateSummary> = {}): BotTemplateSummary {
  return {
    name: "Cart",
    description: "Keeps a shopping list and compares prices.",
    guidelines: 2,
    starter_prompts: 3,
    skills: 1,
    skill_scripts: 2,
    plugins: 1,
    setup_notes: 1,
    soft_warnings: 1,
    ...overrides,
  };
}

function reference(overrides: Partial<BotTemplateCardReference> = {}): BotTemplateCardReference {
  return {
    mode: "draft",
    summary: summary(),
    file: DIGEST,
    size: 2048,
    excluded_notes: 4,
    excluded_plugins: 2,
    ...overrides,
  };
}

function cardOf(value: unknown): Card {
  return { kind: BOT_TEMPLATE_CARD_KIND, input: value } as unknown as Card;
}

function activeLink(overrides: Partial<BotTemplateStatusResult> = {}): BotTemplateStatusResult {
  return {
    bot: "b1",
    url: "https://pages.example/t/token-1",
    published_at: "2026-01-02T03:04:00.000Z",
    updated_at: "2026-01-02T03:04:00.000Z",
    snapshot: DIGEST,
    ...overrides,
  };
}

function revokedLink(): BotTemplateStatusResult {
  return {
    bot: "b1",
    published_at: "2026-01-02T03:04:00.000Z",
    updated_at: "2026-01-03T03:04:00.000Z",
    revoked_at: "2026-01-03T03:04:00.000Z",
  };
}

beforeEach(() => setLocale("en-US"));
afterEach(() => {
  cleanup();
  document.body.replaceChildren();
});

describe("BotTemplateCard", () => {
  it("shows a clean draft as one review action", () => {
    const value = reference({ summary: summary({ soft_warnings: 0 }) });
    const onViewDetails = vi.fn();
    const view = render(() => (
      <BotTemplateCard card={cardOf(value)} status="draft" onViewDetails={onViewDetails} />
    ));
    const card = view.container.querySelector<HTMLElement>("[data-bot-template-card]");
    expect(card?.getAttribute("data-bot-template-card")).toBe("draft");
    expect(card?.getAttribute("aria-label")).toBe("Bot template: Cart");
    expect(card?.textContent).toContain("Cart");
    expect(card?.textContent).toContain("Keeps a shopping list and compares prices.");
    expect(card?.textContent).not.toContain("Draft");
    expect(card?.textContent).toContain("Instructions · 2 guidelines · 1 skill · 3 starters");
    expect(card?.textContent).toContain(
      "No chats, personal notes, work files, or credentials. 2 plugins left out.",
    );
    expect(card?.textContent).toContain("Includes 2 skill scripts. Review them before running.");
    expect(card?.textContent).not.toContain("potential personal detail");

    const buttons = [...(card?.querySelectorAll("button") ?? [])];
    expect(buttons.map((button) => button.textContent)).toEqual(["Share a copy"]);
    fireEvent.click(buttons[0] as HTMLButtonElement);
    expect(onViewDetails).toHaveBeenCalledWith(value);
  });

  it("names the review action first when soft warnings exist", () => {
    const value = reference();
    const onViewDetails = vi.fn();
    const view = render(() => (
      <BotTemplateCard card={cardOf(value)} status="draft" onViewDetails={onViewDetails} />
    ));
    const card = view.container.querySelector<HTMLElement>("[data-bot-template-card]");
    expect(card?.textContent).toContain("Check 1 potential personal detail before sharing.");
    const buttons = [...(card?.querySelectorAll("button") ?? [])];
    expect(buttons.map((button) => button.textContent)).toEqual(["Review copy"]);
    fireEvent.click(buttons[0] as HTMLButtonElement);
    expect(onViewDetails).toHaveBeenCalledWith(value);
  });

  it("collapses a replaced draft to status, name, and View details", () => {
    const value = reference();
    const onViewDetails = vi.fn();
    const view = render(() => (
      <BotTemplateCard card={cardOf(value)} status="replaced" onViewDetails={onViewDetails} />
    ));
    const card = view.container.querySelector<HTMLElement>("[data-bot-template-card]");
    expect(card?.getAttribute("data-bot-template-card")).toBe("replaced");
    expect(card?.getAttribute("aria-label")).toBe("Bot template: Cart");
    expect(card?.textContent).toContain("Replaced");
    expect(card?.textContent).toContain("Cart");
    expect(card?.textContent).not.toContain("Keeps a shopping list and compares prices.");
    expect(card?.textContent).not.toContain("Instructions");
    expect(card?.textContent).not.toContain("guidelines");
    expect(card?.textContent).not.toContain("skill");
    expect(card?.textContent).not.toContain("starters");
    expect(card?.textContent).not.toContain(
      "No chats, personal notes, work files, or credentials.",
    );
    expect(card?.textContent).not.toContain("plugins");
    expect(card?.textContent).not.toContain("skill scripts");
    expect(card?.textContent).not.toContain("potential personal");
    const buttons = [...(card?.querySelectorAll("button") ?? [])];
    expect(buttons.map((button) => button.textContent)).toEqual(["View details"]);
    fireEvent.click(buttons[0] as HTMLButtonElement);
    expect(onViewDetails).toHaveBeenCalledWith(value);
  });

  it("offers one Import review action on an import card", () => {
    const value = reference({ mode: "import" });
    const onViewDetails = vi.fn();
    const view = render(() => (
      <BotTemplateCard card={cardOf(value)} status="import" onViewDetails={onViewDetails} />
    ));
    const card = view.container.querySelector<HTMLElement>("[data-bot-template-card]");
    expect(card?.textContent).toContain("Template");
    expect(card?.textContent).not.toContain("Draft");
    const buttons = [...(card?.querySelectorAll("button") ?? [])];
    expect(buttons.map((button) => button.textContent)).toEqual(["Import"]);
    fireEvent.click(buttons[0] as HTMLButtonElement);
    expect(onViewDetails).toHaveBeenCalledWith(value);
  });

  it("opens the review drawer from a hosted owner's draft", () => {
    const value = reference({ summary: summary({ soft_warnings: 0 }) });
    const onViewDetails = vi.fn();
    const view = render(() => (
      <BotTemplateCard
        card={cardOf(value)}
        status="draft"
        action="publish"
        templateLink={{ bot: "b1" }}
        onViewDetails={onViewDetails}
      />
    ));
    const card = view.container.querySelector<HTMLElement>("[data-bot-template-card]");
    expect(card?.getAttribute("data-bot-template-card")).toBe("draft");
    expect(card?.getAttribute("data-template-action")).toBe("publish");
    const primary = card?.querySelector<HTMLButtonElement>(".btn--primary");
    expect(primary?.textContent).toBe("Share a copy");
    fireEvent.click(primary as HTMLButtonElement);
    expect(onViewDetails).toHaveBeenCalledWith(value);
  });

  it("shows Update link when an active link serves another snapshot", () => {
    const value = reference({ summary: summary({ soft_warnings: 0 }) });
    const onViewDetails = vi.fn();
    const view = render(() => (
      <BotTemplateCard
        card={cardOf(value)}
        status="draft"
        action="update"
        templateLink={activeLink({ snapshot: "b".repeat(64) })}
        onViewDetails={onViewDetails}
      />
    ));
    const card = view.container.querySelector<HTMLElement>("[data-bot-template-card]");
    const primary = card?.querySelector<HTMLButtonElement>(".btn--primary");
    expect(primary?.textContent).toBe("Update link");
    expect(card?.querySelector(".bot-template-link")).toBeNull();
    fireEvent.click(primary as HTMLButtonElement);
    expect(onViewDetails).toHaveBeenCalledWith(value);
  });

  it("shows the published link, copy, QR, and View details without a primary action", () => {
    const value = reference({ summary: summary({ soft_warnings: 0 }) });
    const onViewDetails = vi.fn();
    const view = render(() => (
      <BotTemplateCard
        card={cardOf(value)}
        status="published"
        templateLink={activeLink()}
        onViewDetails={onViewDetails}
      />
    ));
    const card = view.container.querySelector<HTMLElement>("[data-bot-template-card]");
    expect(card?.getAttribute("data-bot-template-card")).toBe("published");
    expect(card?.textContent).toContain("Published");
    const link = card?.querySelector<HTMLElement>('[data-template-link="active"]');
    expect(link?.querySelector(".bot-template-link__address")?.textContent).toBe(
      "https://pages.example/t/token-1",
    );
    expect(link?.querySelector(".bot-template-link__meta")?.textContent).toContain("Published");
    expect(link?.querySelector(".bot-template-link__qr")).toBeTruthy();
    expect(link?.querySelector(".bot-template-link__qr")?.getAttribute("aria-label")).toBe(
      "QR code for the public template link",
    );
    const copy = link?.querySelector<HTMLButtonElement>(".copy-button");
    expect(copy?.getAttribute("aria-label")).toBe("Copy link");
    expect(card?.querySelector(".btn--primary")).toBeNull();
    const actionLabels = [
      ...(card?.querySelectorAll<HTMLButtonElement>(".bot-template-card__actions button") ?? []),
    ].map((button) => button.textContent);
    expect(actionLabels).toEqual(["View details"]);
    const viewDetails = card?.querySelector<HTMLButtonElement>(".btn--quiet");
    expect(viewDetails?.textContent).toBe("View details");
    fireEvent.click(viewDetails as HTMLButtonElement);
    expect(onViewDetails).toHaveBeenCalledWith(value);
  });

  it("keeps a revoked Card static with View details only", () => {
    const value = reference();
    const onViewDetails = vi.fn();
    const view = render(() => (
      <BotTemplateCard
        card={cardOf(value)}
        status="revoked"
        templateLink={revokedLink()}
        onViewDetails={onViewDetails}
      />
    ));
    const card = view.container.querySelector<HTMLElement>("[data-bot-template-card]");
    expect(card?.getAttribute("data-bot-template-card")).toBe("revoked");
    expect(card?.textContent).toContain("Revoked");
    expect(card?.textContent).toContain("Cart");
    expect(card?.textContent).not.toContain("Keeps a shopping list and compares prices.");
    expect(card?.textContent).not.toContain("Instructions");
    expect(card?.textContent).not.toContain(
      "No chats, personal notes, work files, or credentials.",
    );
    expect(card?.textContent).not.toContain("skill scripts");
    expect(card?.textContent).not.toContain("potential personal detail");
    expect(card?.querySelector(".bot-template-link")).toBeNull();
    expect(card?.querySelector(".bot-template-link__qr")).toBeNull();
    expect(card?.querySelector(".btn--primary")).toBeNull();
    expect(card?.textContent).not.toContain("Publish");
    expect(card?.textContent).not.toContain("Update link");
    expect(card?.textContent).not.toContain("Download");
    const buttons = [...(card?.querySelectorAll<HTMLButtonElement>("button") ?? [])];
    expect(buttons.map((button) => button.textContent)).toEqual(["View details"]);
    fireEvent.click(buttons[0] as HTMLButtonElement);
    expect(onViewDetails).toHaveBeenCalledWith(value);
  });

  it("shows the placeholder when the card input is not a valid reference", () => {
    const view = render(() => (
      <BotTemplateCard card={cardOf({ mode: "draft", file: "short" })} status="draft" />
    ));
    expect(view.container.querySelector(".card-placeholder")?.textContent).toContain(
      "This card cannot be shown.",
    );
    expect(view.container.querySelector("[data-bot-template-card]")).toBeNull();
  });
});
