import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  Card,
  ResolvedEntity,
  TaskStatusEntryHydration,
  TaskStatusHydration,
} from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { timeOfDay } from "@/shared/lib/format";
import { EntityRefProvider, type EntityRefResolver } from "@/shared/ui/Markdown";
import MessageCardRenderer from "./MessageCardRenderer";
import TaskDetailCard from "./TaskDetailCard";
import TaskListCard from "./TaskListCard";
import TaskRefCard from "./TaskRefCard";

const TASK = "0190a5b0-0000-7000-8000-000000000001";
const TASK2 = "0190a5b0-0000-7000-8000-000000000002";
const TASK3 = "0190a5b0-0000-7000-8000-000000000003";
const TASK4 = "0190a5b0-0000-7000-8000-000000000004";
const TASK5 = "0190a5b0-0000-7000-8000-000000000005";
const TASK6 = "0190a5b0-0000-7000-8000-000000000006";
const TASK7 = "0190a5b0-0000-7000-8000-000000000007";
const GROUP = "0190a5b0-0000-7000-8000-000000000008";
const GROUP2 = "0190a5b0-0000-7000-8000-000000000009";
const THREAD = "0190a5b0-0000-7000-8000-00000000000a";
const THREAD2 = "0190a5b0-0000-7000-8000-00000000000b";
const BOT = "0190a5b0-0000-7000-8000-00000000000c";
const BOT2 = "0190a5b0-0000-7000-8000-00000000000d";
const PAGE = "0190a5b0-0000-7000-8000-00000000000e";

function card(kind: string, input: unknown): Card {
  return { kind, input } as unknown as Card;
}

function entry(overrides: Partial<TaskStatusEntryHydration> = {}): TaskStatusEntryHydration {
  return {
    kind: "task",
    task: TASK,
    group: GROUP,
    thread: THREAD,
    title: "Ship login",
    group_name: "Launch",
    group_bot_count: 2,
    state: "in_progress",
    activity: "idle",
    ...overrides,
  };
}

function listCard(overrides: Record<string, unknown> = {}): Card {
  return card("task_list", {
    title: "Release train",
    items: [
      {
        kind: "task",
        task: TASK,
        group: GROUP,
        thread: THREAD,
        title: "Ship login",
        state: "in_progress",
      },
      {
        kind: "thread",
        group: GROUP2,
        thread: THREAD2,
        title: "Check the docs",
      },
    ],
    preserve_order: false,
    ...overrides,
  });
}

function detailCard(overrides: Record<string, unknown> = {}): Card {
  return card("task_detail", {
    task: TASK,
    group: GROUP,
    thread: THREAD,
    state: "in_progress",
    completed: [{ text: "Wrote the migration" }, { text: "Updated the settings page" }],
    next_steps: [
      { owner: "bot", text: "Run the test suite" },
      { owner: "user", text: "Approve the release" },
    ],
    ...overrides,
  });
}

afterEach(() => {
  cleanup();
  setLocale("en-US");
});

describe("TaskRefCard", () => {
  it("is one whole-card button that forwards the wait pointer and hydrates live values", async () => {
    const onOpen = vi.fn(async (..._args: unknown[]) => null);
    const wait = { id: "wait-1", kind: "approval" as const, summary: "Approve restart" };
    const view = render(() => (
      <TaskRefCard
        card={card("task_ref", {
          task: TASK,
          group: GROUP,
          thread: THREAD,
          title: "Snapshot title",
          state: "draft",
        })}
        hydration={entry({ title: "Live title", state: "blocked", active_wait: wait })}
        currentChatBotId={BOT}
        onOpen={onOpen}
      />
    ));
    const buttons = view.getAllByRole("button");
    expect(buttons).toHaveLength(1);
    const button = buttons[0]!;
    expect(button.getAttribute("aria-label")).toBe(
      t("taskStatus.aria.openTask", { title: "Live title" }),
    );
    expect(button.textContent).toContain("Live title");
    expect(button.textContent).toContain(t("taskStatus.state.needsYou"));
    expect(button.textContent).toContain("Launch");
    expect(button.textContent).toContain("Approve restart");
    expect(button.className).not.toContain("badge");
    expect(button.textContent).not.toContain("Open");
    flush(() => fireEvent.click(button));
    await waitFor(() => expect(onOpen).toHaveBeenCalledTimes(1));
    expect(onOpen.mock.calls[0]?.[0]).toEqual({
      task: TASK,
      group: GROUP,
      thread: THREAD,
      title: "Live title",
      state: "blocked",
    });
    expect(onOpen.mock.calls[0]?.[1]).toEqual(wait);
  });

  it("hides group and assignee where the surrounding conversation owns them", () => {
    const view = render(() => (
      <TaskRefCard
        card={card("task_ref", {
          task: TASK,
          group: GROUP,
          thread: THREAD,
          title: "Ship login",
          state: "in_progress",
        })}
        hydration={entry({ assignee_id: BOT, assignee_name: "Ada", group_bot_count: 1 })}
        currentChatBotId={BOT}
        inSameGroup
      />
    ));
    expect(view.container.textContent).not.toContain("Launch");
    expect(view.container.textContent).not.toContain("Ada");
  });

  it("shows the weak archived marker on an archived terminal Task", () => {
    const view = render(() => (
      <TaskRefCard
        card={card("task_ref", {
          task: TASK,
          group: GROUP,
          thread: THREAD,
          title: "Ship login",
          state: "completed",
        })}
        hydration={entry({ state: "completed", archived: true })}
      />
    ));
    expect(view.container.textContent).toContain(`· ${t("taskStatus.archived")}`);
    const active = render(() => (
      <TaskRefCard
        card={card("task_ref", {
          task: TASK2,
          group: GROUP,
          thread: THREAD2,
          title: "Ship logout",
          state: "completed",
        })}
        hydration={entry({ task: TASK2, thread: THREAD2, state: "completed" })}
      />
    ));
    expect(active.container.textContent).not.toContain(t("taskStatus.archived"));
  });

  it("shows an in-place unavailable notice when opening fails", async () => {
    const onOpen = vi.fn(async () => {
      throw new Error("denied");
    });
    const view = render(() => (
      <TaskRefCard
        card={card("task_ref", {
          task: TASK,
          group: GROUP,
          thread: THREAD,
          title: "Ship login",
          state: "blocked",
        })}
        onOpen={onOpen}
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button")));
    await waitFor(() =>
      expect(view.getByRole("status").textContent).toBe(t("taskStatus.unavailable")),
    );
  });
});

describe("TaskListCard", () => {
  it("renders nothing for a hidden list and prunes unreadable hydration entries", () => {
    const hidden = render(() => (
      <TaskListCard card={listCard()} hydration={{ items: [], hidden: true }} />
    ));
    expect(hidden.container.textContent).toBe("");
    cleanup();

    const view = render(() => (
      <TaskListCard
        card={listCard()}
        hydration={{
          items: [entry({ task: TASK, title: "Ship login" })],
          hidden: false,
        }}
      />
    ));
    expect(view.getAllByRole("button")).toHaveLength(1);
    expect(view.getByText("Ship login")).toBeTruthy();
    expect(view.queryByText("Check the docs")).toBeNull();
    cleanup();

    const empty = render(() => (
      <TaskListCard card={listCard({ title: "Empty", items: [] })} hydration={null} />
    ));
    expect(empty.container.textContent).toBe("");
  });

  it("orders urgent rows first, keeps one button per row, and folds long lists with aria wiring", () => {
    const items = [TASK, TASK2, TASK3, TASK4, TASK5, TASK6, TASK7].map((task, index) => ({
      kind: "task" as const,
      task,
      group: GROUP,
      thread: THREAD,
      title: `Task ${index + 1}`,
      state: "in_progress" as const,
    }));
    const hydration: TaskStatusHydration = {
      hidden: false,
      items: items.map((item, index) =>
        entry({
          task: item.task,
          title: item.title,
          state: index === 6 ? "blocked" : "in_progress",
          activity: "idle",
          group_bot_count: 1,
        }),
      ),
    };
    const view = render(() => (
      <TaskListCard
        card={listCard({ title: "Plan", items, preserve_order: false })}
        hydration={hydration}
      />
    ));
    expect(view.getByRole("heading", { level: 2, name: "Plan" })).toBeTruthy();
    expect(view.container.querySelectorAll("li")).toHaveLength(4);
    // Blocked row sorts to the top; the other three keep their original order.
    const rows = view.container.querySelectorAll("li button");
    expect(rows[0]?.textContent).toContain("Task 7");
    expect(rows[1]?.textContent).toContain("Task 1");
    const fold = view.getByRole("button", { name: t("taskStatus.fold.showMore", { count: 3 }) });
    expect(fold.getAttribute("aria-expanded")).toBe("false");
    expect(fold.getAttribute("aria-controls")).toBeTruthy();
    expect(view.getAllByRole("button")).toHaveLength(5);
    flush(() => fireEvent.click(fold));
    expect(view.container.querySelectorAll("li")).toHaveLength(7);
    expect(
      view
        .getByRole("button", { name: t("taskStatus.fold.showLess") })
        .getAttribute("aria-expanded"),
    ).toBe("true");
  });

  it("shows the truncated footer only when total_count exceeds visible items", async () => {
    const onViewAll = vi.fn(async () => null);
    const sameGroup = render(() => (
      <TaskListCard
        card={listCard({
          items: [
            {
              kind: "task",
              task: TASK,
              group: GROUP,
              thread: THREAD,
              title: "Ship login",
              state: "in_progress",
            },
          ],
          total_count: 9,
        })}
        hydration={{ items: [entry({ group_name: "Launch" })], hidden: false }}
        onViewAll={onViewAll}
      />
    ));
    const footer = sameGroup.getByRole("button", {
      name: t("taskStatus.footer.viewGroupBoard", { group: "Launch" }),
    });
    flush(() => fireEvent.click(footer));
    await waitFor(() => expect(onViewAll).toHaveBeenCalledTimes(1));
    cleanup();

    const crossGroup = render(() => (
      <TaskListCard
        card={listCard({ total_count: 9 })}
        hydration={{
          hidden: false,
          items: [
            entry({ task: TASK, group_name: "Launch" }),
            entry({
              kind: "thread",
              task: undefined,
              thread: THREAD2,
              group: GROUP2,
              group_name: "Design",
            }),
          ],
        }}
      />
    ));
    expect(
      crossGroup.getByRole("button", { name: t("taskStatus.footer.viewAllTasks") }),
    ).toBeTruthy();
    expect(crossGroup.container.textContent).toContain("Launch");
    expect(crossGroup.container.textContent).toContain("Design");
  });

  it("passes the pruned visible items to the footer navigation so label and target agree", async () => {
    const onViewAll = vi.fn(async (_input: unknown) => null);
    const view = render(() => (
      <TaskListCard
        card={listCard({ total_count: 9 })}
        hydration={{
          hidden: false,
          items: [entry({ task: TASK, group: GROUP, group_name: "Launch" })],
        }}
        onViewAll={onViewAll}
      />
    ));
    const footer = view.getByRole("button", {
      name: t("taskStatus.footer.viewGroupBoard", { group: "Launch" }),
    });
    flush(() => fireEvent.click(footer));
    await waitFor(() => expect(onViewAll).toHaveBeenCalledTimes(1));
    const passed = onViewAll.mock.calls[0]?.[0] as { items: unknown[] };
    expect(passed.items).toHaveLength(1);
  });

  it("gates task notes on live state, hides terminal assignees, and forwards wait pointers", async () => {
    const onOpen = vi.fn(async (..._args: unknown[]) => null);
    const wait = { id: "wait-2", kind: "question" as const, summary: "Pick a release date" };
    const view = render(() => (
      <TaskListCard
        card={listCard({
          items: [
            {
              kind: "task",
              task: TASK,
              group: GROUP,
              thread: THREAD,
              title: "Ship login",
              state: "in_progress",
              note: "Old note",
              note_state: "in_progress",
            },
            {
              kind: "task",
              task: TASK2,
              group: GROUP,
              thread: THREAD,
              title: "Write docs",
              state: "completed",
              note: "Done note",
              note_state: "in_progress",
            },
          ],
        })}
        hydration={{
          hidden: false,
          items: [
            entry({
              task: TASK,
              state: "in_progress",
              activity: "idle",
              active_wait: wait,
              assignee_id: BOT,
              assignee_name: "Ada",
            }),
            entry({
              task: TASK2,
              title: "Write docs",
              state: "completed",
              assignee_id: BOT,
              assignee_name: "Ada",
            }),
          ],
        }}
        onOpen={onOpen}
      />
    ));
    expect(view.container.textContent).toContain("Pick a release date");
    expect(view.container.textContent).not.toContain("Old note");
    expect(view.container.textContent).not.toContain("Done note");
    expect(view.container.textContent).not.toContain("Ada");
    const row = view.getAllByRole("button")[0]!;
    flush(() => fireEvent.click(row));
    await waitFor(() => expect(onOpen).toHaveBeenCalledTimes(1));
    expect(onOpen.mock.calls[0]?.[1]).toEqual(wait);
  });

  it("sorts an active summon first and marks archived terminal rows", () => {
    const view = render(() => (
      <TaskListCard
        card={listCard({
          items: [
            {
              kind: "task",
              task: TASK,
              group: GROUP,
              thread: THREAD,
              title: "Ship login",
              state: "completed",
            },
            {
              kind: "task",
              task: TASK2,
              group: GROUP,
              thread: THREAD2,
              title: "Ship logout",
              state: "in_progress",
            },
          ],
        })}
        hydration={{
          hidden: false,
          items: [
            entry({ task: TASK, state: "completed", archived: true }),
            entry({
              task: TASK2,
              thread: THREAD2,
              title: "Ship logout",
              state: "in_progress",
              activity: "idle",
              has_active_summon: true,
            }),
          ],
        }}
      />
    ));
    const rows = view.container.querySelectorAll("li button");
    expect(rows[0]?.textContent).toContain("Ship logout");
    expect(rows[0]?.textContent).toContain(t("taskStatus.state.needsYou"));
    expect(rows[1]?.textContent).toContain(`· ${t("taskStatus.archived")}`);
  });
});

describe("TaskDetailCard", () => {
  it("renders the failure first, folds completed facts, and shrinks on live completion", () => {
    const [hydration, setHydration] = createSignal<TaskStatusHydration | null>({
      hidden: false,
      items: [
        entry({
          state: "blocked",
          state_reason: "Waiting for approval",
          active_wait: { id: "w", kind: "approval", summary: "Approve restart" },
        }),
      ],
    });
    const blockedCard = detailCard({
      state: "in_progress",
      completed: [
        { text: "Fact one" },
        { text: "Fact two" },
        { text: "Fact three" },
        { text: "Fact four" },
        { text: "Fact five" },
      ],
      next_steps: [
        { owner: "user", text: "Approve the release" },
        { owner: "bot", text: "Run the test suite" },
      ],
    });
    const view = render(() => (
      <TaskDetailCard card={blockedCard} hydration={hydration()?.items[0] ?? null} />
    ));
    expect(view.getByRole("heading", { level: 2 }).textContent).toBe(
      t("taskStatus.state.needsYou"),
    );
    expect(view.getByRole("heading", { level: 2 }).getAttribute("aria-live")).toBe("polite");
    expect(view.getByText("Approve the release")).toBeTruthy();
    expect(view.queryByText("Run the test suite")).toBeNull();
    expect(view.getByText(t("taskStatus.detail.completed"))).toBeTruthy();
    expect(view.container.querySelectorAll("li")).toHaveLength(4);
    const article = view.container.querySelector("article");
    const firstFact = view.container.querySelector("li");
    const fold = view.getByRole("button", {
      name: t("taskStatus.fold.showMore", { count: 2 }),
    });
    const list = view.container.querySelector("ul");
    expect(fold.getAttribute("aria-controls")).toBe(list?.id);
    flush(() => fireEvent.click(fold));
    expect(view.container.querySelectorAll("li")).toHaveLength(6);

    flush(() => setHydration({ hidden: false, items: [entry({ state: "completed" })] }));
    expect(view.container.querySelector("article")).toBe(article);
    expect(view.container.querySelector("li")).toBe(firstFact);
    expect(view.getByRole("heading", { level: 2 }).textContent).toBe(
      t("taskStatus.state.completed"),
    );
    expect(view.getAllByText(t("taskStatus.state.completed"))).toHaveLength(1);
    expect(view.queryByText("Approve the release")).toBeNull();
    expect(view.queryByText(t("taskStatus.detail.nextSteps"))).toBeNull();
    expect(view.container.querySelectorAll("li")).toHaveLength(5);
  });

  it("shows a failure reason with live state_reason fallback before completed facts", () => {
    const view = render(() => (
      <TaskDetailCard
        card={detailCard({
          state: "in_progress",
          completed: [{ text: "Fact one" }, { text: "Fact two" }],
          next_steps: [{ owner: "bot", text: "Run tests" }],
        })}
        hydration={entry({ state: "failed", state_reason: "Tests failed live" })}
      />
    ));
    expect(view.getByRole("heading", { level: 2 }).textContent).toBe(t("taskStatus.state.failed"));
    const failure = view.getByText("Tests failed live");
    const completed = view.getByText("Fact one");
    expect(
      failure.compareDocumentPosition(completed) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    const next = view.getByText("Run tests");
    expect(next.compareDocumentPosition(completed) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it("opens external links safely and routes internal entity links through the provider", async () => {
    const opened: ResolvedEntity[] = [];
    const lookup = vi.fn((id: string, kind = "page" as const) => ({
      status: "resolved" as const,
      entity: { id, kind, title: "Acceptance", navigable: true },
    }));
    const resolver: EntityRefResolver = { lookup, open: (entity) => opened.push(entity) };
    const view = render(() => (
      <EntityRefProvider value={resolver}>
        <TaskDetailCard
          card={detailCard({
            completed: [
              {
                text: "Updated the page",
                link: { label: "验收页", url: "https://example.com/acceptance" },
              },
              {
                text: "Saved the source",
                link: { label: "源码", url: `neha:page/${PAGE}` },
              },
            ],
            next_steps: [],
          })}
        />
      </EntityRefProvider>
    ));
    const external = view.getByRole("link", { name: /验收页/ });
    expect(external.getAttribute("href")).toBe("https://example.com/acceptance");
    expect(external.getAttribute("target")).toBe("_blank");
    expect(external.getAttribute("rel")).toBe("noopener noreferrer");
    const internal = await waitFor(() => view.getByRole("button", { name: /源码/ }));
    flush(() => fireEvent.click(internal));
    await waitFor(() => expect(opened).toHaveLength(1));
    expect(opened[0]).toMatchObject({ id: PAGE, kind: "page" });
    expect(view.container.textContent).not.toContain(PAGE);
    expect(view.container.textContent).not.toContain("neha:");
  });

  it("keeps an unresolved internal link as a plain static row without a handler", () => {
    const resolver: EntityRefResolver = {
      lookup: () => ({ status: "missing" }),
      open: vi.fn(),
    };
    const view = render(() => (
      <EntityRefProvider value={resolver}>
        <TaskDetailCard
          card={detailCard({
            completed: [
              {
                text: "Saved the source",
                link: { label: "源码", url: `neha:page/${PAGE}` },
              },
              { text: "Fact two" },
            ],
            next_steps: [],
          })}
        />
      </EntityRefProvider>
    ));
    expect(view.queryByRole("link")).toBeNull();
    expect(view.queryByRole("button")).toBeNull();
    expect(view.getByText("源码")).toBeTruthy();
    expect(view.getByText("源码").className).toContain("tsc-evidence--plain");
    expect(view.getByText("源码").querySelector("svg")).toBeNull();
  });

  it("renders a non-navigable internal entity link as quiet static text", () => {
    const resolver: EntityRefResolver = {
      lookup: (id, kind = "page" as const) => ({
        status: "resolved" as const,
        entity: { id, kind, title: "Group-only page", navigable: false },
      }),
      open: vi.fn(),
    };
    const view = render(() => (
      <EntityRefProvider value={resolver}>
        <TaskDetailCard
          card={detailCard({
            completed: [
              {
                text: "Saved the source",
                link: { label: "源码", url: `neha:page/${PAGE}` },
              },
              { text: "Fact two" },
            ],
            next_steps: [],
          })}
        />
      </EntityRefProvider>
    ));
    expect(view.queryByRole("link")).toBeNull();
    expect(view.queryByRole("button")).toBeNull();
    expect(view.getByText("源码").className).toContain("tsc-evidence--plain");
    expect(view.getByText("源码").querySelector("svg")).toBeNull();
  });
});

describe("MessageCardRenderer task status wiring", () => {
  it("passes hydration to list and detail cards and omits hidden lists", () => {
    const view = render(() => (
      <MessageCardRenderer
        card={listCard()}
        files={{}}
        messageId="m1"
        taskStatus={{ hidden: false, items: [entry({ title: "Hydrated title" })] }}
      />
    ));
    expect(view.getByText("Hydrated title")).toBeTruthy();
    expect(view.queryByText("Check the docs")).toBeNull();
    cleanup();

    const hidden = render(() => (
      <MessageCardRenderer
        card={listCard()}
        files={{}}
        messageId="m2"
        taskStatus={{ hidden: true, items: [] }}
      />
    ));
    expect(hidden.container.textContent).toBe("");
    cleanup();

    const detail = render(() => (
      <MessageCardRenderer
        card={detailCard()}
        files={{}}
        messageId="m3"
        taskStatus={{ hidden: false, items: [entry({ state: "completed" })] }}
      />
    ));
    expect(detail.getByRole("heading", { level: 2 }).textContent).toBe(
      t("taskStatus.state.completed"),
    );
  });
});

describe("TaskStatusCard narrow-container CSS", () => {
  it("stacks evidence below the body in narrow containers", () => {
    const css = readFileSync(resolve("src/widgets/answer-cards/ui/TaskStatusCard.css"), "utf8");
    expect(css).toContain("@container task-status (max-width: 440px)");
    expect(css).toMatch(
      /@container task-status \(max-width: 440px\)[\s\S]*?\.task-status-card__fact\s*\{[^}]*grid-template-columns:\s*14px minmax\(0,\s*1fr\)/,
    );
    expect(css).toMatch(
      /@container task-status \(max-width: 440px\)[\s\S]*?\.task-status-card__failure\s*\{[^}]*grid-template-columns:\s*minmax\(0,\s*1fr\)/,
    );
    expect(css).toMatch(/\.task-status-card__fact\s*>\s*\.tsc-evidence[\s\S]*?grid-column:\s*2/);
  });
});

describe("TaskListCard summary_bar", () => {
  const summaryTaskId = (n: number) =>
    `0190a5b0-0000-7000-8000-${n.toString(16).padStart(12, "0")}`;
  const summaryItem = (n: number, overrides: Record<string, unknown> = {}) => ({
    kind: "task" as const,
    task: summaryTaskId(n),
    group: n <= 10 ? GROUP : GROUP2,
    thread: THREAD,
    title: n === 1 ? "Build mobile preview" : `Task ${n}`,
    state: "in_progress" as const,
    ...overrides,
  });
  const summaryEntry = (n: number, overrides: Partial<TaskStatusEntryHydration> = {}) =>
    entry({
      task: summaryTaskId(n),
      group: n <= 10 ? GROUP : GROUP2,
      thread: THREAD,
      title: n === 1 ? "Build mobile preview" : `Task ${n}`,
      group_name: n <= 10 ? "Launch" : "Design",
      ...overrides,
    });
  function summaryCard(items: unknown[], overrides: Record<string, unknown> = {}): Card {
    return card("task_list", {
      title: "Daily summary",
      items,
      preserve_order: false,
      summary_bar: true,
      ...overrides,
    });
  }
  function summaryRows() {
    const items: unknown[] = [
      summaryItem(1, { state: "in_progress" }),
      summaryItem(2, { state: "blocked" }),
      summaryItem(3, { state: "failed" }),
      summaryItem(4, { state: "in_progress" }),
      summaryItem(5, { state: "in_progress" }),
      summaryItem(6, { state: "in_progress" }),
      {
        kind: "thread" as const,
        group: GROUP,
        thread: THREAD2,
        title: "Thread 7",
      },
      summaryItem(8, { state: "in_progress" }),
      summaryItem(9, { state: "waiting" }),
      summaryItem(10, { state: "ready" }),
      summaryItem(11, { state: "ready" }),
      summaryItem(12, { state: "draft" }),
      summaryItem(13, { state: "draft" }),
      ...Array.from({ length: 7 }, (_, index) => summaryItem(14 + index, { state: "completed" })),
    ];
    const recent = new Date(Date.now() - 20 * 60_000).toISOString();
    const completedAt = new Date().toISOString();
    const entries: TaskStatusEntryHydration[] = [
      summaryEntry(1, {
        state: "in_progress",
        activity: "waiting",
        active_wait: { id: "wait-1", kind: "approval", summary: "Allow preview build" },
      }),
      summaryEntry(2, { state: "blocked" }),
      summaryEntry(3, { state: "failed", state_reason: "Focus test failed" }),
      summaryEntry(4, { state: "in_progress", activity: "running" }),
      summaryEntry(5, { state: "in_progress", activity: "idle" }),
      summaryEntry(6, { state: "in_progress", activity: "idle", last_activity: recent }),
      entry({
        kind: "thread",
        task: undefined,
        group: GROUP,
        thread: THREAD2,
        title: "Thread 7",
        group_name: "Launch",
        group_bot_count: 1,
        state: undefined,
        activity: "idle",
        no_replies_yet: true,
        last_activity: recent,
      }),
      summaryEntry(8, { state: "in_progress", activity: "idle" }),
      summaryEntry(9, {
        state: "waiting",
        waiting_on_title: "Build",
        waiting_on_count: 2,
      }),
      summaryEntry(10, { state: "ready" }),
      summaryEntry(11, { state: "ready" }),
      summaryEntry(12, { state: "draft" }),
      summaryEntry(13, { state: "draft" }),
      ...Array.from({ length: 7 }, (_, index) =>
        summaryEntry(14 + index, {
          state: "completed",
          ...(index === 0 ? { last_activity: completedAt } : {}),
        }),
      ),
    ];
    return { items, entries, completedAt };
  }

  it("renders the scope, non-zero buckets, overview range, and bucket switching", async () => {
    setLocale("zh-CN");
    const { items, entries, completedAt } = summaryRows();
    const onOpen = vi.fn(async (..._args: unknown[]) => null);
    const onViewAll = vi.fn(async (_input: unknown) => null);
    const messageAt = "2027-01-01T09:00:00+08:00";
    const view = render(() => (
      <TaskListCard
        card={summaryCard(items, { total_count: 47 })}
        hydration={{ hidden: false, items: entries }}
        messageAt={messageAt}
        canOpenWaitInPlace={(wait) => wait.id === "wait-1" && wait.kind === "approval"}
        onOpen={onOpen}
        onViewAll={onViewAll}
      />
    ));
    expect(
      view.getByText(`2 个群 · 本卡 20 项 · ${timeOfDay(messageAt)} 发出，状态实时`),
    ).toBeTruthy();
    expect(view.queryByText("没有等你处理的事，也没有失败")).toBeNull();
    const strip = view.getByRole("group", { name: "按状态查看" });
    const buckets = within(strip).getAllByRole("button");
    expect(buckets.map((bucket) => bucket.dataset.bucket)).toEqual([
      "needs_you",
      "failed",
      "in_progress",
      "backlog",
      "completed",
    ]);
    expect(buckets.map((bucket) => bucket.getAttribute("aria-label"))).toEqual([
      "等你处理 2",
      "失败 1",
      "进行中 5",
      "待开始 3",
      "已完成 7",
    ]);
    expect(buckets.every((bucket) => bucket.getAttribute("aria-pressed") === "false")).toBe(true);
    expect(view.getByText("概览 5 / 15 项")).toBeTruthy();
    expect(view.getByText("2 项草稿另列在「待开始」")).toBeTruthy();
    expect(view.container.querySelectorAll("[data-task-status]")).toHaveLength(5);
    expect(view.queryByText("草稿 · 不计入待开始")).toBeNull();
    const rows = [...view.container.querySelectorAll<HTMLButtonElement>("[data-task-status]")];
    expect(rows[0]?.textContent).toContain("Build mobile preview");
    expect(rows[0]?.textContent).toContain("等你处理");
    expect(rows[0]?.textContent).toContain("Allow preview build");
    expect(rows[0]?.textContent).toContain("去处理");
    expect(rows[0]?.textContent).toContain("Launch");
    expect(rows[0]?.getAttribute("aria-haspopup")).toBe("dialog");
    expect(rows[1]?.textContent).not.toContain("去处理");
    expect(rows[1]?.getAttribute("aria-haspopup")).toBeNull();
    const describedBy = rows[0]?.getAttribute("aria-describedby")?.split(" ") ?? [];
    expect(describedBy.length).toBeGreaterThanOrEqual(2);
    for (const id of describedBy) expect(view.container.querySelector(`#${id}`)).toBeTruthy();
    flush(() => fireEvent.click(rows[0]!));
    await waitFor(() => expect(onOpen).toHaveBeenCalledTimes(1));
    expect(onOpen.mock.calls[0]?.[1]).toEqual({
      id: "wait-1",
      kind: "approval",
      summary: "Allow preview build",
    });

    // Selecting a bucket replaces the rows, keeps the truncation footer, and
    // exposes the back control; choosing it again returns to the overview.
    const completed = view.getByRole("button", { name: "已完成 7" });
    flush(() => fireEvent.click(completed));
    expect(completed.getAttribute("aria-pressed")).toBe("true");
    expect(view.getByText("已完成 7 项 · 仅统计本卡")).toBeTruthy();
    expect(view.container.querySelectorAll("[data-task-status]")).toHaveLength(7);
    expect(view.queryByText("草稿 · 不计入待开始")).toBeNull();
    const completedRow = [
      ...view.container.querySelectorAll<HTMLButtonElement>("[data-task-status]"),
    ].find((row) => row.textContent?.includes("Task 14"));
    expect(completedRow?.querySelector("time")?.textContent).toBe(`今天 ${timeOfDay(completedAt)}`);
    expect(view.getByRole("button", { name: "全部，返回概览" })).toBeTruthy();
    expect(view.getByText("本卡显示 20 项，看板共 47 项")).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "全部，返回概览" })));
    await Promise.resolve();
    expect(view.getByText("概览 5 / 15 项")).toBeTruthy();
    expect(document.activeElement).toBe(completed);

    // The backlog bucket shows its rows first and drafts in a labelled section.
    const backlog = view.getByRole("button", { name: "待开始 3" });
    flush(() => fireEvent.click(backlog));
    expect(view.getByText("待开始 3 项 · 仅统计本卡")).toBeTruthy();
    expect(view.getByText("草稿 · 不计入待开始")).toBeTruthy();
    expect(view.container.querySelectorAll("[data-task-status]")).toHaveLength(5);
    const draftRows = [
      ...view.container.querySelectorAll<HTMLButtonElement>("[data-task-status]"),
    ].filter((row) => row.textContent?.includes("Task 12") || row.textContent?.includes("Task 13"));
    expect(draftRows).toHaveLength(2);
    expect(draftRows.every((row) => row.textContent?.includes("草稿"))).toBe(true);
    flush(() => fireEvent.click(backlog));
    expect(view.getByText("概览 5 / 15 项")).toBeTruthy();

    // Folding reveals the remaining overview rows; the truncation footer stays.
    flush(() => fireEvent.click(view.getByRole("button", { name: "展开其余 10 项" })));
    expect(view.container.querySelectorAll("[data-task-status]")).toHaveLength(15);
    expect(view.getByRole("button", { name: "收起" })).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "收起" })));
    expect(view.container.querySelectorAll("[data-task-status]")).toHaveLength(5);
    const exit = view.getByRole("button", { name: /本卡显示 20 项，看板共 47 项/ });
    expect(exit.textContent).toContain("查看全部");
    flush(() => fireEvent.click(exit));
    await waitFor(() => expect(onViewAll).toHaveBeenCalledTimes(1));
    const passed = onViewAll.mock.calls[0]?.[0] as { items: unknown[] } | undefined;
    expect(passed?.items).toHaveLength(20);
  });

  it("shows the calm confirmation only for a successful hydration with no urgent buckets", () => {
    setLocale("zh-CN");
    const calmItems = [
      summaryItem(1, { state: "in_progress" }),
      summaryItem(2, { state: "completed" }),
    ];
    const calm = render(() => (
      <TaskListCard
        card={summaryCard(calmItems)}
        hydration={{
          hidden: false,
          items: [
            summaryEntry(1, { state: "in_progress", activity: "running" }),
            summaryEntry(2, { state: "completed" }),
          ],
        }}
      />
    ));
    expect(calm.getByText("没有等你处理的事，也没有失败")).toBeTruthy();
    expect(
      within(calm.getByRole("group", { name: "按状态查看" })).getAllByRole("button"),
    ).toHaveLength(2);
    cleanup();

    const unhydrated = render(() => (
      <TaskListCard card={summaryCard(calmItems)} hydration={null} />
    ));
    expect(unhydrated.queryByText("没有等你处理的事，也没有失败")).toBeNull();
    cleanup();

    const urgent = render(() => (
      <TaskListCard
        card={summaryCard(calmItems)}
        hydration={{
          hidden: false,
          items: [summaryEntry(1, { state: "failed" }), summaryEntry(2, { state: "completed" })],
        }}
      />
    ));
    expect(urgent.queryByText("没有等你处理的事，也没有失败")).toBeNull();
  });

  it("disambiguates groups and active assignees, hides terminal assignees, and keeps the archived mark", () => {
    setLocale("zh-CN");
    const items = [
      summaryItem(1, { state: "in_progress" }),
      summaryItem(2, { state: "in_progress" }),
      summaryItem(11, { state: "completed" }),
    ];
    const view = render(() => (
      <TaskListCard
        card={summaryCard(items)}
        hydration={{
          hidden: false,
          items: [
            summaryEntry(1, {
              state: "in_progress",
              assignee_id: BOT,
              assignee_name: "Ada",
            }),
            summaryEntry(2, {
              state: "in_progress",
              assignee_id: BOT2,
              assignee_name: "Builder",
            }),
            summaryEntry(11, {
              state: "completed",
              archived: true,
              assignee_id: BOT,
              assignee_name: "Ada",
            }),
          ],
        }}
      />
    ));
    const rows = [...view.container.querySelectorAll<HTMLButtonElement>("[data-task-status]")];
    expect(rows[0]?.textContent).toContain("Ada");
    expect(rows[1]?.textContent).toContain("Builder");
    expect(rows[0]?.textContent).toContain("Launch");
    expect(rows[1]?.textContent).not.toContain("Design");
    const completed = view.getByRole("button", { name: "已完成 1" });
    flush(() => fireEvent.click(completed));
    const completedRow = view.container.querySelector<HTMLButtonElement>("[data-task-status]");
    expect(completedRow?.textContent).toContain("已归档");
    expect(completedRow?.textContent).not.toContain("Ada");
    expect(completedRow?.textContent).toContain("Design");
  });

  it("keeps the plain list rendering unchanged when summary_bar is omitted or false", () => {
    const view = render(() => (
      <TaskListCard
        card={listCard({ summary_bar: false })}
        hydration={{
          hidden: false,
          items: [
            entry({ task: TASK, group_name: "Launch" }),
            entry({
              kind: "thread",
              task: undefined,
              thread: THREAD2,
              group: GROUP2,
              group_name: "Design",
            }),
          ],
        }}
      />
    ));
    expect(view.queryByRole("group", { name: t("taskStatus.summary.stripLabel") })).toBeNull();
    expect(view.container.querySelector("article")?.className).not.toContain(
      "task-status-card--summary",
    );
    expect(view.getByRole("heading", { level: 2, name: "Release train" })).toBeTruthy();
    expect(view.container.querySelectorAll("li button")).toHaveLength(2);
  });
});

describe("TaskDetailCard cross-thread and failure details", () => {
  it("shows a one-line locator in another conversation, opens the Thread, and hides on hidden hydration", async () => {
    setLocale("zh-CN");
    const onOpen = vi.fn(async (..._args: unknown[]) => null);
    const view = render(() => (
      <TaskDetailCard
        card={detailCard({
          state: "completed",
          completed: [{ text: "One" }, { text: "Two" }],
          next_steps: [],
        })}
        hydration={entry({
          title: "Authoritative title",
          group_name: "Launch",
          state: "completed",
        })}
        inSameThread={false}
        onOpen={onOpen}
      />
    ));
    expect(view.getByText("Authoritative title")).toBeTruthy();
    expect(view.getByText("Launch")).toBeTruthy();
    const open = view.getByRole("button", { name: "打开话题 · Authoritative title · Launch" });
    flush(() => fireEvent.click(open));
    await waitFor(() => expect(onOpen).toHaveBeenCalledTimes(1));
    expect(onOpen.mock.calls[0]?.[0]).toEqual({
      task: TASK,
      group: GROUP,
      thread: THREAD,
      title: "Authoritative title",
      state: "completed",
    });
    cleanup();

    const same = render(() => (
      <TaskDetailCard
        card={detailCard({
          state: "completed",
          completed: [{ text: "One" }, { text: "Two" }],
          next_steps: [],
        })}
        hydration={entry({
          title: "Authoritative title",
          group_name: "Launch",
          state: "completed",
        })}
        inSameThread
        onOpen={onOpen}
      />
    ));
    expect(same.queryByText("Authoritative title")).toBeNull();
    cleanup();

    const hidden = render(() => (
      <TaskDetailCard
        card={detailCard({
          state: "completed",
          completed: [{ text: "One" }, { text: "Two" }],
          next_steps: [],
        })}
        hidden
        inSameThread={false}
      />
    ));
    expect(hidden.container.textContent).toBe("");
  });

  it("shows four deliveries at once, folds eight to three, and shows the completed day and time", () => {
    setLocale("zh-CN");
    const four = render(() => (
      <TaskDetailCard
        card={detailCard({
          state: "completed",
          completed: [{ text: "One" }, { text: "Two" }, { text: "Three" }, { text: "Four" }],
          next_steps: [],
        })}
        hydration={entry({ state: "completed" })}
        inSameThread
      />
    ));
    expect(four.container.querySelectorAll("li")).toHaveLength(4);
    expect(four.queryByRole("button")).toBeNull();
    cleanup();

    const completedAt = new Date().toISOString();
    const eight = render(() => (
      <TaskDetailCard
        card={detailCard({
          state: "completed",
          completed: Array.from({ length: 8 }, (_, index) => ({ text: `Fact ${index + 1}` })),
          next_steps: [],
        })}
        hydration={entry({ state: "completed", last_activity: completedAt })}
        inSameThread
      />
    ));
    expect(eight.container.querySelectorAll("li")).toHaveLength(3);
    expect(eight.container.querySelector("time")?.textContent).toBe(
      `· 今天 ${timeOfDay(completedAt)}`,
    );
    const fold = eight.getByRole("button", { name: "展开其余 5 项" });
    flush(() => fireEvent.click(fold));
    expect(eight.container.querySelectorAll("li")).toHaveLength(8);
  });

  it("shows the failure attempt and valid next step before earlier deliveries, and omits them when absent", () => {
    setLocale("zh-CN");
    const at = "2027-01-01T09:05:00+08:00";
    const view = render(() => (
      <TaskDetailCard
        card={detailCard({
          state: "failed",
          completed: [{ text: "Earlier delivery" }],
          next_steps: [{ owner: "user", text: "Decide whether to retry" }],
          failure: { reason: "Focus restoration test failed" },
        })}
        hydration={entry({
          state: "failed",
          state_reason: "Focus restoration test failed",
          last_activity: at,
        })}
        inSameThread
      />
    ));
    expect(
      view.getByText(t("taskStatus.detail.lastAttempt", { time: timeOfDay(at) })),
    ).toBeTruthy();
    const next = view.getByText("Decide whether to retry");
    const completed = view.getByText("Earlier delivery");
    expect(next.compareDocumentPosition(completed) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(view.container.textContent).toContain("下一步 · 你来：");
    expect(view.queryByRole("button")).toBeNull();
    cleanup();

    const reasonOnly = render(() => (
      <TaskDetailCard
        card={detailCard({
          state: "failed",
          completed: [{ text: "Earlier delivery" }],
          next_steps: [],
          failure: { reason: "Only the reason" },
        })}
        hydration={entry({ state: "failed", state_reason: "Only the reason" })}
        inSameThread
      />
    ));
    expect(reasonOnly.queryByText(/上次尝试/)).toBeNull();
    expect(reasonOnly.queryByText(t("taskStatus.detail.nextSteps"))).toBeNull();
    expect(reasonOnly.getByText("Only the reason")).toBeTruthy();
  });

  it("passes the thread context and hidden flag through MessageCardRenderer", () => {
    const same = render(() => (
      <MessageCardRenderer
        card={detailCard({
          state: "completed",
          completed: [{ text: "One" }, { text: "Two" }],
          next_steps: [],
        })}
        files={{}}
        messageId="m1"
        taskStatus={{ hidden: false, items: [entry({ state: "completed" })] }}
        currentGroupId={GROUP}
        currentThreadId={THREAD}
      />
    ));
    expect(same.queryByText("Ship login")).toBeNull();
    cleanup();

    const cross = render(() => (
      <MessageCardRenderer
        card={detailCard({
          state: "completed",
          completed: [{ text: "One" }, { text: "Two" }],
          next_steps: [],
        })}
        files={{}}
        messageId="m2"
        taskStatus={{
          hidden: false,
          items: [entry({ state: "completed", title: "Live title", group_name: "Launch" })],
        }}
        currentGroupId={null}
        currentThreadId={null}
      />
    ));
    expect(cross.getByText("Live title")).toBeTruthy();
    cleanup();

    const hidden = render(() => (
      <MessageCardRenderer
        card={detailCard({
          state: "completed",
          completed: [{ text: "One" }, { text: "Two" }],
          next_steps: [],
        })}
        files={{}}
        messageId="m3"
        taskStatus={{ hidden: true, items: [] }}
        currentGroupId={null}
        currentThreadId={null}
      />
    ));
    expect(hidden.container.textContent).toBe("");
  });
});
