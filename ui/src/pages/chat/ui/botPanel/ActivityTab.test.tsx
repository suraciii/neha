import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Bot,
  BotActiveRunsResult,
  Commands,
  RunActivity,
  RunListItem,
  RunListResult,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import type { ActiveWorkFocus } from "../../model/activeWork";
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
  options: {
    activeWork?: BotActiveRunsResult;
    current?: ActiveWorkFocus | null;
    onOpenRun?: (run: string, trigger: HTMLElement) => void;
    onOpenActiveRun?: (run: RunListItem) => void;
    onOpenLimit?: () => void;
    onDrillChange?: (drilled: boolean) => void;
  } = {},
) {
  const command = vi.fn(async (name: string) => {
    if (name === "run_list") {
      return { runs, next_cursor: null, ...(concurrency === undefined ? {} : { concurrency }) };
    }
    if (name === "bot_active_runs" && options.activeWork) return options.activeWork;
    throw new Error(`unexpected command ${name}`);
  });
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
      runEvents={() => 0}
      connectionUncertain={() => false}
      current={() => options.current ?? null}
      isAdmin={() => true}
      onOpenRun={options.onOpenRun}
      onOpenActiveRun={options.onOpenActiveRun}
      onOpenLimit={options.onOpenLimit}
      onDrillChange={options.onDrillChange}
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

describe("ActivityTab recent work rows", () => {
  it("shows title, place, time, duration, and a result icon label", async () => {
    const view = renderTab([
      run({
        run: "r1",
        title: "Release notes",
        conversation_name: "Releases",
        started_at: "2026-01-01T10:18:00.000Z",
        duration_ms: 180_000,
        status: "succeeded",
      }),
      run({
        run: "r2",
        started_at: "2026-01-01T10:18:00.000Z",
        duration_ms: 30_000,
        status: "failed",
      }),
    ]);
    const completed = await waitFor(() =>
      view.getByRole("button", { name: /Release notes · Releases · .* · 3m · Completed/ }),
    );
    expect(completed.querySelector('[role="img"]')?.getAttribute("aria-label")).toBe("Completed");
    const failed = view.getByRole("button", {
      name: /Chat · Chat · .* · 30s · Failed/,
    });
    expect(failed.querySelector('[role="img"]')?.getAttribute("aria-label")).toBe("Failed");
    expect(view.container.textContent).not.toContain("$");
  });

  it("adds the Active entry only when aggregate and drills into the native subpage", async () => {
    const onDrillChange = vi.fn();
    const activeWork: BotActiveRunsResult = {
      bot: "b1",
      executing_main: 3,
      max_concurrent_runs_per_bot: 3,
      queued_main: 4,
      waiting_main: 1,
      opaque_busy_count: 0,
      runs: [
        {
          run: "r-wait",
          chat: "h1",
          bot: "b1",
          message: "m1",
          title: "Refactor billing lock",
          waiting_kind: "approval",
          waiting_target: "a1",
          origin: "user",
          status: "waiting",
          can_stop: true,
          can_view_process: true,
          action_count: 0,
          has_reasoning: false,
          has_details: false,
          total_tokens: 0,
        },
      ],
    };
    const view = renderTab(
      [run({ run: "r1", title: "Release notes" })],
      null,
      { active_main: 3, queued_main: 4, effective_limit: 3 },
      {
        activeWork,
        current: null,
        onDrillChange,
      },
    );
    const entry = await waitFor(() =>
      view.getByRole("button", {
        name: "Active · Waiting 1 · Running 3/3 · Queued 4",
      }),
    );
    expect(view.queryByRole("button", { name: "Activity" })).toBeNull();
    expect(view.queryByText("Concurrency")).toBeNull();
    expect(view.queryByText("3 / 3 (4 queued)")).toBeNull();
    flush(() => fireEvent.click(entry));
    await waitFor(() => expect(view.getByRole("button", { name: "Activity" })).toBeTruthy());
    expect(onDrillChange).toHaveBeenLastCalledWith(true);
    expect(view.getByRole("heading", { name: "Active" })).toBeTruthy();
    expect(
      view.getByRole("button", { name: "Refactor billing lock · Approval · Chat" }),
    ).toBeTruthy();
    expect(view.getByText("Recent work")).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Activity" })));
    await waitFor(() => expect(view.queryByRole("heading", { name: "Active" })).toBeNull());
    expect(onDrillChange).toHaveBeenLastCalledWith(false);
    await waitFor(() => expect(document.activeElement).toBe(entry));
    expect(view.getByRole("button", { name: /Release notes · Chat/ })).toBeTruthy();
  });

  it("keeps the solo current Run on the ordinary rows without an Active entry", async () => {
    const activeWork: BotActiveRunsResult = {
      bot: "b1",
      executing_main: 1,
      max_concurrent_runs_per_bot: 3,
      queued_main: 0,
      waiting_main: 0,
      opaque_busy_count: 0,
      runs: [
        {
          run: "r1",
          chat: "h1",
          bot: "b1",
          message: "m1",
          title: "Release notes",
          origin: "user",
          status: "running",
          can_stop: true,
          can_view_process: true,
          action_count: 0,
          has_reasoning: false,
          has_details: false,
          total_tokens: 0,
        },
      ],
    };
    const view = renderTab([], null, undefined, {
      activeWork,
      current: { chat: "h1", thread: null },
    });
    await waitFor(() => expect(view.getByText("No work yet.")).toBeTruthy());
    expect(view.queryByRole("button", { name: /^Active ·/ })).toBeNull();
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
