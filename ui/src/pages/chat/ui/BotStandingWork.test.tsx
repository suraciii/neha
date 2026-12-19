import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, Bot, StandingWorkView } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import type { StandingWorkState } from "../model/standing";
import BotStandingWork from "./BotStandingWork";

const account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } as Account;
const bot = { id: "b1", owner: "u1", name: "Scout" } as Bot;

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

function renderStanding(soloLocal?: boolean, rows: StandingWorkView[] = [], spacePaused = true) {
  return render(() => (
    <BotStandingWork
      bot={bot}
      account={account}
      soloLocal={soloLocal}
      users={[]}
      standing={standing({ spacePaused, rows })}
      onLoad={vi.fn()}
      onHistory={vi.fn()}
      onPause={vi.fn()}
      onRun={vi.fn()}
      onRemove={vi.fn(async () => {})}
      onEdit={vi.fn()}
    />
  ));
}

afterEach(() => {
  cleanup();
  setLocale("en-US");
});

describe("BotStandingWork pause banner", () => {
  it("speaks in the personal voice in a personal Local Deployment", () => {
    const solo = renderStanding(true);
    expect(solo.container.textContent).toContain("All Automations are paused.");
    expect(solo.container.textContent).not.toContain("An admin has paused all Automations");
    solo.unmount();

    // A Hosted or multi-member Local Space keeps naming the admin who paused.
    const shared = renderStanding();
    expect(shared.container.textContent).toContain("An admin has paused all Automations");
    shared.unmount();
  });

  it("disables Run now and says why while the Space pauses Automations", () => {
    const row: StandingWorkView = {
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
    };
    const onRun = vi.fn();
    const view = render(() => (
      <BotStandingWork
        bot={bot}
        account={account}
        users={[]}
        standing={standing({ spacePaused: true, rows: [row] })}
        onLoad={vi.fn()}
        onHistory={vi.fn()}
        onPause={vi.fn()}
        onRun={onRun}
        onRemove={vi.fn(async () => {})}
        onEdit={vi.fn()}
      />
    ));

    const run = view.getByRole("button", { name: "Run now" }) as HTMLButtonElement;
    expect(run.disabled).toBe(true);
    expect(run.title).toContain("Run now is off while all Automations are paused.");
    expect(view.container.textContent).toContain(
      "Run now is off while all Automations are paused.",
    );
    fireEvent.click(run);
    expect(onRun).not.toHaveBeenCalled();
    view.unmount();

    const running = renderStanding(false, [row], false);
    expect((running.getByRole("button", { name: "Run now" }) as HTMLButtonElement).disabled).toBe(
      false,
    );
    running.unmount();
  });

  it("uses the Space's workday calendar knowledge for a schedule hint", () => {
    const row = (workday_calendar_known?: boolean): StandingWorkView => ({
      work: "w1",
      bot: "b1",
      conversation: "h1",
      creator: "u1",
      name: "Morning report",
      trigger: { kind: "schedule", workdays: { calendar: "CN", time: "07:30" } },
      prompt: "Write it.",
      time_zone: "Asia/Shanghai",
      paused: false,
      done: false,
      next_due: "2028-01-03T07:30:00.000Z",
      failures: 0,
      seq: "1",
      ...(workday_calendar_known === undefined ? {} : { workday_calendar_known }),
    });
    const known = renderStanding(false, [row(true)]);
    expect(known.container.querySelector(".standing-work__hint")).toBeNull();
    known.unmount();

    const unknown = renderStanding(false, [row(false)]);
    expect(unknown.container.querySelector(".standing-work__hint")?.textContent).toContain(
      "public-holiday table",
    );
    unknown.unmount();
  });
});
