import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  Computer,
  FileSummary,
  RunActivity,
  SubagentActivity,
  ToolAction,
  Usage,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { toolDisplayName } from "@/shared/lib/toolNames";
import ActivityCard, { visibleActionCount } from "./ActivityCard";

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

function activity(overrides: Partial<RunActivity> = {}): RunActivity {
  return {
    run: "r1",
    bot: "b1",
    step: 1,
    actions: [],
    plan: [],
    files: [],
    error: null,
    usage: null,
    ...overrides,
  };
}

function toolAction(overrides: Partial<ToolAction> = {}): ToolAction {
  return {
    action: "a1",
    step: 1,
    tool: "shell",
    server: null,
    computer: null,
    status: "succeeded",
    error: null,
    image: null,
    ...overrides,
  };
}

function subagent(overrides: Partial<SubagentActivity> = {}): SubagentActivity {
  return {
    run: "sub-1",
    title: "Research",
    status: "running",
    at: null,
    ...overrides,
  };
}

interface RenderOptions {
  expanded?: boolean;
  failed?: boolean;
  stopped?: boolean;
  showBot?: boolean;
  onOpenRun?: (run: string, trigger: HTMLElement, focusAction?: string) => void;
  onOpenSettingsModels?: () => void;
  files?: Record<string, FileSummary>;
  computers?: Computer[];
  computerNames?: Record<string, string>;
  homeComputer?: string | null;
  homeComputerView?: Computer | null;
  thisComputerOffline?: boolean;
  thisComputerId?: string | null;
  botName?: string;
}

function renderCard(activityValue: RunActivity, options: RenderOptions = {}) {
  const [expanded, setExpanded] = createSignal(options.expanded ?? false);
  const onExpandChange = vi.fn((open: boolean) => setExpanded(open));
  const view = render(() => (
    <ActivityCard
      activity={activityValue}
      expanded={expanded()}
      onExpandChange={onExpandChange}
      botName={options.botName ?? "Scout"}
      files={options.files ?? {}}
      failed={options.failed ?? false}
      stopped={options.stopped ?? false}
      showBot={options.showBot}
      onOpenRun={options.onOpenRun}
      onOpenSettingsModels={options.onOpenSettingsModels}
      computers={options.computers}
      computerNames={options.computerNames}
      homeComputer={options.homeComputer}
      homeComputerView={options.homeComputerView}
      thisComputerOffline={options.thisComputerOffline}
      thisComputerId={options.thisComputerId}
    />
  ));
  flush();
  return { view, expanded, onExpandChange };
}

function titleOf(view: ReturnType<typeof render>): string {
  return view.container.querySelector(".activity__title")?.textContent ?? "";
}

function cardText(view: ReturnType<typeof render>): string {
  return view.container.textContent ?? "";
}

function flowKeys(view: ReturnType<typeof render>): string[] {
  return Array.from(
    view.container.querySelectorAll<HTMLElement>(
      ".activity__flow [data-action], .activity__flow [data-subagent]",
    ),
  ).map((element) => element.dataset.action ?? element.dataset.subagent ?? "");
}

function flowRows(view: ReturnType<typeof render>): HTMLElement[] {
  return Array.from(
    view.container.querySelectorAll<HTMLElement>(
      ".activity__flow [data-action], .activity__flow [data-subagent]",
    ),
  );
}

function manyActions(count: number): ToolAction[] {
  return Array.from({ length: count }, (_, index) =>
    toolAction({
      action: `a${index + 1}`,
      step: index + 1,
      // Alternate the tool so consecutive actions never merge.
      tool: index % 2 === 0 ? "read_file" : "write_file",
      status: "succeeded",
      summary: `file-${index + 1}.md`,
    }),
  );
}

describe("ActivityCard L0 phrase", () => {
  it("names a waking Hosted Computer before the running action", () => {
    const computer = {
      id: "p5",
      name: "Default Computer",
      kind: "hosted",
      online: false,
      asleep: false,
      starting: true,
    } as Computer;
    const value = activity({
      actions: [
        toolAction({
          tool: "shell",
          status: "running",
          computer: "p5",
          summary: "检查部署配置",
        }),
      ],
    });
    const { view } = renderCard(value, { computers: [computer], homeComputer: "p0" });
    expect(titleOf(view)).toBe(t("chat.activity.waking", { computer: "Default Computer" }));
  });

  it("names the running action's intent, falling back to the tool's name", () => {
    const withIntent = renderCard(
      activity({
        actions: [toolAction({ tool: "shell", status: "running", summary: "检查部署配置" })],
      }),
    );
    expect(titleOf(withIntent.view)).toBe(
      t("chat.activity.workingIntent", { intent: "检查部署配置" }),
    );

    const withoutIntent = renderCard(
      activity({ actions: [toolAction({ tool: "shell", status: "running" })] }),
    );
    expect(titleOf(withoutIntent.view)).toBe(
      t("chat.activity.workingTool", { tool: toolDisplayName("shell") }),
    );
  });

  it("prefers a running action over a morning plan and a finished action", () => {
    const value = activity({
      plan: [
        { title: "收集信息", state: "done" },
        { title: "整理结果", state: "doing" },
        { title: "交付", state: "pending" },
      ],
      actions: [
        toolAction({ action: "a1", tool: "read_file", summary: "notes.md" }),
        toolAction({ action: "a2", tool: "shell", status: "running", summary: "检查配置" }),
      ],
    });
    const { view } = renderCard(value);
    expect(titleOf(view)).toBe(t("chat.activity.workingIntent", { intent: "检查配置" }));
  });

  it("names the plan's doing entry with its count when no action runs", () => {
    const value = activity({
      plan: [
        { title: "收集信息", state: "done" },
        { title: "整理结果", state: "doing" },
        { title: "交付", state: "pending" },
      ],
    });
    const { view } = renderCard(value);
    expect(titleOf(view)).toBe(
      t("chat.activity.planDoing", { title: "整理结果", done: 1, total: 3 }),
    );
  });

  it("joins a finished action with the next thought, using its summary or tool", () => {
    const withSummary = renderCard(
      activity({
        actions: [toolAction({ tool: "read_file", status: "succeeded", summary: "notes.md" })],
      }),
    );
    expect(titleOf(withSummary.view)).toBe(t("chat.activity.afterAction", { summary: "notes.md" }));

    const withoutSummary = renderCard(
      activity({ actions: [toolAction({ tool: "read_file", status: "succeeded" })] }),
    );
    expect(titleOf(withoutSummary.view)).toBe(
      t("chat.activity.afterAction", { summary: toolDisplayName("read_file") }),
    );
  });

  it("falls back to thinking when nothing else is known", () => {
    const { view } = renderCard(activity());
    expect(titleOf(view)).toBe(t("chat.activity.thinking"));
  });

  it("names completed, stopped, and failed endings without step numbers", () => {
    const completed = renderCard(
      activity({
        completed: true,
        actions: [
          toolAction({ action: "a1", status: "succeeded" }),
          toolAction({ action: "a2", status: "succeeded" }),
        ],
      }),
      { expanded: true },
    );
    expect(titleOf(completed.view)).toBe(t("chat.activity.completed", { count: 2 }));
    const one = renderCard(
      activity({ completed: true, actions: [toolAction({ action: "a1", status: "succeeded" })] }),
    );
    expect(titleOf(one.view)).toBe(t("chat.activity.completed.one"));

    const stopped = renderCard(
      activity({
        step: 6,
        actions: [toolAction({ action: "a1", step: 6, status: "succeeded", summary: "notes.md" })],
      }),
      { stopped: true, expanded: true },
    );
    expect(titleOf(stopped.view)).toBe(t("chat.stopped"));

    const failed = renderCard(
      activity({
        step: 6,
        actions: [toolAction({ action: "a1", step: 6, status: "succeeded", summary: "notes.md" })],
      }),
      { failed: true, expanded: true },
    );
    expect(titleOf(failed.view)).toBe(t("chat.failed"));

    for (const view of [completed.view, one.view, stopped.view, failed.view]) {
      expect(cardText(view)).not.toMatch(/Step\s*\d|第\s*\d+\s*步/);
    }
  });
});

describe("ActivityCard details affordance", () => {
  it("is not clickable when only Usage is non-zero, and renders no Usage figures", () => {
    const usage: Usage = {
      uncached_input: 12,
      cache_read: 0,
      cache_write: 0,
      output: 0,
      reasoning: 0,
    };
    const { view, expanded, onExpandChange } = renderCard(activity({ usage }));
    expect(view.container.querySelector("button.activity__head")).toBeNull();
    expect(view.container.querySelector(".activity__chev")).toBeNull();
    expect(view.container.querySelector(".activity__usage")).toBeNull();
    expect(cardText(view)).not.toContain("12");
    fireEvent.click(view.container.querySelector(".activity__head") as HTMLElement);
    flush();
    expect(onExpandChange).not.toHaveBeenCalled();
    expect(expanded()).toBe(false);
  });

  it("opens the panel with the chevron and aria-controls when details exist", () => {
    const value = activity({ actions: [toolAction({ status: "succeeded" })] });
    const { view, onExpandChange, expanded } = renderCard(value);
    const head = view.container.querySelector<HTMLButtonElement>("button.activity__head");
    expect(head).not.toBeNull();
    if (!head) return;
    expect(head.getAttribute("aria-expanded")).toBe("false");
    const panelId = head.getAttribute("aria-controls");
    expect(panelId).toBeTruthy();
    expect(view.container.querySelector(`#${panelId}`)).toBeNull();
    expect(view.container.querySelector(".activity__chev use")?.getAttribute("href")).toContain(
      "chevron-down",
    );

    fireEvent.click(head);
    flush();
    expect(onExpandChange).toHaveBeenCalledWith(true);
    expect(expanded()).toBe(true);
    expect(view.container.querySelector(`#${panelId}`)).not.toBeNull();
    expect(
      view.container.querySelector("button.activity__head")?.getAttribute("aria-expanded"),
    ).toBe("true");
    expect(view.container.querySelector(".activity__chev use")?.getAttribute("href")).toContain(
      "chevron-up",
    );
  });
});

describe("ActivityCard elapsed time", () => {
  it("shows the quiet elapsed label only after 30 seconds and keeps ticking", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T00:01:40.000Z"));
    const value = activity({
      startedAt: "2026-01-01T00:01:10.000Z",
      actions: [toolAction({ status: "running", tool: "shell" })],
    });
    const { view } = renderCard(value);
    expect(view.container.querySelector(".activity__elapsed")?.textContent).toBe("30s");
    vi.advanceTimersByTime(5000);
    flush();
    expect(view.container.querySelector(".activity__elapsed")?.textContent).toBe("35s");
  });

  it("hides the ticking elapsed clock from assistive tech but keeps the L0 phrase in the live region", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T00:01:31.000Z"));
    const value = activity({
      startedAt: "2026-01-01T00:01:00.000Z",
      actions: [toolAction({ status: "running", summary: "检查配置" })],
    });
    const { view } = renderCard(value);
    const elapsed = view.container.querySelector<HTMLElement>(".activity__elapsed");
    expect(elapsed?.textContent).toBe("31s");
    expect(elapsed?.getAttribute("aria-hidden")).toBe("true");

    const title = view.container.querySelector<HTMLElement>(".activity__title");
    expect(title?.textContent).toBe(t("chat.activity.workingIntent", { intent: "检查配置" }));
    expect(title?.getAttribute("aria-hidden")).toBeNull();
    const live = view.container.querySelector<HTMLElement>(".activity__summary");
    expect(live?.getAttribute("aria-live")).toBe("polite");
    expect(title && live?.contains(title)).toBe(true);

    vi.advanceTimersByTime(1000);
    flush();
    expect(elapsed?.textContent).toBe("32s");
    expect(elapsed?.getAttribute("aria-hidden")).toBe("true");
  });

  it("takes no room before 30 seconds and formats minutes and hours", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T01:05:00.000Z"));
    const early = renderCard(
      activity({
        startedAt: "2026-01-01T01:04:31.000Z",
        actions: [toolAction({ status: "running" })],
      }),
    );
    expect(early.view.container.querySelector(".activity__elapsed")).toBeNull();

    const minutes = renderCard(
      activity({
        startedAt: "2026-01-01T01:02:55.000Z",
        actions: [toolAction({ status: "running" })],
      }),
    );
    expect(minutes.view.container.querySelector(".activity__elapsed")?.textContent).toBe("2m 5s");

    const hours = renderCard(
      activity({
        startedAt: "2025-12-31T23:04:00.000Z",
        actions: [toolAction({ status: "running" })],
      }),
    );
    expect(hours.view.container.querySelector(".activity__elapsed")?.textContent).toBe("2h 1m");
  });

  it("shows no elapsed time once the Run is completed or stopped", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T00:02:00.000Z"));
    const value = activity({
      startedAt: "2026-01-01T00:00:00.000Z",
      completed: true,
      actions: [toolAction({ status: "succeeded" })],
    });
    const completed = renderCard(value, { expanded: true });
    expect(completed.view.container.querySelector(".activity__elapsed")).toBeNull();

    const stopped = renderCard(
      activity({
        startedAt: "2026-01-01T00:00:00.000Z",
        actions: [toolAction({ status: "succeeded" })],
      }),
      { stopped: true, expanded: true },
    );
    expect(stopped.view.container.querySelector(".activity__elapsed")).toBeNull();
  });
});

describe("ActivityCard action stream", () => {
  it("shows the newest six entries and folds the earlier ones", () => {
    const value = activity({ actions: manyActions(7) });
    const { view } = renderCard(value, { expanded: true });
    expect(flowRows(view)).toHaveLength(6);
    const earlier = view.container.querySelector<HTMLButtonElement>(".activity__earlier");
    expect(earlier?.textContent).toBe(t("chat.activity.earlier.one", { count: 1 }));
    fireEvent.click(earlier as HTMLButtonElement);
    flush();
    expect(flowRows(view)).toHaveLength(7);
    expect(view.container.querySelector(".activity__earlier")).toBeNull();
  });

  it("shows the newest four entries on a narrow viewport", () => {
    const original = Object.getOwnPropertyDescriptor(window, "matchMedia");
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      value: (query: string) => ({
        matches: query.includes("900px"),
        media: query,
        onchange: null,
        addListener: vi.fn(),
        removeListener: vi.fn(),
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
        dispatchEvent: vi.fn(),
      }),
    });
    try {
      expect(visibleActionCount(true)).toBe(4);
      expect(visibleActionCount(false)).toBe(6);
      const { view } = renderCard(activity({ actions: manyActions(7) }), { expanded: true });
      expect(flowRows(view)).toHaveLength(4);
      expect(view.container.querySelector(".activity__earlier")?.textContent).toBe(
        t("chat.activity.earlier", { count: 3 }),
      );
    } finally {
      if (original) Object.defineProperty(window, "matchMedia", original);
      else Reflect.deleteProperty(window, "matchMedia");
    }
  });

  it("merges consecutive succeeded actions of the same tool and server", () => {
    const value = activity({
      actions: [
        toolAction({ action: "a1", tool: "read_file", summary: "notes.md" }),
        toolAction({ action: "a2", tool: "read_file", summary: "notes.md" }),
        toolAction({ action: "a3", tool: "read_file", summary: "notes.md" }),
        toolAction({ action: "a4", tool: "shell", summary: "检查配置" }),
      ],
    });
    const { view } = renderCard(value, { expanded: true });
    expect(flowRows(view)).toHaveLength(2);
    const merged = view.container.querySelector<HTMLElement>('[data-action="a1"]');
    expect(merged?.dataset.count).toBe("3");
    expect(cardText(view)).toContain("×3");
    expect(cardText(view)).toContain("notes.md");
    expect(view.container.querySelector('[data-action="a4"]')).not.toBeNull();
  });

  it("never merges a failed action and lets it break its neighbours", () => {
    const value = activity({
      actions: [
        toolAction({ action: "a1", tool: "read_file", summary: "notes.md" }),
        toolAction({
          action: "a2",
          tool: "read_file",
          summary: "notes.md",
          status: "failed",
          error: "permission denied",
        }),
        toolAction({ action: "a3", tool: "read_file", summary: "notes.md" }),
      ],
    });
    const { view } = renderCard(value, { expanded: true });
    const rows = flowRows(view);
    expect(rows).toHaveLength(3);
    expect(rows.some((row) => row.dataset.count !== undefined)).toBe(false);
    expect(cardText(view)).not.toContain("×2");
    expect(view.container.querySelector('[data-action="a2"]')?.classList).toContain(
      "activity__row--failed",
    );
  });

  it("opens the full record at the first action of a merged row", () => {
    const onOpenRun = vi.fn();
    const value = activity({
      actions: [
        toolAction({ action: "a1", tool: "read_file", summary: "notes.md" }),
        toolAction({ action: "a2", tool: "read_file", summary: "notes.md" }),
      ],
    });
    const { view } = renderCard(value, { expanded: true, onOpenRun });
    const row = view.container.querySelector<HTMLButtonElement>('[data-action="a1"]');
    expect(row).not.toBeNull();
    fireEvent.click(row as HTMLButtonElement);
    expect(onOpenRun).toHaveBeenCalledWith("r1", expect.any(HTMLElement), "a1");
  });

  it("places timed Subagent nodes in the stream, and they break merging", () => {
    const value = activity({
      actions: [
        toolAction({
          action: "a1",
          tool: "read_file",
          summary: "notes.md",
          at: "2026-01-01T00:00:03.000Z",
        }),
        toolAction({
          action: "a2",
          tool: "read_file",
          summary: "notes.md",
          at: "2026-01-01T00:00:06.000Z",
        }),
      ],
      subagents: [
        subagent({
          run: "sub-1",
          title: "Research",
          status: "running",
          at: "2026-01-01T00:00:04.000Z",
        }),
        subagent({ run: "sub-2", title: "Later", status: "running", at: null }),
      ],
    });
    const { view } = renderCard(value, { expanded: true });
    expect(flowKeys(view)).toEqual(["a1", "sub-1", "a2", "sub-2"]);
    expect(
      view.container.querySelector('[data-action="a1"]')?.getAttribute("data-count"),
    ).toBeNull();
    expect(
      view.container.querySelector('[data-action="a2"]')?.getAttribute("data-count"),
    ).toBeNull();
  });

  it("renders all four Subagent states and opens the child Run without a focus action", () => {
    const onOpenRun = vi.fn();
    const value = activity({
      subagents: [
        subagent({ run: "sub-run", title: "Research", status: "running" }),
        subagent({ run: "sub-ok", title: "Builder", status: "succeeded" }),
        subagent({ run: "sub-bad", title: "Checker", status: "failed" }),
        subagent({ run: "sub-stop", title: "", status: "stopped" }),
      ],
    });
    const { view } = renderCard(value, { expanded: true, onOpenRun });
    expect(cardText(view)).toContain(t("chat.activity.subagentRunning", { title: "Research" }));
    expect(cardText(view)).toContain(t("chat.activity.subagentSucceeded", { title: "Builder" }));
    expect(cardText(view)).toContain(t("chat.activity.subagentFailed", { title: "Checker" }));
    expect(cardText(view)).toContain(t("chat.activity.subagentStopped", { title: "sub-stop" }));

    const row = view.container.querySelector<HTMLButtonElement>('[data-subagent="sub-ok"]');
    fireEvent.click(row as HTMLButtonElement);
    expect(onOpenRun).toHaveBeenCalledTimes(1);
    expect(onOpenRun.mock.calls[0]?.[0]).toBe("sub-ok");
    expect(onOpenRun.mock.calls[0]?.[1]).toBeInstanceOf(HTMLElement);
    expect(onOpenRun.mock.calls[0]?.[2]).toBeUndefined();
  });
});

describe("ActivityCard live row and recovery", () => {
  it("shows the live line only while working and no action is running", () => {
    const next = renderCard(activity({ actions: [toolAction({ status: "succeeded" })] }), {
      expanded: true,
    });
    expect(next.view.container.querySelector(".activity__live")?.textContent).toContain(
      t("chat.activity.thinkingNext"),
    );

    const thinking = renderCard(activity({ plan: [{ title: "整理结果", state: "pending" }] }), {
      expanded: true,
    });
    expect(thinking.view.container.querySelector(".activity__live")?.textContent).toContain(
      t("chat.activity.thinking"),
    );

    const running = renderCard(activity({ actions: [toolAction({ status: "running" })] }), {
      expanded: true,
    });
    expect(running.view.container.querySelector(".activity__live")).toBeNull();

    const completed = renderCard(
      activity({ completed: true, actions: [toolAction({ status: "succeeded" })] }),
      { expanded: true },
    );
    expect(completed.view.container.querySelector(".activity__live")).toBeNull();

    const stopped = renderCard(activity({ actions: [toolAction({ status: "succeeded" })] }), {
      stopped: true,
      expanded: true,
    });
    expect(stopped.view.container.querySelector(".activity__live")).toBeNull();
    expect(stopped.view.container.querySelector(".activity--stopped")).not.toBeNull();
  });

  it("expands itself when a failure arrives, shows the reason, and offers Models settings", () => {
    const [failed, setFailed] = createSignal(false);
    const [expanded, setExpanded] = createSignal(false);
    const onOpenSettingsModels = vi.fn();
    const view = render(() => (
      <ActivityCard
        activity={activity({ error: "the provider rejected the model request" })}
        expanded={expanded()}
        onExpandChange={(open) => setExpanded(open)}
        botName="Scout"
        files={{}}
        failed={failed()}
        stopped={false}
        onOpenSettingsModels={onOpenSettingsModels}
      />
    ));
    flush();
    expect(expanded()).toBe(false);

    setFailed(true);
    flush();
    expect(expanded()).toBe(true);
    const reason = view.container.querySelector('[role="alert"]');
    expect(reason?.textContent).toBe(
      t("chat.activity.reason", { reason: "the provider rejected the model request" }),
    );
    const models = view.container.querySelector<HTMLButtonElement>(".activity__details");
    expect(models?.textContent).toBe(t("runDetails.openModels"));
    fireEvent.click(models as HTMLButtonElement);
    expect(onOpenSettingsModels).toHaveBeenCalledTimes(1);
  });

  it("opens a failure once and stays closed after the reader collapses it", () => {
    const [expanded, setExpanded] = createSignal(false);
    const onExpandChange = vi.fn((open: boolean) => setExpanded(open));
    const view = render(() => (
      <ActivityCard
        activity={activity({ error: "the provider rejected the model request" })}
        expanded={expanded()}
        onExpandChange={onExpandChange}
        botName="Scout"
        files={{}}
        failed={true}
        stopped={false}
      />
    ));
    flush();
    expect(onExpandChange).toHaveBeenCalledTimes(1);
    expect(onExpandChange).toHaveBeenCalledWith(true);
    expect(expanded()).toBe(true);
    expect(view.container.querySelector(".activity__panel")).not.toBeNull();

    // The reader closes the row: the parent sets the controlled property back
    // to false and the effect must not claim it open again.
    setExpanded(false);
    flush();
    expect(expanded()).toBe(false);
    expect(onExpandChange).toHaveBeenCalledTimes(1);
    expect(view.container.querySelector(".activity__panel")).toBeNull();
  });

  it("does not reclaim the panel when a Group accordion opens another Bot's card", () => {
    const [active, setActive] = createSignal<string | null>(null);
    const failedExpand = vi.fn((open: boolean) => setActive(open ? "run-A" : null));
    const otherExpand = vi.fn((open: boolean) => setActive(open ? "run-B" : null));
    const onOpenRun = vi.fn();
    const view = render(() => (
      <>
        <ActivityCard
          activity={activity({
            run: "run-A",
            error: "the provider rejected the model request",
          })}
          expanded={active() === "run-A"}
          onExpandChange={failedExpand}
          botName="Scout"
          files={{}}
          failed={true}
          stopped={false}
          showBot={true}
          onOpenRun={onOpenRun}
        />
        <ActivityCard
          activity={activity({
            run: "run-B",
            actions: [toolAction({ status: "succeeded" })],
          })}
          expanded={active() === "run-B"}
          onExpandChange={otherExpand}
          botName="Builder"
          files={{}}
          failed={false}
          stopped={false}
          showBot={true}
          onOpenRun={onOpenRun}
        />
      </>
    ));
    flush();
    expect(failedExpand).toHaveBeenCalledTimes(1);
    expect(active()).toBe("run-A");
    expect(view.container.querySelector('[data-run="run-A"] .activity__panel')).not.toBeNull();

    // The parent's accordion opens the other Bot's card, so A's controlled
    // property turns false. A failed card must not steal the panel back.
    setActive("run-B");
    flush();
    expect(active()).toBe("run-B");
    expect(failedExpand).toHaveBeenCalledTimes(1);
    expect(view.container.querySelector('[data-run="run-A"] .activity__panel')).toBeNull();
    expect(view.container.querySelector('[data-run="run-B"] .activity__panel')).not.toBeNull();
  });

  it("can open once again when a new failure follows a healthy phase", () => {
    const [failed, setFailed] = createSignal(true);
    const [expanded, setExpanded] = createSignal(false);
    const onExpandChange = vi.fn((open: boolean) => setExpanded(open));
    const view = render(() => (
      <ActivityCard
        activity={activity({ error: "the provider rejected the model request" })}
        expanded={expanded()}
        onExpandChange={onExpandChange}
        botName="Scout"
        files={{}}
        failed={failed()}
        stopped={false}
      />
    ));
    flush();
    expect(onExpandChange).toHaveBeenCalledTimes(1);
    expect(expanded()).toBe(true);

    setExpanded(false);
    setFailed(false);
    flush();
    expect(onExpandChange).toHaveBeenCalledTimes(1);

    setFailed(true);
    flush();
    expect(onExpandChange).toHaveBeenCalledTimes(2);
    expect(onExpandChange).toHaveBeenLastCalledWith(true);
    expect(expanded()).toBe(true);
    expect(view.container.querySelector(".activity__panel")).not.toBeNull();
  });

  it("offers View full record only to a reader who can open the Run", () => {
    const onOpenRun = vi.fn();
    const value = activity({ actions: [toolAction({ action: "a1", status: "succeeded" })] });
    const openable = renderCard(value, { expanded: true, onOpenRun });
    const full = openable.view.container.querySelector<HTMLButtonElement>(".activity__view-full");
    expect(full?.textContent).toBe(t("chat.activity.viewFull"));
    fireEvent.click(full as HTMLButtonElement);
    expect(onOpenRun).toHaveBeenCalledWith("r1", expect.any(HTMLElement));
    expect(onOpenRun.mock.calls[0]?.[2]).toBeUndefined();
    onOpenRun.mockClear();

    const readOnly = renderCard(value, { expanded: true });
    expect(readOnly.view.container.querySelector(".activity__view-full")).toBeNull();
    expect(readOnly.view.container.querySelector("button.activity__row")).toBeNull();
    const row = readOnly.view.container.querySelector<HTMLElement>('[data-action="a1"]');
    expect(row?.tagName).toBe("DIV");
    fireEvent.click(row as HTMLElement);
    expect(onOpenRun).not.toHaveBeenCalled();
  });

  it("keeps a Group observer at coarse state without someone else's details", () => {
    const value = activity({
      plan: [{ title: "秘密计划", state: "doing" }],
      actions: [
        toolAction({
          action: "a1",
          tool: "shell",
          status: "running",
          summary: "秘密意图",
        }),
      ],
      files: ["f-secret"],
    });
    const working = renderCard(value, { expanded: true, showBot: true });
    expect(working.view.container.querySelector("button.activity__head")).toBeNull();
    expect(working.view.container.querySelector(".activity__panel")).toBeNull();
    expect(working.view.container.querySelector("button.activity__row")).toBeNull();
    expect(titleOf(working.view)).toBe(t("chat.activity.thinking"));
    for (const secret of ["秘密意图", "秘密计划", "f-secret"]) {
      expect(cardText(working.view)).not.toContain(secret);
    }

    const failed = renderCard(activity({ error: "the provider rejected the model request" }), {
      expanded: true,
      failed: true,
      showBot: true,
      onOpenSettingsModels: vi.fn(),
    });
    expect(titleOf(failed.view)).toBe(t("chat.failed"));
    expect(failed.onExpandChange).not.toHaveBeenCalled();
    expect(failed.view.container.querySelector('[role="alert"]')).toBeNull();
    expect(failed.view.container.querySelector(".activity__details")).toBeNull();
    expect(failed.view.container.querySelector(".activity__panel")).toBeNull();
  });

  it("renders produced Files inside the expanded panel", () => {
    const file: FileSummary = {
      id: "f1",
      chat: "h1",
      name: "report.pdf",
      media_type: "application/pdf",
      size: 1024,
      sha256: "abc",
      author: { kind: "bot", id: "b1" },
      at: "2026-01-01T00:00:00.000Z",
      seq: "1",
    };
    const { view } = renderCard(activity({ files: ["f1"] }), {
      expanded: true,
      files: { f1: file },
    });
    expect(view.container.querySelector(".activity__files")?.textContent).toContain("report.pdf");
  });
});

const OFFLINE = "Studio Laptop is offline, so nothing can run there now";

describe("ActivityCard offline reason", () => {
  function renderOffline(
    value: RunActivity,
    options: { thisComputerOffline?: boolean; thisComputerId?: string; homeId?: string } = {},
  ) {
    const { view } = renderCard(value, {
      failed: true,
      homeComputerView: { id: options.homeId ?? "p1" } as Computer,
      thisComputerOffline: options.thisComputerOffline ?? true,
      thisComputerId: options.thisComputerId ?? "p1",
    });
    return view.container.querySelector(".activity__reason")?.textContent ?? null;
  }

  it("names this computer's offline refusal in the reader's language", () => {
    expect(renderOffline(activity({ error: OFFLINE }))).toBe(
      "Why it failed: This computer is offline.",
    );
  });

  it("leaves another failure and another Computer's offline sentence alone", () => {
    expect(renderOffline(activity({ error: "the shell exited with code 1" }))).toBe(
      "Why it failed: the shell exited with code 1",
    );
    expect(
      renderOffline(
        activity({
          actions: [
            toolAction({
              action: "act1",
              tool: "shell",
              status: "failed",
              error: OFFLINE,
              computer: "p2",
            }),
          ],
        }),
      ),
    ).toBe(`Why it failed: ${OFFLINE}`);
  });

  it("localizes an offline failure whose action names this machine or its Home", () => {
    const actionFailure = (computer?: string | null) =>
      activity({
        actions: [
          toolAction({
            action: "act1",
            tool: "shell",
            status: "failed",
            error: OFFLINE,
            ...(computer === undefined ? {} : { computer }),
          }),
        ],
      });
    expect(renderOffline(actionFailure("p1"))).toBe("Why it failed: This computer is offline.");
    expect(renderOffline(actionFailure())).toBe("Why it failed: This computer is offline.");
  });
});
