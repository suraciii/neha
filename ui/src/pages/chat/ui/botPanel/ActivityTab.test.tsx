import { cleanup, render, waitFor } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Bot, Commands, RunActivity, RunListItem, RunListResult } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import ActivityTab from "./ActivityTab";

const usage = {
  uncached_input: 0,
  cache_read: 0,
  cache_write: 0,
  output: 0,
  reasoning: 0,
  web_search_requests: 0,
  total_cost_micro_usd: 0,
  last_7_days_cost_micro_usd: 0,
  last_30_days_cost_micro_usd: 0,
  cache_savings_micro_usd: 0,
} as unknown as Bot["usage"];

function run(overrides: Partial<RunListItem> = {}): RunListItem {
  return {
    run: "r1",
    chat: "h1",
    bot: "b1",
    message: "m1",
    origin: "user",
    status: "succeeded",
    action_count: 1,
    has_reasoning: false,
    has_details: false,
    total_tokens: 18,
    ...overrides,
  };
}

function renderTab(
  runs: RunListItem[],
  activity: RunActivity | null = null,
  concurrency?: RunListResult["concurrency"],
) {
  const command = vi.fn(async (name: string) =>
    name === "run_list"
      ? { runs, next_cursor: null, ...(concurrency === undefined ? {} : { concurrency }) }
      : ({} as never),
  );
  const commands = { command } as unknown as Commands;
  return render(() => (
    <ActivityTab
      commands={commands}
      status={() => "idle"}
      computer={() => null}
      activity={() => activity}
      usage={() => usage}
      active
      botId={() => "b1"}
      groupIds={[]}
    />
  ));
}

beforeEach(() => setLocale("en-US"));
afterEach(() => {
  cleanup();
});

describe("ActivityTab tool names", () => {
  it("names a built-in tool in the reader's language", () => {
    const view = renderTab([], {
      run: "r1",
      step: 1,
      actions: [
        {
          action: "a1",
          step: 1,
          tool: "automation_create",
          status: "succeeded",
          error: null,
          image: null,
        },
      ],
      plan: [],
      files: [],
      error: null,
      usage: null,
    });
    expect(view.container.textContent).toContain("Create automation");
    expect(view.container.textContent).not.toContain("automation_create");
  });
});

describe("ActivityTab cost display", () => {
  it("shows Unknown for a Run whose calls were all unpriced", async () => {
    const view = renderTab([
      run({ cost_micro_usd: 0, unpriced_calls: 1, provider_scope: "space" }),
    ]);
    await waitFor(() => expect(view.container.textContent).toContain("Unknown"));
    expect(view.container.textContent).not.toContain("$0.00");
  });

  it("marks a partly unpriced Run with a plus suffix", async () => {
    const view = renderTab([
      run({
        cost_micro_usd: 2_500_000,
        unpriced_calls: 1,
        provider_scope: "space",
      }),
    ]);
    await waitFor(() => expect(view.container.textContent).toContain("$2.50+"));
  });
});

describe("ActivityTab concurrency", () => {
  it("shows live occupancy when runs are active or queued", async () => {
    const view = renderTab([], null, {
      active_main: 2,
      queued_main: 1,
      effective_limit: 3,
    });
    await waitFor(() => expect(view.getByText("2 / 3 (1 queued)")).toBeTruthy());
    expect(view.getByText("Concurrency")).toBeTruthy();
  });

  it("hides idle occupancy", async () => {
    const view = renderTab([], null, {
      active_main: 0,
      queued_main: 0,
      effective_limit: 3,
    });
    await waitFor(() => expect(view.getByText("No work yet.")).toBeTruthy());
    expect(view.queryByText("Concurrency")).toBeNull();
  });
});
