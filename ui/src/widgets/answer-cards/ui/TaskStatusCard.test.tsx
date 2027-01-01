import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  Card,
  ResolvedEntity,
  TaskStatusEntryHydration,
  TaskStatusHydration,
} from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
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
      name: t("taskStatus.fold.showMore", { count: 1 }),
    });
    const list = view.container.querySelector("ul");
    expect(fold.getAttribute("aria-controls")).toBe(list?.id);
    flush(() => fireEvent.click(fold));
    expect(view.container.querySelectorAll("li")).toHaveLength(5);

    flush(() => setHydration({ hidden: false, items: [entry({ state: "completed" })] }));
    expect(view.container.querySelector("article")).toBe(article);
    expect(view.container.querySelector("li")).toBe(firstFact);
    expect(view.getByRole("heading", { level: 2 }).textContent).toBe(
      t("taskStatus.state.completed"),
    );
    expect(view.getAllByText(t("taskStatus.state.completed"))).toHaveLength(1);
    expect(view.queryByText("Approve the release")).toBeNull();
    expect(view.queryByText(t("taskStatus.detail.nextSteps"))).toBeNull();
    expect(view.container.querySelectorAll("li")).toHaveLength(4);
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
    expect(view.queryByText("Run tests")).toBeNull();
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
