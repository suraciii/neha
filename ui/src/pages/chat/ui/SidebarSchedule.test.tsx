import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { StandingWorkView } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import type { StandingWorkState } from "../model/standing";
import SidebarSchedule, { type SidebarScheduleProps } from "./SidebarSchedule";

function work(overrides: Partial<StandingWorkView> = {}): StandingWorkView {
  return {
    work: "w1",
    bot: "b1",
    conversation: "h1",
    creator: "u1",
    name: "Collect interviews",
    trigger: { kind: "schedule", weekly: { weekdays: ["fri"], time: "17:00" } },
    prompt: "Collect the interviews",
    time_zone: "UTC",
    paused: false,
    done: false,
    next_due: "2026-12-18T17:00:00.000Z",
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

function view(overrides: Partial<SidebarScheduleProps> = {}) {
  const props: SidebarScheduleProps = {
    standing: standing(),
    onLoad: vi.fn(),
    onCreate: vi.fn(),
    onManage: vi.fn(),
    onBot: vi.fn(),
    ...overrides,
  };
  const rendered = render(() => <SidebarSchedule schedule={props} />);
  return { ...rendered, props };
}

function button(container: HTMLElement, name: string) {
  const found = [...container.querySelectorAll<HTMLButtonElement>("button")].find(
    (entry) => entry.getAttribute("aria-label") === name || entry.textContent?.trim() === name,
  );
  if (!found) throw new Error(`no button ${name}`);
  return found;
}

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
});

describe("SidebarSchedule", () => {
  it("stays out of a Space with no Standing Work API", () => {
    const { container } = view({ standing: standing({ supported: false }) });
    expect(container.querySelector(".computer__schedule")).toBeNull();
  });

  it("offers creating a task and opening Automations when the Bot has none", () => {
    const { container, props } = view();
    expect(container.querySelector(".computer__section")?.textContent).toBe("Suggestions");
    const actions = [
      ...container.querySelectorAll<HTMLButtonElement>(".computer__schedule-action"),
    ];
    expect(actions.map((action) => action.textContent?.trim())).toEqual([
      t("bot.sidebar.schedule.create"),
      t("bot.standing.manage"),
    ]);
    expect(container.querySelector(".computer__schedule-add")).toBeNull();
    expect(container.querySelector(".computer__schedule-summary")).toBeNull();
    fireEvent.click(actions[0] as HTMLButtonElement);
    expect(props.onCreate).toHaveBeenCalledTimes(1);
    fireEvent.click(actions[1] as HTMLButtonElement);
    expect(props.onManage).toHaveBeenCalledTimes(1);
  });

  it("shows a count and status preview with one management entry when tasks exist", () => {
    const rows = [
      work(),
      work({ work: "w2", name: "Weekly review", paused: true, next_due: null }),
      work({ work: "w3", name: "Old check", done: true, next_due: null }),
    ];
    const { container, props } = view({ standing: standing({ rows }) });
    expect(container.querySelector(".computer__section")?.textContent).toBe("Scheduled tasks");
    expect(container.querySelector(".computer__schedule-summary")?.textContent).toBe(
      "1 active · 1 paused · 1 completed",
    );
    // The preview carries no per-row switches or names; management lives in
    // the Automations page.
    expect(container.querySelector("input[role='switch']")).toBeNull();
    expect(container.textContent).not.toContain("Collect interviews");
    expect(container.querySelector(".computer__schedule-list")).toBeNull();
    expect(container.querySelector(".computer__schedule-add")).toBeTruthy();
    fireEvent.click(button(container, t("bot.sidebar.schedule.create")));
    expect(props.onCreate).toHaveBeenCalledTimes(1);
    fireEvent.click(button(container, t("bot.standing.manage")));
    expect(props.onManage).toHaveBeenCalledTimes(1);
  });

  it("keeps loading while it waits and retries a failed read without printing its error", () => {
    const loading = view({ standing: standing({ loaded: false, loading: true }) });
    expect(loading.container.querySelector(".computer__section")?.textContent).toBe(
      "Scheduled tasks",
    );
    expect(loading.container.querySelector("[role='status']")?.textContent).toContain("Loading");
    expect(loading.container.querySelector(".computer__schedule-summary")).toBeNull();

    const failed = view({
      standing: standing({
        loaded: false,
        loading: false,
        error: "SQLSTATE 42P01 at standing_work_list",
      }),
    });
    expect(failed.container.textContent).toContain(t("bot.sidebar.schedule.error"));
    expect(failed.container.textContent).not.toContain("SQLSTATE");
    fireEvent.click(button(failed.container, t("bot.standing.retry")));
    expect(failed.props.onLoad).toHaveBeenCalledTimes(1);
  });

  it("shows a paused Space and keeps a failure alongside the preview", () => {
    const paused = view({ standing: standing({ spacePaused: true, rows: [work()] }) });
    expect(paused.container.textContent).toContain("An admin has paused all Automations");
    expect(paused.container.querySelector(".computer__schedule-summary")?.textContent).toBe(
      "1 active",
    );

    const failed = view({
      standing: standing({ rows: [work()], error: "standing_work_update failed" }),
    });
    expect(failed.container.querySelector(".computer__schedule-summary")?.textContent).toBe(
      "1 active",
    );
    expect(failed.container.textContent).toContain(t("bot.sidebar.schedule.error"));
    expect(failed.container.textContent).not.toContain("standing_work_update");
  });

  it("speaks in the personal voice when a personal Local Deployment pauses Automations", () => {
    const paused = view({
      soloLocal: true,
      standing: standing({ spacePaused: true, rows: [work()] }),
    });
    expect(paused.container.textContent).toContain("All Automations are paused.");
    expect(paused.container.textContent).not.toContain("An admin has paused all Automations");
  });
});
