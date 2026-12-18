import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, Bot } from "@/shared/api";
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

function renderStanding(soloLocal?: boolean) {
  return render(() => (
    <BotStandingWork
      bot={bot}
      account={account}
      soloLocal={soloLocal}
      users={[]}
      standing={standing({ spacePaused: true })}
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
});
