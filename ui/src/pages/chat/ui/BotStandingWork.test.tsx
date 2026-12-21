import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Bot, StandingWorkView } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import type { StandingWorkState } from "../model/standing";
import BotStandingWork from "./BotStandingWork";

const bot = { id: "b1", owner: "u1", name: "Scout" } as Bot;

function work(overrides: Partial<StandingWorkView> = {}): StandingWorkView {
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
    seq: "1",
    can_manage: true,
    ...overrides,
  };
}

function standing(overrides: Partial<StandingWorkState> = {}): StandingWorkState {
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

function renderStanding(
  options: {
    soloLocal?: boolean;
    rows?: StandingWorkView[];
    spacePaused?: boolean;
    onLoad?: () => void;
    onManage?: () => void;
    overrides?: Partial<StandingWorkState>;
  } = {},
) {
  const onLoad = options.onLoad ?? vi.fn();
  const onManage = options.onManage ?? vi.fn();
  const view = render(() => (
    <BotStandingWork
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

describe("BotStandingWork preview", () => {
  it("reads the Bot's Automations when it opens", () => {
    const view = renderStanding();
    expect(view.onLoad).toHaveBeenCalledTimes(1);
  });

  it("speaks in the personal voice in a personal Local Deployment", () => {
    const solo = renderStanding({ soloLocal: true, spacePaused: true });
    expect(solo.container.textContent).toContain("All Automations are paused.");
    expect(solo.container.textContent).not.toContain("An admin has paused all Automations");
    solo.unmount();

    // A Hosted or multi-member Local Space keeps naming the admin who paused.
    const shared = renderStanding({ spacePaused: true });
    expect(shared.container.textContent).toContain("An admin has paused all Automations");
  });

  it("previews each Automation's status and hands management to Automations", () => {
    const rows = [
      work(),
      work({ work: "w2", name: "Weekly review", paused: true, next_due: null }),
      work({ work: "w3", name: "Old check", done: true, next_due: null }),
    ];
    const view = renderStanding({ rows });
    expect(view.container.querySelector(".standing-work__summary")?.textContent).toBe(
      "1 active · 1 paused · 1 completed",
    );
    const preview = [
      ...view.container.querySelectorAll<HTMLElement>(".standing-work__preview-row"),
    ];
    expect(preview.map((row) => row.textContent?.trim())).toEqual([
      "Morning reportActive",
      "Weekly reviewPaused",
      "Old checkCompleted",
    ]);
    // A preview carries no per-row management controls.
    expect(view.container.querySelector("input[role='switch']")).toBeNull();
    expect(
      [...view.container.querySelectorAll("button")].map((button) => button.textContent?.trim()),
    ).toEqual([t("bot.standing.manage")]);

    fireEvent.click(view.getByRole("button", { name: t("bot.standing.manage") }));
    expect(view.onManage).toHaveBeenCalledTimes(1);
  });

  it("shows the empty explanation and still leads to Automations", () => {
    const view = renderStanding();
    expect(view.container.textContent).toContain(t("bot.standing.empty.title"));
    expect(view.container.textContent).toContain(t("bot.standing.empty.text"));
    expect(view.getByRole("button", { name: t("bot.standing.manage") })).toBeTruthy();
  });

  it("retries a failed read without printing its error", async () => {
    const onLoad = vi.fn();
    const view = renderStanding({
      onLoad,
      overrides: { loaded: false, loading: false, error: "standing_work_list failed" },
    });
    expect(view.container.textContent).toContain("standing_work_list failed");
    fireEvent.click(view.getByRole("button", { name: t("bot.standing.retry") }));
    await waitFor(() => expect(onLoad).toHaveBeenCalledTimes(2));
  });
});
