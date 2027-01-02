import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Bot,
  Group,
  SummonAttentionItem,
  TaskRequestAttentionItem,
  TaskState,
  TaskView,
  ThreadSummary,
  UnreadThreadSummary,
  User,
} from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { setSpaceExternalOrigin } from "@/shared/lib/domain";
import { closeShortcutLayer, forgetShortcutLayers } from "@/shared/lib/interaction";
import { stubMatchMedia } from "@/test/browserEnv";
import GroupThreads, { type DirectoryFilter } from "./GroupThreads";

const group: Group = {
  id: "g1",
  owner: "u1",
  name: "Launch",
  created: "2026-01-01T00:00:00.000Z",
  members: [{ member: { kind: "user", id: "u1" } }, { member: { kind: "user", id: "u2" } }],
  status: "idle",
  active_runs: [],
};

const users = [
  { id: "u1", display_name: "Ada" },
  { id: "u2", display_name: "Grace" },
] as unknown as User[];

const bots: Bot[] = [
  {
    id: "b1",
    name: "Scout",
    owner: "u1",
    computer: "p1",
    chat: "h1",
    access: { kind: "owner_only" },
    tools: [],
    status: "idle",
    created: "2026-01-01T00:00:00.000Z",
  } as unknown as Bot,
];

function summary(
  id: string,
  preview: string,
  participant: string,
  status: ThreadSummary["status"],
  options: {
    replies?: number;
    created?: string;
    latest?: {
      author?: { kind: "user" | "bot"; id: string };
      preview?: string;
      at?: string;
    } | null;
    participants?: ThreadSummary["thread"]["participants"];
    background?: ThreadSummary["background"];
  } = {},
): ThreadSummary {
  const created = options.created ?? "2026-01-01T09:00:00.000Z";
  return {
    thread: {
      id,
      chat: "g1",
      author: { kind: "user", id: participant },
      preview,
      created,
      created_seq: id,
      reply_count: options.replies ?? (options.latest === null ? 0 : 1),
      ...(options.latest === null
        ? {}
        : {
            latest: {
              author: options.latest?.author ?? { kind: "user", id: participant },
              preview: options.latest?.preview ?? "Latest reply",
              at: options.latest?.at ?? "2026-01-01T09:05:00.000Z",
              seq: "r-latest",
            },
          }),
      participants: options.participants ?? [{ kind: "user", id: participant }],
      last_activity: "2026-01-01T09:05:00.000Z",
      last_activity_seq: id,
    },
    status,
    ...(options.background === undefined ? {} : { background: options.background }),
  };
}

function taskOf(
  id: string,
  thread: string,
  state: TaskState,
  overrides: Partial<TaskView> = {},
): TaskView {
  return {
    task: id,
    group: "g1",
    root_message: thread,
    thread,
    owner: "u1",
    assignee: "b1",
    tags: [],
    needs: [],
    state,
    active_run: null,
    claimed_by: null,
    created: "2026-01-01T00:00:00Z",
    changed_seq: "1",
    ...overrides,
  };
}

function unread(thread: string, preview: string): UnreadThreadSummary {
  return {
    thread,
    root_preview: preview,
    reply_count: 1,
    read_seq: "1",
    latest_seq: "2",
    latest_at: "2026-01-01T09:05:00.000Z",
    latest_author: { kind: "user", id: "u2" },
    latest_preview: "Latest reply",
    latest_file: false,
    latest_card: false,
    has_mention: false,
  };
}

let viewport: ReturnType<typeof stubMatchMedia>;

beforeEach(() => {
  viewport = stubMatchMedia({ width: 390 });
});

afterEach(() => {
  viewport?.restore();
  cleanup();
  vi.restoreAllMocks();
  vi.useRealTimers();
  forgetShortcutLayers();
  setSpaceExternalOrigin(null);
  Reflect.deleteProperty(navigator, "clipboard");
  setLocale("en-US");
});

function rowButtons(view: { container: HTMLElement }) {
  return [...view.container.querySelectorAll<HTMLButtonElement>("button[data-thread-id]")];
}

function rowIds(view: { container: HTMLElement }) {
  return rowButtons(view).map((row) => row.dataset.threadId);
}

function matching(view: { container: HTMLElement }, text: string) {
  return rowButtons(view).find(
    (row) => row.textContent?.includes(text) || row.getAttribute("aria-label")?.includes(text),
  );
}

function filterButton(view: { getAllByRole: (role: "button") => HTMLElement[] }) {
  const found = view
    .getAllByRole("button")
    .find((button) => button.textContent?.trim().startsWith("Filter"));
  if (!found) throw new Error("missing filter button");
  return found;
}

function filterOptions() {
  return [...document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button')].filter(
    (button) => button.getAttribute("aria-label") !== "Close",
  );
}

async function chooseFilter(
  view: { container: HTMLElement; getAllByRole: (role: "button") => HTMLElement[] },
  label: string,
) {
  flush(() => fireEvent.click(filterButton(view)));
  await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeTruthy());
  const option = filterOptions().find((button) => button.textContent?.includes(label));
  if (!option) throw new Error(`missing filter option ${label}`);
  flush(() => fireEvent.click(option));
  await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());
}

describe("Group Thread directory", () => {
  const threads = [
    summary("t1", "Mine and waiting", "u1", "waiting"),
    summary("t2", "Someone else's", "u2", "working"),
    summary("t3", "Draft Thread", "u2", "idle"),
  ];

  function directory(extra: Partial<Parameters<typeof GroupThreads>[0]> = {}) {
    return render(() => (
      <GroupThreads
        group={group}
        users={users}
        bots={bots}
        threads={threads}
        loaded
        loading={false}
        error={null}
        onRetry={() => {}}
        onOpen={() => {}}
        accountId="u1"
        drafts={{ t3: "Unsent reply" }}
        waitingByThread={
          new Map([["t1", { prompt: "Approval needed", bot: "b1", kind: "approval" as const }]])
        }
        {...extra}
      />
    ));
  }

  it("orders one flat list by the full last-Message time, not last activity or display text", () => {
    const view = directory({
      threads: [
        summary("root-only", "Root only", "u2", "idle", {
          created: "2026-01-01T09:08:00.000Z",
          latest: null,
        }),
        summary("late", "Late", "u2", "idle", {
          latest: { at: "2026-01-01T09:49:00.000Z", preview: "Late reply" },
        }),
        summary("early", "Early", "u2", "idle", {
          latest: { at: "2026-01-01T09:43:00.000Z", preview: "Early reply" },
        }),
        summary("same", "Same second", "u2", "idle", {
          latest: { at: "2026-01-01T09:49:00.000Z", preview: "Same second" },
        }),
      ],
    });
    expect(rowIds(view)).toEqual(["late", "same", "early", "root-only"]);
    // No status groups, fold headings, or jump menus remain.
    expect(view.container.querySelector("section[data-group]")).toBeNull();
    expect(view.container.querySelector("[data-section-jump]")).toBeNull();
    // The newest row's displayed time comes from the same last Message.
    const late = matching(view, "Late")!;
    expect(late.querySelector("time")?.getAttribute("datetime")).toBe("2026-01-01T09:49:00.000Z");
    expect(late.querySelector("time")?.textContent).toContain("Last message");
  });

  it("keeps the last-Message order when read state, draft, or waiting clues change", () => {
    const [extra, setExtra] = createSignal({
      unread: { t2: unread("t2", "Someone else's") } as Record<string, UnreadThreadSummary>,
      drafts: { t3: "Unsent reply" } as Record<string, string>,
      waiting: new Map<string, { prompt: string; bot: string; kind: "approval" }>(),
      tasks: [taskOf("tk-done", "t2", "completed")] as TaskView[],
    });
    const view = render(() => (
      <GroupThreads
        group={group}
        users={users}
        bots={bots}
        threads={threads}
        loaded
        loading={false}
        error={null}
        onRetry={() => {}}
        onOpen={() => {}}
        accountId="u1"
        unreadThreads={extra().unread}
        drafts={extra().drafts}
        waitingByThread={extra().waiting}
        tasks={extra().tasks}
      />
    ));
    expect(rowIds(view)).toEqual(["t1", "t2", "t3"]);
    flush(() =>
      setExtra({
        unread: { t2: unread("t2", "Someone else's") },
        drafts: {},
        waiting: new Map([["t3", { prompt: "Approve?", bot: "b1", kind: "approval" }]]),
        tasks: [taskOf("tk-done", "t2", "completed")],
      }),
    );
    expect(rowIds(view)).toEqual(["t1", "t2", "t3"]);
  });

  it("filters soft summons, failed Task requests, and mentions as waiting with distinct row tones", async () => {
    const summon: SummonAttentionItem = {
      summon: "s-summon",
      message: "m-summon",
      conversation: "g1",
      conversation_kind: "group",
      thread: "t-summon",
      bot: "b1",
      run: "r1",
      kind: "decision",
      reason: "Pick a rollout",
      users: [],
      tasks: [],
      waiting_on: "u1",
      created_at: "2026-01-01T09:00:00.000Z",
      seq: "1",
    };
    const taskRequest: TaskRequestAttentionItem = {
      task: "tk-fail",
      board: "g1",
      conversation_kind: "group",
      board_name: "Launch",
      thread: "t-fail",
      title: "Sync files",
      kind: "failed",
      state: "in_progress",
      reason: "Network down",
      bot: "b1",
      waiting_on: "u1",
      created_at: "2026-01-01T09:00:00.000Z",
      seq: "2",
    };
    const view = directory({
      threads: [
        summary("t-summon", "Summon topic", "u1", "idle"),
        summary("t-fail", "Failed topic", "u1", "idle"),
        summary("t-mention", "Mention topic", "u2", "idle"),
        summary("t-unread", "Ordinary unread", "u2", "idle"),
      ],
      waitingByThread: new Map(),
      summons: [summon],
      taskRequests: [taskRequest],
      unreadThreads: {
        "t-mention": { ...unread("t-mention", "Mention topic"), has_mention: true },
        "t-unread": unread("t-unread", "Ordinary unread"),
      },
    });

    await chooseFilter(view, "Waiting on you");
    expect(rowIds(view).sort()).toEqual(["t-fail", "t-mention", "t-summon"]);
    expect(matching(view, "Summon topic")?.textContent).toContain("@you · Decision");
    expect(
      matching(view, "Summon topic")
        ?.querySelector("[data-thread-dot]")
        ?.getAttribute("data-thread-dot"),
    ).toBe("warning");
    expect(matching(view, "Failed topic")?.textContent).toContain("Failed");
    expect(
      matching(view, "Failed topic")
        ?.querySelector("[data-thread-dot]")
        ?.getAttribute("data-thread-dot"),
    ).toBe("danger");
    expect(matching(view, "Mention topic")?.textContent).toContain("@you");
    expect(matching(view, "Ordinary unread")).toBeUndefined();
  });

  it("keeps blocked Task requests, summons, waiting cards, and failures in one priority order", () => {
    const blockedTask = taskOf("tk-blocked", "t-blocked", "blocked");
    const blockedRequest: TaskRequestAttentionItem = {
      task: "tk-blocked",
      board: "g1",
      conversation_kind: "group",
      board_name: "Launch",
      thread: "t-blocked",
      title: "Sync files",
      kind: "blocked",
      state: "blocked",
      reason: "Needs input",
      bot: "b1",
      waiting_on: "u1",
      created_at: "2026-01-01T09:00:00.000Z",
      seq: "2",
    };
    const failedRequest: TaskRequestAttentionItem = {
      ...blockedRequest,
      task: "tk-failed",
      thread: "t-failed",
      title: "Sync failed",
      kind: "failed",
      state: "failed",
      seq: "3",
    };
    const blockedOnSummon: TaskRequestAttentionItem = {
      ...blockedRequest,
      task: "tk-summon",
      thread: "t-summon",
      title: "Sync summon",
      seq: "5",
    };
    const failedOnlyRequest: TaskRequestAttentionItem = {
      ...failedRequest,
      task: "tk-failed-only",
      thread: "t-failed-only",
      title: "Sync failed alone",
      seq: "7",
    };
    const summon: SummonAttentionItem = {
      summon: "s-blocked",
      message: "m-blocked",
      conversation: "g1",
      conversation_kind: "group",
      thread: "t-summon",
      bot: "b1",
      run: "r1",
      kind: "decision",
      reason: "Pick a rollout",
      users: [],
      tasks: ["tk-summon"],
      waiting_on: "u1",
      created_at: "2026-01-01T09:00:00.000Z",
      seq: "4",
    };
    const rootSummon: SummonAttentionItem = {
      ...summon,
      summon: "s-root",
      message: "t-root",
      thread: null,
      kind: "advice",
    };
    const summonOnWait: SummonAttentionItem = {
      ...summon,
      summon: "s-wait",
      message: "m-wait",
      thread: "t-wait",
      tasks: ["tk-wait"],
      seq: "6",
    };
    for (const width of [1024, 390]) {
      viewport.setWidth(width);
      const view = directory({
        threads: [
          summary("t-blocked", "Blocked request topic", "u1", "idle"),
          summary("t-summon", "Blocked summon topic", "u1", "idle"),
          summary("t-wait", "Blocked wait topic", "u1", "idle"),
          summary("t-failed", "Blocked failure topic", "u1", "idle"),
          summary("t-failed-only", "Sync alone topic", "u1", "idle"),
          summary("t-root", "Root summon topic", "u1", "idle"),
        ],
        tasks: [
          blockedTask,
          taskOf("tk-summon", "t-summon", "blocked"),
          taskOf("tk-wait", "t-wait", "blocked"),
          taskOf("tk-failed", "t-failed", "failed"),
          taskOf("tk-failed-only", "t-failed-only", "failed"),
        ],
        waitingByThread: new Map([
          ["t-wait", { prompt: "Approve?", bot: "b1", kind: "approval" as const }],
          ["t-failed", { prompt: "Approve failed?", bot: "b1", kind: "approval" as const }],
        ]),
        summons: [summon, rootSummon, summonOnWait],
        taskRequests: [blockedRequest, failedRequest, blockedOnSummon, failedOnlyRequest],
      });

      const blocked = matching(view, "Blocked request topic")!;
      expect(blocked.textContent).toContain("@you · Confirm");
      expect(blocked.textContent).not.toContain("@you · Decision");
      expect(blocked.textContent).not.toContain("Failed");
      expect(blocked.querySelector("[data-thread-dot]")?.getAttribute("data-thread-dot")).toBe(
        "warning",
      );
      const summonRow = matching(view, "Blocked summon topic")!;
      expect(summonRow.textContent).toContain("@you · Decision");
      expect(summonRow.textContent).not.toContain("@you · Confirm");
      expect(summonRow.textContent?.match(/@you · Decision/g)).toHaveLength(1);
      expect(summonRow.querySelector("[data-thread-dot]")?.getAttribute("data-thread-dot")).toBe(
        "warning",
      );
      const waitRow = matching(view, "Blocked wait topic")!;
      expect(waitRow.textContent).toContain("Approval needed");
      expect(waitRow.textContent).not.toContain("@you · Decision");
      expect(waitRow.textContent?.match(/Approval needed/g)).toHaveLength(1);
      expect(waitRow.querySelector("[data-thread-dot]")?.getAttribute("data-thread-dot")).toBe(
        "warning",
      );
      const failedRow = matching(view, "Blocked failure topic")!;
      expect(failedRow.textContent).toContain("Approval needed");
      expect(failedRow.textContent).not.toContain("Failed");
      expect(failedRow.textContent?.match(/Approval needed/g)).toHaveLength(1);
      expect(failedRow.querySelector("[data-thread-dot]")?.getAttribute("data-thread-dot")).toBe(
        "warning",
      );
      expect(failedRow.getAttribute("aria-label")).toContain("Approval needed");
      expect(failedRow.getAttribute("aria-label")).not.toContain("Failed");
      const failedOnlyRow = matching(view, "Sync alone topic")!;
      expect(failedOnlyRow.textContent).toContain("Failed");
      expect(failedOnlyRow.textContent).not.toContain("Approval needed");
      expect(failedOnlyRow.textContent?.match(/Failed/g)).toHaveLength(1);
      expect(
        failedOnlyRow.querySelector("[data-thread-dot]")?.getAttribute("data-thread-dot"),
      ).toBe("danger");
      expect(failedOnlyRow.getAttribute("aria-label")?.match(/Failed/g)).toHaveLength(1);
      expect(failedOnlyRow.getAttribute("aria-label")).not.toContain("Approval needed");
      expect(matching(view, "Root summon topic")?.textContent).toContain("@you · Input");
      cleanup();
    }
    viewport.setWidth(390);
  });

  it("returns to All when the last waiting item resolves", async () => {
    const summon: SummonAttentionItem = {
      summon: "s-last",
      message: "m-last",
      conversation: "g1",
      conversation_kind: "group",
      thread: "t1",
      bot: "b1",
      run: "r1",
      kind: "decision",
      reason: "Pick",
      users: [],
      tasks: [],
      waiting_on: "u1",
      created_at: "2026-01-01T09:00:00.000Z",
      seq: "1",
    };
    const [extra, setExtra] = createSignal<{
      summons: SummonAttentionItem[];
      waiting: Map<string, { prompt: string; bot: string; kind: "approval" }>;
    }>({ summons: [summon], waiting: new Map() });
    const view = render(() => (
      <GroupThreads
        group={group}
        users={users}
        bots={bots}
        threads={threads}
        loaded
        loading={false}
        error={null}
        onRetry={() => {}}
        onOpen={() => {}}
        accountId="u1"
        waitingByThread={extra().waiting}
        summons={extra().summons}
      />
    ));
    expect(view.queryByRole("button", { name: /Waiting on you/ })).toBeNull();
    await chooseFilter(view, "Waiting on you");
    expect(rowIds(view)).toEqual(["t1"]);

    flush(() => setExtra({ summons: [], waiting: new Map() }));
    await waitFor(() => expect(rowIds(view)).toEqual(["t1", "t2", "t3"]));
    expect(view.queryByRole("button", { name: /Waiting on you/ })).toBeNull();
  });

  it("sinks unarchived completed and canceled task threads below active work", () => {
    const view = directory({
      threads: [
        summary("done", "Done topic", "u2", "idle", {
          latest: { at: "2026-01-01T09:58:00.000Z", preview: "Done reply" },
        }),
        summary("canceled", "Canceled topic", "u2", "idle", {
          latest: { at: "2026-01-01T09:49:00.000Z", preview: "Canceled reply" },
        }),
        summary("live", "Live topic", "u2", "idle", {
          latest: { at: "2026-01-01T09:31:00.000Z", preview: "Live reply" },
        }),
      ],
      tasks: [
        taskOf("tk-done", "done", "completed"),
        taskOf("tk-canceled", "canceled", "canceled"),
      ],
    });
    expect(rowIds(view)).toEqual(["live", "done", "canceled"]);
  });

  it("lazily loads archived threads without a count", async () => {
    const onLoadArchived = vi.fn();
    const view = directory({
      archivedThreads: [
        summary("archived", "Archived topic", "u1", "idle", {
          latest: { at: "2026-01-01T09:58:00.000Z", preview: "Old reply" },
        }),
      ],
      archivedLoaded: true,
      onLoadArchived,
    });
    flush(() => fireEvent.click(filterButton(view)));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeTruthy());
    const archivedOption = filterOptions().find((option) =>
      option.textContent?.includes("Archived"),
    );
    expect(archivedOption?.textContent?.trim()).toBe("Archived");
    flush(() => fireEvent.click(archivedOption!));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());
    expect(onLoadArchived).toHaveBeenCalledTimes(1);
    expect(rowIds(view)).toEqual(["archived"]);
    const current = view.getByRole<HTMLButtonElement>("button", { name: /Clear filter/ });
    expect(current.textContent).not.toMatch(/\d/);
  });

  it("keeps the archived entry reachable when every active Thread is archived", async () => {
    const onLoadArchived = vi.fn();
    const view = directory({
      threads: [],
      archivedThreads: [
        summary("archived", "Archived topic", "u1", "idle", {
          latest: { at: "2026-01-01T09:58:00.000Z", preview: "Old reply" },
        }),
      ],
      archivedLoaded: true,
      onLoadArchived,
    });
    expect(view.getByRole("button", { name: "Filter" })).toBeTruthy();
    expect(view.container.textContent).toContain("No Threads yet.");
    const entry = view.getByRole<HTMLButtonElement>("button", { name: "View archived" });
    flush(() => fireEvent.click(entry));
    await waitFor(() => expect(rowIds(view)).toEqual(["archived"]));
    expect(onLoadArchived).toHaveBeenCalledTimes(1);
  });

  it("moves a Thread forward only when its last Message is newer", () => {
    const [items, setItems] = createSignal([
      summary("a", "Alpha", "u2", "idle", {
        latest: { at: "2026-01-01T09:05:00.000Z", preview: "Alpha reply" },
      }),
      summary("b", "Beta", "u2", "idle", {
        latest: { at: "2026-01-01T09:01:00.000Z", preview: "Beta reply" },
      }),
    ]);
    const view = render(() => (
      <GroupThreads
        group={group}
        users={users}
        bots={bots}
        threads={items()}
        loaded
        loading={false}
        error={null}
        onRetry={() => {}}
        onOpen={() => {}}
        accountId="u1"
      />
    ));
    expect(rowIds(view)).toEqual(["a", "b"]);
    flush(() =>
      setItems([
        items()[0]!,
        summary("b", "Beta", "u2", "idle", {
          latest: { at: "2026-01-01T09:10:00.000Z", preview: "Beta reply" },
        }),
      ]),
    );
    expect(rowIds(view)).toEqual(["b", "a"]);
  });

  it("shows inline clues only when they carry information", () => {
    const view = directory({
      threads: [
        summary("working", "Working topic", "u2", "working", {
          latest: { at: "2026-01-01T09:58:00.000Z", preview: "Working now" },
        }),
        summary("request", "Request topic", "u2", "idle", {
          latest: { at: "2026-01-01T09:49:00.000Z", preview: "Last sentence" },
        }),
        summary("done", "Done topic", "u2", "idle", {
          latest: { at: "2026-01-01T09:43:00.000Z", preview: "Done reply" },
        }),
        summary("quiet", "Quiet topic", "u2", "idle", {
          latest: { at: "2026-01-01T09:31:00.000Z", preview: "Just chatting" },
        }),
        summary("no-reply", "No reply topic", "u2", "idle", {
          created: "2026-01-01T09:20:00.000Z",
          latest: null,
        }),
        summary("empty-root", "", "u2", "idle", {
          created: "2026-01-01T09:10:00.000Z",
          latest: null,
        }),
      ],
      unreadThreads: { working: unread("working", "Working topic") },
      waitingByThread: new Map([
        ["request", { prompt: "Allow read?", bot: "b1", kind: "approval" as const }],
      ]),
      tasks: [
        taskOf("tk-done", "done", "completed"),
        taskOf("tk-request", "request", "in_progress"),
        taskOf("tk-working", "working", "in_progress"),
        taskOf("tk-blocked", "quiet", "blocked"),
      ],
      drafts: { quiet: "Unsent reply" },
      codingThread: (id) => (id === "working" ? { running: 1, bot: "b1" } : null),
    });

    const working = matching(view, "Working topic")!;
    expect(working.getAttribute("data-thread-unread")).toBe("true");
    expect(working.textContent).toContain("Working");
    expect(working.textContent).toContain("Working now");
    expect(working.querySelector("[data-thread-signal='working']")?.textContent).toContain(
      "Working",
    );
    expect(working.querySelector("[data-thread-signal='working'] circle")).toBeNull();
    // Task state and coding counts no longer appear in the directory.
    expect(working.textContent).not.toContain("Task");
    expect(working.getAttribute("aria-label")).not.toContain("Task");
    expect(working.getAttribute("aria-label")).not.toContain("running");
    expect(working.getAttribute("aria-label")).toContain("Working");

    const request = matching(view, "Request topic")!;
    expect(request.textContent).toContain("Approval needed");
    expect(request.textContent).not.toContain("Last sentence");
    expect(request.textContent).not.toContain("Allow read?");
    expect(request.querySelector("[data-thread-latest]")).toBeNull();
    expect(request.querySelector("[data-thread-signal]")).toBeNull();
    expect(request.querySelector("[data-thread-request] use")?.getAttribute("href")).toBe(
      "/sprite.svg#i-shield",
    );
    expect(request.getAttribute("aria-label")).toContain("Approval needed");
    expect(request.getAttribute("aria-label")).toContain("Request topic");
    expect(request.getAttribute("aria-label")).not.toContain("Allow read?");
    expect(request.getAttribute("aria-label")).not.toContain("Last sentence");
    // The request replaces the task mark and does not leak it into the label.
    expect(request.textContent).not.toContain("Task");
    expect(request.getAttribute("aria-label")).not.toContain("Task");

    const done = matching(view, "Done topic")!;
    expect(done.textContent).toContain("Done reply");
    expect(done.querySelector("[data-thread-signal]")).toBeNull();
    expect(done.getAttribute("aria-label")).not.toContain("Task");
    expect(done.getAttribute("aria-label")).not.toContain("Completed");

    const quiet = matching(view, "Quiet topic")!;
    expect(quiet.textContent).toContain("Blocked");
    expect(quiet.textContent).not.toContain("Draft");
    expect(quiet.textContent).not.toContain("Working");
    expect(quiet.getAttribute("aria-label")).toContain("Blocked");
    expect(quiet.getAttribute("aria-label")).not.toContain("Task");
    expect(quiet.getAttribute("aria-label")).not.toContain("Draft");

    const noReply = matching(view, "No reply topic")!;
    expect(noReply.textContent).toContain("No reply topic");
    expect(noReply.textContent).toContain("Grace");
    expect(noReply.querySelector("[data-thread-preview]")).toBeNull();
    expect(noReply.textContent).not.toContain("Task");
    expect(noReply.textContent).not.toContain("Draft");
    const emptyRoot = rowButtons(view).find((row) => row.dataset.threadId === "empty-root")!;
    expect(emptyRoot.textContent).toContain("No replies yet");
  });

  it("keeps desktop titles when the waiting prompt matches the preview", () => {
    for (const width of [1024, 390]) {
      viewport.setWidth(width);
      const view = directory({
        threads: [
          summary("t-wait-same", "Approve budget?", "u1", "idle", {
            latest: { author: { kind: "user", id: "u2" }, preview: "Approve budget?" },
          }),
        ],
        waitingByThread: new Map([
          ["t-wait-same", { prompt: "Approve budget?", bot: "b1", kind: "approval" as const }],
        ]),
      });
      const row = matching(view, width > 900 ? "Approve budget?" : "Threads")!;
      const title = row.querySelector(".group-threads__title")?.textContent;
      if (width > 900) {
        expect(title).toBe("Approve budget?");
      } else {
        expect(title).toBe("Threads");
      }
      expect(row.getAttribute("aria-label")).toContain(title ?? "");
      expect(row.getAttribute("aria-label")).toContain("Approval needed");
      cleanup();
    }
    viewport.setWidth(390);
  });

  it("deduplicates preview and title and names author and time in the accessible label", () => {
    for (const width of [1024, 390]) {
      viewport.setWidth(width);
      const view = directory({
        threads: [
          summary("t-same", "Same title", "u2", "idle", {
            latest: { author: { kind: "user", id: "u2" }, preview: "Same title" },
          }),
        ],
        waitingByThread: new Map(),
      });
      const row = matching(view, "Same title")!;
      expect(row.querySelector("[data-thread-preview]")).toBeNull();
      expect(row.textContent).toContain("Grace");
      const label = row.getAttribute("aria-label") ?? "";
      expect(label.match(/Same title/g)).toHaveLength(1);
      expect(label).toContain("Grace");
      expect(label).toContain("Last message");
      cleanup();
    }
    viewport.setWidth(390);
  });

  it("keeps a filtered Working or Draft word out of the visible row and accessible name", async () => {
    const view = directory({
      threads: [
        summary("t-working", "Live topic", "u2", "working", {
          latest: { preview: "Live update" },
        }),
        summary("t-draft", "Notes topic", "u2", "idle", {
          latest: { preview: "Notes preview" },
        }),
      ],
      drafts: { "t-draft": "Unsent reply" },
      waitingByThread: new Map(),
    });
    const workingRow = matching(view, "Live topic")!;
    expect(workingRow.textContent).toContain("Working");
    expect(workingRow.getAttribute("aria-label")).toContain("Working");

    await chooseFilter(view, "Working");
    const filteredWorking = matching(view, "Live topic")!;
    expect(filteredWorking.textContent).not.toContain("Working");
    expect(filteredWorking.getAttribute("aria-label")).not.toContain("Working");
    flush(() =>
      fireEvent.click(view.getByRole<HTMLButtonElement>("button", { name: /Clear filter/ })),
    );

    await chooseFilter(view, "Drafts");
    const filteredDraft = matching(view, "Notes topic")!;
    expect(filteredDraft.textContent).toContain("Notes topic");
    expect(filteredDraft.textContent).not.toContain("Draft");
    expect(filteredDraft.getAttribute("aria-label")).not.toContain("Draft");
  });

  it("filters the full list as a subset in the same time order", async () => {
    const view = directory({
      threads: [
        summary("t1", "Mine and waiting", "u1", "waiting", {
          latest: { at: "2026-01-01T09:58:00.000Z", preview: "Waiting" },
        }),
        summary("t2", "Someone else's", "u2", "working", {
          latest: { at: "2026-01-01T09:49:00.000Z", preview: "Working" },
        }),
        summary("t3", "Draft Thread", "u2", "idle", {
          latest: { at: "2026-01-01T09:43:00.000Z", preview: "Draft root" },
        }),
        summary("t4", "Unread thread", "u2", "idle", {
          latest: { at: "2026-01-01T09:31:00.000Z", preview: "Unread" },
        }),
      ],
      unreadThreads: { t4: unread("t4", "Unread thread") },
      onMarkAllRead: () => {},
    });
    expect(rowIds(view)).toEqual(["t1", "t2", "t3", "t4"]);
    expect(matching(view, "Mine and waiting")?.textContent).toContain("Approval needed");
    expect(matching(view, "Mine and waiting")?.getAttribute("aria-label")).toContain(
      "Approval needed",
    );
    expect(view.container.querySelector("[data-reading-filter-info]")).toBeNull();
    // The waiting condition lives in the filter sheet; no shortcut row sits
    // above the directory.
    expect(view.queryByRole("button", { name: "Waiting on you 1" })).toBeNull();
    await chooseFilter(view, "Waiting on you");
    expect(rowIds(view)).toEqual(["t1"]);
    // Clicking the active condition clears the whole filter block.
    const current = view.getByRole<HTMLButtonElement>("button", { name: /Clear filter/ });
    expect(current.textContent).toContain("Waiting on you");
    expect(current.textContent).toContain("1");
    flush(() => fireEvent.click(current));
    expect(rowIds(view)).toEqual(["t1", "t2", "t3", "t4"]);

    flush(() => fireEvent.click(filterButton(view)));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeTruthy());
    expect(
      filterOptions().map((option) => option.textContent?.replace(/\s+/g, " ").trim()),
    ).toEqual([
      "All4",
      "Waiting on you1",
      "Working1",
      "Unread1",
      "Mine1",
      "Drafts1",
      "Archived",
      "Mark all read",
    ]);
    const working = filterOptions().find((option) => option.textContent?.includes("Working"));
    flush(() => fireEvent.click(working!));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());
    expect(rowIds(view)).toEqual(["t2"]);
    expect(view.queryByRole("button", { name: /Waiting on you/ })).toBeNull();
    flush(() =>
      fireEvent.click(view.getByRole<HTMLButtonElement>("button", { name: /Clear filter/ })),
    );
    expect(rowIds(view)).toEqual(["t1", "t2", "t3", "t4"]);

    // A filter with no match keeps the reason and a way back to all Threads.
    const empty = directory({
      threads: [summary("only", "Only", "u1", "idle")],
      drafts: {},
    });
    await chooseFilter(empty, "Drafts");
    expect(empty.container.textContent).toContain("No threads match.");
    expect(empty.container.textContent).not.toContain("No Threads yet.");
    flush(() => fireEvent.click(empty.getByRole("button", { name: "Clear filter" })));
    expect(rowIds(empty)).toEqual(["only"]);
  });

  it("shows repeated and stale interruption previews with the bubble copy", () => {
    const view = directory({
      threads: [
        summary("repeated", "Root", "u2", "idle", {
          latest: {
            at: "2026-01-01T09:58:00.000Z",
            preview:
              "I could not continue after the interruption: the service restarted several times in a row.",
          },
        }),
        summary("stale", "Root", "u2", "idle", {
          latest: {
            at: "2026-01-01T09:49:00.000Z",
            preview:
              "I could not continue after the interruption: the service was offline for a while.",
          },
        }),
      ],
    });
    const repeated = rowButtons(view).find((row) => row.dataset.threadId === "repeated")!;
    const stale = rowButtons(view).find((row) => row.dataset.threadId === "stale")!;
    expect(repeated.querySelector("[data-thread-preview]")?.textContent).toBe(
      t("chat.failure.interrupted.repeated"),
    );
    expect(stale.querySelector("[data-thread-preview]")?.textContent).toBe(
      t("chat.failure.interrupted.stale"),
    );
    expect(repeated.getAttribute("aria-label")).toContain(t("chat.failure.interrupted.repeated"));
    expect(stale.getAttribute("aria-label")).toContain(t("chat.failure.interrupted.stale"));
  });

  it("counts working by running work only and waiting only by my own requests", () => {
    const view = directory({
      threads: [
        summary("running-main", "Running main", "u2", "working", {
          latest: { at: "2026-01-01T09:58:00.000Z" },
        }),
        summary("running-bg", "Running background", "u2", "idle", {
          latest: { at: "2026-01-01T09:49:00.000Z" },
          background: [{ subagent: "s1", title: "Research", status: "running", run: "sub1" }],
        }),
        summary("queued-bg", "Queued background", "u2", "idle", {
          latest: { at: "2026-01-01T09:43:00.000Z" },
          background: [{ subagent: "s2", title: "Review", status: "queued", run: "sub2" }],
        }),
        summary("coding", "Coding topic", "u2", "idle", {
          latest: { at: "2026-01-01T09:31:00.000Z" },
        }),
      ],
      codingThread: (id) => (id === "coding" ? { running: 2, bot: "b1" } : null),
      waitingByThread: new Map(),
    });
    flush(() => fireEvent.click(filterButton(view)));
    const options = filterOptions();
    const count = (label: string) =>
      options.find((option) => option.textContent?.includes(label))?.textContent;
    expect(count("Working")).toBe("Working3");
    expect(count("Waiting on you")).toBe("Waiting on you0");
  });

  it("keeps task state words out of the Chinese directory", () => {
    flush(() => setLocale("zh-CN"));
    const view = directory({
      threads: [
        summary("plain", "Plain idle thread", "u2", "idle", {
          latest: { at: "2026-01-01T09:59:00.000Z" },
        }),
        summary("claimed", "Claimed thread", "u2", "idle", {
          latest: { at: "2026-01-01T09:58:00.000Z" },
        }),
        summary("blocked", "Blocked thread", "u2", "idle", {
          latest: { at: "2026-01-01T09:49:00.000Z" },
        }),
        summary("waiting", "Waiting thread", "u2", "idle", {
          latest: { at: "2026-01-01T09:43:00.000Z" },
        }),
      ],
      waitingByThread: new Map(),
      tasks: [
        taskOf("tk-claimed", "claimed", "claimed"),
        taskOf("tk-blocked", "blocked", "blocked"),
        taskOf("tk-waiting", "waiting", "waiting"),
      ],
    });
    const label = (id: string) =>
      rowButtons(view)
        .find((row) => row.dataset.threadId === id)
        ?.getAttribute("aria-label") ?? "";
    expect(label("plain")).not.toContain("未运行");
    expect(label("claimed")).not.toContain("未运行");
    expect(label("claimed")).not.toContain("任务 ·");
    expect(label("blocked")).toContain("受阻");
    expect(label("blocked")).not.toContain("任务 ·");
    expect(label("waiting")).not.toContain("任务 · 待开始");
    expect(view.container.textContent).not.toContain("最新消息在前");
    expect(view.container.textContent).not.toContain("已认领");
  });

  it("distinguishes idle, failed, and background-running active Tasks and exposes on-demand filtering", async () => {
    const view = directory({
      threads: [
        summary("idle-task", "Idle task", "u2", "idle", {
          latest: { at: "2026-01-01T09:58:00.000Z" },
        }),
        summary("failed-task", "Failed run task", "u2", "failed", {
          latest: { at: "2026-01-01T09:55:00.000Z" },
        }),
        summary("bg-task", "Background process task", "u2", "idle", {
          latest: { at: "2026-01-01T09:50:00.000Z" },
        }),
        summary("plain-idle", "Plain conversation", "u2", "idle", {
          latest: { at: "2026-01-01T09:45:00.000Z" },
        }),
      ],
      tasks: [
        taskOf("tk-idle", "idle-task", "in_progress"),
        taskOf("tk-failed", "failed-task", "in_progress"),
        taskOf("tk-bg", "bg-task", "in_progress"),
      ],
      runningProcessesByThread: new Map([["bg-task", 1]]),
      waitingByThread: new Map(),
    });
    expect(matching(view, "Idle task")?.textContent).not.toContain("Task ·");
    expect(matching(view, "Idle task")?.textContent).not.toContain("Not running");
    expect(matching(view, "Idle task")?.getAttribute("aria-label")).not.toContain("Task ·");
    expect(matching(view, "Idle task")?.getAttribute("aria-label")).not.toContain("Not running");
    expect(matching(view, "Failed run task")?.textContent).toContain("Run failed");
    expect(matching(view, "Failed run task")?.textContent).not.toContain("Task · In progress");
    expect(matching(view, "Background process task")?.textContent).toContain("Working");
    expect(matching(view, "Background process task")?.textContent).not.toContain("Not running");
    expect(matching(view, "Plain conversation")?.textContent).not.toContain("Not running");

    flush(() => fireEvent.click(filterButton(view)));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeTruthy());
    const notRunning = filterOptions().find((option) =>
      option.textContent?.includes("Not running"),
    );
    expect(notRunning?.textContent?.replace(/\s+/g, " ").trim()).toBe("Not running2");
    flush(() => fireEvent.click(notRunning!));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());
    expect(rowIds(view)).toEqual(["idle-task", "failed-task"]);

    // While process reads are still settling, active Tasks stay quiet rather than flashing Not running.
    cleanup();
    const loading = directory({
      threads: [
        summary("idle-task", "Idle task", "u2", "idle", {
          latest: { at: "2026-01-01T09:58:00.000Z" },
        }),
      ],
      tasks: [taskOf("tk-idle", "idle-task", "in_progress")],
      processesReady: false,
      waitingByThread: new Map(),
    });
    expect(matching(loading, "Idle task")?.textContent).not.toContain("Not running");
    expect(matching(loading, "Idle task")?.getAttribute("aria-label")).not.toContain("Not running");
    flush(() => fireEvent.click(filterButton(loading)));
    expect(filterOptions().some((option) => option.textContent?.includes("Not running"))).toBe(
      false,
    );

    // The filter sheet keeps both counts available.
    cleanup();
    const both = directory({
      threads: [
        summary("idle-task", "Idle task", "u2", "idle", {
          latest: { at: "2026-01-01T09:58:00.000Z" },
        }),
        summary("wait-thread", "Waiting thread", "u2", "waiting", {
          latest: { at: "2026-01-01T09:59:00.000Z" },
        }),
      ],
      tasks: [taskOf("tk-idle", "idle-task", "in_progress")],
      waitingByThread: new Map([
        ["wait-thread", { kind: "question", bot: "b1", prompt: "Confirm?" }],
      ]),
    });
    flush(() => fireEvent.click(filterButton(both)));
    const bothOptions = filterOptions().map((option) =>
      option.textContent?.replace(/\s+/g, " ").trim(),
    );
    expect(bothOptions).toContain("Waiting on you1");
    expect(bothOptions).toContain("Not running1");

    // When no unattended active Task exists, the shortcut pill and filter option stay hidden.
    cleanup();
    const quiet = directory({
      threads: [summary("plain-only", "Plain only", "u2", "idle")],
      waitingByThread: new Map(),
    });
    expect(quiet.queryByRole("button", { name: /Not running/ })).toBeNull();
    flush(() => fireEvent.click(filterButton(quiet)));
    expect(filterOptions().some((option) => option.textContent?.includes("Not running"))).toBe(
      false,
    );
  });

  it("keeps scheduled and recent Tasks out of the directory pills and filters stalled Tasks", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T10:00:00.000Z"));
    try {
      const now = Date.now();
      const recent = new Date(now - 5 * 60_000).toISOString();
      const edge = new Date(now - (9 * 60_000 + 59_000)).toISOString();
      const stale = new Date(now - 2 * 3_600_000).toISOString();
      const view = directory({
        threads: [
          {
            ...summary("wake", "Scheduled task", "u2", "idle", { latest: { at: stale } }),
            next_wake_at: new Date(now + 5 * 60_000).toISOString(),
          },
          summary("recent", "Recent task", "u2", "idle", { latest: { at: recent } }),
          summary("edge", "Edge task", "u2", "idle", { latest: { at: edge } }),
          summary("stale", "Stale task", "u2", "idle", { latest: { at: stale } }),
          summary("failed", "Failed task", "u2", "failed", { latest: { at: recent } }),
        ],
        tasks: [
          taskOf("tk-wake", "wake", "in_progress"),
          taskOf("tk-recent", "recent", "in_progress"),
          taskOf("tk-edge", "edge", "in_progress"),
          taskOf("tk-stale", "stale", "in_progress"),
          taskOf("tk-failed", "failed", "in_progress"),
        ],
        waitingByThread: new Map(),
      });
      for (const title of ["Scheduled task", "Recent task", "Edge task", "Stale task"]) {
        expect(matching(view, title)?.textContent).not.toContain("Task ·");
        expect(matching(view, title)?.textContent).not.toContain("Not running");
        expect(matching(view, title)?.getAttribute("aria-label")).not.toContain("Not running");
      }
      expect(matching(view, "Failed task")?.textContent).toContain("Run failed");
      flush(() => fireEvent.click(filterButton(view)));
      expect(
        filterOptions()
          .find((option) => option.textContent?.includes("Not running"))
          ?.textContent?.replace(/\s+/g, " ")
          .trim(),
      ).toBe("Not running2");
      flush(() =>
        fireEvent.click(
          document.querySelector<HTMLButtonElement>('[role="dialog"] button[aria-label="Close"]')!,
        ),
      );
      expect(document.querySelector('[role="dialog"]')).toBeNull();

      // 9m59s is still inside the grace period; the next 30s tick crosses 10m
      // and the shared ticker refreshes the filter count without a reload.
      vi.advanceTimersByTime(30_000);
      flush();
      expect(matching(view, "Edge task")?.textContent).not.toContain("Not running");
      flush(() => fireEvent.click(filterButton(view)));
      expect(
        filterOptions()
          .find((option) => option.textContent?.includes("Not running"))
          ?.textContent?.replace(/\s+/g, " ")
          .trim(),
      ).toBe("Not running3");
    } finally {
      cleanup();
      vi.useRealTimers();
    }
  });

  it("offers the waiting filter through the filter sheet", () => {
    const view = directory({
      threads: [summary("t1", "Waiting", "u2", "idle")],
      waitingByThread: new Map(),
    });
    expect(view.queryByRole("button", { name: /Waiting on you/ })).toBeNull();
    flush(() => fireEvent.click(filterButton(view)));
    expect(filterOptions().some((option) => option.textContent?.includes("Waiting on you"))).toBe(
      true,
    );
  });

  it("restores focus to the returned row or nearest neighbour without moving scroll", async () => {
    const [items, setItems] = createSignal([
      summary("a", "Alpha", "u2", "idle"),
      summary("b", "Beta", "u2", "idle"),
      summary("c", "Gamma", "u2", "idle"),
    ]);
    const [restore, setRestore] = createSignal<string | null>(null);
    const restored = vi.fn();
    const view = render(() => (
      <GroupThreads
        group={group}
        users={users}
        bots={bots}
        threads={items()}
        loaded
        loading={false}
        error={null}
        onRetry={() => {}}
        onOpen={() => {}}
        accountId="u1"
        activeThreadId="b"
        restoreFocus={restore()}
        onFocusRestored={restored}
      />
    ));
    const body = view.container.querySelector<HTMLElement>("[data-reading-body]")!;
    body.scrollTop = 120;
    const beta = matching(view, "Beta")!;
    flush(() => fireEvent.click(beta));
    flush(() => setRestore("b"));
    await waitFor(() => expect(document.activeElement?.getAttribute("data-thread-id")).toBe("b"));
    expect(body.scrollTop).toBe(120);
    expect(restored).toHaveBeenCalledTimes(1);

    flush(() => setRestore(null));
    body.scrollTop = 80;
    flush(() => fireEvent.click(beta));
    flush(() =>
      setItems([summary("a", "Alpha", "u2", "idle"), summary("c", "Gamma", "u2", "idle")]),
    );
    flush(() => setRestore("b"));
    await waitFor(() => expect(restored).toHaveBeenCalledTimes(2));
    expect(body.scrollTop).toBe(80);
    expect(document.activeElement?.getAttribute("data-thread-id")).toBe("a");

    flush(() => setRestore(null));
    flush(() => setItems([]));
    flush(() => setRestore("b"));
    await waitFor(() => expect(restored).toHaveBeenCalledTimes(3));
    expect(document.activeElement).toBe(filterButton(view));
  });

  it("keeps the desktop filter bar and drops the task pills", () => {
    viewport.setWidth(1024);
    const view = directory({
      threads: [
        summary("t1", "Idle task", "u2", "idle", {
          latest: { at: "2026-01-01T09:58:00.000Z" },
        }),
      ],
      tasks: [taskOf("tk-idle", "t1", "in_progress")],
      waitingByThread: new Map(),
    });
    expect(view.container.querySelector("[data-reading-bar]")?.textContent).not.toContain(
      "Newest messages first",
    );
    expect(view.queryByRole("button", { name: /Not running/ })).toBeNull();
    expect(
      view.container
        .querySelector("[data-reading-bar]")
        ?.contains(view.getByRole("button", { name: "Filter" })),
    ).toBe(true);
    expect(matching(view, "Idle task")?.textContent).not.toContain("Task · Not running");
  });

  it("omits the phone reading bar when there is no condition or request", () => {
    const view = directory({
      threads: [summary("t1", "Quiet topic", "u2", "idle")],
      waitingByThread: new Map(),
    });
    expect(view.container.querySelector("[data-reading-bar]")).toBeNull();
  });

  it("copies a desktop Thread link from the row context menu and yields a text selection", async () => {
    viewport.setWidth(1024);
    setSpaceExternalOrigin("https://neha.example");
    const writeText = vi.fn(async () => {});
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const view = directory({
      threads: [summary("t1", "Topic one", "u2", "idle")],
      waitingByThread: new Map(),
    });
    const row = view.getByRole<HTMLButtonElement>("button", { name: /Topic one/ });
    expect(row.dataset.threadId).toBe("t1");
    flush(() =>
      fireEvent.contextMenu(row, {
        bubbles: true,
        cancelable: true,
        button: 2,
        clientX: 40,
        clientY: 60,
      }),
    );
    const menu = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="menu"]');
      if (!found) throw new Error("no row menu");
      return found;
    });
    expect(menu.querySelectorAll('[role="menuitem"]')).toHaveLength(1);
    flush(() =>
      fireEvent.click(within(document.body).getByRole("menuitem", { name: "Copy link" })),
    );
    await waitFor(() =>
      expect(writeText).toHaveBeenCalledWith("https://neha.example/?chat=g1&thread=t1"),
    );
    await waitFor(() =>
      expect(document.querySelector("[data-chat-receipt]")?.textContent).toBe("Link copied"),
    );
    expect(view.getAllByRole("status")).toHaveLength(1);
    expect(view.getByRole("status").textContent).toBe("Link copied");

    // A selected row text hands the right-click to the native menu.
    vi.spyOn(window, "getSelection").mockReturnValue({
      toString: () => "Topic one",
      rangeCount: 1,
      getRangeAt: () => ({ intersectsNode: () => true }),
      anchorNode: row,
      focusNode: row,
    } as unknown as Selection);
    const selected = new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
      button: 2,
    });
    flush(() => row.dispatchEvent(selected));
    expect(selected.defaultPrevented).toBe(false);
    expect(document.querySelector('[role="menu"]')).toBeNull();

    // Keyboard Shift+F10 opens the same single-item menu.
    vi.restoreAllMocks();
    flush(() => fireEvent.keyDown(row, { key: "F10", shiftKey: true }));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(within(document.body).getByRole("menuitem", { name: "Copy link" })).toBeTruthy();
  });

  it("keeps the phone row free of the desktop context menu", async () => {
    viewport.setWidth(390);
    const view = directory({
      threads: [summary("t1", "Phone topic", "u2", "idle")],
      waitingByThread: new Map(),
    });
    const row = view.getByRole<HTMLButtonElement>("button", { name: /Phone topic/ });
    expect(row.getAttribute("aria-keyshortcuts")).toBeNull();
    flush(() => fireEvent.contextMenu(row, { bubbles: true, cancelable: true, button: 2 }));
    await Promise.resolve();
    expect(document.querySelector('[role="menu"]')).toBeNull();
  });

  it("returns focus to the desktop row when Escape closes its context menu", async () => {
    viewport.setWidth(1024);
    const view = directory({
      threads: [summary("t1", "Topic one", "u2", "idle")],
      waitingByThread: new Map(),
    });
    const row = view.getByRole<HTMLButtonElement>("button", { name: /Topic one/ });
    expect(row.getAttribute("aria-keyshortcuts")).toBe("ContextMenu Shift+F10");
    row.focus();
    flush(() => fireEvent.keyDown(row, { key: "F10", shiftKey: true }));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    await waitFor(() => expect(document.activeElement).not.toBe(row));
    expect(closeShortcutLayer()).toBe(true);
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(row));
  });

  it("marks sheet groups by filter enum and keeps mark-all-read quiet without a check", async () => {
    const view = directory({
      threads: [summary("t1", "Waiting", "u1", "idle"), summary("t2", "Unread", "u2", "idle")],
      waitingByThread: new Map([
        ["t1", { prompt: "Approve?", bot: "b1", kind: "approval" as const }],
      ]),
      unreadThreads: { t2: unread("t2", "Unread") },
      onMarkAllRead: () => {},
    });
    flush(() => fireEvent.click(filterButton(view)));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeTruthy());
    const options = filterOptions();
    const option = (label: string) => options.find((item) => item.textContent?.includes(label))!;
    expect(option("Waiting on you").hasAttribute("data-group-start")).toBe(true);
    expect(option("Working").hasAttribute("data-group-start")).toBe(false);
    expect(option("Unread").hasAttribute("data-group-start")).toBe(true);
    expect(option("Archived").hasAttribute("data-group-start")).toBe(true);
    expect(option("All").hasAttribute("data-group-start")).toBe(false);
    const read = option("Mark all read");
    expect(read.classList.contains("group-reading__option--read")).toBe(true);
    expect(read.querySelector("use")).toBeNull();
  });

  it("portals the original filter button to the view-band host without a directory duplicate", async () => {
    const host = document.createElement("div");
    document.body.appendChild(host);
    try {
      const view = directory({ filterMount: host });
      const portaled = await waitFor(() => {
        const button = host.querySelector<HTMLButtonElement>('button[aria-label="Filter"]');
        if (!button) throw new Error("no portaled filter button");
        return button;
      });
      expect(view.queryByRole("button", { name: "Filter" })).toBeNull();
      expect(view.container.querySelector("[data-reading-bar]")).toBeNull();
      expect(portaled.getAttribute("aria-label")).toBe("Filter");
      expect(portaled.getAttribute("aria-haspopup")).toBe("dialog");
      expect(portaled.getAttribute("aria-expanded")).toBe("false");
      flush(() => fireEvent.click(portaled));
      await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeTruthy());
      flush(() =>
        fireEvent.click(
          document.querySelector<HTMLButtonElement>('[role="dialog"] button[aria-label="Close"]')!,
        ),
      );
      await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());
      await waitFor(() => expect(document.activeElement).toBe(portaled));
    } finally {
      host.remove();
    }
  });

  it("keeps the view-band host empty until the directory has loaded", async () => {
    const host = document.createElement("div");
    document.body.appendChild(host);
    try {
      const view = directory({ loaded: false, loading: true, filterMount: host });
      await Promise.resolve();
      expect(host.querySelector('button[aria-label="Filter"]')).toBeNull();
      expect(view.queryByRole("button", { name: "Filter" })).toBeNull();
      expect(view.container.querySelector("[data-reading-bar]")).toBeNull();
    } finally {
      host.remove();
    }
  });

  it("renders the empty list with the no-requests copy under the waiting filter", async () => {
    const view = directory({
      threads: [summary("only", "Only", "u1", "idle")],
      waitingByThread: new Map(),
    });
    await chooseFilter(view, "Waiting on you");
    expect(view.container.textContent).toContain("Nothing is waiting on you.");
    expect(rowButtons(view)).toHaveLength(0);
    const filter: DirectoryFilter = "waiting";
    expect(filter).toBe("waiting");
  });

  it("suppresses stale live indicators when connectionUncertain without falsely marking active Tasks Not running", () => {
    const view = directory({
      threads: [
        summary("t-wait", "Alpha topic", "u1", "waiting"),
        summary("t-work", "Beta topic", "u2", "working"),
        {
          ...summary("t-queue", "Gamma topic", "u2", "idle"),
          background: [{ subagent: "s1", title: "Sub", status: "queued", run: "r1" }],
        } as unknown as ThreadSummary,
        summary("t-task", "Delta topic", "u2", "idle"),
      ],
      tasks: [taskOf("tk-active", "t-task", "in_progress")],
      waitingByThread: new Map([
        ["t-wait", { prompt: "Approval needed", bot: "b1", kind: "approval" as const }],
      ]),
      codingThread: (id) => (id === "t-work" ? { running: 2, bot: "b1" } : null),
      processesReady: true,
      connectionUncertain: true,
    });

    const text = view.container.textContent ?? "";
    expect(text).not.toContain("Approval needed");
    expect(text).not.toContain("Working");
    expect(text).not.toContain("Queued");
    expect(text).not.toContain("Not running");
    for (const button of rowButtons(view)) {
      const label = button.getAttribute("aria-label") ?? "";
      expect(label).not.toContain("Approval needed");
      expect(label).not.toContain("Working");
      expect(label).not.toContain("Queued");
      expect(label).not.toContain("Not running");
      expect(label).not.toContain("coding");
    }
  });

  it("localizes historical interrupted failure previews in Chinese", () => {
    setLocale("zh-CN");
    const raw =
      "I could not continue after the interruption: step 35's shell action never returned and cannot be verified.";
    const view = directory({
      threads: [
        summary("t-int", raw, "u1", "idle", {
          latest: { author: { kind: "bot", id: "b1" }, preview: raw },
        }),
        summary("t-wait-int", raw, "u1", "waiting", {
          latest: { author: { kind: "bot", id: "b1" }, preview: raw },
        }),
      ],
      waitingByThread: new Map([
        ["t-wait-int", { prompt: "", bot: "b1", kind: "approval" as const }],
      ]),
    });
    const rows = rowButtons(view);
    expect(rows).toHaveLength(2);
    const normal = rows.find((row) => row.dataset.threadId === "t-int")!;
    expect(normal.textContent).toContain("服务刚刚重启");
    expect(normal.getAttribute("aria-label")).toContain("服务刚刚重启");
    expect(normal.textContent).not.toContain("I could not continue");
    expect(normal.textContent).not.toContain("shell action");
    expect(normal.getAttribute("aria-label")).not.toContain("I could not continue");

    const request = rows.find((row) => row.dataset.threadId === "t-wait-int")!;
    expect(request.textContent).toContain("话题");
    expect(request.textContent).toContain("需要审批");
    expect(request.textContent).not.toContain("服务刚刚重启");
    expect(request.getAttribute("aria-label")).toContain("话题");
    expect(request.getAttribute("aria-label")).not.toContain("服务刚刚重启");
    expect(request.getAttribute("aria-label")).not.toContain("I could not continue");
  });

  it("localizes truncated and empty-reply latest previews without leaking English", () => {
    setLocale("zh-CN");
    const truncated = "I could not answer: the Provider cut the reply at its output limit";
    const empty = "The Model returned an empty reply.";
    const view = directory({
      threads: [
        summary("t-trunc", "Topic root", "u2", "idle", {
          latest: { author: { kind: "bot", id: "b1" }, preview: truncated },
        }),
        summary("t-empty", "Another root", "u2", "idle", {
          latest: { author: { kind: "bot", id: "b1" }, preview: empty },
        }),
        summary("t-normal", "Normal root", "u2", "idle", {
          latest: { author: { kind: "user", id: "u2" }, preview: "Normal latest reply" },
        }),
      ],
    });
    const rows = rowButtons(view);
    const truncRow = rows.find((row) => row.dataset.threadId === "t-trunc")!;
    expect(truncRow.textContent).toContain(t("chat.failure.truncated"));
    expect(truncRow.textContent).not.toContain("Provider cut");
    expect(truncRow.textContent).not.toContain("I could not answer");
    expect(truncRow.getAttribute("aria-label")).toContain(t("chat.failure.truncated"));
    expect(truncRow.getAttribute("aria-label")).not.toContain("Provider cut");

    const emptyRow = rows.find((row) => row.dataset.threadId === "t-empty")!;
    expect(emptyRow.textContent).toContain(t("chat.failure.empty_reply"));
    expect(emptyRow.textContent).not.toContain(empty);
    expect(emptyRow.getAttribute("aria-label")).toContain(t("chat.failure.empty_reply"));
    expect(emptyRow.getAttribute("aria-label")).not.toContain(empty);

    const normalRow = rows.find((row) => row.dataset.threadId === "t-normal")!;
    expect(normalRow.textContent).toContain("Normal latest reply");
  });

  it("localizes a failure sentence carried as a waiting prompt", () => {
    setLocale("zh-CN");
    viewport.restore();
    viewport = stubMatchMedia({ width: 1024 });
    const raw = "I could not answer: the Provider cut the reply at its output limit";
    const view = directory({
      threads: [summary("t-wait", "Waiting root", "u1", "waiting")],
      waitingByThread: new Map([["t-wait", { prompt: raw, bot: "b1", kind: "approval" as const }]]),
    });
    const row = rowButtons(view).find((entry) => entry.dataset.threadId === "t-wait")!;
    expect(row.textContent).toContain(t("chat.failure.truncated"));
    expect(row.textContent).not.toContain("Provider cut");
  });

  it("renders Load earlier threads at the end of All and reports filter changes", async () => {
    const onLoadMore = vi.fn();
    const onFilterChange = vi.fn();
    const view = directory({ hasMore: true, onLoadMore, onFilterChange });
    const more = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: "Load earlier threads" }),
    );
    expect(onFilterChange).toHaveBeenLastCalledWith("all");
    flush(() => fireEvent.click(more));
    expect(onLoadMore).toHaveBeenCalledTimes(1);

    await chooseFilter(view, "Mine");
    expect(onFilterChange).toHaveBeenLastCalledWith("mine");
    expect(view.queryByRole("button", { name: "Load earlier threads" })).toBeNull();
  });

  it("pages the archived Threads from their own filter", async () => {
    const onLoadArchivedMore = vi.fn();
    const view = directory({
      archivedThreads: [summary("a1", "Archived one", "u1", "idle")],
      archivedLoaded: true,
      archivedHasMore: true,
      onLoadArchivedMore,
    });
    await chooseFilter(view, "Archived");
    const more = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: "Load earlier threads" }),
    );
    flush(() => fireEvent.click(more));
    expect(onLoadArchivedMore).toHaveBeenCalledTimes(1);
  });

  it("hides Load earlier threads without an older page and disables it while loading", () => {
    const withoutMore = directory({ hasMore: false, onLoadMore: vi.fn() });
    expect(withoutMore.queryByRole("button", { name: "Load earlier threads" })).toBeNull();
    cleanup();
    const loading = directory({ hasMore: true, loadingMore: true, onLoadMore: vi.fn() });
    const button = loading.getByRole<HTMLButtonElement>("button", { name: "Working…" });
    expect(button.disabled).toBe(true);
  });
});
