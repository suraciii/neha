import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush, Show } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  BotPicture,
  Computer,
  FileSummary,
  RunActivity,
  SubagentActivity,
  ToolAction,
  Usage,
  WindowPreviewView,
} from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { computerDisplayName } from "@/shared/lib/computers";
import { compactTokens } from "@/shared/lib/format";
import { closeShortcutLayer, FINE_POINTER_QUERY } from "@/shared/lib/interaction";
import { toolDisplayName } from "@/shared/lib/tools";
import { stubMatchMedia, stubResizeObserver } from "@/test/browserEnv";
import type { DirectInspectTarget } from "../model/surface";
import ActivityCard, {
  closeWindowPreview,
  visibleActionCount,
  WindowPreviewLightbox,
} from "./ActivityCard";

function useLocale(locale: "en-US" | "zh-CN") {
  flush(() => setLocale(locale));
}

beforeEach(() => {
  useLocale("en-US");
});

afterEach(() => {
  closeWindowPreview();
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  useLocale("en-US");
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

function windowPreview(overrides: Partial<WindowPreviewView> = {}): WindowPreviewView {
  return {
    id: "w1",
    app_name: "Notes",
    window_title: "Inbox",
    state: "observing",
    updated_at: "2026-01-01T00:00:00.000Z",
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

function queuedComputer(overrides: Partial<Computer> = {}): Computer {
  return {
    id: "p5",
    name: "Default Computer",
    kind: "hosted",
    owner: "u1",
    online: false,
    asleep: false,
    starting: true,
    queued: true,
    ...overrides,
  } as Computer;
}

function localComputer(overrides: Partial<Computer> = {}): Computer {
  return {
    id: "l1",
    name: "Studio Laptop",
    kind: "local",
    owner: "u1",
    online: true,
    asleep: false,
    starting: false,
    ...overrides,
  } as Computer;
}

function queuedActivity(computerId = "p5"): RunActivity {
  return activity({
    actions: [
      toolAction({
        tool: "shell",
        status: "running",
        computer: computerId,
        summary: "检查部署配置",
      }),
    ],
  });
}

// jsdom has no matchMedia; this stands in as a narrow phone viewport.
function withNarrowViewport(run: () => void): void {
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
    run();
  } finally {
    if (original) Object.defineProperty(window, "matchMedia", original);
    else Reflect.deleteProperty(window, "matchMedia");
  }
}

interface RenderOptions {
  expanded?: boolean;
  failed?: boolean;
  stopped?: boolean;
  paused?: boolean | (() => boolean);
  hasReply?: boolean;
  repeatedFailure?: boolean;
  showBot?: boolean;
  jobline?: boolean;
  voiceJobline?: boolean;
  onOpenRun?: (run: string, trigger: HTMLElement, focusAction?: string) => void;
  onInspect?: (run: string, target: DirectInspectTarget, trigger: HTMLElement) => void;
  onOpenPlan?: (run: string, trigger: HTMLElement) => void;
  onOpenSettingsModels?: () => void;
  onContinue?: () => unknown;
  continueLabel?: string;
  continueDisabled?: boolean;
  files?: Record<string, FileSummary>;
  computers?: Computer[];
  computerNames?: Record<string, string>;
  homeComputer?: string | null;
  homeComputerView?: Computer | null;
  viewerId?: string;
  botOwner?: string | null;
  botId?: string | null;
  onOpenBotComputerSettings?: (botId: string) => void;
  onOpenComputers?: () => void;
  thisComputerOffline?: boolean;
  thisComputerId?: string | null;
  botName?: string;
  botPicture?: BotPicture | null;
  viewerIsAdmin?: boolean;
  billingSupportUrl?: string | null;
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
      botPicture={options.botPicture}
      files={options.files ?? {}}
      failed={options.failed ?? false}
      stopped={options.stopped ?? false}
      paused={typeof options.paused === "function" ? options.paused() : options.paused}
      hasReply={options.hasReply}
      repeatedFailure={options.repeatedFailure}
      showBot={options.showBot}
      jobline={options.jobline}
      voiceJobline={options.voiceJobline}
      onOpenRun={options.onOpenRun}
      onInspect={options.onInspect}
      onOpenPlan={options.onOpenPlan}
      onOpenSettingsModels={options.onOpenSettingsModels}
      onContinue={options.onContinue}
      continueLabel={options.continueLabel}
      continueDisabled={options.continueDisabled}
      computers={options.computers}
      computerNames={options.computerNames}
      homeComputer={options.homeComputer}
      homeComputerView={options.homeComputerView}
      viewerId={options.viewerId}
      botOwner={options.botOwner}
      botId={options.botId}
      onOpenBotComputerSettings={options.onOpenBotComputerSettings}
      onOpenComputers={options.onOpenComputers}
      thisComputerOffline={options.thisComputerOffline}
      thisComputerId={options.thisComputerId}
      viewerIsAdmin={options.viewerIsAdmin}
      billingSupportUrl={options.billingSupportUrl}
    />
  ));
  flush();
  return { view, expanded, onExpandChange };
}

function titleOf(view: ReturnType<typeof render>): string {
  return view.container.querySelector(".activity__title")?.textContent ?? "";
}

function usageButton(view: ReturnType<typeof render>): HTMLButtonElement {
  return within(view.container).getByRole("button", {
    name: new RegExp(`^${t("runDetails.usage")} · `),
  });
}

function queryUsageButton(view: ReturnType<typeof render>): HTMLButtonElement | null {
  return within(view.container).queryByRole("button", {
    name: new RegExp(`^${t("runDetails.usage")} · `),
  });
}

function panelOf(view: ReturnType<typeof render>): HTMLElement | null {
  const head = view.container.querySelector<HTMLButtonElement>("button[aria-expanded]");
  const id = head?.getAttribute("aria-controls");
  return id ? document.getElementById(id) : null;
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

describe("ActivityCard identity avatar motion", () => {
  it("keeps cat identity avatars still while working", async () => {
    for (const picture of [
      { engine: "cat_coats", cat: "marmalade" },
      { engine: "cat_ears", cat: "listen", colour: "blue" },
    ] as BotPicture[]) {
      const { view } = renderCard(activity(), { botPicture: picture });
      const avatar = view.container.querySelector<HTMLElement>(
        `[data-avatar-engine="${picture.engine}"]`,
      );
      expect(avatar).toBeTruthy();
      await waitFor(() => expect(avatar?.querySelector("svg")).toBeTruthy());
      expect(avatar?.querySelector("svg")?.getAttribute("data-cat-state")).toBe("working");
      expect(avatar?.querySelector("svg")?.getAttribute("data-cat-animating")).toBeNull();
      view.unmount();
    }
  });

  it("keeps vermilion on its still image while working without a cue", async () => {
    const { view } = renderCard(activity(), { botPicture: { engine: "vermilion" } });
    const avatar = view.container.querySelector<HTMLElement>('[data-avatar-engine="vermilion"]');
    expect(avatar).toBeTruthy();
    await waitFor(() => expect(avatar?.querySelector("img")).toBeTruthy());
    expect(avatar?.querySelector("canvas")).toBeNull();
    expect(avatar?.querySelector("[data-vermilion-cue]")).toBeNull();
    view.unmount();
  });
});

function usageRecord(overrides: Partial<Usage> = {}): Usage {
  return {
    uncached_input: 0,
    cache_read: 0,
    cache_write: 0,
    output: 0,
    reasoning: 0,
    web_search_requests: 0,
    ...overrides,
  };
}

function completedWithCategories(categories: string, count = 1): string {
  const completed =
    count === 1 ? t("chat.activity.completed.one") : t("chat.activity.completed", { count });
  return t("chat.activity.withCategories", { completed, categories });
}

async function settle() {
  await Promise.resolve();
  await Promise.resolve();
  flush();
}

describe("ActivityCard fine-pointer rows", () => {
  it("renders read-only rows with no buttons or chevrons on a coarse pointer", () => {
    stubMatchMedia({ queries: { [FINE_POINTER_QUERY]: false }, width: 1440 });
    const onInspect = vi.fn();
    const onOpenRun = vi.fn();
    const value = activity({
      actions: [toolAction({ action: "a1", status: "succeeded" })],
      subagents: [subagent({ run: "sub-1", title: "Research", status: "running" })],
    });
    const { view } = renderCard(value, { expanded: true, onInspect, onOpenRun });
    const flow = within(view.container).getByRole("list");
    expect(flow.querySelectorAll("button")).toHaveLength(0);
    expect(flow.querySelector("svg")).toBeNull();
    const rows = flowRows(view);
    expect(rows).toHaveLength(2);
    for (const row of rows) {
      expect(row.tagName).toBe("DIV");
      expect(row.classList.contains("activity__row")).toBe(true);
      fireEvent.click(row);
    }
    expect(onInspect).not.toHaveBeenCalled();
    expect(onOpenRun).not.toHaveBeenCalled();
  });

  it("renders compact row buttons on a fine pointer and opens the direct inspector", () => {
    stubMatchMedia({ queries: { [FINE_POINTER_QUERY]: true }, width: 1440 });
    const onInspect = vi.fn();
    const onOpenRun = vi.fn();
    const value = activity({
      actions: [toolAction({ action: "a1", status: "succeeded" })],
      subagents: [subagent({ run: "sub-1", title: "Research", status: "running" })],
    });
    const { view } = renderCard(value, { expanded: true, onInspect, onOpenRun });
    const actionRow = view.container.querySelector<HTMLButtonElement>('[data-action="a1"]');
    expect(actionRow).not.toBeNull();
    expect(actionRow?.classList.contains("activity__row-btn")).toBe(true);
    expect(actionRow?.classList.contains("activity__row")).toBe(false);
    expect(actionRow?.getAttribute("aria-haspopup")).toBe("dialog");
    expect(actionRow?.querySelector("svg")).not.toBeNull();
    fireEvent.click(actionRow as HTMLButtonElement);
    expect(onInspect).toHaveBeenCalledWith("r1", { kind: "action", action: "a1" }, actionRow);
    expect(onOpenRun).not.toHaveBeenCalled();

    const subagentRow = view.container.querySelector<HTMLButtonElement>('[data-subagent="sub-1"]');
    expect(subagentRow?.classList.contains("activity__row-btn")).toBe(true);
    expect(subagentRow?.classList.contains("activity__row")).toBe(false);
    fireEvent.click(subagentRow as HTMLButtonElement);
    expect(onOpenRun).toHaveBeenCalledWith("sub-1", subagentRow);
  });

  it("keeps the full-record fallback when only onOpenRun is offered", () => {
    stubMatchMedia({ queries: { [FINE_POINTER_QUERY]: true }, width: 1440 });
    const onOpenRun = vi.fn();
    const { view } = renderCard(
      activity({ actions: [toolAction({ action: "a1", status: "succeeded" })] }),
      { expanded: true, onOpenRun },
    );
    const row = view.container.querySelector<HTMLButtonElement>('[data-action="a1"]');
    expect(row).not.toBeNull();
    fireEvent.click(row as HTMLButtonElement);
    expect(onOpenRun).toHaveBeenCalledWith("r1", row, "a1");
  });

  it("keeps native web rows read-only on a fine pointer", () => {
    stubMatchMedia({ queries: { [FINE_POINTER_QUERY]: true }, width: 1440 });
    const onInspect = vi.fn();
    const value = activity({
      webActivities: [
        {
          step: 1,
          activities: [{ kind: "fetch", url: "https://example.com/guide" }],
        },
      ],
    });
    const { view } = renderCard(value, { expanded: true, onInspect });
    const web = view.container.querySelector<HTMLElement>("[data-web-activity]");
    expect(web?.tagName).toBe("DIV");
    expect(web?.querySelectorAll("svg")).toHaveLength(1);
  });
});

describe("ActivityCard completed activity categories", () => {
  it("counts categories before merging, orders by count then first appearance, and caps at three", () => {
    const value = activity({
      completed: true,
      actions: [
        toolAction({ action: "a1", tool: "screenshot" }),
        toolAction({ action: "a2", tool: "write_file", summary: "notes.md" }),
        toolAction({ action: "a3", tool: "list_files" }),
        toolAction({ action: "a4", tool: "shell", summary: "ls" }),
        toolAction({ action: "a5", tool: "shell", summary: "ls" }),
        toolAction({ action: "a6", tool: "shell", summary: "ls" }),
        toolAction({ action: "a7", tool: "shell", summary: "ls" }),
      ],
    });
    const { view } = renderCard(value, { expanded: true });
    expect(titleOf(view)).toBe(
      completedWithCategories(
        t("chat.activity.categoriesMore", {
          categories: [
            toolDisplayName("shell"),
            toolDisplayName("screenshot"),
            toolDisplayName("write_file"),
          ].join(", "),
        }),
        7,
      ),
    );
  });

  it("breaks equal counts by first appearance and adds and-more only past three", () => {
    const two = renderCard(
      activity({
        completed: true,
        actions: [
          toolAction({ action: "a1", tool: "shell", summary: "one" }),
          toolAction({ action: "a2", tool: "read_file", summary: "two" }),
        ],
      }),
      { expanded: true },
    );
    expect(titleOf(two.view)).toBe(
      completedWithCategories(
        [toolDisplayName("shell"), toolDisplayName("read_file")].join(", "),
        2,
      ),
    );

    const four = renderCard(
      activity({
        completed: true,
        actions: [
          toolAction({ action: "a1", tool: "read_file", summary: "a" }),
          toolAction({ action: "a2", tool: "shell", summary: "b" }),
          toolAction({ action: "a3", tool: "screenshot" }),
          toolAction({ action: "a4", tool: "write_file", summary: "c" }),
        ],
      }),
      { expanded: true },
    );
    expect(titleOf(four.view)).toBe(
      completedWithCategories(
        t("chat.activity.categoriesMore", {
          categories: [
            toolDisplayName("read_file"),
            toolDisplayName("shell"),
            toolDisplayName("screenshot"),
          ].join(", "),
        }),
        4,
      ),
    );
  });

  it("deduplicates actions, web activity, and subagents in their own namespaces", () => {
    const value = activity({
      completed: true,
      actions: [
        toolAction({ action: "a1", tool: "read_file", summary: "notes.md" }),
        toolAction({ action: "a1", tool: "read_file", summary: "notes.md" }),
      ],
      webActivities: [
        {
          step: 1,
          activities: [
            { kind: "fetch", url: "https://example.com/a" },
            { kind: "fetch", url: "https://example.com/b" },
          ],
        },
        {
          step: 1,
          activities: [{ kind: "fetch", url: "https://example.com/c" }],
        },
      ],
      subagents: [
        subagent({ run: "sub-1", title: "Research", status: "succeeded" }),
        subagent({ run: "sub-1", title: "Research", status: "succeeded" }),
      ],
    });
    const { view } = renderCard(value, { expanded: true });
    expect(titleOf(view)).toBe(
      completedWithCategories(
        [
          toolDisplayName("web_fetch"),
          toolDisplayName("read_file"),
          t("runDetails.subagents"),
        ].join(", "),
        2,
      ),
    );
  });

  it("keeps an external tool named shell out of the built-in shell category", () => {
    const value = activity({
      completed: true,
      actions: [
        toolAction({ action: "a1", tool: "shell", server: "s1", summary: "one" }),
        toolAction({ action: "a2", tool: "shell", summary: "builtin" }),
        toolAction({ action: "a3", tool: "shell", server: "s1", summary: "two" }),
      ],
    });
    const { view } = renderCard(value, { expanded: true });
    expect(titleOf(view)).toBe(
      completedWithCategories(
        [toolDisplayName("shell", true), toolDisplayName("shell", false)].join(", "),
        3,
      ),
    );
  });

  it("counts native web activity in the same bucket as its built-in web tool", () => {
    const value = activity({
      completed: true,
      actions: [
        toolAction({ action: "a1", tool: "shell", summary: "ls" }),
        toolAction({ action: "a2", tool: "read_file", summary: "notes.md" }),
        toolAction({ action: "a3", tool: "write_file", summary: "out.md" }),
        toolAction({ action: "a4", tool: "web_search", summary: "query" }),
      ],
      webActivities: [
        {
          step: 1,
          activities: [{ kind: "search", queries: ["docs"] }],
        },
      ],
    });
    const { view } = renderCard(value, { expanded: true });
    expect(titleOf(view)).toBe(
      completedWithCategories(
        t("chat.activity.categoriesMore", {
          categories: [
            toolDisplayName("web_search"),
            toolDisplayName("shell"),
            toolDisplayName("read_file"),
          ].join(", "),
        }),
        4,
      ),
    );
  });

  it("maps the built-in app action family to tool.appAct without folding app_windows", () => {
    const family = [
      "app_act",
      "app_click",
      "app_type",
      "app_type_secret",
      "app_set_value",
      "app_scroll",
    ];
    const value = activity({
      completed: true,
      actions: family.map((tool, index) =>
        toolAction({ action: `a${index + 1}`, tool, summary: `step ${index}` }),
      ),
    });
    const { view } = renderCard(value, { expanded: true });
    expect(titleOf(view)).toBe(completedWithCategories(t("tool.appAct"), family.length));

    const windows = renderCard(
      activity({
        completed: true,
        actions: [toolAction({ action: "w1", tool: "app_windows" })],
      }),
      { expanded: true },
    );
    expect(titleOf(windows.view)).toBe(completedWithCategories(toolDisplayName("app_windows"), 1));
  });

  it("falls back to the total title when there are no categories or on failed, stopped, and working runs", () => {
    const empty = renderCard(activity({ completed: true }), { expanded: true });
    expect(titleOf(empty.view)).toBe(t("chat.activity.completed", { count: 0 }));
    const webOnly = renderCard(
      activity({
        completed: true,
        webActivities: [{ step: 1, activities: [{ kind: "search", queries: ["docs"] }] }],
        subagents: [subagent({ run: "sub-1", title: "Research", status: "succeeded" })],
      }),
      { expanded: true },
    );
    expect(titleOf(webOnly.view)).toBe(t("chat.activity.completed", { count: 0 }));
    const working = renderCard(
      activity({
        actions: [
          toolAction({ action: "a1", tool: "read_file", status: "running", summary: "notes.md" }),
        ],
      }),
    );
    expect(titleOf(working.view)).toBe(
      t("chat.activity.workingToolTarget", {
        tool: toolDisplayName("read_file"),
        target: "notes.md",
      }),
    );
    const failed = renderCard(
      activity({ completed: true, actions: [toolAction({ action: "a1" })] }),
      { failed: true, expanded: true },
    );
    expect(titleOf(failed.view)).toBe(t("chat.failed"));
    const stopped = renderCard(
      activity({ completed: true, actions: [toolAction({ action: "a1" })] }),
      { stopped: true, expanded: true },
    );
    expect(titleOf(stopped.view)).toBe(
      `${t("chat.activity.stopped.title")} · ${t("chat.activity.stopped.kept")}`,
    );
  });

  it("keeps the Bot name in a completed Group title's accessible name", () => {
    const value = activity({
      completed: true,
      actions: [toolAction({ action: "a1", tool: "read_file", summary: "notes.md" })],
    });
    const { view } = renderCard(value, {
      expanded: true,
      showBot: true,
      botName: "Scout",
      onOpenRun: vi.fn(),
    });
    const head = within(view.container).getByRole("button", { name: /^Scout · / });
    expect(head.getAttribute("aria-label")).toBe(
      `Scout · ${completedWithCategories(toolDisplayName("read_file"), 1)}`,
    );
  });

  it("uses the Chinese category separator and vertical bar in the Chinese catalog", () => {
    useLocale("zh-CN");
    const value = activity({
      completed: true,
      actions: [
        toolAction({ action: "a1", tool: "read_file", summary: "a" }),
        toolAction({ action: "a2", tool: "shell", summary: "b" }),
        toolAction({ action: "a3", tool: "screenshot" }),
        toolAction({ action: "a4", tool: "write_file", summary: "c" }),
      ],
    });
    const { view } = renderCard(value, { expanded: true });
    expect(titleOf(view)).toBe(
      completedWithCategories(
        `${[
          toolDisplayName("read_file"),
          toolDisplayName("shell"),
          toolDisplayName("screenshot"),
        ].join("、")}等`,
        4,
      ),
    );
    expect(titleOf(view)).toContain("｜");
  });

  it("falls back to the count and adds full kinds when the expanded title overflows", async () => {
    const resize = stubResizeObserver();
    const value = activity({
      completed: true,
      actions: [
        toolAction({ action: "a1", tool: "read_file", summary: "a" }),
        toolAction({ action: "a2", tool: "shell", summary: "b" }),
        toolAction({ action: "a3", tool: "screenshot" }),
        toolAction({ action: "a4", tool: "write_file", summary: "c" }),
      ],
    });
    const { view } = renderCard(value, { expanded: true });
    await settle();
    const title = view.container.querySelector<HTMLElement>("[data-activity-title]");
    const measure = view.container.querySelector<HTMLElement>("[data-activity-title-measure]");
    const wrap = view.container.querySelector<HTMLElement>("[data-activity-title-wrap]");
    expect(title).not.toBeNull();
    expect(measure).not.toBeNull();
    Object.defineProperty(title as HTMLElement, "clientWidth", { configurable: true, value: 120 });
    Object.defineProperty(measure as HTMLElement, "scrollWidth", {
      configurable: true,
      value: 121,
    });
    resize.trigger(wrap as HTMLElement);
    flush();
    await settle();
    expect(titleOf(view)).toBe(
      completedWithCategories(
        t("chat.activity.categoriesMore", {
          categories: [
            toolDisplayName("read_file"),
            toolDisplayName("shell"),
            toolDisplayName("screenshot"),
          ].join(", "),
        }),
        4,
      ),
    );
    expect(view.container.querySelector("[data-activity-full-kinds]")).toBeNull();
    Object.defineProperty(measure as HTMLElement, "scrollWidth", {
      configurable: true,
      value: 300,
    });
    resize.trigger(wrap as HTMLElement);
    flush();
    await settle();
    expect(titleOf(view)).toBe(t("chat.activity.completed", { count: 4 }));
    const head = view.container.querySelector<HTMLButtonElement>("button[aria-expanded]");
    const panel = panelOf(view);
    expect(panel?.firstElementChild?.hasAttribute("data-activity-full-kinds")).toBe(true);
    const fullKinds = panel?.querySelector<HTMLElement>("[data-activity-full-kinds]");
    expect(fullKinds?.getAttribute("aria-hidden")).toBe("true");
    expect(fullKinds?.textContent).toBe(
      t("chat.activity.categoriesMore", {
        categories: [
          toolDisplayName("read_file"),
          toolDisplayName("shell"),
          toolDisplayName("screenshot"),
        ].join(", "),
      }),
    );
    expect(head?.getAttribute("aria-label")).toBe(
      completedWithCategories(
        t("chat.activity.categoriesMore", {
          categories: [
            toolDisplayName("read_file"),
            toolDisplayName("shell"),
            toolDisplayName("screenshot"),
          ].join(", "),
        }),
        4,
      ),
    );
    // Re-measuring with the same full-sentence source keeps the overflow state stable.
    resize.trigger(wrap as HTMLElement);
    flush();
    await settle();
    expect(titleOf(view)).toBe(t("chat.activity.completed", { count: 4 }));
    expect(view.container.querySelector("[data-activity-full-kinds]")).not.toBeNull();

    const headElement = wrap?.parentElement as HTMLElement;
    const summaryElement = headElement.parentElement as HTMLElement;
    Object.defineProperty(headElement, "clientWidth", { configurable: true, value: 120 });
    Object.defineProperty(summaryElement, "clientWidth", { configurable: true, value: 400 });
    resize.trigger(wrap as HTMLElement);
    flush();
    await settle();
    expect(titleOf(view)).toBe(
      completedWithCategories(
        t("chat.activity.categoriesMore", {
          categories: [
            toolDisplayName("read_file"),
            toolDisplayName("shell"),
            toolDisplayName("screenshot"),
          ].join(", "),
        }),
        4,
      ),
    );
    expect(view.container.querySelector("[data-activity-full-kinds]")).toBeNull();
  });

  it("keeps the full title collapsed when it overflows and adds no full-kinds paragraph", async () => {
    const resize = stubResizeObserver();
    const value = activity({
      completed: true,
      actions: [
        toolAction({ action: "a1", tool: "read_file", summary: "a" }),
        toolAction({ action: "a2", tool: "shell", summary: "b" }),
      ],
    });
    const { view } = renderCard(value, { expanded: false });
    await settle();
    const title = view.container.querySelector<HTMLElement>("[data-activity-title]");
    const measure = view.container.querySelector<HTMLElement>("[data-activity-title-measure]");
    Object.defineProperty(title as HTMLElement, "clientWidth", { configurable: true, value: 80 });
    Object.defineProperty(measure as HTMLElement, "scrollWidth", {
      configurable: true,
      value: 300,
    });
    resize.trigger(
      view.container.querySelector<HTMLElement>("[data-activity-title-wrap]") as HTMLElement,
    );
    flush();
    await settle();
    expect(titleOf(view)).toBe(
      completedWithCategories(
        [toolDisplayName("read_file"), toolDisplayName("shell")].join(", "),
        2,
      ),
    );
    expect(view.container.querySelector("[data-activity-full-kinds]")).toBeNull();
  });
});

describe("ActivityCard usage shortcut", () => {
  const usage = usageRecord({
    uncached_input: 3_000,
    cache_read: 41_400,
    cache_write: 600,
    output: 3_200,
  });
  const body = `${t("chat.activity.usageTokens", { tokens: compactTokens(48_200) })} · ${t("runDetails.cachePercent", { percent: "92" })}`;

  it("sits directly above View full process and opens the direct usage sheet", () => {
    const onInspect = vi.fn();
    const { view } = renderCard(
      activity({ completed: true, usage, actions: [toolAction({ action: "a1" })] }),
      { expanded: true, onInspect, onOpenRun: vi.fn() },
    );
    const button = usageButton(view);
    expect(button.getAttribute("aria-haspopup")).toBe("dialog");
    expect(button.getAttribute("aria-label")).toBe(`${t("runDetails.usage")} · ${body}`);
    expect(button.textContent).toContain(body);
    const viewFull = within(view.container).getByRole("button", {
      name: t("chat.activity.viewFull"),
    });
    expect(button.nextElementSibling).toBe(viewFull);
    fireEvent.click(button);
    expect(onInspect).toHaveBeenCalledWith("r1", { kind: "usage" }, button);
  });

  it("reports only the total when there is no positive cache hit", () => {
    const onInspect = vi.fn();
    const { view } = renderCard(
      activity({
        completed: true,
        usage: usageRecord({ uncached_input: 100 }),
        actions: [toolAction({ action: "a1" })],
      }),
      { expanded: true, onInspect },
    );
    const button = usageButton(view);
    const tokens = t("chat.activity.usageTokens", { tokens: compactTokens(100) });
    expect(button.getAttribute("aria-label")).toBe(`${t("runDetails.usage")} · ${tokens}`);
    expect(button.textContent).not.toContain(t("runDetails.cachePercent", { percent: "0" }));
  });

  it("excludes reasoning tokens from the usage total", () => {
    const onInspect = vi.fn();
    const { view } = renderCard(
      activity({
        completed: true,
        usage: usageRecord({
          uncached_input: 100,
          output: 20,
          reasoning: 900_000,
        }),
        actions: [toolAction({ action: "a1" })],
      }),
      { expanded: true, onInspect },
    );
    const button = usageButton(view);
    const tokens = t("chat.activity.usageTokens", { tokens: compactTokens(120) });
    expect(button.getAttribute("aria-label")).toBe(`${t("runDetails.usage")} · ${tokens}`);
    expect(button.textContent).not.toContain(compactTokens(900_120));
  });

  it("renders nothing without valid positive usage, details, permission, or a successful completion", () => {
    const cases: Array<{ value: RunActivity; options?: RenderOptions }> = [
      {
        value: activity({ completed: true, usage: null, actions: [toolAction({ action: "a1" })] }),
        options: { onInspect: vi.fn() },
      },
      {
        value: activity({
          completed: true,
          usage: usageRecord(),
          actions: [toolAction({ action: "a1" })],
        }),
        options: { onInspect: vi.fn() },
      },
      {
        value: activity({
          completed: true,
          usage: usageRecord({ uncached_input: Number.NaN, output: -5 }),
          actions: [toolAction({ action: "a1" })],
        }),
        options: { onInspect: vi.fn() },
      },
      {
        value: activity({ completed: true, usage, actions: [toolAction({ action: "a1" })] }),
        options: {},
      },
      {
        value: activity({ completed: true, usage, actions: [toolAction({ action: "a1" })] }),
        options: { onInspect: vi.fn(), failed: true },
      },
      {
        value: activity({ completed: true, usage, actions: [toolAction({ action: "a1" })] }),
        options: { onInspect: vi.fn(), stopped: true },
      },
      {
        value: activity({
          completed: false,
          usage,
          actions: [toolAction({ action: "a1", status: "running" })],
        }),
        options: { onInspect: vi.fn() },
      },
      {
        value: activity({ completed: true, usage }),
        options: { onInspect: vi.fn() },
      },
    ];
    for (const entry of cases) {
      const { view } = renderCard(entry.value, { expanded: true, ...entry.options });
      expect(queryUsageButton(view)).toBeNull();
    }
  });

  it("omits the visible Usage prefix in narrow English but keeps it in the accessible name and Chinese", () => {
    stubMatchMedia({ width: 390 });
    const onInspect = vi.fn();
    const { view } = renderCard(
      activity({ completed: true, usage, actions: [toolAction({ action: "a1" })] }),
      { expanded: true, onInspect },
    );
    const button = usageButton(view);
    expect(button.textContent).not.toContain(t("runDetails.usage"));
    expect(button.getAttribute("aria-label")).toBe(`${t("runDetails.usage")} · ${body}`);

    useLocale("zh-CN");
    const zhBody = `${t("chat.activity.usageTokens", { tokens: compactTokens(48_200) })} · ${t("runDetails.cachePercent", { percent: "92" })}`;
    const zh = renderCard(
      activity({ completed: true, usage, actions: [toolAction({ action: "a1" })] }),
      { expanded: true, onInspect },
    );
    const zhButton = usageButton(zh.view);
    expect(zhButton.textContent).toContain(`${t("runDetails.usage")} · `);
    expect(zhButton.textContent).toContain(zhBody);
  });

  it("shows the English prefix on a wide container and hides it at 280px", async () => {
    const resize = stubResizeObserver();
    const onInspect = vi.fn();
    const { view } = renderCard(
      activity({ completed: true, usage, actions: [toolAction({ action: "a1" })] }),
      { expanded: true, onInspect },
    );
    const button = usageButton(view);
    await settle();
    Object.defineProperty(button as HTMLElement, "clientWidth", { configurable: true, value: 320 });
    resize.trigger(button as HTMLElement);
    flush();
    expect(button.textContent).toContain(`${t("runDetails.usage")} · ${body}`);
    Object.defineProperty(button as HTMLElement, "clientWidth", { configurable: true, value: 280 });
    resize.trigger(button as HTMLElement);
    flush();
    expect(button.textContent).not.toContain(t("runDetails.usage"));
    expect(button.getAttribute("aria-label")).toBe(`${t("runDetails.usage")} · ${body}`);
  });
});

describe("ActivityCard running title dwell", () => {
  function dynamicCard(initial: RunActivity, options: { computers?: Computer[] } = {}) {
    const [value, setValue] = createSignal(initial);
    const [failed, setFailed] = createSignal(false);
    const [stopped, setStopped] = createSignal(false);
    const [expanded, setExpanded] = createSignal(true);
    const view = render(() => (
      <ActivityCard
        activity={value()}
        expanded={expanded()}
        onExpandChange={setExpanded}
        botName="Scout"
        files={{}}
        failed={failed()}
        stopped={stopped()}
        computers={options.computers}
        onInspect={vi.fn()}
      />
    ));
    flush();
    return { view, setValue, setFailed, setStopped };
  }

  const running = (action: string, summary: string): RunActivity =>
    activity({
      actions: [toolAction({ action, tool: "read_file", status: "running", summary })],
    });

  it("holds a same-kind running title for 150ms and shows the latest change after it", () => {
    vi.useFakeTimers();
    const h = dynamicCard(running("a1", "notes.md"));
    const first = t("chat.activity.workingToolTarget", {
      tool: toolDisplayName("read_file"),
      target: "notes.md",
    });
    const second = t("chat.activity.workingToolTarget", {
      tool: toolDisplayName("read_file"),
      target: "other.md",
    });
    expect(titleOf(h.view)).toBe(first);
    h.setValue(running("a2", "other.md"));
    flush();
    expect(titleOf(h.view)).toBe(first);
    vi.advanceTimersByTime(149);
    flush();
    expect(titleOf(h.view)).toBe(first);
    vi.advanceTimersByTime(1);
    flush();
    expect(titleOf(h.view)).toBe(second);
  });

  it("switches failed, stopped, completed, waking, and user-active titles without delay", () => {
    vi.useFakeTimers();
    const h = dynamicCard(running("a1", "notes.md"));
    const first = titleOf(h.view);
    h.setValue(running("a2", "other.md"));
    flush();
    expect(titleOf(h.view)).toBe(first);
    h.setFailed(true);
    flush();
    expect(titleOf(h.view)).toBe(t("chat.failed"));

    h.setFailed(false);
    h.setStopped(true);
    flush();
    expect(titleOf(h.view)).toBe(
      `${t("chat.activity.stopped.title")} · ${t("chat.activity.stopped.kept")}`,
    );

    h.setStopped(false);
    h.setValue(
      activity({
        completed: true,
        actions: [toolAction({ action: "a1", status: "succeeded" })],
      }),
    );
    flush();
    expect(titleOf(h.view)).toBe(completedWithCategories(toolDisplayName("shell"), 1));

    const waking = dynamicCard(running("a1", "notes.md"), {
      computers: [queuedComputer()],
    });
    waking.setValue(
      activity({
        actions: [
          toolAction({
            action: "a2",
            tool: "read_file",
            computer: "p5",
            status: "running",
            summary: "other.md",
          }),
        ],
      }),
    );
    flush();
    expect(titleOf(waking.view)).toBe(t("chat.activity.waking", { computer: "Default Computer" }));

    const active = dynamicCard(running("a1", "notes.md"));
    active.setValue(
      activity({
        actions: [
          toolAction({
            action: "a2",
            tool: "app_act",
            status: "failed",
            error: "USER_ACTIVE: hands on keyboard",
            summary: "Google Chrome · click",
          }),
        ],
      }),
    );
    flush();
    expect(titleOf(active.view)).toBe(t("chat.activity.userActive", { app: "Google Chrome" }));

    const planned = dynamicCard(running("a1", "notes.md"));
    planned.setValue(activity({ plan: [{ title: "Plan step", state: "doing" }] }));
    flush();
    expect(titleOf(planned.view)).toBe("Plan step");
  });
});

describe("ActivityCard scroll anchoring", () => {
  function withFlowMetrics(run: () => Promise<void>) {
    return (async () => {
      const proto = HTMLElement.prototype;
      const original = new Map<string, PropertyDescriptor | undefined>();
      for (const name of ["getBoundingClientRect", "clientHeight"]) {
        original.set(name, Object.getOwnPropertyDescriptor(proto, name));
      }
      Object.defineProperty(proto, "getBoundingClientRect", {
        configurable: true,
        value(this: HTMLElement) {
          const scrollerTop = 200;
          if (this.classList?.contains("chat__live")) {
            return {
              x: 0,
              y: scrollerTop,
              top: scrollerTop,
              left: 0,
              right: 400,
              bottom: scrollerTop + 152,
              width: 400,
              height: 152,
              toJSON() {},
            };
          }
          if (this.classList?.contains("activity__flow")) {
            let scroller: HTMLElement | undefined;
            let parent = this.parentElement;
            while (parent) {
              if (parent.classList.contains("chat__live")) {
                scroller = parent;
                break;
              }
              parent = parent.parentElement;
            }
            const scrollTop = scroller?.scrollTop ?? 0;
            const count = this.querySelectorAll("li").length;
            const flowHeight = 120 + Math.max(0, count - 1) * 30;
            // The sticky summary occupies the first 48px of the live strip;
            // the flow itself starts below it inside the panel.
            const contentTop = 48 + 100;
            const contentBottom = contentTop + flowHeight;
            const top = scrollerTop + contentTop - scrollTop;
            const bottom = scrollerTop + contentBottom - scrollTop;
            return {
              x: 0,
              y: top,
              top,
              left: 0,
              right: 300,
              bottom,
              width: 300,
              height: flowHeight,
              toJSON() {},
            };
          }
          return {
            x: 0,
            y: 0,
            top: 0,
            left: 0,
            right: 0,
            bottom: 0,
            width: 0,
            height: 0,
            toJSON() {},
          };
        },
      });
      Object.defineProperty(proto, "clientHeight", {
        configurable: true,
        get() {
          return this.classList?.contains("chat__live") ? 152 : 0;
        },
      });
      try {
        await run();
      } finally {
        for (const [name, descriptor] of original) {
          if (descriptor) Object.defineProperty(proto, name, descriptor);
          else Reflect.deleteProperty(proto, name);
        }
      }
    })();
  }

  it("aligns the flow bottom on first expand and follows new actions while pinned", () =>
    withFlowMetrics(async () => {
      const [expanded, setExpanded] = createSignal(false);
      const [value, setValue] = createSignal(
        activity({
          actions: [toolAction({ action: "a1", tool: "read_file", summary: "a.md" })],
        }),
      );
      let scrollerEl!: HTMLDivElement;
      const view = render(() => (
        <div
          class="chat__live"
          ref={(element) => {
            scrollerEl = element;
          }}
        >
          <ActivityCard
            activity={value()}
            expanded={expanded()}
            onExpandChange={setExpanded}
            botName="Scout"
            files={{}}
            failed={false}
            stopped={false}
            onInspect={vi.fn()}
          />
        </div>
      ));
      flush();
      const head = view.container.querySelector<HTMLButtonElement>("button[aria-expanded]");
      fireEvent.click(head as HTMLButtonElement);
      flush();
      await settle();
      expect(scrollerEl.scrollTop).toBe(120);
      setValue(
        activity({
          actions: [
            toolAction({ action: "a1", tool: "read_file", summary: "a.md" }),
            toolAction({ action: "a2", tool: "shell", summary: "ls" }),
          ],
        }),
      );
      flush();
      await settle();
      expect(scrollerEl.scrollTop).toBe(150);
    }));

  it("does not pull the reader back after a manual scroll up", () =>
    withFlowMetrics(async () => {
      const [value, setValue] = createSignal(
        activity({
          actions: [toolAction({ action: "a1", tool: "read_file", summary: "a.md" })],
        }),
      );
      let scrollerEl!: HTMLDivElement;
      const view = render(() => (
        <div
          class="chat__live"
          ref={(element) => {
            scrollerEl = element;
          }}
        >
          <ActivityCard
            activity={value()}
            expanded={true}
            onExpandChange={() => {}}
            botName="Scout"
            files={{}}
            failed={false}
            stopped={false}
            onInspect={vi.fn()}
          />
        </div>
      ));
      flush();
      await settle();
      expect(scrollerEl.scrollTop).toBe(120);
      // Scrolling up 30px leaves the viewport inside the old 48px sticky
      // offset error, but is still above the true flow bottom.
      scrollerEl.scrollTop = 90;
      scrollerEl.dispatchEvent(new Event("scroll"));
      setValue(
        activity({
          actions: [
            toolAction({ action: "a1", tool: "read_file", summary: "a.md" }),
            toolAction({ action: "a2", tool: "shell", summary: "ls" }),
          ],
        }),
      );
      flush();
      await settle();
      expect(scrollerEl.scrollTop).toBe(90);
    }));

  it("does not pull the reader back after opening the earlier list", () =>
    withFlowMetrics(async () => {
      const [value, setValue] = createSignal(activity({ actions: manyActions(7) }));
      let scrollerEl!: HTMLDivElement;
      const view = render(() => (
        <div
          class="chat__live"
          ref={(element) => {
            scrollerEl = element;
          }}
        >
          <ActivityCard
            activity={value()}
            expanded={true}
            onExpandChange={() => {}}
            botName="Scout"
            files={{}}
            failed={false}
            stopped={false}
            onInspect={vi.fn()}
          />
        </div>
      ));
      flush();
      await settle();
      expect(scrollerEl.scrollTop).toBe(270);
      fireEvent.click(
        within(view.container).getByRole("button", {
          name: t("chat.activity.earlier.one", { count: 1 }),
        }),
      );
      flush();
      expect(scrollerEl.scrollTop).toBe(270);
      setValue(activity({ actions: manyActions(8) }));
      flush();
      await settle();
      expect(scrollerEl.scrollTop).toBe(270);
    }));

  it("skips scroll binding for a frozen inline card without a live scroller", () =>
    withFlowMetrics(async () => {
      const { view } = renderCard(
        activity({ actions: [toolAction({ action: "a1", tool: "read_file", summary: "a.md" })] }),
        { expanded: true },
      );
      await settle();
      expect(panelOf(view)).not.toBeNull();
    }));
});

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

  it("joins a finished action with the next thought, keeping the tool for an object summary", () => {
    const withSummary = renderCard(
      activity({
        actions: [toolAction({ tool: "read_file", status: "succeeded", summary: "notes.md" })],
      }),
    );
    expect(titleOf(withSummary.view)).toBe(
      t("chat.activity.afterAction", {
        summary: `${toolDisplayName("read_file")} · notes.md`,
      }),
    );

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
    expect(titleOf(completed.view)).toBe(
      t("chat.activity.withCategories", {
        completed: t("chat.activity.completed", { count: 2 }),
        categories: toolDisplayName("shell"),
      }),
    );
    const one = renderCard(
      activity({ completed: true, actions: [toolAction({ action: "a1", status: "succeeded" })] }),
    );
    expect(titleOf(one.view)).toBe(
      t("chat.activity.withCategories", {
        completed: t("chat.activity.completed.one"),
        categories: toolDisplayName("shell"),
      }),
    );

    const stopped = renderCard(
      activity({
        step: 6,
        actions: [toolAction({ action: "a1", step: 6, status: "succeeded", summary: "notes.md" })],
      }),
      { stopped: true, expanded: true },
    );
    expect(titleOf(stopped.view)).toBe(
      `${t("chat.activity.stopped.title")} · ${t("chat.activity.stopped.kept")}`,
    );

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

  it("offers Continue on a stopped row without a failure reason", () => {
    const onContinue = vi.fn();
    const { view } = renderCard(
      activity({ actions: [toolAction({ action: "a1", status: "unknown" })] }),
      { stopped: true, onContinue },
    );
    expect(within(view.container).queryByRole("alert")).toBeNull();
    const button = within(view.container).getByRole("button", {
      name: t("chat.activity.continue"),
    });
    fireEvent.click(button);
    expect(onContinue).toHaveBeenCalledTimes(1);
  });
});

describe("ActivityCard localized L0 phrases", () => {
  it("keeps the tool verb for path and object summaries in both languages", () => {
    for (const locale of ["zh-CN", "en-US"] as const) {
      useLocale(locale);
      const running = renderCard(
        activity({
          actions: [toolAction({ tool: "read_file", status: "running", summary: "config.toml" })],
        }),
      );
      expect(titleOf(running.view)).toBe(
        t("chat.activity.workingToolTarget", {
          tool: toolDisplayName("read_file"),
          target: "config.toml",
        }),
      );
      expect(titleOf(running.view)).not.toContain("正在config.toml");
      expect(titleOf(running.view).startsWith("config.toml")).toBe(false);

      const finished = renderCard(
        activity({
          actions: [toolAction({ tool: "read_file", status: "succeeded", summary: "config.toml" })],
        }),
      );
      expect(titleOf(finished.view)).toBe(
        t("chat.activity.afterAction", {
          summary: `${toolDisplayName("read_file")} · config.toml`,
        }),
      );
      expect(titleOf(finished.view)).not.toContain("已完成「config.toml」");

      const writing = renderCard(
        activity({
          actions: [toolAction({ tool: "write_file", status: "running", summary: "notes/a.txt" })],
        }),
      );
      expect(titleOf(writing.view)).toBe(
        t("chat.activity.workingToolTarget", {
          tool: toolDisplayName("write_file"),
          target: "notes/a.txt",
        }),
      );
    }
  });

  it("keeps the tool prefix for an external MCP summary", () => {
    for (const locale of ["zh-CN", "en-US"] as const) {
      useLocale(locale);
      const live = renderCard(
        activity({
          actions: [
            toolAction({
              tool: "search",
              server: "s1",
              status: "running",
              summary: "search · release notes",
            }),
          ],
        }),
      );
      expect(titleOf(live.view)).toBe(
        t("chat.activity.workingToolTarget", {
          tool: toolDisplayName("search", true),
          target: "release notes",
        }),
      );
      expect(titleOf(live.view)).not.toContain("search · search");

      const named = renderCard(
        activity({
          actions: [
            toolAction({
              tool: "read_issue",
              server: "s1",
              status: "running",
              summary: "owner/repo",
            }),
          ],
        }),
      );
      expect(titleOf(named.view)).toBe(
        t("chat.activity.workingToolTarget", {
          tool: toolDisplayName("read_issue", true),
          target: "owner/repo",
        }),
      );
      expect(titleOf(named.view)).toContain(toolDisplayName("read_issue", true));

      const finished = renderCard(
        activity({
          actions: [
            toolAction({
              tool: "read_issue",
              server: "s1",
              status: "succeeded",
              summary: "owner/repo",
            }),
          ],
        }),
      );
      expect(titleOf(finished.view)).toBe(
        t("chat.activity.afterAction", {
          summary: `${toolDisplayName("read_issue", true)} · owner/repo`,
        }),
      );
    }
  });

  it("dedupes a leading 正在 on a free intent and keeps plan/afterAction priority", () => {
    useLocale("zh-CN");
    const running = renderCard(
      activity({
        actions: [toolAction({ tool: "shell", status: "running", summary: "正在检查部署配置" })],
      }),
    );
    expect(titleOf(running.view)).toBe(
      t("chat.activity.workingIntent", { intent: "检查部署配置" }),
    );
    expect(titleOf(running.view)).not.toContain("正在正在");

    const finished = renderCard(
      activity({
        actions: [toolAction({ tool: "shell", status: "succeeded", summary: "正在检查部署配置" })],
      }),
    );
    expect(titleOf(finished.view)).toBe(
      t("chat.activity.afterAction", { summary: "检查部署配置" }),
    );

    const planned = renderCard(
      activity({
        plan: [{ title: "整理结果", state: "doing" }],
        actions: [toolAction({ tool: "shell", status: "succeeded", summary: "正在检查部署配置" })],
      }),
    );
    expect(titleOf(planned.view)).toBe(t("chat.activity.afterAction", { summary: "检查部署配置" }));

    const plannedNoActions = renderCard(
      activity({
        plan: [
          { title: "检查已有中间文件", state: "doing" },
          { title: "生成教案", state: "pending" },
        ],
      }),
    );
    expect(titleOf(plannedNoActions.view)).toBe("检查已有中间文件");
    expect(titleOf(plannedNoActions.view)).not.toContain("0/2");

    const plannedProgress = renderCard(
      activity({
        plan: [
          { title: "检查已有中间文件", state: "done" },
          { title: "生成教案", state: "doing" },
        ],
        actions: [toolAction({ tool: "shell", status: "succeeded", summary: "正在检查部署配置" })],
      }),
    );
    expect(titleOf(plannedProgress.view)).toBe(
      t("chat.activity.planDoing", { title: "生成教案", done: 1, total: 2 }),
    );

    const processStart = renderCard(
      activity({
        actions: [
          toolAction({ tool: "process_start", status: "running", summary: "正在启动服务" }),
        ],
      }),
    );
    expect(titleOf(processStart.view)).toBe(
      t("chat.activity.workingIntent", { intent: "启动服务" }),
    );

    useLocale("en-US");
    const english = renderCard(
      activity({
        actions: [
          toolAction({ tool: "shell", status: "running", summary: "Check deployment config" }),
        ],
      }),
    );
    expect(titleOf(english.view)).toBe(
      t("chat.activity.workingIntent", { intent: "Check deployment config" }),
    );
  });

  it("uses the tool verb for shell command fallbacks instead of a bare intent", () => {
    for (const locale of ["zh-CN", "en-US"] as const) {
      useLocale(locale);
      for (const command of [
        "pytest",
        "pytest -q",
        "echo deploy-a",
        "sleep 14",
        "git status",
        "./deploy.sh",
      ]) {
        const { view } = renderCard(
          activity({
            actions: [toolAction({ tool: "shell", status: "running", summary: command })],
          }),
        );
        expect(titleOf(view)).toBe(
          t("chat.activity.workingToolTarget", {
            tool: toolDisplayName("shell"),
            target: command,
          }),
        );
        expect(titleOf(view)).not.toBe(`正在${command}…`);
        expect(titleOf(view)).not.toBe(`${command}…`);
        expect(titleOf(view)).toContain(toolDisplayName("shell"));
      }
    }
  });

  it("uses the object form for skill and screen fallback chains, and the intent form for model phrases", () => {
    useLocale("zh-CN");
    const skillFallback = renderCard(
      activity({
        actions: [
          toolAction({
            tool: "run_skill_script",
            status: "running",
            summary: "weekly-report / collect.sh",
          }),
        ],
      }),
    );
    expect(titleOf(skillFallback.view)).toBe(
      t("chat.activity.workingToolTarget", {
        tool: toolDisplayName("run_skill_script"),
        target: "weekly-report / collect.sh",
      }),
    );
    const skillIntent = renderCard(
      activity({
        actions: [toolAction({ tool: "run_skill_script", status: "running", summary: "收集周报" })],
      }),
    );
    expect(titleOf(skillIntent.view)).toBe(
      t("chat.activity.workingIntent", { intent: "收集周报" }),
    );

    const screenFallback = renderCard(
      activity({
        actions: [
          toolAction({
            tool: "screen_act",
            status: "running",
            summary: "click → type → key",
          }),
        ],
      }),
    );
    expect(titleOf(screenFallback.view)).toBe(
      t("chat.activity.workingToolTarget", {
        tool: toolDisplayName("screen_act"),
        target: "点击 → 输入 → 按键",
      }),
    );
    expect(titleOf(screenFallback.view)).not.toContain("正在点击");
    const screenIntent = renderCard(
      activity({
        actions: [toolAction({ tool: "screen_act", status: "running", summary: "点击登录按钮" })],
      }),
    );
    expect(titleOf(screenIntent.view)).toBe(
      t("chat.activity.workingIntent", { intent: "点击登录按钮" }),
    );
    const screenDone = renderCard(
      activity({
        actions: [
          toolAction({
            tool: "screen_act",
            status: "succeeded",
            summary: "click → type → key",
          }),
        ],
      }),
    );
    expect(titleOf(screenDone.view)).toBe(
      t("chat.activity.afterAction", {
        summary: `${toolDisplayName("screen_act")} · 点击 → 输入 → 按键`,
      }),
    );
  });
});

describe("ActivityCard localized hints and row labels", () => {
  it("localizes single-row result hints and screen fallback labels, and drops hints from merged rows", () => {
    useLocale("zh-CN");
    const value = activity({
      actions: [
        toolAction({
          action: "a1",
          tool: "screen_act",
          status: "succeeded",
          summary: "click → type → key",
        }),
        toolAction({
          action: "a2",
          tool: "list_files",
          status: "succeeded",
          summary: "notes",
          resultHint: "12 entries",
        }),
        toolAction({
          action: "a3",
          tool: "shell",
          status: "succeeded",
          summary: "检查部署",
          resultHint: "exit 1",
        }),
        toolAction({
          action: "a4",
          tool: "list_computers",
          status: "succeeded",
          summary: "computers",
          resultHint: "3 computers",
        }),
        toolAction({
          action: "a5",
          tool: "space_list_bots",
          status: "succeeded",
          summary: "bots",
          resultHint: "2 bots",
        }),
      ],
    });
    const { view } = renderCard(value, { expanded: true });
    const rows = flowRows(view);
    expect(rows).toHaveLength(5);
    expect(rows[0]?.textContent).toContain(`${toolDisplayName("screen_act")} · 点击 → 输入 → 按键`);
    expect(rows[0]?.textContent).not.toContain("click → type");
    expect(rows[1]?.textContent).toContain(t("chat.activity.hint.entries", { count: 12 }));
    expect(rows[1]?.textContent).not.toContain("12 entries");
    expect(rows[2]?.textContent).toContain(t("chat.activity.hint.exit", { code: 1 }));
    expect(rows[2]?.textContent).not.toContain("exit 1");
    expect(rows[3]?.textContent).toContain(t("chat.activity.hint.computers", { count: 3 }));
    expect(rows[4]?.textContent).toContain(t("chat.activity.hint.bots", { count: 2 }));

    const merged = renderCard(
      activity({
        actions: [
          toolAction({
            action: "m1",
            tool: "shell",
            status: "succeeded",
            summary: "Write deploy notes",
            resultHint: "exit 1",
          }),
          toolAction({
            action: "m2",
            tool: "shell",
            status: "succeeded",
            summary: "Write deploy notes",
            resultHint: "exit 1",
          }),
        ],
      }),
      { expanded: true },
    );
    const mergedRow = merged.view.container.querySelector('[data-action="m1"]');
    expect(mergedRow?.getAttribute("data-count")).toBe("2");
    expect(mergedRow?.textContent).toContain("×2");
    expect(mergedRow?.textContent).not.toContain("exit 1");
    expect(mergedRow?.textContent).not.toContain("退出码 1");

    // The merge key holds the raw English kind chain, so equal calls merge
    // even while the row label is localized.
    const screenMerged = renderCard(
      activity({
        actions: [
          toolAction({
            action: "s1",
            tool: "screen_act",
            status: "succeeded",
            summary: "click → type",
          }),
          toolAction({
            action: "s2",
            tool: "screen_act",
            status: "succeeded",
            summary: "click → type",
          }),
        ],
      }),
      { expanded: true },
    );
    const screenRow = screenMerged.view.container.querySelector('[data-action="s1"]');
    expect(screenRow?.getAttribute("data-count")).toBe("2");
    expect(screenRow?.textContent).toContain(`${toolDisplayName("screen_act")} · 点击 → 输入 ×2`);
  });

  it("does not repeat a result hint that the row summary already states", () => {
    useLocale("zh-CN");
    const { view } = renderCard(
      activity({
        actions: [
          toolAction({
            action: "d1",
            tool: "shell",
            status: "succeeded",
            summary: "exit 3",
            resultHint: "exit 3",
          }),
          toolAction({
            action: "d2",
            tool: "shell",
            status: "succeeded",
            summary: "退出码 2",
            resultHint: "exit 2",
          }),
        ],
      }),
      { expanded: true },
    );
    const rows = flowRows(view);
    expect(rows).toHaveLength(2);
    expect(rows[0]?.textContent).toContain("exit 3");
    expect(rows[0]?.textContent).not.toContain("退出码 3");
    expect(rows[1]?.textContent).toContain("退出码 2");
    expect(rows[1]?.textContent?.match(/退出码 2/g)).toHaveLength(1);
  });

  it("localizes process_list session hints from the server in both locales", () => {
    useLocale("zh-CN");
    const zh = renderCard(
      activity({
        actions: [
          toolAction({ action: "b1", tool: "shell", summary: "first" }),
          toolAction({
            action: "p1",
            tool: "process_list",
            status: "succeeded",
            resultHint: "2 sessions",
          }),
          toolAction({ action: "b2", tool: "shell", summary: "second" }),
          toolAction({
            action: "p2",
            tool: "process_list",
            status: "succeeded",
            resultHint: "1 session",
          }),
        ],
      }),
      { expanded: true },
    );
    const zhRows = flowRows(zh.view);
    expect(zhRows).toHaveLength(4);
    expect(zhRows[1]?.textContent).toContain("列出进程");
    expect(zhRows[1]?.textContent).toContain("2 个会话");
    expect(zhRows[1]?.textContent).not.toContain("2 sessions");
    expect(zhRows[3]?.textContent).toContain("列出进程");
    expect(zhRows[3]?.textContent).toContain("1 个会话");
    cleanup();

    useLocale("en-US");
    const en = renderCard(
      activity({
        actions: [
          toolAction({ action: "b1", tool: "shell", summary: "first" }),
          toolAction({
            action: "p1",
            tool: "process_list",
            status: "succeeded",
            resultHint: "2 sessions",
          }),
          toolAction({ action: "b2", tool: "shell", summary: "second" }),
          toolAction({
            action: "p2",
            tool: "process_list",
            status: "succeeded",
            resultHint: "1 session",
          }),
        ],
      }),
      { expanded: true },
    );
    const enRows = flowRows(en.view);
    expect(enRows).toHaveLength(4);
    expect(enRows[1]?.textContent).toContain("List processes");
    expect(enRows[1]?.textContent).toContain("2 sessions");
    expect(enRows[3]?.textContent).toContain("1 session");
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
      web_search_requests: 0,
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
    // One fixed chevron-down symbol; CSS rotates it from aria-expanded. jsdom
    // cannot prove sprite pixels, so the browser pass verifies the drawing.
    expect(view.container.querySelector(".activity__chev use")?.getAttribute("href")).toContain(
      "chevron-down",
    );
  });
});

describe("ActivityCard elapsed time", () => {
  it("shows the quiet elapsed label only after 10 seconds and keeps ticking", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T00:01:10.000Z"));
    const value = activity({
      startedAt: "2026-01-01T00:01:00.000Z",
      actions: [toolAction({ status: "running", tool: "shell" })],
    });
    const { view } = renderCard(value);
    expect(view.container.querySelector(".activity__elapsed")?.textContent).toBe("10s");
    vi.advanceTimersByTime(5000);
    flush();
    expect(view.container.querySelector(".activity__elapsed")?.textContent).toBe("15s");
  });

  it("hides the ticking pace from assistive tech but keeps the L0 phrase in the live region", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T00:01:31.000Z"));
    const value = activity({
      step: 3,
      startedAt: "2026-01-01T00:01:00.000Z",
      actions: [toolAction({ status: "running", summary: "检查配置" })],
    });
    const { view } = renderCard(value);
    const pace = view.container.querySelector<HTMLElement>(".activity__pace");
    expect(pace?.getAttribute("aria-hidden")).toBe("true");
    expect(pace?.textContent).toBe("Step 3 · 31s");
    const elapsed = view.container.querySelector<HTMLElement>(".activity__elapsed");
    expect(elapsed?.textContent).toBe("31s");

    const title = view.container.querySelector<HTMLElement>(".activity__title");
    expect(title?.textContent).toBe(t("chat.activity.workingIntent", { intent: "检查配置" }));
    expect(title?.getAttribute("aria-hidden")).toBeNull();
    const live = view.container.querySelector<HTMLElement>(".activity__summary");
    expect(live?.getAttribute("aria-live")).toBe("polite");
    expect(title && live?.contains(title)).toBe(true);

    vi.advanceTimersByTime(1000);
    flush();
    expect(elapsed?.textContent).toBe("32s");
    expect(pace?.getAttribute("aria-hidden")).toBe("true");
  });

  it("takes no room before 10 seconds and formats minutes and hours", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T01:05:00.000Z"));
    const early = renderCard(
      activity({
        step: 0,
        startedAt: "2026-01-01T01:04:51.000Z",
        actions: [toolAction({ status: "running" })],
      }),
    );
    expect(early.view.container.querySelector(".activity__pace")).toBeNull();

    const edge = renderCard(
      activity({
        step: 0,
        startedAt: "2026-01-01T01:04:50.000Z",
        actions: [toolAction({ status: "running" })],
      }),
    );
    expect(edge.view.container.querySelector(".activity__elapsed")?.textContent).toBe("10s");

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

  it("accumulates the active time across a resumed Run's wait instead of restarting", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T00:00:40.000Z"));
    const [value, setValue] = createSignal(
      activity({
        startedAt: "2026-01-01T00:00:00.000Z",
        actions: [toolAction({ status: "running", tool: "shell" })],
      }),
    );
    const view = render(() => (
      <ActivityCard
        activity={value()}
        expanded={false}
        onExpandChange={() => {}}
        botName="Scout"
        files={{}}
        failed={false}
        stopped={false}
      />
    ));
    flush();
    expect(view.container.querySelector(".activity__elapsed")?.textContent).toBe("40s");

    // The Run resumed after an Approval wait: the runtime banked the 40s it
    // worked before the wait and restarted the clock at the resume, so the
    // label holds where it was instead of starting over from zero.
    setValue(
      activity({
        activeMs: 40_000,
        startedAt: "2026-01-01T00:00:40.000Z",
        actions: [toolAction({ status: "running", tool: "shell" })],
      }),
    );
    flush();
    expect(view.container.querySelector(".activity__elapsed")?.textContent).toBe("40s");
    vi.advanceTimersByTime(5000);
    flush();
    expect(view.container.querySelector(".activity__elapsed")?.textContent).toBe("45s");
  });

  it("freezes elapsed time while paused and resumes without counting the pause", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T00:01:10.000Z"));
    const [paused, setPaused] = createSignal(false);
    const value = activity({
      startedAt: "2026-01-01T00:01:00.000Z",
      actions: [toolAction({ status: "running", tool: "shell" })],
    });
    const { view } = renderCard(value, { expanded: true, paused: () => paused() });
    expect(view.container.textContent).toContain("10s");

    setPaused(true);
    flush();
    vi.advanceTimersByTime(5_000);
    flush();
    expect(view.container.textContent).toContain("10s");
    expect(view.container.textContent).not.toContain("15s");

    setPaused(false);
    flush();
    expect(view.container.textContent).toContain("10s");
    vi.advanceTimersByTime(1_000);
    flush();
    expect(view.container.textContent).toContain("11s");
  });

  it("shows no elapsed time once the Run is completed or stopped", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T00:02:00.000Z"));
    const value = activity({
      step: 4,
      startedAt: "2026-01-01T00:00:00.000Z",
      completed: true,
      actions: [toolAction({ status: "succeeded" })],
    });
    const completed = renderCard(value, { expanded: true });
    expect(completed.view.container.querySelector(".activity__pace")).toBeNull();

    const stopped = renderCard(
      activity({
        step: 4,
        startedAt: "2026-01-01T00:00:00.000Z",
        actions: [toolAction({ status: "succeeded" })],
      }),
      { stopped: true, expanded: true },
    );
    expect(stopped.view.container.querySelector(".activity__pace")).toBeNull();
  });
});

describe("ActivityCard step count", () => {
  it("names the working Run's step beside the clock in both languages", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T00:00:42.000Z"));
    const value = activity({
      step: 4,
      startedAt: "2026-01-01T00:00:00.000Z",
      actions: [toolAction({ step: 4, status: "running" })],
    });
    const english = renderCard(value);
    expect(english.view.container.querySelector(".activity__step")?.textContent).toBe("Step 4");
    expect(english.view.container.querySelector(".activity__pace")?.textContent).toBe(
      "Step 4 · 42s",
    );
    expect(english.view.container.querySelector(".activity__elapsed")?.textContent).toBe("42s");
    english.view.unmount();

    useLocale("zh-CN");
    const chinese = renderCard(value);
    expect(chinese.view.container.querySelector(".activity__step")?.textContent).toBe("第 4 步");
    expect(chinese.view.container.querySelector(".activity__pace")?.textContent).toBe(
      "第 4 步 · 42s",
    );
  });

  it("shows the step alone before the clock takes any room", () => {
    const { view } = renderCard(activity({ step: 2 }));
    expect(view.container.querySelector(".activity__step")?.textContent).toBe("Step 2");
    expect(view.container.querySelector(".activity__elapsed")).toBeNull();
    expect(view.container.querySelector(".activity__pace")?.getAttribute("aria-hidden")).toBe(
      "true",
    );
  });

  it("names no step before the first step or once the Run ended", () => {
    const fresh = renderCard(activity({ step: 0 }));
    expect(fresh.view.container.querySelector(".activity__step")).toBeNull();
    expect(fresh.view.container.querySelector(".activity__pace")).toBeNull();

    const worked = activity({
      step: 4,
      startedAt: "2026-01-01T00:00:00.000Z",
      actions: [toolAction({ step: 4, status: "succeeded" })],
    });
    const completed = renderCard({ ...worked, completed: true }, { expanded: true });
    const stopped = renderCard(worked, { stopped: true, expanded: true });
    const failed = renderCard(worked, { failed: true, expanded: true });
    for (const { view } of [completed, stopped, failed]) {
      expect(view.container.querySelector(".activity__step")).toBeNull();
      expect(view.container.querySelector(".activity__pace")).toBeNull();
      expect(cardText(view)).not.toMatch(/Step\s*\d|第\s*\d+\s*步/);
    }
  });

  it("keeps a Group observer at the coarse phrase with only the step at the tail", () => {
    const { view } = renderCard(activity({ step: 2 }), { showBot: true });
    const head = view.container.querySelector(".activity__head");
    expect(titleOf(view)).toBe(t("chat.activity.thinking"));
    expect(head?.lastElementChild?.classList).toContain("activity__pace");
    expect(head?.querySelector(".activity__step")?.textContent).toBe("Step 2");
    expect(head?.querySelector(".activity__panel, .activity__row")).toBeNull();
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
    expect(cardText(view)).toContain(`${toolDisplayName("read_file")} · notes.md ×3`);
    expect(cardText(view)).toContain("notes.md");
    expect(view.container.querySelector('[data-action="a4"]')).not.toBeNull();
  });

  it("does not merge consecutive actions with different summaries or Computers", () => {
    const value = activity({
      actions: [
        toolAction({
          action: "a1",
          tool: "shell",
          computer: "c1",
          summary: "Write deploy notes",
        }),
        toolAction({
          action: "a2",
          tool: "shell",
          computer: "c1",
          summary: "Write deploy notes",
        }),
        toolAction({
          action: "a3",
          tool: "shell",
          computer: "c1",
          summary: "Check deployment config",
        }),
        toolAction({
          action: "a4",
          tool: "shell",
          computer: "c2",
          summary: "Write deploy notes",
        }),
        toolAction({
          action: "a5",
          tool: "shell",
          computer: "c2",
          summary: "Write deploy notes",
        }),
      ],
    });
    const { view } = renderCard(value, { expanded: true });
    const rows = flowRows(view);
    expect(rows.map((row) => row.dataset.action)).toEqual(["a1", "a3", "a4"]);
    expect(view.container.querySelector('[data-action="a1"]')?.getAttribute("data-count")).toBe(
      "2",
    );
    expect(
      view.container.querySelector('[data-action="a3"]')?.getAttribute("data-count"),
    ).toBeNull();
    expect(view.container.querySelector('[data-action="a4"]')?.getAttribute("data-count")).toBe(
      "2",
    );
    expect(cardText(view)).toContain(`${toolDisplayName("shell")} · Write deploy notes ×2`);
    expect(cardText(view)).toContain(`${toolDisplayName("shell")} · Check deployment config`);
  });

  it("does not merge the same tool and summary across servers", () => {
    const value = activity({
      actions: [
        toolAction({ action: "a1", tool: "search", server: "s1", summary: "release notes" }),
        toolAction({ action: "a2", tool: "search", server: "s2", summary: "release notes" }),
      ],
    });
    const { view } = renderCard(value, { expanded: true });
    const rows = flowRows(view);
    expect(rows).toHaveLength(2);
    expect(rows.some((row) => row.dataset.count !== undefined)).toBe(false);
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

  it("renders all four background-work states and opens the child Run without a focus action", () => {
    const onOpenRun = vi.fn();
    const value = activity({
      subagents: [
        subagent({ run: "sub-run", title: "Research", status: "running" }),
        subagent({ run: "sub-ok", title: "Builder", status: "succeeded" }),
        subagent({ run: "sub-bad", title: "Checker", status: "failed" }),
        subagent({ run: "sub-stop", title: "", status: "stopped" }),
        subagent({ run: "sub-raw", title: "sub_0123456789", status: "running" }),
      ],
    });
    const { view } = renderCard(value, { expanded: true, onOpenRun });
    expect(cardText(view)).toContain(t("chat.activity.subagentRunning", { title: "Research" }));
    expect(cardText(view)).toContain(t("chat.activity.subagentSucceeded", { title: "Builder" }));
    expect(cardText(view)).toContain(t("chat.activity.subagentFailed", { title: "Checker" }));
    expect(cardText(view)).toContain(t("chat.activity.subagentStoppedOnly"));
    expect(cardText(view)).not.toContain("sub-stop");
    expect(cardText(view)).not.toContain("sub_0123456789");
    expect(cardText(view)).toContain(t("chat.activity.subagentRunningOnly"));

    const row = view.container.querySelector<HTMLButtonElement>('[data-subagent="sub-ok"]');
    fireEvent.click(row as HTMLButtonElement);
    expect(onOpenRun).toHaveBeenCalledTimes(1);
    expect(onOpenRun.mock.calls[0]?.[0]).toBe("sub-ok");
    expect(onOpenRun.mock.calls[0]?.[1]).toBeInstanceOf(HTMLElement);
    expect(onOpenRun.mock.calls[0]?.[2]).toBeUndefined();
  });

  it("keeps the opened earlier list when new actions arrive and folds it only on another Run", () => {
    const [value, setValue] = createSignal(activity({ actions: manyActions(7) }));
    const view = render(() => (
      <ActivityCard
        activity={value()}
        expanded={true}
        onExpandChange={() => {}}
        botName="Scout"
        files={{}}
        failed={false}
        stopped={false}
      />
    ));
    flush();
    expect(flowRows(view)).toHaveLength(6);
    fireEvent.click(view.container.querySelector(".activity__earlier") as HTMLButtonElement);
    flush();
    expect(flowRows(view)).toHaveLength(7);

    setValue({ ...value(), actions: manyActions(8) });
    flush();
    expect(flowRows(view)).toHaveLength(8);
    expect(view.container.querySelector(".activity__earlier")).toBeNull();

    setValue(activity({ run: "r2", actions: manyActions(7) }));
    flush();
    expect(flowRows(view)).toHaveLength(6);
    expect(view.container.querySelector(".activity__earlier")?.textContent).toBe(
      t("chat.activity.earlier.one", { count: 1 }),
    );
  });

  it("draws action-row chevrons with the one fixed chevron-down symbol", () => {
    const value = activity({ actions: [toolAction({ status: "running" })] });
    const { view } = renderCard(value, { expanded: true, onOpenRun: vi.fn() });
    const href = view.container.querySelector(".activity__row-chev use")?.getAttribute("href");
    expect(href).toContain("chevron-down");
    const hrefs = Array.from(view.container.querySelectorAll("use")).map(
      (element) => element.getAttribute("href") ?? "",
    );
    expect(
      hrefs.some((known) => known.includes("chevron-up") || known.includes("chevron-right")),
    ).toBe(false);
    // jsdom cannot prove sprite pixels; the rotation is CSS on this stable
    // symbol, and the real-browser dark-mode pass verifies the drawn chevrons.
  });
});

describe("ActivityCard window previews", () => {
  it("shows the newest two 16:10 cards with truncated single-line captions", () => {
    const value = activity({
      windowPreviews: [
        windowPreview(),
        windowPreview({ id: "w2", app_name: "Safari", window_title: "Docs" }),
        windowPreview({ id: "w3", app_name: "Mail", window_title: "Later" }),
      ],
    });
    const { view } = renderCard(value, { expanded: true });
    const group = view.getByRole("region", { name: "Window previews" });
    const cards = [...group.querySelectorAll<HTMLButtonElement>("[data-window-preview]")];
    expect(cards).toHaveLength(2);
    expect(cards[0]?.querySelector("img")?.getAttribute("src")).toBe(
      "/api/runs/r1/window-previews/w1?v=2026-01-01T00%3A00%3A00.000Z",
    );
    expect(cards[1]?.querySelector("img")?.getAttribute("src")).toBe(
      "/api/runs/r1/window-previews/w2?v=2026-01-01T00%3A00%3A00.000Z",
    );
    expect(cards[0]?.textContent).toBe("Notes · Inbox");
    expect(cards[1]?.textContent).toBe("Safari · Docs");
    expect(group.querySelector("[title]")).toBeNull();
    expect(group.textContent).not.toContain("Later");

    useLocale("zh-CN");
    const localized = renderCard(value);
    expect(localized.view.getByRole("region", { name: "窗口预览" })).toBeTruthy();
    expect(localized.view.getByRole("button", { name: "查看Notes · Inbox的预览" })).toBeTruthy();
  });

  it("hides the strip from observers and terminal Runs, and degrades missing or failed pictures", () => {
    const value = activity({ windowPreviews: [windowPreview()] });
    const observer = renderCard(value, { showBot: true });
    expect(observer.view.queryByRole("region", { name: "Window previews" })).toBeNull();
    for (const options of [{ stopped: true }, { failed: true }]) {
      const terminal = renderCard(value, options);
      expect(terminal.view.queryByRole("region", { name: "Window previews" })).toBeNull();
    }
    const completed = renderCard(activity({ completed: true, windowPreviews: [windowPreview()] }));
    expect(completed.view.queryByRole("region", { name: "Window previews" })).toBeNull();

    const chip = renderCard(
      activity({ windowPreviews: [windowPreview({ id: undefined, window_title: undefined })] }),
    );
    expect(chip.view.container.querySelector("[data-window-preview-chip]")?.textContent).toBe(
      "Notes",
    );
    expect(chip.view.container.querySelector("[data-window-preview]")).toBeNull();

    const failed = renderCard(value);
    const image = failed.view.container.querySelector<HTMLImageElement>(
      "[data-window-preview] img",
    );
    expect(image).not.toBeNull();
    flush(() => fireEvent.error(image as HTMLImageElement));
    expect(failed.view.container.querySelector("[data-window-preview]")).toBeNull();
    expect(failed.view.container.querySelector("[data-window-preview-chip]")?.textContent).toBe(
      "Notes · Inbox",
    );
  });

  it("keeps the lightbox open after its Run completes and closes it with Escape", async () => {
    const [value, setValue] = createSignal(activity({ windowPreviews: [windowPreview()] }));
    const view = render(() => (
      <>
        <Show when={!value().completed}>
          <ActivityCard
            activity={value()}
            expanded
            onExpandChange={() => {}}
            botName="Scout"
            files={{}}
            failed={false}
            stopped={false}
          />
        </Show>
        <WindowPreviewLightbox />
      </>
    ));
    flush();
    fireEvent.click(view.getByRole("button", { name: "Open preview of Notes · Inbox" }));
    const dialog = await waitFor(() => {
      const found = document.querySelector('[role="dialog"]');
      if (!found) throw new Error("no window preview dialog");
      return found;
    });
    expect(dialog.querySelector("img")?.getAttribute("src")).toBe(
      "/api/runs/r1/window-previews/w1?v=2026-01-01T00%3A00%3A00.000Z",
    );
    expect(dialog.querySelector("a")).toBeNull();

    setValue(activity({ completed: true, windowPreviews: [windowPreview()] }));
    flush();
    expect(view.container.querySelector("[data-run]")).toBeNull();
    expect(view.queryByRole("region", { name: "Window previews" })).toBeNull();
    expect(document.querySelector('[role="dialog"]')).toBeTruthy();

    closeShortcutLayer();
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());
  });

  it("gives a phone Back one step that closes only the lightbox", async () => {
    stubMatchMedia({ width: 390 });
    render(() => (
      <>
        <ActivityCard
          activity={activity({ windowPreviews: [windowPreview()] })}
          expanded
          onExpandChange={() => {}}
          botName="Scout"
          files={{}}
          failed={false}
          stopped={false}
        />
        <WindowPreviewLightbox />
      </>
    ));
    flush();
    fireEvent.click(
      document.querySelector<HTMLButtonElement>("[data-window-preview]") as HTMLButtonElement,
    );
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeTruthy());
    await waitFor(() => expect(history.state?.nehaWindowPreview).toBe(true));
    history.back();
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());
    expect(history.state?.nehaWindowPreview).not.toBe(true);
  });
});

describe("ActivityCard USER_ACTIVE cooperative yield", () => {
  it("shows a neutral L0 phrase and action row for the stable batch error token", () => {
    const error =
      "Completed 1/2 actions; action 2 (left_click) failed: USER_ACTIVE: the User is typing";
    const value = activity({
      actions: [
        toolAction({
          tool: "app_act",
          summary: "Google Chrome · click → type",
          status: "failed",
          error,
          resultHint: "failed",
        }),
      ],
    });
    const { view } = renderCard(value, { expanded: true });
    const phrase = t("chat.activity.userActive", { app: "Google Chrome" });
    expect(titleOf(view)).toBe(phrase);
    const row = flowRows(view)[0];
    expect(row?.classList).toContain("activity__row--user-active");
    expect(row?.classList).not.toContain("activity__row--failed");
    expect(row?.dataset.status).toBe("failed");
    expect(row?.textContent).toContain(phrase);
    expect(cardText(view)).not.toContain(error);
    expect(cardText(view)).not.toContain("USER_ACTIVE");
    expect(view.container.querySelector('[role="alert"]')).toBeNull();
    expect(view.container.querySelector('use[href*="#i-alert"]')).toBeNull();
  });

  it("prefers the latest window preview, then a resolved app prefix, then generic copy", () => {
    const failed = toolAction({
      tool: "app_act",
      summary: "Google Chrome · click → type",
      status: "failed",
      error: "USER_ACTIVE: hands on keyboard",
    });
    const withPreview = Object.assign(activity({ actions: [failed] }), {
      windowPreviews: [{ app_name: "Safari" }],
    });
    const preview = renderCard(withPreview, { expanded: true });
    expect(titleOf(preview.view)).toBe(t("chat.activity.userActive", { app: "Safari" }));
    expect(cardText(preview.view)).not.toContain("Google Chrome");

    const resolved = renderCard(activity({ actions: [failed] }), { expanded: true });
    expect(titleOf(resolved.view)).toBe(t("chat.activity.userActive", { app: "Google Chrome" }));

    const rawKind = renderCard(
      activity({
        actions: [
          toolAction({
            tool: "app_act",
            summary: "Notes · left_click",
            status: "failed",
            error: "USER_ACTIVE: hands on keyboard",
          }),
        ],
      }),
      { expanded: true },
    );
    expect(titleOf(rawKind.view)).toBe(t("chat.activity.userActive", { app: "Notes" }));

    const generic = renderCard(
      activity({
        actions: [
          toolAction({
            tool: "app_act",
            summary: "click → type",
            status: "failed",
            error: "USER_ACTIVE: hands on keyboard",
          }),
        ],
      }),
      { expanded: true },
    );
    expect(titleOf(generic.view)).toBe(
      t("chat.activity.userActive", { app: t("chat.activity.thisApp") }),
    );
  });

  it("keeps ordinary failures and external tools red", () => {
    for (const action of [
      toolAction({
        tool: "app_act",
        summary: "Google Chrome · click",
        status: "failed",
        error: "accessibility permission denied",
      }),
      toolAction({
        tool: "app_act",
        server: "external",
        status: "failed",
        error: "USER_ACTIVE: another person is using the app",
      }),
      toolAction({ tool: "shell", status: "failed", error: "USER_ACTIVE: not an app action" }),
    ]) {
      const { view } = renderCard(activity({ actions: [action] }), { expanded: true });
      expect(flowRows(view)[0]?.classList).toContain("activity__row--failed");
      expect(flowRows(view)[0]?.classList).not.toContain("activity__row--user-active");
    }
  });

  it("clears the live gentle phrase when the next action starts or succeeds", () => {
    const failed = toolAction({
      tool: "app_act",
      summary: "Google Chrome · click",
      status: "failed",
      error: "USER_ACTIVE: hands on keyboard",
    });
    const [value, setValue] = createSignal(activity({ actions: [failed] }));
    const view = render(() => (
      <ActivityCard
        activity={value()}
        expanded
        onExpandChange={() => {}}
        botName="Scout"
        files={{}}
        failed={false}
        stopped={false}
      />
    ));
    flush();
    expect(titleOf(view)).toBe(t("chat.activity.userActive", { app: "Google Chrome" }));

    setValue(
      activity({
        actions: [
          failed,
          toolAction({
            action: "a2",
            tool: "app_observe",
            summary: "Observe app",
            status: "running",
          }),
        ],
      }),
    );
    flush();
    expect(titleOf(view)).not.toContain("You're using");
    expect(cardText(view)).not.toContain("You're using");
    expect(flowRows(view)[0]?.classList).not.toContain("activity__row--failed");
    expect(titleOf(view)).toBe(
      t("chat.activity.workingTool", { tool: toolDisplayName("app_observe") }),
    );

    setValue(
      activity({
        actions: [
          failed,
          toolAction({
            action: "a2",
            tool: "app_observe",
            summary: "Observe app",
            status: "succeeded",
          }),
        ],
      }),
    );
    flush();
    expect(titleOf(view)).not.toContain("You're using");
    expect(cardText(view)).toContain(t("chat.activity.thinkingNext"));
  });
});

describe("ActivityCard restart resume", () => {
  const tier2Marker = "[Service restarted — action result unknown]";
  const tier1Marker = "[Service restarted — read-only action did not return]";

  it("shows the calm resumed phrase and yields as soon as the next action starts", () => {
    const closed = toolAction({
      action: "a1",
      tool: "shell",
      status: "unknown",
      error: tier2Marker,
    });
    const [value, setValue] = createSignal(activity({ actions: [closed] }));
    const view = render(() => (
      <ActivityCard
        activity={value()}
        expanded
        onExpandChange={() => {}}
        botName="Scout"
        files={{}}
        failed={false}
        stopped={false}
      />
    ));
    flush();
    expect(titleOf(view)).toBe(t("chat.activity.resumedAfterRestart"));
    expect(view.container.firstElementChild?.classList).toContain("activity--resumed");

    setValue(
      activity({
        actions: [
          closed,
          toolAction({
            action: "a2",
            tool: "read_file",
            summary: "notes.md",
            status: "running",
          }),
        ],
      }),
    );
    flush();
    expect(titleOf(view)).toBe(
      t("chat.activity.workingToolTarget", {
        tool: toolDisplayName("read_file"),
        target: "notes.md",
      }),
    );
    expect(titleOf(view)).not.toBe(t("chat.activity.resumedAfterRestart"));
    expect(view.container.firstElementChild?.classList).not.toContain("activity--resumed");
  });

  it("shows the calm phrase for a Tier 1 closure while the Run works", () => {
    const { view } = renderCard(
      activity({
        actions: [
          toolAction({
            action: "a1",
            tool: "read_file",
            status: "unknown",
            error: tier1Marker,
          }),
        ],
      }),
    );
    expect(titleOf(view)).toBe(t("chat.activity.resumedAfterRestart"));
  });

  it("keeps other unknown actions and finished Runs off the resumed phrase", () => {
    const lost = renderCard(
      activity({
        actions: [
          toolAction({
            action: "a1",
            tool: "shell",
            status: "unknown",
            error: "the Computer went offline",
          }),
        ],
      }),
    );
    expect(titleOf(lost.view)).not.toBe(t("chat.activity.resumedAfterRestart"));
    const completed = renderCard(
      activity({
        completed: true,
        actions: [
          toolAction({
            action: "a1",
            tool: "shell",
            status: "unknown",
            error: tier2Marker,
          }),
        ],
      }),
    );
    expect(titleOf(completed.view)).not.toBe(t("chat.activity.resumedAfterRestart"));
  });

  it("keeps the resumed class off a Group observer and a voice jobline", () => {
    const closed = toolAction({
      action: "a1",
      tool: "shell",
      status: "unknown",
      error: tier2Marker,
    });
    const observer = renderCard(activity({ actions: [closed] }), { showBot: true });
    expect(titleOf(observer.view)).toBe(t("chat.activity.thinking"));
    expect(observer.view.container.firstElementChild?.classList).not.toContain("activity--resumed");
    const voice = renderCard(activity({ actions: [closed] }), {
      jobline: true,
      voiceJobline: true,
    });
    expect(voice.view.container.firstElementChild?.classList).not.toContain("activity--resumed");
  });
});

describe("ActivityCard desktop app aggregation", () => {
  it("merges consecutive desktop-app actions with the same intent and opens at the first action", () => {
    const onOpenRun = vi.fn();
    const value = activity({
      actions: [
        toolAction({
          action: "a1",
          tool: "app_observe",
          computer: "c1",
          summary: "在现有登录会话中查找天眼日志窗口",
        }),
        toolAction({
          action: "a2",
          tool: "app_act",
          computer: "c1",
          summary: "在现有登录会话中查找天眼日志窗口",
        }),
        toolAction({
          action: "a3",
          tool: "app_windows",
          computer: "c1",
          summary: "在现有登录会话中查找天眼日志窗口",
        }),
      ],
    });
    const { view } = renderCard(value, { expanded: true, onOpenRun });
    const rows = flowRows(view);
    expect(rows).toHaveLength(1);
    expect(rows[0]?.dataset.action).toBe("a1");
    expect(rows[0]?.dataset.count).toBe("3");
    expect(rows[0]?.textContent).toContain(
      "Computer actions ×3 · 在现有登录会话中查找天眼日志窗口",
    );
    expect(rows[0]?.querySelector('use[href*="#i-pointer"]')).not.toBeNull();
    fireEvent.click(rows[0] as HTMLButtonElement);
    expect(onOpenRun).toHaveBeenCalledWith("r1", expect.any(HTMLElement), "a1");
  });

  it("names a single desktop-app row without ×1 and omits an absent intent", () => {
    const withIntent = renderCard(
      activity({
        actions: [toolAction({ action: "a1", tool: "app_act", summary: "整理日志" })],
      }),
      { expanded: true },
    );
    expect(flowRows(withIntent.view)).toHaveLength(1);
    expect(flowRows(withIntent.view)[0]?.textContent).toContain("Computer actions · 整理日志");
    expect(cardText(withIntent.view)).not.toContain("×1");

    const withoutIntent = renderCard(
      activity({
        actions: [toolAction({ action: "a2", tool: "app_act", summary: "click → type" })],
      }),
      { expanded: true },
    );
    expect(flowRows(withoutIntent.view)[0]?.textContent).toContain("Computer actions");
    expect(cardText(withoutIntent.view)).not.toContain("×1");
  });

  it("localizes the desktop-app aggregate row in Chinese", () => {
    useLocale("zh-CN");
    const merged = renderCard(
      activity({
        actions: [
          toolAction({ action: "a1", tool: "app_observe", summary: "整理日志" }),
          toolAction({ action: "a2", tool: "app_act", summary: "整理日志" }),
        ],
      }),
      { expanded: true },
    );
    expect(flowRows(merged.view)[0]?.textContent).toContain("操作电脑 ×2 · 整理日志");
    const bare = renderCard(
      activity({
        actions: [toolAction({ action: "b1", tool: "app_observe", summary: "Observe app" })],
      }),
      { expanded: true },
    );
    expect(flowRows(bare.view)[0]?.textContent).toContain("操作电脑");
    expect(flowRows(bare.view)[0]?.textContent).not.toContain("Observe app");
  });

  it("breaks the desktop-app group on a failed action and keeps the failure visible", () => {
    const value = activity({
      actions: [
        toolAction({ action: "a1", tool: "app_act", summary: "整理日志" }),
        toolAction({
          action: "a2",
          tool: "app_act",
          summary: "整理日志",
          status: "failed",
          error: "accessibility permission denied",
        }),
        toolAction({ action: "a3", tool: "app_act", summary: "整理日志" }),
      ],
    });
    const { view } = renderCard(value, { expanded: true });
    const rows = flowRows(view);
    expect(rows.map((row) => row.dataset.action)).toEqual(["a1", "a2", "a3"]);
    expect(rows.some((row) => row.dataset.count !== undefined)).toBe(false);
    expect(rows[1]?.classList).toContain("activity__row--failed");
    expect(rows[1]?.textContent).toContain("Computer actions · 整理日志");
    expect(cardText(view)).not.toContain("×2");
  });

  it("breaks the desktop-app group on a waiting or unknown action", () => {
    const value = activity({
      actions: [
        toolAction({ action: "a1", tool: "app_act", summary: "整理日志" }),
        toolAction({
          action: "a2",
          tool: "app_act",
          summary: "整理日志",
          status: "unknown",
        }),
        toolAction({ action: "a3", tool: "app_act", summary: "整理日志" }),
      ],
    });
    const { view } = renderCard(value, { expanded: true });
    const rows = flowRows(view);
    expect(rows.map((row) => row.dataset.action)).toEqual(["a1", "a2", "a3"]);
    expect(rows.some((row) => row.dataset.count !== undefined)).toBe(false);
  });

  it("breaks the desktop-app group when the Computer changes or a non-desktop tool intervenes", () => {
    const switched = renderCard(
      activity({
        actions: [
          toolAction({ action: "a1", tool: "app_act", computer: "c1", summary: "整理日志" }),
          toolAction({ action: "a2", tool: "app_act", computer: "c2", summary: "整理日志" }),
        ],
      }),
      { expanded: true },
    );
    expect(flowRows(switched.view)).toHaveLength(2);
    expect(flowRows(switched.view).some((row) => row.dataset.count !== undefined)).toBe(false);

    const intervened = renderCard(
      activity({
        actions: [
          toolAction({ action: "b1", tool: "app_act", summary: "整理日志" }),
          toolAction({ action: "b2", tool: "read_file", summary: "notes.md" }),
          toolAction({ action: "b3", tool: "app_act", summary: "整理日志" }),
        ],
      }),
      { expanded: true },
    );
    expect(flowRows(intervened.view).map((row) => row.dataset.action)).toEqual(["b1", "b2", "b3"]);
    expect(flowRows(intervened.view).some((row) => row.dataset.count !== undefined)).toBe(false);
  });

  it("merges desktop-app actions without an intent only by the same app or probe step", () => {
    // A bare app_act chain names no application, so two calls stay separate.
    const bareChains = renderCard(
      activity({
        actions: [
          toolAction({ action: "a1", tool: "app_act", summary: "click → type" }),
          toolAction({ action: "a2", tool: "app_act", summary: "click → type" }),
        ],
      }),
      { expanded: true },
    );
    const bareRows = flowRows(bareChains.view);
    expect(bareRows.map((row) => row.dataset.action)).toEqual(["a1", "a2"]);
    expect(bareRows.some((row) => row.dataset.count !== undefined)).toBe(false);

    // A resolved app-name prefix lets calls merge by app, even across
    // different action chains.
    const sameAppChain = renderCard(
      activity({
        actions: [
          toolAction({ action: "b1", tool: "app_act", summary: "Google Chrome · click → type" }),
          toolAction({ action: "b2", tool: "app_act", summary: "Google Chrome · click → type" }),
        ],
      }),
      { expanded: true },
    );
    expect(flowRows(sameAppChain.view)).toHaveLength(1);
    expect(flowRows(sameAppChain.view)[0]?.dataset.count).toBe("2");
    expect(flowRows(sameAppChain.view)[0]?.textContent).toContain("Computer actions ×2");

    const sameAppDifferentChain = renderCard(
      activity({
        actions: [
          toolAction({ action: "c1", tool: "app_act", summary: "Google Chrome · click → type" }),
          toolAction({ action: "c2", tool: "app_act", summary: "Google Chrome · type → key" }),
        ],
      }),
      { expanded: true },
    );
    expect(flowRows(sameAppDifferentChain.view)).toHaveLength(1);
    expect(flowRows(sameAppDifferentChain.view)[0]?.dataset.count).toBe("2");

    const differentApps = renderCard(
      activity({
        actions: [
          toolAction({ action: "d1", tool: "app_act", summary: "Google Chrome · click → type" }),
          toolAction({ action: "d2", tool: "app_act", summary: "Safari · click → type" }),
        ],
      }),
      { expanded: true },
    );
    expect(flowRows(differentApps.view)).toHaveLength(2);
    expect(flowRows(differentApps.view).some((row) => row.dataset.count !== undefined)).toBe(false);

    // Default probes of one tool merge; different tools stay apart.
    const defaultProbes = renderCard(
      activity({
        actions: [
          toolAction({ action: "e1", tool: "app_windows", summary: "List app windows" }),
          toolAction({ action: "e2", tool: "app_windows", summary: "List app windows" }),
          toolAction({ action: "e3", tool: "app_observe", summary: "Observe app" }),
          toolAction({ action: "e4", tool: "app_observe", summary: "Observe app" }),
        ],
      }),
      { expanded: true },
    );
    const probeRows = flowRows(defaultProbes.view);
    expect(probeRows).toHaveLength(2);
    expect(probeRows[0]?.dataset.count).toBe("2");
    expect(probeRows[1]?.dataset.count).toBe("2");

    const defaultActionProbes = renderCard(
      activity({
        actions: [
          toolAction({ action: "f1", tool: "app_act", summary: "App action" }),
          toolAction({ action: "f2", tool: "app_act" }),
        ],
      }),
      { expanded: true },
    );
    expect(flowRows(defaultActionProbes.view)).toHaveLength(1);
    expect(flowRows(defaultActionProbes.view)[0]?.dataset.count).toBe("2");

    const sameApp = renderCard(
      activity({
        actions: [
          toolAction({ action: "g1", tool: "app_observe", summary: "Google Chrome" }),
          toolAction({ action: "g2", tool: "app_observe", summary: "Google Chrome" }),
        ],
      }),
      { expanded: true },
    );
    expect(flowRows(sameApp.view)).toHaveLength(1);
    expect(flowRows(sameApp.view)[0]?.dataset.count).toBe("2");

    const different = renderCard(
      activity({
        actions: [
          toolAction({ action: "h1", tool: "app_act", summary: "click → type" }),
          toolAction({ action: "h2", tool: "app_act", summary: "click → key" }),
          toolAction({ action: "h3", tool: "app_observe", summary: "Google Chrome" }),
          toolAction({ action: "h4", tool: "app_observe", summary: "Safari" }),
        ],
      }),
      { expanded: true },
    );
    expect(flowRows(different.view)).toHaveLength(4);

    const differentIntents = renderCard(
      activity({
        actions: [
          toolAction({ action: "i1", tool: "app_act", summary: "整理日志" }),
          toolAction({ action: "i2", tool: "app_act", summary: "发送邮件" }),
        ],
      }),
      { expanded: true },
    );
    expect(flowRows(differentIntents.view)).toHaveLength(2);
  });

  it("merges a running tail after succeeded desktop-app actions and closes the group after it", () => {
    const value = activity({
      actions: [
        toolAction({ action: "a1", tool: "app_observe", summary: "整理日志", status: "succeeded" }),
        toolAction({ action: "a2", tool: "app_act", summary: "整理日志", status: "running" }),
        toolAction({ action: "a3", tool: "app_act", summary: "整理日志", status: "succeeded" }),
      ],
    });
    const { view } = renderCard(value, { expanded: true });
    const rows = flowRows(view);
    expect(rows).toHaveLength(2);
    expect(rows[0]?.dataset.count).toBe("2");
    expect(rows[0]?.dataset.status).toBe("running");
    expect(rows[0]?.classList).toContain("activity__row--running");
    expect(
      within(rows[0] as HTMLElement).getByRole("img", { name: t("chat.activity.running") }),
    ).toBeTruthy();
    expect(rows[1]?.dataset.action).toBe("a3");
  });

  it("starts a new group at an action that waited for an approval", () => {
    const desktop = renderCard(
      activity({
        actions: [
          toolAction({ action: "a1", tool: "app_act", summary: "整理日志", status: "succeeded" }),
          toolAction({
            action: "a2",
            tool: "app_act",
            summary: "整理日志",
            status: "succeeded",
            waited: true,
          }),
          toolAction({ action: "a3", tool: "app_act", summary: "整理日志", status: "succeeded" }),
        ],
      }),
      { expanded: true },
    );
    const rows = flowRows(desktop.view);
    expect(rows).toHaveLength(2);
    expect(rows[0]?.dataset.action).toBe("a1");
    expect(rows[0]?.dataset.count).toBeUndefined();
    expect(rows[1]?.dataset.action).toBe("a2");
    expect(rows[1]?.dataset.count).toBe("2");

    const waitedFirst = renderCard(
      activity({
        actions: [
          toolAction({
            action: "b1",
            tool: "app_observe",
            summary: "查看日志",
            status: "succeeded",
            waited: true,
          }),
          toolAction({ action: "b2", tool: "app_act", summary: "查看日志", status: "succeeded" }),
        ],
      }),
      { expanded: true },
    );
    expect(flowRows(waitedFirst.view)).toHaveLength(1);
    expect(flowRows(waitedFirst.view)[0]?.dataset.action).toBe("b1");
    expect(flowRows(waitedFirst.view)[0]?.dataset.count).toBe("2");

    const standard = renderCard(
      activity({
        actions: [
          toolAction({ action: "c1", tool: "read_file", summary: "a.md", status: "succeeded" }),
          toolAction({
            action: "c2",
            tool: "read_file",
            summary: "a.md",
            status: "succeeded",
            waited: true,
          }),
          toolAction({ action: "c3", tool: "read_file", summary: "a.md", status: "succeeded" }),
        ],
      }),
      { expanded: true },
    );
    const standardRows = flowRows(standard.view);
    expect(standardRows).toHaveLength(2);
    expect(standardRows[0]?.dataset.action).toBe("c1");
    expect(standardRows[0]?.dataset.count).toBeUndefined();
    expect(standardRows[1]?.dataset.action).toBe("c2");
    expect(standardRows[1]?.dataset.count).toBe("2");
  });

  it("hides legacy agent-desktop handles and named windows from action rows", () => {
    const value = activity({
      actions: [
        toolAction({ action: "a1", tool: "app_snapshot", summary: "window notes" }),
        toolAction({ action: "a2", tool: "app_click", summary: "@snap-1:e1" }),
        toolAction({ action: "a3", tool: "app_snapshot", summary: "app_snapshot: window w1" }),
        toolAction({ action: "a4", tool: "app_observe", summary: "window notes" }),
      ],
    });
    const { view } = renderCard(value, { expanded: true });
    const rows = flowRows(view);
    expect(rows).toHaveLength(4);
    expect(rows[0]?.textContent).toContain(toolDisplayName("app_snapshot"));
    expect(rows[1]?.textContent).toContain(toolDisplayName("app_click"));
    expect(rows[2]?.textContent).toContain(toolDisplayName("app_snapshot"));
    expect(rows[3]?.textContent).toContain("Computer actions");
    for (const leaked of ["window notes", "@snap-1:e1", "window w1", "@snap"]) {
      expect(cardText(view)).not.toContain(leaked);
    }

    const natural = renderCard(
      activity({
        actions: [
          toolAction({
            action: "b1",
            tool: "app_observe",
            summary: "Close the window settings",
          }),
        ],
      }),
      { expanded: true },
    );
    expect(flowRows(natural.view)[0]?.textContent).toContain("Close the window settings");
  });

  it("hides legacy secret-fill targets from action rows", () => {
    const value = activity({
      actions: [
        toolAction({
          action: "a1",
          tool: "app_type_secret",
          summary: 'type secret "bank" into @obs-1:e4',
        }),
        toolAction({
          action: "a2",
          tool: "app_type_secret",
          summary: 'type secret "bank" into @snap-1:e1',
        }),
        toolAction({
          action: "a3",
          tool: "app_type_secret",
          summary: 'type secret "bank" (password) into window notes',
        }),
      ],
    });
    const { view } = renderCard(value, { expanded: true });
    const rows = flowRows(view);
    expect(rows).toHaveLength(3);
    for (const row of rows) {
      expect(row.textContent).toContain(toolDisplayName("app_type_secret"));
    }
    for (const leaked of ["@obs-1:e4", "@snap-1:e1", "window notes"]) {
      expect(cardText(view)).not.toContain(leaked);
    }
  });
});

describe("ActivityCard plan states", () => {
  it("weakens a leftover doing entry once the Run is completed", () => {
    for (const locale of ["en-US", "zh-CN"] as const) {
      useLocale(locale);
      const completed = renderCard(
        activity({
          completed: true,
          plan: [
            { title: "Collect facts", state: "done" },
            { title: "Summarize", state: "doing" },
            { title: "Deliver", state: "pending" },
          ],
        }),
        { expanded: true },
      );
      expect(cardText(completed.view)).toContain(t("chat.activity.plan.stale"));
      expect(cardText(completed.view)).not.toContain(t("chat.activity.plan.doing"));
      expect(completed.view.container.querySelector(".activity__plan-entry--stale")).not.toBeNull();
      expect(completed.view.container.querySelector(".activity__plan-entry--doing")).toBeNull();
      expect(completed.view.container.querySelector(".activity__plan-entry--done")).not.toBeNull();
      expect(
        completed.view.container.querySelector(".activity__plan-entry--pending"),
      ).not.toBeNull();

      const working = renderCard(activity({ plan: [{ title: "Summarize", state: "doing" }] }), {
        expanded: true,
      });
      expect(cardText(working.view)).toContain(t("chat.activity.plan.doing"));
      expect(cardText(working.view)).not.toContain(t("chat.activity.plan.stale"));
      expect(working.view.container.querySelector(".activity__plan-entry--doing")).not.toBeNull();
      expect(working.view.container.querySelector(".activity__plan-entry--stale")).toBeNull();
    }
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

  it("keeps the Step log collapsed when a failure arrives while the reason and Models shortcut stay visible", () => {
    const [failed, setFailed] = createSignal(false);
    const [expanded, setExpanded] = createSignal(false);
    const onOpenSettingsModels = vi.fn();
    const view = render(() => (
      <ActivityCard
        activity={activity({
          error: "the provider rejected the model request",
          actions: [toolAction({ action: "a1", status: "failed" })],
        })}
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
    expect(expanded()).toBe(false);
    const reason = view.container.querySelector('[role="alert"]');
    expect(reason?.textContent).toBe(
      t("chat.activity.reason", { reason: "the provider rejected the model request" }),
    );
    const models = within(view.container).getByRole("button", {
      name: t("runDetails.openModels"),
    });
    fireEvent.click(models);
    expect(onOpenSettingsModels).toHaveBeenCalledTimes(1);
    const head = within(view.container).getByRole("button", { name: /Failed/ });
    expect(head.getAttribute("aria-expanded")).toBe("false");

    // Opening the disclosure still shows the complete panel on request.
    expect(view.container.querySelector(".activity__panel")).toBeNull();
    flush(() => fireEvent.click(head));
    expect(expanded()).toBe(true);
    expect(head.getAttribute("aria-expanded")).toBe("true");
    expect(view.container.querySelector(".activity__panel")).not.toBeNull();
    expect(view.container.querySelector(".activity__panel .activity__flow-item")).not.toBeNull();
  });

  it("shows an error-only failed Run's alert and recovery actions without an empty expand button", () => {
    const onContinue = vi.fn();
    const view = renderCard(activity({ error: "the provider rejected the model request" }), {
      failed: true,
      onContinue,
    });
    expect(view.view.container.querySelector('[role="alert"]')?.textContent).toBe(
      t("chat.activity.reason", { reason: "the provider rejected the model request" }),
    );
    const recovery = within(view.view.container).getByRole("button", {
      name: t("chat.activity.continue"),
    });
    fireEvent.click(recovery);
    expect(onContinue).toHaveBeenCalledTimes(1);
    expect(view.view.container.querySelector("button.activity__head")).toBeNull();
    expect(view.view.container.querySelector("[aria-expanded]")).toBeNull();
  });

  it("withholds the run-level failure reason while working, completed, or stopped after an intermediate tool error", () => {
    const failedTool = toolAction({
      action: "a1",
      tool: "read_file",
      status: "failed",
      summary: "config.toml",
      error: "cannot read config.toml: No such file or directory",
    });
    const succeededTool = toolAction({
      action: "a2",
      tool: "list_files",
      status: "succeeded",
      summary: ".",
      resultHint: "1 entry",
    });

    for (const variant of [
      { value: activity({ actions: [failedTool, succeededTool] }), props: {} },
      {
        value: activity({ actions: [failedTool, succeededTool], completed: true }),
        props: {},
      },
      { value: activity({ actions: [failedTool] }), props: { stopped: true } },
    ]) {
      const { view } = renderCard(variant.value, { expanded: true, ...variant.props });
      expect(view.container.querySelector(".activity__reason")).toBeNull();
      expect(view.container.querySelector('[role="alert"]')).toBeNull();
      expect(view.container.querySelector(".activity__row--failed")).not.toBeNull();
      view.unmount();
    }

    const failedRun = renderCard(activity({ actions: [failedTool] }), {
      failed: true,
      expanded: true,
    });
    expect(failedRun.view.container.querySelector('[role="alert"]')?.textContent).toBe(
      t("chat.activity.reason", {
        reason: "cannot read config.toml: No such file or directory",
      }),
    );
  });

  it("keeps a failure collapsed until the reader opens it, then respects a manual close", () => {
    const [expanded, setExpanded] = createSignal(false);
    const onExpandChange = vi.fn((open: boolean) => setExpanded(open));
    const view = render(() => (
      <ActivityCard
        activity={activity({
          error: "the provider rejected the model request",
          actions: [toolAction({ action: "a1", status: "failed" })],
        })}
        expanded={expanded()}
        onExpandChange={onExpandChange}
        botName="Scout"
        files={{}}
        failed={true}
        stopped={false}
      />
    ));
    flush();
    expect(onExpandChange).not.toHaveBeenCalled();
    expect(expanded()).toBe(false);
    const head = within(view.container).getByRole("button", { name: /Failed/ });
    expect(head.getAttribute("aria-expanded")).toBe("false");

    flush(() => fireEvent.click(head));
    expect(expanded()).toBe(true);
    expect(head.getAttribute("aria-expanded")).toBe("true");
    expect(onExpandChange).toHaveBeenLastCalledWith(true);

    // Closing returns to the collapsed state and stays there.
    flush(() => fireEvent.click(head));
    expect(expanded()).toBe(false);
    expect(onExpandChange).toHaveBeenLastCalledWith(false);
    expect(head.getAttribute("aria-expanded")).toBe("false");
  });

  it("does not claim another Bot's panel when the Group accordion moves", () => {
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
            actions: [toolAction({ action: "a1", status: "failed" })],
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
    expect(failedExpand).not.toHaveBeenCalled();
    expect(active()).toBeNull();

    // The reader or the Group accordion opens A, then moves to B.
    setActive("run-A");
    flush();
    expect(view.container.querySelector('[data-run="run-A"] .activity__panel')).not.toBeNull();

    setActive("run-B");
    flush();
    expect(active()).toBe("run-B");
    expect(failedExpand).not.toHaveBeenCalled();
    expect(view.container.querySelector('[data-run="run-A"] .activity__panel')).toBeNull();
    expect(view.container.querySelector('[data-run="run-B"] .activity__panel')).not.toBeNull();
  });

  it("stays closed when a new failure follows a healthy phase until the reader opens it", () => {
    const [failed, setFailed] = createSignal(true);
    const [expanded, setExpanded] = createSignal(false);
    const onExpandChange = vi.fn((open: boolean) => setExpanded(open));
    const view = render(() => (
      <ActivityCard
        activity={activity({
          error: "the provider rejected the model request",
          actions: [toolAction({ action: "a1", status: "failed" })],
        })}
        expanded={expanded()}
        onExpandChange={onExpandChange}
        botName="Scout"
        files={{}}
        failed={failed()}
        stopped={false}
      />
    ));
    flush();
    expect(onExpandChange).not.toHaveBeenCalled();
    expect(expanded()).toBe(false);

    setFailed(false);
    flush();
    expect(onExpandChange).not.toHaveBeenCalled();

    setFailed(true);
    flush();
    expect(onExpandChange).not.toHaveBeenCalled();
    expect(expanded()).toBe(false);
    const head = within(view.container).getByRole("button", { name: /Failed/ });
    expect(head.getAttribute("aria-expanded")).toBe("false");

    flush(() => fireEvent.click(head));
    expect(expanded()).toBe(true);
    expect(head.getAttribute("aria-expanded")).toBe("true");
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
    expect(readOnly.view.container.querySelectorAll("button.activity__row-btn")).toHaveLength(0);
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
    expect(working.view.container.querySelectorAll("button.activity__row-btn")).toHaveLength(0);
    expect(working.view.container.querySelectorAll("button")).toHaveLength(0);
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
      expanded: true,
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

describe("ActivityCard failure codes", () => {
  it("shortens the live jobline to a Run-details entry only during voice", () => {
    const running = activity({
      plan: [{ title: "Summarize", state: "doing" }],
    });
    const idle = renderCard(running, { jobline: true });
    expect(titleOf(idle.view)).not.toBe(t("runDetails.viewProcess"));
    const voice = renderCard(running, { jobline: true, voiceJobline: true });
    expect(titleOf(voice.view)).toBe(t("runDetails.viewProcess"));
    const voiceTitle = voice.view.container.querySelector<HTMLElement>(".activity__title");
    expect(voiceTitle?.getAttribute("title")).toBeNull();
    vi.useFakeTimers();
    try {
      fireEvent.mouseEnter(voiceTitle as HTMLElement);
      vi.advanceTimersByTime(400);
      flush();
      expect(document.querySelector('[role="tooltip"]')?.textContent).toBe(titleOf(idle.view));
      fireEvent.mouseLeave(voiceTitle as HTMLElement);
      flush();
    } finally {
      vi.useRealTimers();
    }

    // A finished or stopped row keeps its own outcome rather than becoming a
    // generic details entry.
    const stopped = renderCard(running, { jobline: true, voiceJobline: true, stopped: true });
    expect(titleOf(stopped.view)).toBe(
      `${t("chat.activity.stopped.title")} · ${t("chat.activity.stopped.kept")}`,
    );
  });

  it("explains a coded failure in the reader's language", () => {
    useLocale("zh-CN");
    const raw = "the Provider rejected the credential (HTTP 401): invalid API key";
    const { view } = renderCard(activity({ error: raw, errorCode: "auth_failed" }), {
      failed: true,
      expanded: true,
    });
    const reason = view.container.querySelector(".activity__reason")?.textContent;
    expect(reason).toBe(t("chat.activity.reason", { reason: t("chat.failure.auth_failed") }));
    expect(reason).not.toContain("HTTP 401");
  });

  it("distinguishes wall-clock timeouts from action limits without confusing them with usage quotas", () => {
    useLocale("zh-CN");
    const wallClock =
      "I stopped this run at its next safe point because it reached its wall-clock limit: 3731.533s elapsed (limit: 3600s).";
    const { view } = renderCard(activity({ error: wallClock, errorCode: "budget_exceeded" }), {
      failed: true,
      expanded: true,
    });
    const reason = within(view.container).getByRole("alert").textContent ?? "";
    expect(reason).toContain("1 小时");
    expect(reason).not.toContain("使用上限");
    expect(reason).not.toContain("wall-clock");
  });

  it("keeps a truncated reply's generated text and shows the continue hint", () => {
    useLocale("zh-CN");
    const { view } = renderCard(
      activity({
        error: "I could not answer: the Provider cut the reply at its output limit",
        errorCode: "truncated",
      }),
      { failed: true, expanded: true, hasReply: true },
    );
    expect(view.container.querySelector(".activity__reason")?.textContent).toBe(
      t("chat.activity.reason", { reason: t("chat.failure.truncated.partial") }),
    );
    expect(t("chat.failure.truncated.partial")).toBe(
      "内容较长，先发到这里；点「接着写」补完后面的内容。",
    );
  });

  it("recognizes a historical truncated failure and names no kept text when there is none", () => {
    useLocale("zh-CN");
    const { view } = renderCard(
      activity({ error: "I could not answer: the Provider cut the reply at its output limit" }),
      { failed: true, expanded: true },
    );
    expect(view.container.querySelector(".activity__reason")?.textContent).toBe(
      t("chat.activity.reason", { reason: t("chat.failure.truncated") }),
    );
  });

  it("converges a repeated transient failure to the gentle copy and Retry label", () => {
    useLocale("zh-CN");
    const onContinue = vi.fn();
    const { view } = renderCard(
      activity({ error: "The Model returned an empty reply.", errorCode: "empty_reply" }),
      { failed: true, expanded: true, onContinue, repeatedFailure: true },
    );
    expect(within(view.container).getByRole("alert").textContent).toBe(
      t("chat.activity.reason", { reason: t("chat.failure.repeated") }),
    );
    const retry = view.getByRole("button", { name: t("chat.failure.retry") });
    flush(() => fireEvent.click(retry));
    expect(onContinue).toHaveBeenCalledTimes(1);
    expect(view.queryByRole("button", { name: t("chat.activity.continue") })).toBeNull();
  });

  it("labels the default recovery action by failure class", () => {
    useLocale("zh-CN");
    const empty = renderCard(
      activity({ error: "The Model returned an empty reply.", errorCode: "empty_reply" }),
      { failed: true, expanded: true, onContinue: vi.fn() },
    );
    expect(empty.view.getByRole("button", { name: t("chat.failure.retry") })).toBeTruthy();
    expect(empty.view.queryByRole("button", { name: t("chat.activity.continue") })).toBeNull();
    empty.view.unmount();

    const custom = renderCard(
      activity({ error: "The Model returned an empty reply.", errorCode: "empty_reply" }),
      { failed: true, expanded: true, onContinue: vi.fn(), continueLabel: "Retry now" },
    );
    expect(custom.view.getByRole("button", { name: "Retry now" })).toBeTruthy();
  });

  it("explains exhausted Deployment credit to an Owner without sending them to a Space Admin", () => {
    const raw =
      "I could not answer: this Space's Deployment hosted Model credit is exhausted ($1.00 / $2.00); ask your Deployment Operator for more credit or switch to a Space or Personal Model";
    const { view } = renderCard(activity({ error: raw, errorCode: "quota_exceeded" }), {
      failed: true,
      expanded: true,
      viewerIsAdmin: true,
      billingSupportUrl: "https://example.com/credits",
    });
    const reason = view.container.querySelector(".activity__reason")?.textContent ?? "";
    expect(reason).toBe(
      t("chat.activity.reason", { reason: t("chat.failure.quota.deployment_credit_admin") }),
    );
    expect(reason).not.toContain("Space Admin");
    const link = view.container.querySelector<HTMLAnchorElement>(".activity a");
    expect(link?.textContent).toBe("Request more credits");
    expect(link?.getAttribute("href")).toBe("https://example.com/credits");
    expect(link?.getAttribute("target")).toBe("_blank");
  });

  it("guides a Member to Console Credits and offers the Operator support link", () => {
    const raw =
      "I could not answer: your Account credits are exhausted (1,000 / 2,000 credits); check Credits in Console or switch to a Space or Personal Model";
    const { view } = renderCard(activity({ error: raw, errorCode: "quota_exceeded" }), {
      failed: true,
      expanded: true,
      viewerIsAdmin: false,
      billingSupportUrl: "https://example.com/credits",
    });
    const reason = view.container.querySelector(".activity__reason")?.textContent ?? "";
    expect(reason).toBe(
      t("chat.activity.reason", { reason: t("chat.failure.quota.deployment_credit_member") }),
    );
    expect(reason).toContain("Account Credits");
    const link = view.container.querySelector<HTMLAnchorElement>(".activity a");
    expect(link?.textContent).toBe("Request more credits");
    expect(link?.getAttribute("href")).toBe("https://example.com/credits");
  });

  it("reassures a Hosted Computer owner that its working-directory files are kept", () => {
    const raw =
      "this Space's Deployment Hosted Compute credit is exhausted ($1.00 / $2.00); ask your Deployment Operator for more credit or run the Bot on a Local Computer";
    const { view } = renderCard(activity({ error: raw }), {
      failed: true,
      expanded: true,
      viewerIsAdmin: true,
      billingSupportUrl: "https://example.com/credits",
    });
    const reason = view.container.querySelector(".activity__reason")?.textContent ?? "";
    expect(reason).toBe(
      t("chat.activity.reason", { reason: t("chat.failure.quota.compute_credit_admin") }),
    );
    expect(reason).toContain("working directory");
    expect(view.container.querySelector(".activity a")).toBeTruthy();
  });

  it("names another owner's spending limit without calling it the reader's own", () => {
    const raw =
      "this Bot's Hosted Computer has reached its owner's monthly Space spending limit; ask the Computer's owner or a Space Admin";
    const { view } = renderCard(activity({ error: raw }), {
      failed: true,
      expanded: true,
      viewerIsAdmin: false,
    });
    const reason = view.container.querySelector(".activity__reason")?.textContent ?? "";
    expect(reason).toBe(
      t("chat.activity.reason", {
        reason: t("chat.failure.quota.compute_owner_limit_member"),
      }),
    );
    expect(reason).toContain("owner's monthly Space spending limit");
    expect(reason).not.toContain("Your monthly");
    expect(view.container.querySelector(".activity a")).toBeNull();
  });

  it("explains suspended hosted compute and labels the support link as contacting the Operator", () => {
    const raw =
      "this Space's Deployment Hosted Compute access is suspended by the Operator; ask your Deployment Operator or run the Bot on a Local Computer";
    const { view } = renderCard(activity({ error: raw }), {
      failed: true,
      expanded: true,
      viewerIsAdmin: true,
      billingSupportUrl: "https://example.com/credits",
    });
    const reason = view.container.querySelector(".activity__reason")?.textContent ?? "";
    expect(reason).toBe(
      t("chat.activity.reason", {
        reason: t("chat.failure.quota.compute_suspended_admin"),
      }),
    );
    expect(reason).not.toContain("credit is used up");
    const link = view.container.querySelector<HTMLAnchorElement>(".activity a");
    expect(link?.textContent).toBe("Contact Operator");
    expect(link?.getAttribute("href")).toBe("https://example.com/credits");
  });

  it("offers a Continue shortcut on failed Runs except when this local Computer is offline", async () => {
    useLocale("zh-CN");
    let resolveContinue: (() => void) | undefined;
    const onContinue = vi.fn(
      () =>
        new Promise<void>((resolve) => {
          resolveContinue = resolve;
        }),
    );
    const { view } = renderCard(
      activity({
        error: "I could not answer: the Provider cut the reply at its output limit",
        errorCode: "truncated",
      }),
      { failed: true, expanded: true, onContinue },
    );
    const button = view.getByRole("button", { name: "接着写" }) as HTMLButtonElement;
    flush(() => fireEvent.click(button));
    expect(button.disabled).toBe(true);
    // A second rapid click while the first continue send is in flight is ignored.
    flush(() => fireEvent.click(button));
    expect(onContinue).toHaveBeenCalledTimes(1);
    resolveContinue?.();
    await Promise.resolve();
    await Promise.resolve();
    expect(button.disabled).toBe(false);

    const offline = renderCard(
      activity({
        error: "Computer mac is offline, so nothing can run there now.",
      }),
      {
        failed: true,
        expanded: true,
        onContinue,
        homeComputer: "p1",
        thisComputerOffline: true,
        thisComputerId: "p1",
      },
    );
    expect(offline.view.queryByRole("button", { name: "接着写" })).toBeNull();
  });
});

describe("ActivityCard web activity", () => {
  it("folds a web search action's safe sources behind Sources", () => {
    const { view } = renderCard(
      activity({
        actions: [
          toolAction({
            tool: "web_search",
            summary: "weather in Lisbon",
            resultHint: "2 sources",
            sources: [
              { title: "Lisbon weather", url: "https://weather.example/lisbon", snippet: "Sunny" },
              { title: "Plain page", url: "http://plain.example/page" },
              { title: "Script", url: "javascript:alert(1)" },
            ],
          }),
        ],
      }),
      { expanded: true },
    );
    const row = view.container.querySelector<HTMLElement>('[data-action="a1"]');
    expect(row?.textContent).toContain("Web search · weather in Lisbon");
    expect(row?.textContent).toContain("2 sources");
    const fold = view.container.querySelector<HTMLElement>(".activity__sources");
    expect(fold).toBeTruthy();
    fireEvent.click(fold?.querySelector("summary") as HTMLElement);
    const links = Array.from(
      view.container.querySelectorAll<HTMLAnchorElement>(".activity__sources a"),
    );
    expect(links).toHaveLength(1);
    expect(links[0]?.getAttribute("href")).toBe("https://weather.example/lisbon");
    expect(links[0]?.getAttribute("target")).toBe("_blank");
    expect(links[0]?.getAttribute("rel")).toBe("noopener noreferrer");
    expect(fold?.textContent).toContain("Plain page");
    expect(fold?.textContent).not.toContain("Script");
  });

  it("shows native web activities before their step's actions without duplicating", () => {
    const { view } = renderCard(
      activity({
        actions: [
          toolAction({
            action: "a1",
            step: 1,
            tool: "web_fetch",
            summary: "https://example.com/page",
          }),
          toolAction({ action: "a2", step: 2, tool: "read_file", summary: "notes.md" }),
        ],
        webActivities: [
          {
            step: 1,
            activities: [
              {
                kind: "search",
                queries: ["lisbon weather"],
                sources: [{ title: "Lisbon", url: "https://example.com/lisbon" }],
              },
            ],
          },
          {
            step: 2,
            activities: [{ kind: "fetch", url: "https://example.com/page" }],
          },
        ],
      }),
      { expanded: true },
    );
    const rows = Array.from(
      view.container.querySelectorAll<HTMLElement>(
        ".activity__flow [data-web-activity], .activity__flow [data-action]",
      ),
    );
    expect(
      rows.map((entry) =>
        entry.dataset.webActivity
          ? `web:${entry.dataset.webActivity}`
          : `action:${entry.dataset.action}`,
      ),
    ).toEqual(["web:search", "action:a1", "web:fetch", "action:a2"]);
    expect(rows[0]?.textContent).toContain("Web search · lisbon weather");
    expect(rows[0]?.textContent).toContain("1 source");
    const fold = view.container.querySelector<HTMLElement>(".activity__sources");
    fireEvent.click(fold?.querySelector("summary") as HTMLElement);
    expect(fold?.querySelector("a")?.getAttribute("href")).toBe("https://example.com/lisbon");
  });
});

describe("ActivityCard queued Hosted Computer wake", () => {
  const waking = () => t("chat.activity.waking", { computer: "Default Computer" });
  const queued = () => t("chat.activity.queued", { computer: "Default Computer" });
  const leave = () => t("chat.activity.queuedHint.leave");
  const separator = () => t("chat.activity.queuedHint.separator");
  const useLocalLink = (computer: string) =>
    t("chat.activity.queuedHint.useLocal.link", { computer });
  const useLocal = (computer: string) =>
    `${t("chat.activity.queuedHint.useLocal.before")}${useLocalLink(computer)}${t("chat.activity.queuedHint.useLocal.after")}`;
  const addLocal = () =>
    `${t("chat.activity.queuedHint.addLocal.before")}${t("chat.activity.queuedHint.addLocal.link")}${t("chat.activity.queuedHint.addLocal.after")}`;
  const liveHint = (next: string) => `${leave()}${separator()}${next}`;

  it("keeps the waking phrase for five seconds, then names the queue and adds its quiet hint", () => {
    vi.useFakeTimers();
    const { view } = renderCard(queuedActivity(), {
      computers: [queuedComputer(), localComputer()],
      homeComputer: "p5",
      viewerId: "u1",
      botOwner: "u1",
      onOpenBotComputerSettings: vi.fn(),
      onOpenComputers: vi.fn(),
    });
    expect(titleOf(view)).toBe(waking());
    expect(view.container.querySelector(".activity__queue-hint")).toBeNull();

    vi.advanceTimersByTime(4999);
    flush();
    expect(titleOf(view)).toBe(waking());
    expect(view.container.querySelector(".activity__queue-hint")).toBeNull();

    vi.advanceTimersByTime(1);
    flush();
    expect(titleOf(view)).toBe(queued());
    const hint = view.container.querySelector<HTMLElement>(".activity__queue-hint");
    expect(hint?.dataset.queueHint).toBe("useLocal");
    expect(hint?.textContent).toBe(liveHint(useLocal("Studio Laptop")));
    // The hint states that chatting can continue; it never sends the reader away
    // or promises a separate notification.
    expect(hint?.textContent).not.toMatch(/\bleave\b|notify/i);
    // The hint is static text, not a banner, dialog, or toast.
    expect(view.container.querySelector('[role="dialog"], [role="alert"]')).toBeNull();
  });

  it("opens the Bot's Computer settings without ending the Run or its queue entry", () => {
    vi.useFakeTimers();
    const onOpenBotComputerSettings = vi.fn();
    const onOpenComputers = vi.fn();
    const onContinue = vi.fn();
    const onOpenRun = vi.fn();
    const onOpenPlan = vi.fn();
    const { view } = renderCard(queuedActivity(), {
      computers: [queuedComputer(), localComputer()],
      homeComputer: "p5",
      viewerId: "u1",
      botOwner: "u1",
      onOpenBotComputerSettings,
      onOpenComputers,
      onContinue,
      onOpenRun,
      onOpenPlan,
    });
    vi.advanceTimersByTime(5000);
    flush();
    const link = view.container.querySelector<HTMLButtonElement>(".queue-hint__link");
    expect(link?.textContent).toBe(useLocalLink("Studio Laptop"));
    fireEvent.click(link as HTMLButtonElement);
    expect(onOpenBotComputerSettings).toHaveBeenCalledTimes(1);
    expect(onOpenBotComputerSettings).toHaveBeenCalledWith("b1");
    expect(onOpenComputers).not.toHaveBeenCalled();
    expect(onContinue).not.toHaveBeenCalled();
    expect(onOpenRun).not.toHaveBeenCalled();
    expect(onOpenPlan).not.toHaveBeenCalled();
    // Opening the Bot's settings left the Run working and the queue state untouched.
    expect(view.container.querySelector(".activity--working")).not.toBeNull();
    expect(view.container.querySelector(".activity--stopped")).toBeNull();
    expect(titleOf(view)).toBe(queued());
  });

  it("takes the Bot from the caller when the activity itself names none", () => {
    vi.useFakeTimers();
    const onOpenBotComputerSettings = vi.fn();
    const { view } = renderCard(activity({ ...queuedActivity(), bot: null }), {
      computers: [queuedComputer(), localComputer()],
      homeComputer: "p5",
      viewerId: "u1",
      botOwner: "u1",
      botId: "b9",
      onOpenBotComputerSettings,
    });
    vi.advanceTimersByTime(5000);
    flush();
    fireEvent.click(view.container.querySelector(".queue-hint__link") as HTMLButtonElement);
    expect(onOpenBotComputerSettings).toHaveBeenCalledWith("b9");
  });

  it("keeps the Local Computer switch on a phone when the owner has one online", () => {
    vi.useFakeTimers();
    withNarrowViewport(() => {
      const { view } = renderCard(queuedActivity(), {
        computers: [queuedComputer(), localComputer()],
        homeComputer: "p5",
        viewerId: "u1",
        botOwner: "u1",
        onOpenBotComputerSettings: vi.fn(),
      });
      vi.advanceTimersByTime(5000);
      flush();
      const hint = view.container.querySelector<HTMLElement>(".activity__queue-hint");
      expect(hint?.dataset.queueHint).toBe("useLocal");
      expect(view.container.querySelector(".queue-hint__link")?.textContent).toBe(
        useLocalLink("Studio Laptop"),
      );
    });
  });

  it("offers a desktop owner to add a Local Computer when none is usable", () => {
    vi.useFakeTimers();
    const onOpenBotComputerSettings = vi.fn();
    const onOpenComputers = vi.fn();
    const { view } = renderCard(queuedActivity(), {
      computers: [
        queuedComputer(),
        localComputer({ id: "offline", name: "Offline Mac", online: false }),
        localComputer({ id: "other", name: "Other Mac", owner: "u2" }),
        localComputer({
          id: "stale",
          name: "Needs Update",
          update_status: "update_required",
        }),
        localComputer({
          id: "behind",
          name: "Behind Its Space",
          update_status: "space_outdated",
        }),
        localComputer({ id: "unpaired", name: "Unpaired Mac", paired: false }),
      ],
      homeComputer: "p5",
      viewerId: "u1",
      botOwner: "u1",
      onOpenBotComputerSettings,
      onOpenComputers,
    });
    vi.advanceTimersByTime(5000);
    flush();
    const hint = view.container.querySelector<HTMLElement>(".activity__queue-hint");
    expect(hint?.dataset.queueHint).toBe("addLocal");
    expect(hint?.textContent).toBe(liveHint(addLocal()));
    const link = view.container.querySelector<HTMLButtonElement>(".queue-hint__link");
    expect(link?.textContent).toBe(t("chat.activity.queuedHint.addLocal.link"));
    fireEvent.click(link as HTMLButtonElement);
    expect(onOpenComputers).toHaveBeenCalledTimes(1);
    expect(onOpenBotComputerSettings).not.toHaveBeenCalled();
  });

  it("names the Local Computer with the same display name every other surface uses", () => {
    vi.useFakeTimers();
    const computers = [
      queuedComputer(),
      localComputer({ id: "l1", name: "Studio" }),
      localComputer({ id: "l2", name: "Studio" }),
    ];
    const expected = computerDisplayName(computers[1] as Computer, computers);
    expect(expected).not.toBe("Studio");
    const { view } = renderCard(queuedActivity(), {
      computers,
      homeComputer: "p5",
      viewerId: "u1",
      botOwner: "u1",
      onOpenBotComputerSettings: vi.fn(),
    });
    vi.advanceTimersByTime(5000);
    flush();
    expect(view.container.querySelector(".queue-hint__link")?.textContent).toBe(
      useLocalLink(expected),
    );
  });

  it("keeps the hint to the leave sentence on a phone with no online Local Computer", () => {
    vi.useFakeTimers();
    withNarrowViewport(() => {
      const onOpenComputers = vi.fn();
      const { view } = renderCard(queuedActivity(), {
        computers: [queuedComputer()],
        homeComputer: "p5",
        viewerId: "u1",
        botOwner: "u1",
        onOpenComputers,
      });
      vi.advanceTimersByTime(5000);
      flush();
      const hint = view.container.querySelector<HTMLElement>(".activity__queue-hint");
      expect(hint?.dataset.queueHint).toBe("leave");
      expect(hint?.textContent).toBe(leave());
      expect(view.container.querySelector(".queue-hint__link")).toBeNull();
      expect(onOpenComputers).not.toHaveBeenCalled();
    });
  });

  it("shows only the leave sentence to someone other than the Bot's owner", () => {
    vi.useFakeTimers();
    const onOpenBotComputerSettings = vi.fn();
    const onOpenComputers = vi.fn();
    const { view } = renderCard(queuedActivity(), {
      computers: [
        queuedComputer(),
        localComputer(),
        localComputer({ id: "u2-local", name: "Grace's Mac", owner: "u2" }),
      ],
      homeComputer: "p5",
      viewerId: "u2",
      botOwner: "u1",
      onOpenBotComputerSettings,
      onOpenComputers,
    });
    vi.advanceTimersByTime(5000);
    flush();
    const hint = view.container.querySelector<HTMLElement>(".activity__queue-hint");
    expect(hint?.dataset.queueHint).toBe("leave");
    expect(hint?.textContent).toBe(leave());
    expect(view.container.querySelector(".queue-hint__link")).toBeNull();
  });

  it("falls back to the leave sentence when the settings action is unavailable", () => {
    vi.useFakeTimers();
    const withLocal = renderCard(queuedActivity(), {
      computers: [queuedComputer(), localComputer()],
      homeComputer: "p5",
      viewerId: "u1",
      botOwner: "u1",
    });
    vi.advanceTimersByTime(5000);
    flush();
    expect(
      withLocal.view.container.querySelector<HTMLElement>(".activity__queue-hint")?.textContent,
    ).toBe(leave());
    expect(withLocal.view.container.querySelector(".queue-hint__link")).toBeNull();
    withLocal.view.unmount();

    const desktop = renderCard(queuedActivity(), {
      computers: [queuedComputer()],
      homeComputer: "p5",
      viewerId: "u1",
      botOwner: "u1",
    });
    vi.advanceTimersByTime(5000);
    flush();
    expect(
      desktop.view.container.querySelector<HTMLElement>(".activity__queue-hint")?.textContent,
    ).toBe(leave());
    expect(desktop.view.container.querySelector(".queue-hint__link")).toBeNull();
  });

  it("writes the queued hint as one calm Chinese sentence around its link", () => {
    useLocale("zh-CN");
    vi.useFakeTimers();
    const { view } = renderCard(queuedActivity(), {
      computers: [queuedComputer()],
      homeComputer: "p5",
      viewerId: "u1",
      botOwner: "u1",
      onOpenComputers: vi.fn(),
    });
    vi.advanceTimersByTime(5000);
    flush();
    expect(titleOf(view)).toBe("正在排队唤醒 Default Computer…");
    const hint = view.container.querySelector<HTMLElement>(".activity__queue-hint");
    // Chinese joins the two sentences with no separator, so the hint reads as
    // one calm line around its link.
    expect(hint?.textContent).toBe(liveHint(addLocal()));
    expect(hint?.textContent).not.toMatch(/可以先离开|离开|通知/);
    expect(view.container.querySelector(".queue-hint__link")?.textContent).toBe(
      t("chat.activity.queuedHint.addLocal.link"),
    );
  });

  it("clears the wait on leaving the queue or stopping, and restarts for another target", () => {
    vi.useFakeTimers();
    const [computers, setComputers] = createSignal<Computer[]>([queuedComputer()]);
    const [value, setValue] = createSignal(queuedActivity());
    const [stopped, setStopped] = createSignal(false);
    const view = render(() => (
      <ActivityCard
        activity={value()}
        expanded={false}
        onExpandChange={() => {}}
        botName="Scout"
        files={{}}
        failed={false}
        stopped={stopped()}
        computers={computers()}
        homeComputer="p5"
        viewerId="u1"
        botOwner="u1"
      />
    ));
    flush();
    // The slot opened before five seconds: the timer is cancelled.
    setComputers([{ ...queuedComputer(), queued: false }]);
    flush();
    vi.advanceTimersByTime(5000);
    flush();
    expect(titleOf(view)).toBe(waking());
    expect(view.container.querySelector(".activity__queue-hint")).toBeNull();

    // It queues again and settles, then the owner stops the Run.
    setComputers([queuedComputer()]);
    flush();
    vi.advanceTimersByTime(5000);
    flush();
    expect(titleOf(view)).toBe(queued());
    expect(view.container.querySelector(".activity__queue-hint")).not.toBeNull();
    setStopped(true);
    flush();
    expect(titleOf(view)).toBe(
      `${t("chat.activity.stopped.title")} · ${t("chat.activity.stopped.kept")}`,
    );
    expect(view.container.querySelector(".activity__queue-hint")).toBeNull();

    // Another queued target starts its own fresh five-second wait.
    setStopped(false);
    setComputers([queuedComputer({ id: "p6", name: "Team Computer" })]);
    setValue(queuedActivity("p6"));
    flush();
    expect(titleOf(view)).toBe(t("chat.activity.waking", { computer: "Team Computer" }));
    vi.advanceTimersByTime(4999);
    flush();
    expect(titleOf(view)).toBe(t("chat.activity.waking", { computer: "Team Computer" }));
    vi.advanceTimersByTime(1);
    flush();
    expect(titleOf(view)).toBe(t("chat.activity.queued", { computer: "Team Computer" }));
  });

  it("clears its queue timer when the card unmounts", () => {
    vi.useFakeTimers();
    const { view } = renderCard(queuedActivity(), {
      computers: [queuedComputer()],
      homeComputer: "p5",
      viewerId: "u1",
      botOwner: "u1",
    });
    expect(vi.getTimerCount()).toBeGreaterThan(0);
    view.unmount();
    expect(vi.getTimerCount()).toBe(0);
  });
});

describe("ActivityCard queue-exhausted failure", () => {
  const QUEUE_BUSY = "the Hosted Computer is busy and could not start right now";
  const leave = () => t("chat.activity.queuedHint.leave");
  const useLocalLink = (computer: string) =>
    t("chat.activity.queuedHint.useLocal.link", { computer });
  const useLocal = (computer: string) =>
    `${t("chat.activity.queuedHint.useLocal.before")}${useLocalLink(computer)}${t("chat.activity.queuedHint.useLocal.after")}`;
  const addLocal = () =>
    `${t("chat.activity.queuedHint.addLocal.before")}${t("chat.activity.queuedHint.addLocal.link")}${t("chat.activity.queuedHint.addLocal.after")}`;

  it("words the busy failure for the reader and offers Continue plus only the Local Computer switch", () => {
    const onContinue = vi.fn();
    const onOpenBotComputerSettings = vi.fn();
    const onOpenComputers = vi.fn();
    const { view } = renderCard(activity({ error: QUEUE_BUSY }), {
      failed: true,
      expanded: true,
      viewerId: "u1",
      botOwner: "u1",
      homeComputer: "p5",
      computers: [localComputer()],
      onContinue,
      onOpenBotComputerSettings,
      onOpenComputers,
    });
    expect(view.container.querySelector(".activity__reason")?.textContent).toBe(
      t("chat.activity.reason", { reason: t("chat.activity.queueExhausted") }),
    );
    expect(titleOf(view)).toBe(t("chat.failed"));
    expect(cardText(view)).not.toContain(QUEUE_BUSY);
    expect(cardText(view)).not.toContain(t("chat.activity.queued"));

    const continueButton = view.getByRole("button", { name: t("chat.activity.continue") });
    fireEvent.click(continueButton);
    expect(onContinue).toHaveBeenCalledTimes(1);

    const hint = view.container.querySelector<HTMLElement>(".activity__queue-hint");
    expect(hint?.dataset.queueHint).toBe("useLocal");
    expect(hint?.textContent).toBe(useLocal("Studio Laptop"));
    // A failed Run never shows the live continuation sentence.
    expect(hint?.textContent).not.toContain(leave());
    const link = view.container.querySelector<HTMLButtonElement>(".queue-hint__link");
    expect(link?.textContent).toBe(useLocalLink("Studio Laptop"));
    fireEvent.click(link as HTMLButtonElement);
    expect(onOpenBotComputerSettings).toHaveBeenCalledTimes(1);
    expect(onOpenBotComputerSettings).toHaveBeenCalledWith("b1");
    expect(onOpenComputers).not.toHaveBeenCalled();
    // Clicking the hint never retries or ends the failed Run.
    expect(onContinue).toHaveBeenCalledTimes(1);
  });

  it("offers adding a Local Computer on desktop and hides the hint from a phone or non-owner", () => {
    const onOpenComputers = vi.fn();
    const desktop = renderCard(activity({ error: QUEUE_BUSY }), {
      failed: true,
      expanded: true,
      viewerId: "u1",
      botOwner: "u1",
      homeComputer: "p5",
      onOpenComputers,
    });
    const desktopHint = desktop.view.container.querySelector<HTMLElement>(".activity__queue-hint");
    expect(desktopHint?.dataset.queueHint).toBe("addLocal");
    expect(desktopHint?.textContent).toBe(addLocal());
    expect(desktopHint?.textContent).not.toContain(leave());
    fireEvent.click(desktop.view.container.querySelector(".queue-hint__link") as HTMLButtonElement);
    expect(onOpenComputers).toHaveBeenCalledTimes(1);
    desktop.view.unmount();

    withNarrowViewport(() => {
      const phone = renderCard(activity({ error: QUEUE_BUSY }), {
        failed: true,
        expanded: true,
        viewerId: "u1",
        botOwner: "u1",
        homeComputer: "p5",
        onOpenComputers: vi.fn(),
      });
      expect(phone.view.container.querySelector(".activity__queue-hint")).toBeNull();
    });

    const other = renderCard(activity({ error: QUEUE_BUSY }), {
      failed: true,
      expanded: true,
      viewerId: "u2",
      botOwner: "u1",
      homeComputer: "p5",
      computers: [localComputer()],
      onOpenBotComputerSettings: vi.fn(),
      onOpenComputers: vi.fn(),
    });
    expect(other.view.container.querySelector(".activity__queue-hint")).toBeNull();
  });

  it("shows no hint on a failed Run when the reader has no usable next step", () => {
    // An online Local Computer without a callback to change the Bot's Computer.
    const withoutBotComputer = renderCard(activity({ error: QUEUE_BUSY }), {
      failed: true,
      expanded: true,
      viewerId: "u1",
      botOwner: "u1",
      homeComputer: "p5",
      computers: [localComputer()],
      onOpenComputers: vi.fn(),
    });
    expect(withoutBotComputer.view.container.querySelector(".activity__queue-hint")).toBeNull();

    // Desktop with no online Local Computer and no add flow to offer.
    const withoutAdd = renderCard(activity({ error: QUEUE_BUSY }), {
      failed: true,
      expanded: true,
      viewerId: "u1",
      botOwner: "u1",
      homeComputer: "p5",
    });
    expect(withoutAdd.view.container.querySelector(".activity__queue-hint")).toBeNull();

    // A phone with no online Local Computer never offers the add flow or the live
    // continuation sentence.
    withNarrowViewport(() => {
      const phone = renderCard(activity({ error: QUEUE_BUSY }), {
        failed: true,
        expanded: true,
        viewerId: "u1",
        botOwner: "u1",
        homeComputer: "p5",
        onOpenComputers: vi.fn(),
      });
      expect(phone.view.container.querySelector(".activity__queue-hint")).toBeNull();
    });
  });

  it("keeps other failures and near-miss sentences on their ordinary reason", () => {
    const nearMiss = renderCard(activity({ error: "the Hosted Computer is busy" }), {
      failed: true,
      expanded: true,
      viewerId: "u1",
      botOwner: "u1",
      homeComputer: "p5",
      computers: [localComputer()],
      onOpenBotComputerSettings: vi.fn(),
    });
    expect(nearMiss.view.container.querySelector(".activity__reason")?.textContent).toBe(
      t("chat.activity.reason", { reason: "the Hosted Computer is busy" }),
    );
    expect(nearMiss.view.container.querySelector(".activity__queue-hint")).toBeNull();

    const other = renderCard(activity({ error: "the shell exited with code 1" }), {
      failed: true,
      expanded: true,
      viewerId: "u1",
      botOwner: "u1",
      onOpenComputers: vi.fn(),
    });
    expect(other.view.container.querySelector(".activity__reason")?.textContent).toBe(
      t("chat.activity.reason", { reason: "the shell exited with code 1" }),
    );
    expect(other.view.container.querySelector(".activity__queue-hint")).toBeNull();
  });
});
