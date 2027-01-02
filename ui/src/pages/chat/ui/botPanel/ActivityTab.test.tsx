import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Bot,
  BotActiveRunsResult,
  ChatStatus,
  Commands,
  PlanEntry,
  RunActivity,
  RunListItem,
  RunListResult,
  WorkPlanSummary,
} from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { dateTimeLabel } from "@/shared/lib/format";
import { usageOf } from "@/test/builders";
import { declValue, findRules, flatten, readAllSheets } from "@/test/cssAudit";
import { type ActiveWorkFocus, historyTimeLabel } from "../../model/activeWork";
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

function action(
  overrides: Partial<RunActivity["actions"][number]> = {},
): RunActivity["actions"][number] {
  return {
    action: "a1",
    step: 1,
    tool: "shell",
    status: "succeeded",
    error: null,
    image: null,
    ...overrides,
  };
}

function activityOf(overrides: Partial<RunActivity> = {}): RunActivity {
  return {
    run: "r1",
    step: 1,
    actions: [],
    files: [],
    error: null,
    usage: null,
    ...overrides,
  };
}

function workPlanFixture(): { summary: WorkPlanSummary; entries: PlanEntry[] } {
  const entries: PlanEntry[] = [
    { title: "Collect facts", state: "done" },
    { title: "Summarize", state: "doing" },
    { title: "Deliver", state: "pending" },
  ];
  return {
    summary: {
      done: 1,
      total: 3,
      doing_count: 1,
      current_title: "Summarize",
      next_title: "Deliver",
      updated_at: new Date().toISOString(),
    },
    entries,
  };
}

function usageWithSince(): Bot["usage"] {
  return {
    total: usageOf({ uncached_input: 12_345, cache_read: 2_000, output: 400 }),
    last_7_days: usageOf(),
    last_30_days: usageOf({ cache_write: 300_000, reasoning: 1 }),
    since: new Date(2026, 0, 1, 9, 30).toISOString(),
  } as unknown as Bot["usage"];
}

interface RunListAnswer {
  runs: RunListItem[];
  next_cursor?: string | null;
  concurrency?: RunListResult["concurrency"];
}

function renderTab(
  runs: RunListItem[],
  activity: RunActivity | null | (() => RunActivity | null) = null,
  concurrency?: RunListResult["concurrency"],
  options: {
    activeWork?: BotActiveRunsResult;
    current?: ActiveWorkFocus | null;
    status?: ChatStatus;
    usage?: Bot["usage"];
    groupIds?: string[];
    botId?: () => string;
    runList?: (args: { bot?: string; limit?: number; before_seq?: string }) => RunListAnswer;
    onOpenRun?: (run: string, trigger: HTMLElement) => void;
    onOpenActiveRun?: (run: RunListItem) => void;
    onOpenLimit?: () => void;
    onDrillChange?: (drilled: boolean) => void;
    workPlan?: { summary: WorkPlanSummary; entries: PlanEntry[] | null } | null;
    onNeedPlan?: () => Promise<boolean>;
  } = {},
) {
  const command = vi.fn(async (name: string, args?: unknown) => {
    if (name === "run_list") {
      const asked = (args ?? {}) as { bot?: string; limit?: number; before_seq?: string };
      if (options.runList) return options.runList(asked);
      return { runs, next_cursor: null, ...(concurrency === undefined ? {} : { concurrency }) };
    }
    if (name === "bot_active_runs" && options.activeWork) return options.activeWork;
    throw new Error(`unexpected command ${name}`);
  });
  const commands = { command } as unknown as Commands;
  const activityValue = typeof activity === "function" ? activity : () => activity;
  return render(() => (
    <ActivityTab
      commands={commands}
      status={() => options.status ?? "idle"}
      computer={() => null}
      activity={activityValue}
      usage={() => options.usage ?? usage}
      active
      botId={options.botId ?? (() => "b1")}
      groupIds={options.groupIds ?? []}
      runEvents={() => 0}
      connectionUncertain={() => false}
      current={() => options.current ?? null}
      isAdmin={() => true}
      workPlan={() => options.workPlan ?? null}
      onNeedPlan={options.onNeedPlan}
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

describe("ActivityTab current work", () => {
  it("localizes a Run failure reason", () => {
    setLocale("zh-CN");
    const raw = "I could not answer: the Provider cut the reply at its output limit";
    const view = renderTab([], activityOf({ error: raw, errorCode: "truncated" }));
    expect(view.container.textContent).toContain(t("chat.failure.truncated"));
    expect(view.container.textContent).not.toContain("Provider cut");
  });

  it("names a built-in tool in the reader's language", () => {
    const view = renderTab([], {
      ...activityOf(),
      actions: [action({ tool: "automation_create" })],
    });
    const tools = view.getByRole("button", {
      name: "Tools · 1 call · Create automation · Succeeded",
    });
    expect(tools.textContent).toContain("Create automation");
    expect(view.container.textContent).not.toContain("automation_create");
  });

  it("folds current tools, lists every step in order, and resets on a new Run", () => {
    const [activity, setActivity] = createSignal<RunActivity | null>(
      activityOf({
        run: "r1",
        actions: [
          action({ action: "a1", step: 1, tool: "shell", status: "succeeded" }),
          action({ action: "a2", step: 2, tool: "shell", status: "succeeded" }),
          action({ action: "a3", step: 3, tool: "shell", status: "succeeded" }),
          action({ action: "a4", step: 4, tool: "automation_create", status: "running" }),
        ],
      }),
    );
    const view = renderTab([], activity, undefined, { status: "working" });
    const tools = view.getByRole("button", {
      name: "Tools · 4 calls · Create automation · Running",
    });
    expect(tools.getAttribute("aria-expanded")).toBe("false");
    expect(tools.getAttribute("aria-controls")).toBeNull();
    expect(view.queryByText("Step 1")).toBeNull();
    expect(tools.textContent).toContain("Create automation");

    flush(() => fireEvent.click(tools));
    expect(tools.getAttribute("aria-expanded")).toBe("true");
    const controls = tools.getAttribute("aria-controls");
    expect(controls).toBeTruthy();
    expect(view.container.querySelector(`#${controls}`)).toBeTruthy();
    expect(view.getAllByText("Shell command")).toHaveLength(3);
    expect(view.getByText("Step 1")).toBeTruthy();
    expect(view.getByText("Step 2")).toBeTruthy();
    expect(view.getByText("Step 3")).toBeTruthy();
    expect(view.getByText("Step 4")).toBeTruthy();
    expect(view.getAllByRole("img", { name: "Succeeded" })).toHaveLength(3);
    expect(view.getAllByRole("img", { name: "Running" })).toHaveLength(1);

    flush(() => fireEvent.click(tools));
    expect(tools.getAttribute("aria-expanded")).toBe("false");
    expect(view.queryByText("Step 1")).toBeNull();

    flush(() => fireEvent.click(tools));
    expect(tools.getAttribute("aria-expanded")).toBe("true");
    setActivity((current) => ({ ...(current ?? activityOf()), run: "r2" }));
    flush();
    const reset = view.getByRole("button", {
      name: "Tools · 4 calls · Create automation · Running",
    });
    expect(reset.getAttribute("aria-expanded")).toBe("false");
    expect(view.queryByText("Step 1")).toBeNull();
  });

  it("renders the shared work progress list for the Chat's workPlan", () => {
    const view = renderTab([], activityOf(), undefined, {
      status: "working",
      workPlan: workPlanFixture(),
    });
    const progress = view.getByRole("region", { name: "Work progress" });
    expect(view.container.querySelector("[data-bot-activity-work]")?.contains(progress)).toBe(true);
    expect(within(progress).getByRole("heading", { level: 3, name: "Work progress" })).toBeTruthy();
    expect(progress.querySelector("[data-work-progress-state]")?.textContent).toBe("In progress");
    expect(progress.querySelector("[data-work-progress-done]")?.textContent).toBe("1");
    expect(progress.querySelector("[data-work-progress-total]")?.textContent).toBe("/ 3");
    expect(progress.querySelector("[data-work-progress-remaining]")?.textContent).toBe(
      "2 steps left",
    );

    const list = within(progress).getByRole("list");
    const steps = within(list).getAllByRole("listitem");
    expect(
      steps.map((step) => step.querySelector("[data-work-progress-step-title]")?.textContent),
    ).toEqual(["Collect facts", "Summarize", "Deliver"]);
    expect(
      steps.map((step) => step.querySelector("[data-work-progress-step-word]")?.textContent),
    ).toEqual(["Done", "In progress", "Not started"]);
    expect(steps.map((step) => step.getAttribute("data-step"))).toEqual([
      "done",
      "doing",
      "pending",
    ]);

    expect(view.queryByText("The Bot shows its progress in its Chat.")).toBeNull();
    expect(view.container.textContent).not.toContain("1 of 3 done");
    expect(view.container.textContent).not.toContain("Pending");
    expect(view.container.textContent).not.toContain("Not updated");
  });

  it("hides work progress when the Chat has no workPlan", async () => {
    const absent = renderTab([], activityOf());
    await waitFor(() => expect(absent.getByText("No work yet.")).toBeTruthy());
    expect(absent.container.querySelector("[data-bot-activity-work]")).toBeNull();
    expect(absent.queryByRole("region", { name: "Work progress" })).toBeNull();
    cleanup();

    const explicitNull = renderTab([], activityOf(), undefined, { workPlan: null });
    await waitFor(() => expect(explicitNull.getByText("No work yet.")).toBeTruthy());
    expect(explicitNull.container.querySelector("[data-bot-activity-work]")).toBeNull();
    expect(explicitNull.queryByRole("region", { name: "Work progress" })).toBeNull();
  });

  it("loads a missing plan on demand and leaves loading when the read fails", async () => {
    const onNeedPlan = vi.fn(async () => false);
    const fixture = workPlanFixture();
    const view = renderTab([], activityOf(), undefined, {
      status: "working",
      workPlan: { summary: fixture.summary, entries: null },
      onNeedPlan,
    });
    await waitFor(() => expect(onNeedPlan).toHaveBeenCalledTimes(1));
    expect(view.container.querySelector("[data-work-progress-loading]")).toBeTruthy();
    await waitFor(() =>
      expect(view.container.querySelector("[data-work-progress-error]")).toBeTruthy(),
    );
    expect(view.container.querySelector("[data-work-progress-loading]")).toBeNull();
    flush(() =>
      fireEvent.click(
        view.container.querySelector<HTMLButtonElement>("[data-work-progress-retry]")!,
      ),
    );
    await waitFor(() => expect(onNeedPlan).toHaveBeenCalledTimes(2));
  });
});

describe("ActivityTab recent work rows", () => {
  it("shows title, place, time, duration, and a result icon label", async () => {
    const started = new Date(2026, 0, 1, 10, 18).toISOString();
    const view = renderTab([
      run({
        run: "r1",
        title: "Release notes",
        conversation_name: "Releases",
        started_at: started,
        duration_ms: 180_000,
        status: "succeeded",
      }),
      run({
        run: "r2",
        started_at: started,
        duration_ms: 30_000,
        status: "failed",
      }),
    ]);
    const completed = await waitFor(() =>
      view.getByRole("button", {
        name: `Release notes · Completed · Releases · ${dateTimeLabel(started)} · 3m`,
      }),
    );
    expect(completed.querySelector('[role="img"]')?.getAttribute("aria-label")).toBe("Completed");
    expect(completed.querySelector("use")?.getAttribute("href")).toContain("#i-check");
    const failed = view.getByRole("button", {
      name: `Chat · Failed · Chat · ${dateTimeLabel(started)} · 30s`,
    });
    expect(failed.querySelector('[role="img"]')?.getAttribute("aria-label")).toBe("Failed");
    expect(failed.querySelector("use")?.getAttribute("href")).toContain("#i-x");
    expect(completed.textContent).toContain("Releases");
    expect(completed.textContent).toContain("3m");
    expect(view.container.textContent).not.toContain("$");
  });

  it("shows yesterday, earlier dates, and a year across years in the row meta", async () => {
    const now = new Date();
    const today = new Date(now.getFullYear(), now.getMonth(), now.getDate());
    const yesterday = new Date(today);
    yesterday.setDate(yesterday.getDate() - 1);
    yesterday.setHours(23, 37, 0, 0);
    const earlier = new Date(today);
    earlier.setDate(earlier.getDate() - 2);
    earlier.setHours(9, 12, 0, 0);
    const crossYear = new Date(now.getFullYear() - 1, 11, 30, 9, 12, 0, 0);
    const view = renderTab([
      run({
        run: "r1",
        title: "Yesterday task",
        started_at: yesterday.toISOString(),
        duration_ms: 1_000,
      }),
      run({
        run: "r2",
        title: "Earlier task",
        started_at: earlier.toISOString(),
        duration_ms: 1_000,
      }),
      run({
        run: "r3",
        title: "Old task",
        started_at: crossYear.toISOString(),
        duration_ms: 1_000,
      }),
    ]);
    const y = await waitFor(() =>
      view.getByRole("button", { name: /^Yesterday task · Completed · Chat/ }),
    );
    expect(y.textContent).toContain("Yesterday 23:37");
    const e = view.getByRole("button", { name: /^Earlier task · Completed · Chat/ });
    expect(e.textContent).toContain(historyTimeLabel(earlier.toISOString()));
    const old = view.getByRole("button", { name: /^Old task · Completed · Chat/ });
    expect(old.textContent).toContain(historyTimeLabel(crossYear.toISOString()));
    expect(old.textContent).toContain(String(now.getFullYear() - 1));
  });

  it("formats minutes with their nonzero seconds in the row meta", async () => {
    const started = new Date(2026, 0, 1, 10, 18).toISOString();
    const view = renderTab([
      run({
        run: "r1",
        title: "Long task",
        started_at: started,
        duration_ms: 137_000,
      }),
    ]);
    const row = await waitFor(() =>
      view.getByRole("button", { name: /^Long task · Completed · Chat/ }),
    );
    expect(row.textContent).toContain("2m 17s");
    expect(view.getByRole("button", { name: /Long task · Completed · Chat.*2m 17s/ })).toBe(row);
  });

  it("hides the repeated Chat place only when every visible row is an ordinary chat", async () => {
    const started = new Date(2026, 0, 1, 10, 18).toISOString();
    const plain = renderTab([
      run({ run: "r1", title: "Alpha", started_at: started, duration_ms: 16_000 }),
      run({ run: "r2", title: "Beta", started_at: started, duration_ms: 137_000 }),
    ]);
    const alpha = await waitFor(() =>
      plain.getByRole("button", { name: /^Alpha · Completed · Chat/ }),
    );
    expect(alpha.textContent).not.toContain("Chat");
    expect(alpha.textContent).toContain("16s");
    cleanup();

    const mixed = renderTab([
      run({ run: "r1", title: "Alpha", started_at: started, duration_ms: 16_000 }),
      run({ run: "r2", title: "Auto work", origin: "automation", started_at: started }),
    ]);
    const mixedAlpha = await waitFor(() =>
      mixed.getByRole("button", { name: /^Alpha · Completed · Chat/ }),
    );
    expect(mixedAlpha.textContent).toContain("Chat");
    expect(mixedAlpha.textContent).toContain("16s");
  });

  it("shows the first six rows, reveals the loaded rest, then reads the next page and focuses the new row", async () => {
    const runs = Array.from({ length: 20 }, (_, index) =>
      run({
        run: `r${index + 1}`,
        title: `Run ${index + 1}`,
        started_at: new Date(2026, 0, 1, 10, 0).toISOString(),
        duration_ms: 1_000,
      }),
    );
    const older = [
      run({
        run: "r21",
        title: "Run 21",
        started_at: new Date(2026, 0, 1, 9, 0).toISOString(),
        duration_ms: 2_000,
      }),
      run({
        run: "r22",
        title: "Run 22",
        started_at: new Date(2026, 0, 1, 8, 0).toISOString(),
        duration_ms: 3_000,
      }),
    ];
    const runList = vi.fn((args: { before_seq?: string }): RunListAnswer => {
      if (args.before_seq === "older") return { runs: older, next_cursor: null };
      return { runs, next_cursor: "older" };
    });
    const view = renderTab([], null, undefined, { runList });
    const rows = () => view.getAllByRole("button", { name: /^Run \d+ · Completed/ });
    await waitFor(() => expect(rows()).toHaveLength(6));
    expect(runList).toHaveBeenCalledTimes(1);
    expect(runList.mock.calls[0]?.[0]).toEqual({ bot: "b1", limit: 20 });

    flush(() => fireEvent.click(view.getByRole("button", { name: "Load more" })));
    expect(rows()).toHaveLength(20);
    expect(runList).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(document.activeElement?.textContent).toContain("Run 7"));

    flush(() => fireEvent.click(view.getByRole("button", { name: "Load more" })));
    await waitFor(() => expect(rows()).toHaveLength(22));
    expect(runList).toHaveBeenCalledTimes(2);
    expect(runList.mock.calls[1]?.[0]).toEqual({ bot: "b1", limit: 20, before_seq: "older" });
    await waitFor(() => expect(document.activeElement?.textContent).toContain("Run 21"));
    expect(view.queryByRole("button", { name: "Load more" })).toBeNull();
  });

  it("shows page two and focuses the first new row when retrying a failed page", async () => {
    const firstPage = Array.from({ length: 20 }, (_, index) =>
      run({
        run: `r${index + 1}`,
        title: `Run ${index + 1}`,
        started_at: new Date(2026, 0, 1, 10, 0).toISOString(),
        duration_ms: 1_000,
      }),
    );
    const older = [
      run({
        run: "r21",
        title: "Run 21",
        started_at: new Date(2026, 0, 1, 9, 0).toISOString(),
        duration_ms: 2_000,
      }),
      run({
        run: "r22",
        title: "Run 22",
        started_at: new Date(2026, 0, 1, 8, 0).toISOString(),
        duration_ms: 3_000,
      }),
    ];
    let failPage = true;
    const runList = vi.fn((args: { before_seq?: string }): RunListAnswer => {
      if (args.before_seq !== "older") return { runs: firstPage, next_cursor: "older" };
      if (failPage) throw new Error("page two unavailable");
      return { runs: older, next_cursor: null };
    });
    const view = renderTab([], null, undefined, { runList });
    const rows = () => view.getAllByRole("button", { name: /^Run \d+ · Completed/ });
    await waitFor(() => expect(rows()).toHaveLength(6));

    flush(() => fireEvent.click(view.getByRole("button", { name: "Load more" })));
    expect(rows()).toHaveLength(20);

    flush(() => fireEvent.click(view.getByRole("button", { name: "Load more" })));
    const alert = await waitFor(() => view.getByRole("alert"));
    expect(alert.textContent).toContain("Could not load recent work.");
    expect(rows()).toHaveLength(20);
    expect(runList).toHaveBeenCalledTimes(2);

    failPage = false;
    flush(() => fireEvent.click(view.getByRole("button", { name: "Try again" })));
    await waitFor(() => expect(rows()).toHaveLength(22));
    expect(view.queryByRole("alert")).toBeNull();
    expect(runList).toHaveBeenCalledTimes(3);
    expect(runList.mock.calls[2]?.[0]).toEqual({ bot: "b1", limit: 20, before_seq: "older" });
    await waitFor(() => expect(document.activeElement?.textContent).toContain("Run 21"));
  });

  it("keeps an inline alert and a 44px retry when recent work fails to load", async () => {
    let fail = true;
    const runList = vi.fn((): RunListAnswer => {
      if (fail) throw new Error("no");
      return { runs: [run({ title: "Recovered", duration_ms: 5_000 })], next_cursor: null };
    });
    const view = renderTab([], null, undefined, { runList });
    const alert = await waitFor(() => view.getByRole("alert"));
    expect(alert.textContent).toContain("Could not load recent work.");
    const retry = view.getByRole("button", { name: "Try again" });
    expect(retry).toBeTruthy();
    fail = false;
    flush(() => fireEvent.click(retry));
    await waitFor(() =>
      expect(view.getByRole("button", { name: /^Recovered · Completed/ })).toBeTruthy(),
    );
    expect(view.queryByRole("alert")).toBeNull();
  });

  it("shows the empty explanation only when the Bot is completely empty", async () => {
    const empty = renderTab([]);
    await waitFor(() => expect(empty.getByText("No work yet.")).toBeTruthy());
    expect(empty.getByText("The Bot shows its progress in its Chat.")).toBeTruthy();
    cleanup();

    const idleWithUsage = renderTab([], null, undefined, { usage: usageWithSince() });
    await waitFor(() => expect(idleWithUsage.getByText("No work yet.")).toBeTruthy());
    expect(idleWithUsage.queryByText("The Bot shows its progress in its Chat.")).toBeNull();
    cleanup();

    const busyConcurrency = renderTab([], null, {
      active_main: 1,
      queued_main: 0,
      effective_limit: 3,
    });
    await waitFor(() => expect(busyConcurrency.getByText("No work yet.")).toBeTruthy());
    expect(busyConcurrency.queryByText("The Bot shows its progress in its Chat.")).toBeNull();
    cleanup();

    const busyElsewhere = renderTab([], null, undefined, {
      activeWork: {
        bot: "b1",
        executing_main: 1,
        max_concurrent_runs_per_bot: 3,
        queued_main: 0,
        waiting_main: 0,
        opaque_busy_count: 0,
        runs: [
          {
            run: "r-other",
            chat: "h2",
            bot: "b1",
            message: "m1",
            title: "Other chat work",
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
      },
      current: { chat: "h1", thread: null },
    });
    await waitFor(() => expect(busyElsewhere.getByText("No work yet.")).toBeTruthy());
    expect(busyElsewhere.getByRole("button", { name: /^Active ·/ })).toBeTruthy();
    expect(busyElsewhere.queryByText("The Bot shows its progress in its Chat.")).toBeNull();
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
    expect(view.getByRole("button", { name: /Release notes · Completed · Chat/ })).toBeTruthy();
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

describe("ActivityTab layout styles", () => {
  const sheets = readAllSheets();
  const path = "pages/chat/ui/botPanel/ActivityTab.css";

  it("puts the section gap and top inset on the activity column, not the drill host", () => {
    const host = findRules('.bot-settings--detail[data-bot-page="activity"]', { path }, sheets);
    expect(host.some((rule) => declValue(rule, "padding-top") === "0")).toBe(true);
    expect(host.some((rule) => declValue(rule, "gap") !== undefined)).toBe(false);

    const column = findRules(".bot-activity:not([hidden])", { path }, sheets);
    expect(
      column.some(
        (rule) =>
          declValue(rule, "display") === "grid" &&
          declValue(rule, "gap") === "var(--gap-section)" &&
          declValue(rule, "min-width") === "0" &&
          declValue(rule, "padding-top") === "var(--sp-6)",
      ),
    ).toBe(true);

    const phone = findRules(
      ".bot-activity:not([hidden])",
      { path, media: "(max-width: 900px)" },
      sheets,
    );
    expect(phone.some((rule) => declValue(rule, "padding-top") === "var(--sp-4)")).toBe(true);
  });

  it("scopes overrides of ActiveWork.css activity rows under the activity column", () => {
    const activity = sheets.find((sheet) => sheet.path === path);
    const activeWork = sheets.find((sheet) => sheet.path === "pages/chat/ui/active/ActiveWork.css");
    if (!activity || !activeWork) throw new Error("missing activity stylesheets");
    const legacyClasses = new Set<string>();
    for (const entry of flatten(activeWork)) {
      for (const selector of entry.selectors) {
        for (const match of selector.matchAll(
          /\.(bot-recent-runs__[\w-]+|bot-activity__active-row)/g,
        )) {
          if (match[1]) legacyClasses.add(match[1]);
        }
      }
    }
    expect(legacyClasses.size).toBeGreaterThan(0);
    const activitySelectors = flatten(activity).flatMap((entry) => entry.selectors);
    const unscoped = activitySelectors.filter(
      (selector) =>
        [...legacyClasses].some((name) => selector.includes(`.${name}`)) &&
        !selector.startsWith(".bot-activity "),
    );
    expect(unscoped).toEqual([]);
    expect(activitySelectors).toContain(".bot-activity .bot-activity__active-row");
    expect(activitySelectors).toContain(".bot-activity .bot-recent-runs__row");
  });
});

describe("ActivityTab usage", () => {
  it("names the unit once, shows the coverage, and adds the clock time when a group opens", async () => {
    const view = renderTab([], null, undefined, { usage: usageWithSince() });
    const heading = await waitFor(() => view.getByRole("heading", { level: 2, name: /Usage/ }));
    expect(heading.textContent?.match(/Tokens/g)).toHaveLength(1);
    const time = view.getByText("Since Jan 1, 2026");
    expect(time.tagName).toBe("TIME");
    expect(time.getAttribute("aria-label")).toBe("Coverage since Jan 1, 2026, 09:30");
    expect(time.getAttribute("datetime")).toBe(usageWithSince().since);
    const summaryOf = (name: string) => {
      const summary = view.getByText(name).closest("summary");
      if (!summary) throw new Error(`no ${name} summary`);
      return summary;
    };
    expect(summaryOf("All retained Runs").getAttribute("aria-label")).toBe(
      "All retained Runs · 14,745 tokens",
    );
    expect(summaryOf("Last 7 days").getAttribute("aria-label")).toBe("Last 7 days · 0 tokens");
    expect(summaryOf("Last 30 days").getAttribute("aria-label")).toBe(
      "Last 30 days · 300,000 tokens",
    );

    flush(() => fireEvent.click(summaryOf("Last 7 days")));
    expect(view.getByText("Since Jan 1, 2026, 09:30")).toBeTruthy();
    const counts = view.getByText("Uncached input").closest("dl");
    if (!counts) throw new Error("no zero usage counts");
    expect(within(counts).getAllByText("0")).toHaveLength(5);

    flush(() => fireEvent.click(summaryOf("Last 7 days")));
    expect(view.getByText("Since Jan 1, 2026")).toBeTruthy();

    flush(() => setLocale("zh-CN"));
    const zhHeading = view.getByRole("heading", { level: 2, name: /用量/ });
    expect(zhHeading.textContent?.match(/Token/g)).toHaveLength(1);
    expect(view.getByText("自 2026-01-01")).toBeTruthy();
    expect(view.getByText("· Token")).toBeTruthy();
    flush(() => fireEvent.click(summaryOf("近 7 天")));
    expect(view.getByText("自 2026-01-01 09:30")).toBeTruthy();
  });

  it("keeps the empty Usage state when there is no coverage start", async () => {
    const view = renderTab([]);
    await waitFor(() => expect(view.getByText("No usage has been recorded yet.")).toBeTruthy());
    expect(view.queryByText("All retained Runs")).toBeNull();
  });

  it("clears the usage fold state when the Bot changes", async () => {
    const [botId, setBotId] = createSignal("b1");
    const view = renderTab([], null, undefined, { usage: usageWithSince(), botId });
    await waitFor(() => expect(view.getByText("All retained Runs")).toBeTruthy());
    const summary = view.getByText("All retained Runs").closest("summary");
    if (!summary) throw new Error("no usage summary");
    flush(() => fireEvent.click(summary));
    expect(summary.getAttribute("aria-expanded")).toBe("true");
    expect(view.getByText("Uncached input")).toBeTruthy();

    setBotId("b2");
    flush();
    await waitFor(() => expect(summary.getAttribute("aria-expanded")).toBe("false"));
    expect(view.queryByText("Uncached input")).toBeNull();
  });
});
