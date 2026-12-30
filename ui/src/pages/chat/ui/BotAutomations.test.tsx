import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { AutomationView, Bot } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import type { AutomationState } from "../model/automation";
import BotAutomations from "./BotAutomations";

const bot = { id: "b1", owner: "u1", name: "Scout" } as Bot;

function work(overrides: Partial<AutomationView> = {}): AutomationView {
  return {
    work: "w1",
    bot: "b1",
    conversation: "h1",
    creator: "u1",
    name: "Morning report",
    trigger: { kind: "schedule", every_seconds: 300 },
    prompt: "Write it.",
    time_zone: "UTC",
    paused: false,
    done: false,
    next_due: "2026-01-03T07:30:00.000Z",
    failures: 0,
    webhook_secret_configured: false,
    webhook_queued_count: 0,
    seq: "1",
    can_manage: true,
    ...overrides,
  };
}

function standing(overrides: Partial<AutomationState> = {}): AutomationState {
  return {
    supported: true,
    spacePaused: false,
    botId: "b1",
    rows: [],
    loaded: true,
    loading: false,
    error: null,
    busy: null,
    history: {},
    historyLoading: {},
    historyErrors: {},
    ...overrides,
  };
}

function renderAutomations(
  options: {
    soloLocal?: boolean;
    rows?: AutomationView[];
    spacePaused?: boolean;
    onLoad?: () => void;
    onManage?: () => void;
    overrides?: Partial<AutomationState>;
  } = {},
) {
  const onLoad = options.onLoad ?? vi.fn();
  const onManage = options.onManage ?? vi.fn();
  const view = render(() => (
    <BotAutomations
      bot={bot}
      soloLocal={options.soloLocal}
      standing={standing({
        spacePaused: options.spacePaused ?? false,
        rows: options.rows ?? [],
        ...options.overrides,
      })}
      onLoad={onLoad}
      onManage={onManage}
    />
  ));
  return { ...view, onLoad, onManage };
}

afterEach(() => {
  cleanup();
  setLocale("en-US");
});

describe("BotAutomations preview", () => {
  it("reads the Bot's Automations when it opens", () => {
    const view = renderAutomations();
    expect(view.onLoad).toHaveBeenCalledTimes(1);
  });

  it("speaks in the personal voice in a personal Local Deployment", () => {
    const solo = renderAutomations({ soloLocal: true, spacePaused: true });
    expect(solo.container.textContent).toContain("All Automations are paused.");
    expect(solo.container.textContent).not.toContain("An admin has paused all Automations");
    solo.unmount();

    // A Hosted or multi-member Local Space keeps naming the admin who paused.
    const shared = renderAutomations({ spacePaused: true });
    expect(shared.container.textContent).toContain("An admin has paused all Automations");
  });

  it("previews each Automation's status and hands management to Automations", () => {
    const rows = [
      work(),
      work({ work: "w2", name: "Weekly review", paused: true, next_due: null }),
      work({ work: "w3", name: "Old check", done: true, next_due: null }),
    ];
    const view = renderAutomations({ rows });
    expect(view.container.querySelector(".automation__summary")?.textContent).toBe(
      "1 active · 1 paused · 1 completed",
    );
    const preview = [...view.container.querySelectorAll<HTMLElement>(".automation__preview-row")];
    expect(preview.map((row) => row.textContent?.trim())).toEqual([
      "Morning reportActive",
      "Weekly reviewPaused",
      "Old checkCompleted",
    ]);
    // A preview carries no per-row management controls.
    expect(view.container.querySelector("input[role='switch']")).toBeNull();
    expect(
      [...view.container.querySelectorAll("button")].map((button) => button.textContent?.trim()),
    ).toEqual([t("bot.automation.manage")]);

    fireEvent.click(view.getByRole("button", { name: t("bot.automation.manage") }));
    expect(view.onManage).toHaveBeenCalledTimes(1);
  });

  it("shows the empty explanation and still leads to Automations", () => {
    const view = renderAutomations();
    expect(view.container.textContent).toContain(t("bot.automation.empty.title"));
    expect(view.container.textContent).toContain(t("bot.automation.empty.text"));
    expect(view.getByRole("button", { name: t("bot.automation.manage") })).toBeTruthy();
  });

  it("retries a failed read without printing its error", async () => {
    const onLoad = vi.fn();
    const view = renderAutomations({
      onLoad,
      overrides: { loaded: false, loading: false, error: "automation_list failed" },
    });
    expect(view.container.textContent).toContain("automation_list failed");
    fireEvent.click(view.getByRole("button", { name: t("bot.automation.retry") }));
    await waitFor(() => expect(onLoad).toHaveBeenCalledTimes(2));
  });
});
