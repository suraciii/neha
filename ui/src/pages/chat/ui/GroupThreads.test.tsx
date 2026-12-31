import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  Bot,
  Group,
  TaskState,
  TaskView,
  ThreadSummary,
  UnreadThreadSummary,
  User,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { stubScrollIntoView } from "@/test/browserEnv";
import GroupThreads, { groupReadingSections } from "./GroupThreads";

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
    latest?: { author: { kind: "user" | "bot"; id: string }; preview: string } | null;
    lastActivitySeq?: string;
    participants?: ThreadSummary["thread"]["participants"];
  } = {},
): ThreadSummary {
  return {
    thread: {
      id,
      chat: "g1",
      author: { kind: "user", id: participant },
      preview,
      created: "2026-01-01T09:00:00.000Z",
      created_seq: id,
      reply_count: options.replies ?? 1,
      ...(options.latest === null
        ? {}
        : {
            latest: {
              author: options.latest?.author ?? { kind: "user", id: participant },
              preview: options.latest?.preview ?? "Latest reply",
              at: "2026-01-01T09:05:00.000Z",
              seq: "r-latest",
            },
          }),
      participants: options.participants ?? [{ kind: "user", id: participant }],
      last_activity: "2026-01-01T09:05:00.000Z",
      last_activity_seq: options.lastActivitySeq ?? id,
    },
    status,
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

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  setLocale("en-US");
});

function rowButtons(view: { container: HTMLElement }) {
  return [...view.container.querySelectorAll<HTMLButtonElement>("button[data-thread-id]")];
}

function matching(view: { container: HTMLElement }, text: string) {
  return rowButtons(view).find(
    (row) => row.textContent?.includes(text) || row.getAttribute("aria-label")?.includes(text),
  );
}

function sectionKeys(view: { container: HTMLElement }) {
  return [...view.container.querySelectorAll<HTMLElement>("section[data-group]")].map(
    (section) => section.dataset.group,
  );
}

function rowIds(view: { container: HTMLElement }) {
  return rowButtons(view).map((row) => row.dataset.threadId);
}

function filterOptions() {
  return [...document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button')].filter(
    (button) => button.getAttribute("aria-label") !== "Close",
  );
}

function filterButton(view: { getAllByRole: (role: "button") => HTMLElement[] }) {
  const found = view
    .getAllByRole("button")
    .find((button) => button.textContent?.trim().startsWith("Filter"));
  if (!found) throw new Error("missing filter button");
  return found;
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

  it("projects reading sections in order and keeps server order inside each group", () => {
    const input = [
      summary("recentA", "Recent A", "u2", "idle", { lastActivitySeq: "9" }),
      summary("workingB", "Working B", "u2", "working", { lastActivitySeq: "8" }),
      summary("failedC", "Failed C", "u2", "idle", { lastActivitySeq: "7" }),
      summary("runningD", "Running D", "u2", "idle", { lastActivitySeq: "6" }),
      summary("unreadE", "Unread E", "u2", "idle", { lastActivitySeq: "5" }),
      summary("waitingF", "Waiting F", "u2", "idle", { lastActivitySeq: "4" }),
      summary("recentG", "Recent G", "u1", "idle", { lastActivitySeq: "3" }),
    ];
    const tasks = [
      taskOf("tk-failed", "failedC", "failed"),
      taskOf("tk-done", "recentG", "completed"),
    ];
    const result = groupReadingSections({
      threads: input,
      filter: "all",
      unreadThreads: { unreadE: unread("unreadE", "Unread E") },
      waitingByThread: new Map([
        ["waitingF", { prompt: "Approval needed", bot: "b1", kind: "approval" }],
      ]),
      taskOf: (thread) => tasks.find((task) => task.thread === thread) ?? null,
      codingRunningOf: (thread) => (thread === "runningD" ? 2 : 0),
    });
    expect(result.map((section) => section.key)).toEqual([
      "direct",
      "unread",
      "attention",
      "doing",
      "recent",
      "done",
    ]);
    expect(result.map((section) => section.items.map((item) => item.thread.id))).toEqual([
      ["waitingF"],
      ["unreadE"],
      ["failedC"],
      ["workingB", "runningD"],
      ["recentA"],
      ["recentG"],
    ]);
    // The projection never rewrites a Task's stored state.
    expect(tasks.map((task) => task.state)).toEqual(["failed", "completed"]);
  });

  it("renders direct, unread, attention, doing, todo, recent, and completed sections in order", () => {
    const view = directory({
      threads: [
        summary("recent", "Recent work", "u2", "idle", { lastActivitySeq: "9" }),
        summary("doing", "Doing work", "u2", "working", { lastActivitySeq: "8" }),
        summary("attention", "Failed work", "u2", "idle", { lastActivitySeq: "7" }),
        summary("unread", "Unread work", "u2", "idle", { lastActivitySeq: "6" }),
        summary("direct", "Direct work", "u2", "idle", { lastActivitySeq: "5" }),
        summary("todo", "Todo work", "u2", "idle", { lastActivitySeq: "4" }),
        summary("done", "Done work", "u2", "idle", { lastActivitySeq: "3" }),
      ],
      unreadThreads: { unread: unread("unread", "Unread work") },
      waitingByThread: new Map([
        ["direct", { prompt: "Ship the release?", bot: "b1", kind: "approval" as const }],
      ]),
      tasks: [
        taskOf("tk-attention", "attention", "failed"),
        taskOf("tk-todo", "todo", "ready"),
        taskOf("tk-done", "done", "completed"),
      ],
    });
    expect(sectionKeys(view)).toEqual([
      "direct",
      "unread",
      "attention",
      "doing",
      "todo",
      "recent",
      "done",
    ]);
    expect(rowIds(view)).toEqual([
      "direct",
      "unread",
      "attention",
      "doing",
      "todo",
      "recent",
      "done",
    ]);
    const headings = [
      ...view.container.querySelectorAll<HTMLElement>(
        "section[data-group] h2 button[aria-expanded]",
      ),
    ];
    expect(headings.map((heading) => heading.getAttribute("aria-label"))).toEqual([
      "New replies 1 Collapse",
      "Needs attention 1 Collapse",
      "In progress 1 Collapse",
      "To start 1 Collapse",
      "Recent discussions 1 Collapse",
      "Completed 1 Collapse",
    ]);
    // The first group is named by the tool bar, never painted twice.
    expect(view.container.querySelector("[data-reading-bar]")?.textContent).toContain(
      "Waiting on you",
    );
    expect(view.container.querySelector("[data-reading-bar]")?.textContent).toContain("1");
  });

  it("never folds the direct L1 group or the first group, and folds other groups with their count", async () => {
    const scroll = stubScrollIntoView();
    const view = directory({
      threads: [
        summary("recent", "Recent work", "u2", "idle", { lastActivitySeq: "9" }),
        summary("unread", "Unread work", "u2", "idle", { lastActivitySeq: "8" }),
        summary("direct", "Direct work", "u2", "idle", { lastActivitySeq: "7" }),
      ],
      unreadThreads: { unread: unread("unread", "Unread work") },
      waitingByThread: new Map([
        ["direct", { prompt: "Ship the release?", bot: "b1", kind: "approval" as const }],
      ]),
    });
    const directSection = view.container.querySelector<HTMLElement>('section[data-group="direct"]');
    expect(directSection?.querySelector("button[aria-expanded]")).toBeNull();

    const unreadSection = view.container.querySelector<HTMLElement>('section[data-group="unread"]');
    const fold = unreadSection?.querySelector<HTMLButtonElement>("button[aria-expanded]");
    if (!fold) throw new Error("no unread fold control");
    expect(fold.getAttribute("aria-expanded")).toBe("true");
    expect(fold.getAttribute("aria-label")).toContain("New replies 1 Collapse");
    flush(() => fireEvent.click(fold));
    expect(fold.getAttribute("aria-expanded")).toBe("false");
    expect(fold.getAttribute("aria-label")).toContain("Expand");
    expect(fold.textContent).toContain("1");
    expect(rowIds(view)).toEqual(["direct", "recent"]);

    const jump = view.container.querySelector<HTMLButtonElement>(
      'button[aria-label^="Jump to group"]',
    );
    if (!jump) throw new Error("no jump control");
    expect(jump.getAttribute("aria-label")).toContain("Waiting on you");
    flush(() => fireEvent.click(jump));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    const option = [
      ...document.querySelectorAll<HTMLButtonElement>('[role="menu"] button[role="menuitem"]'),
    ].find((button) => button.textContent?.includes("New replies"));
    if (!option) throw new Error("missing unread jump option");
    flush(() => fireEvent.click(option));
    await waitFor(() =>
      expect(
        unreadSection
          ?.querySelector<HTMLButtonElement>("button[aria-expanded]")
          ?.getAttribute("aria-expanded"),
      ).toBe("true"),
    );
    await waitFor(() => expect(rowIds(view)).toEqual(["direct", "unread", "recent"]));
    expect(scroll.mock).toHaveBeenCalledWith({
      block: "start",
      behavior: "smooth",
    });
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-thread-id")).toBe("unread"),
    );
  });

  it("renders a single group without a fake jump control and names the group in the bar", () => {
    const view = directory({ threads: [summary("only", "Only work", "u2", "idle")] });
    expect(view.container.querySelector('button[aria-label^="Jump to group"]')).toBeNull();
    expect(view.container.querySelector("[data-reading-bar]")?.textContent).toContain(
      "Recent discussions",
    );
    expect(view.container.querySelector("[data-reading-bar]")?.textContent).toContain("1");
  });

  it("updates the current group name after scrolling past the next group header", async () => {
    const view = directory({
      threads: [
        summary("recent", "Recent work", "u2", "idle", { lastActivitySeq: "9" }),
        summary("done", "Done work", "u2", "idle", { lastActivitySeq: "8" }),
      ],
      tasks: [taskOf("tk-done", "done", "completed")],
    });
    let recentTop = 0;
    let doneTop = 120;
    const original = HTMLElement.prototype.getBoundingClientRect;
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      if (this.classList.contains("group-threads__body")) {
        return {
          top: 0,
          bottom: 400,
          height: 400,
          left: 0,
          right: 390,
          width: 390,
          x: 0,
          y: 0,
          toJSON: () => ({}),
        } as DOMRect;
      }
      if (this.classList.contains("group-reading__section")) {
        const top = this.dataset.group === "recent" ? recentTop : doneTop;
        return {
          top,
          bottom: top + 200,
          height: 200,
          left: 0,
          right: 390,
          width: 390,
          x: 0,
          y: top,
          toJSON: () => ({}),
        } as DOMRect;
      }
      return original.call(this);
    });
    const body = view.container.querySelector<HTMLElement>("[data-reading-body]");
    recentTop = -40;
    doneTop = -10;
    body?.dispatchEvent(new Event("scroll"));
    await waitFor(() =>
      expect(
        view.container.querySelector('button[aria-label^="Jump to group"]')?.textContent,
      ).toContain("Completed"),
    );
    recentTop = 0;
    doneTop = 120;
    body?.dispatchEvent(new Event("scroll"));
    await waitFor(() =>
      expect(
        view.container.querySelector('button[aria-label^="Jump to group"]')?.textContent,
      ).toContain("Recent discussions"),
    );
  });

  it("draws the unread dot once per group, keeps the completed mark flat, and names rows accessibly", () => {
    const view = directory({
      threads: [
        summary("direct", "Direct work", "u2", "idle", { replies: 2 }),
        summary("unreadA", "Unread A", "u2", "idle", { replies: 1 }),
        summary("unreadB", "Unread B", "u2", "idle", { replies: 4 }),
        summary("done", "Done work", "u2", "idle", { replies: 0, latest: null }),
      ],
      unreadThreads: {
        direct: unread("direct", "Direct work"),
        unreadA: unread("unreadA", "Unread A"),
        unreadB: unread("unreadB", "Unread B"),
      },
      waitingByThread: new Map([
        ["direct", { prompt: "Ship the release?", bot: "b1", kind: "question" as const }],
      ]),
      tasks: [taskOf("tk-unreadB", "unreadB", "completed"), taskOf("tk-done", "done", "completed")],
    });
    const unreadSection = view.container.querySelector<HTMLElement>('section[data-group="unread"]');
    expect(unreadSection?.querySelectorAll('[data-reading-dot="unread"]')).toHaveLength(1);
    expect(
      unreadSection?.querySelectorAll("button[data-thread-id] [data-reading-dot]"),
    ).toHaveLength(0);
    const unreadB = matching(view, "Unread B");
    expect(unreadB?.textContent).toContain("Completed");
    expect(unreadB?.querySelector('[class~="badge"]')).toBeNull();
    expect(unreadB?.querySelector('[data-reading-mark="completed"] svg')).toBeTruthy();

    const doneRow = matching(view, "Done work");
    expect(doneRow?.classList.contains("group-threads__row--compact")).toBe(true);
    expect(doneRow?.querySelector('[class~="badge"]')).toBeNull();
    expect(doneRow?.textContent).not.toContain("Completed");

    const directRow = matching(view, "Direct work");
    const label = directRow?.getAttribute("aria-label") ?? "";
    expect(label).toContain("Question for you");
    expect(label).toContain("Direct work");
    expect(label).toContain("Ship the release?");
    expect(label).toContain("2 replies");
    expect(label).not.toContain("New replies");
    expect(directRow?.textContent).not.toContain("2 replies");
    expect(directRow?.textContent).not.toContain("members");
    expect(directRow?.textContent).toContain("Question for you");
  });

  it("shows draft as the personal subline without overriding L1 and keeps zero-reply and coding rows honest", () => {
    const view = directory({
      threads: [
        summary("quiet", "Quiet root", "u1", "idle", { replies: 0, latest: null }),
        summary("draft", "Draft topic", "u1", "idle", { replies: 2 }),
        summary("running", "Running root", "u2", "working", { replies: 4 }),
        summary("direct", "Direct root", "u1", "idle", { replies: 2 }),
      ],
      drafts: { draft: "Unsent reply", direct: "Draft under L1" },
      waitingByThread: new Map([
        ["direct", { prompt: "Ship the release?", bot: "b1", kind: "approval" as const }],
      ]),
      codingThread: (thread) => (thread === "running" ? { running: 2, bot: "b1" } : null),
      activeThreadId: "draft",
    });
    const quietRow = matching(view, "Quiet root");
    expect(quietRow).toBeTruthy();
    expect(quietRow?.textContent).not.toContain("replies");

    const draftRow = matching(view, "Draft topic");
    expect(draftRow?.textContent).toContain("Draft");
    expect(draftRow?.textContent).toContain("Unsent reply");
    expect(draftRow?.classList.contains("is-selected")).toBe(true);
    expect(draftRow?.getAttribute("aria-current")).toBe("true");
    expect(draftRow?.querySelector("[data-avatar-engine]")).toBeNull();

    const runningRow = matching(view, "Running root");
    expect(runningRow?.textContent).toContain("2");
    expect(runningRow?.querySelector('[href="/sprite.svg#i-coding"]')).toBeTruthy();
    expect(runningRow?.innerHTML).not.toContain("thread-pulse");
    const runningAvatar = runningRow?.querySelector("[data-reading-avatar]");
    expect(runningAvatar?.textContent).toBe("G");
    expect(runningAvatar?.querySelector("[data-avatar-engine]")).toBeNull();
    expect(runningRow?.textContent).toContain("Grace");

    const directRow = matching(view, "Direct root");
    expect(directRow?.textContent).toContain("Ship the release?");
    expect(directRow?.textContent).not.toContain("Draft under L1");
  });

  it("uses the unified Chinese task state words and English group labels", () => {
    flush(() => setLocale("zh-CN"));
    const zh = directory({
      threads: [
        summary("claimed", "Claimed thread", "u2", "idle"),
        summary("blocked", "Blocked thread", "u2", "idle"),
        summary("waiting", "Waiting thread", "u2", "idle"),
      ],
      tasks: [
        taskOf("tk-claimed", "claimed", "claimed"),
        taskOf("tk-blocked", "blocked", "blocked", { state_reason: "等待负责人 D1–D2" }),
        taskOf("tk-waiting", "waiting", "waiting"),
      ],
    });
    expect(matching(zh, "Claimed thread")?.getAttribute("aria-label")).toContain("进行中");
    expect(matching(zh, "Claimed thread")?.textContent).not.toContain("已认领");
    expect(matching(zh, "Blocked thread")?.textContent).toContain("需要处理");
    expect(matching(zh, "Blocked thread")?.textContent).toContain("等待负责人 D1–D2");
    expect(matching(zh, "Blocked thread")?.textContent).not.toContain("阻塞中");
    expect(matching(zh, "Waiting thread")?.getAttribute("aria-label")).toContain("等前置");
    expect(matching(zh, "Waiting thread")?.textContent).toContain("等待前置任务完成");
    expect(matching(zh, "Waiting thread")?.textContent).not.toContain("等待中");
    zh.unmount();

    flush(() => setLocale("en-US"));
    const en = directory({
      threads: [
        summary("direct", "Direct topic", "u2", "idle"),
        summary("unread", "Unread topic", "u2", "idle"),
        summary("recent", "Recent topic", "u2", "idle"),
        summary("done", "Done topic", "u2", "idle"),
      ],
      unreadThreads: { unread: unread("unread", "Unread topic") },
      waitingByThread: new Map([
        ["direct", { prompt: "Question?", bot: "b1", kind: "question" as const }],
      ]),
      tasks: [taskOf("tk-done", "done", "completed")],
    });
    const headings = [
      ...en.container.querySelectorAll<HTMLElement>("section[data-group] h2 button[aria-expanded]"),
    ];
    expect(headings.map((heading) => heading.getAttribute("aria-label"))).toEqual([
      "New replies 1 Collapse",
      "Recent discussions 1 Collapse",
      "Completed 1 Collapse",
    ]);
    expect(en.container.querySelector("[data-reading-bar]")?.textContent).toContain(
      "Waiting on you",
    );
  });

  it("filters through the mobile option sheet and shows a clearable active filter row", async () => {
    const view = directory({
      threads: [
        summary("t1", "Mine and waiting", "u1", "waiting"),
        summary("t2", "Someone else's", "u2", "working"),
        summary("t3", "Draft Thread", "u2", "idle"),
      ],
      unreadThreads: { t2: unread("t2", "Someone else's") },
      onMarkAllRead: () => {},
    });
    expect(rowButtons(view)).toHaveLength(3);
    expect(view.container.querySelector("[data-reading-filter-info]")).toBeNull();

    flush(() => fireEvent.click(filterButton(view)));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeTruthy());
    expect(
      filterOptions().map((option) => option.textContent?.replace(/\s+/g, " ").trim()),
    ).toEqual(["All3", "Waiting on you1", "Mine1", "Drafts1", "New replies1", "Mark all read"]);
    const drafts = filterOptions().find((option) => option.textContent?.includes("Drafts"));
    flush(() => fireEvent.click(drafts!));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());
    expect(rowIds(view)).toEqual(["t3"]);
    expect(view.container.querySelector("[data-reading-filter-info]")?.textContent).toContain(
      "Drafts",
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Clear filters" })));
    expect(rowButtons(view)).toHaveLength(3);
    expect(view.container.querySelector("[data-reading-filter-info]")).toBeNull();

    // A filter with no match does not pretend the Group has no Threads.
    const empty = directory({ drafts: {}, threads: [summary("only", "Only", "u1", "idle")] });
    await chooseFilter(empty, "Drafts");
    expect(empty.container.textContent).toContain("No Threads match.");
    expect(empty.container.textContent).not.toContain("No Threads yet.");
    expect(empty.container.querySelector("[data-reading-empty] button")).toBeTruthy();
  });

  it("offers Mark all read in the filter sheet only when unread Threads exist", async () => {
    const onMarkAllRead = vi.fn();
    const plain = directory({ onMarkAllRead });
    flush(() => fireEvent.click(filterButton(plain)));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeTruthy());
    expect(filterOptions().some((option) => option.textContent?.includes("Mark all read"))).toBe(
      false,
    );
    const close = document.querySelector<HTMLButtonElement>(
      '[role="dialog"] button[aria-label="Close"]',
    );
    if (!close) throw new Error("no dialog close button");
    flush(() => fireEvent.click(close));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());

    const withUnread = directory({
      onMarkAllRead,
      unreadThreads: { t2: unread("t2", "Someone else's") },
    });
    flush(() => fireEvent.click(filterButton(withUnread)));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeTruthy());
    const mark = filterOptions().find((option) => option.textContent?.includes("Mark all read"));
    if (!mark) throw new Error("no Mark all read option");
    flush(() => fireEvent.click(mark));
    expect(onMarkAllRead).toHaveBeenCalledOnce();
  });

  it("keeps a failed read separate from an empty filtered directory", () => {
    const view = render(() => (
      <GroupThreads
        group={group}
        users={[]}
        bots={[]}
        threads={[]}
        loaded={false}
        loading
        error="The Space cannot complete this request."
        onRetry={() => {}}
        onOpen={() => {}}
        accountId="u1"
      />
    ));
    expect(view.container.textContent).toContain("The Space cannot complete this request.");
    expect(view.container.textContent).not.toContain("No Threads yet.");
    expect(view.queryByRole("button", { name: "Filter" })).toBeNull();
  });

  it("resets the filter when switching Groups while preserving it for updates to the same Group", async () => {
    const [activeGroup, setActiveGroup] = createSignal<Group>(group);
    const view = render(() => (
      <GroupThreads
        group={activeGroup()}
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
      />
    ));
    await chooseFilter(view, "Waiting on you");
    expect(rowIds(view)).toEqual(["t1"]);
    expect(view.container.querySelector("[data-reading-filter-info]")?.textContent).toContain(
      "Waiting on you",
    );

    // Updating the same Group preserves the active filter.
    flush(() => setActiveGroup({ ...group, name: "Launch v2" }));
    expect(rowIds(view)).toEqual(["t1"]);
    expect(view.container.querySelector("[data-reading-filter-info]")).toBeTruthy();

    // Switching to another Group resets the filter back to All.
    flush(() => setActiveGroup({ ...group, id: "g2", name: "Operations" }));
    expect(rowButtons(view)).toHaveLength(3);
    expect(view.container.querySelector("[data-reading-filter-info]")).toBeNull();
  });

  it("keeps Draft Tasks in To start, matching the Board", () => {
    const result = groupReadingSections({
      threads: [summary("draft", "Draft root", "u2", "idle")],
      filter: "all",
      taskOf: (thread) => (thread === "draft" ? taskOf("tk-draft", "draft", "draft") : null),
    });
    expect(
      result.find((section) => section.key === "todo")?.items.map((item) => item.thread.id),
    ).toEqual(["draft"]);
  });

  it("keeps zero-reply rows free of empty latest lines and shows waiting reasons when latest is omitted", () => {
    const nullLatest = summary("quietNull", "Quiet null", "u1", "idle", { replies: 0 });
    const omitted = summary("quietMissing", "Quiet missing", "u1", "idle", {
      replies: 0,
      latest: null,
    });
    const view = directory({
      threads: [
        { ...nullLatest, thread: { ...nullLatest.thread, latest: null } },
        omitted,
        summary("waitingMissing", "Waiting root", "u2", "idle", {
          replies: 0,
          latest: null,
        }),
      ],
      tasks: [taskOf("tk-wait", "waitingMissing", "waiting")],
      drafts: {},
      waitingByThread: new Map(),
    });
    const quiet = matching(view, "Quiet null");
    expect(quiet?.querySelector("[class~='group-threads__latest']")).toBeNull();
    const missing = matching(view, "Quiet missing");
    expect(missing?.querySelector("[class~='group-threads__latest']")).toBeNull();
    const waiting = matching(view, "Waiting root");
    expect(waiting?.textContent).toContain("Waiting for a prerequisite");
    expect(waiting?.querySelector("[class~='group-threads__latest']")).toBeNull();
  });

  it("does not repeat failed words or show the wrong task state on failed rows", () => {
    const view = directory({
      threads: [
        summary("failed", "Broken topic", "u2", "failed", { latest: null }),
        summary("mixed", "Broken mixed", "u2", "failed", { latest: null }),
        summary("taskFailed", "Broken task", "u2", "idle", { latest: null }),
      ],
      tasks: [
        taskOf("tk-mixed", "mixed", "in_progress"),
        taskOf("tk-failed", "taskFailed", "failed", { state_reason: "Failed" }),
      ],
      drafts: {},
      waitingByThread: new Map(),
    });
    const failed = matching(view, "Broken topic");
    expect(failed?.textContent?.match(/Failed/g)).toHaveLength(1);
    expect(failed?.getAttribute("aria-label")?.match(/Failed/g)).toHaveLength(1);
    const mixed = matching(view, "Broken mixed");
    expect(mixed?.textContent?.match(/Failed/g)).toHaveLength(1);
    expect(mixed?.textContent).not.toContain("In progress");
    const taskFailed = matching(view, "Broken task");
    expect(taskFailed?.textContent?.match(/Failed/g)).toHaveLength(1);
    expect(taskFailed?.getAttribute("aria-label")?.match(/Failed/g)).toHaveLength(1);
  });

  it("shows an L1 action word once when the waiting prompt is empty", () => {
    const view = directory({
      threads: [summary("cred", "Credential topic", "u2", "idle", { replies: 0, latest: null })],
      drafts: {},
      waitingByThread: new Map([["cred", { prompt: "", bot: "b1", kind: "credential" as const }]]),
    });
    const row = matching(view, "Credential topic");
    expect(row?.textContent?.match(/Credential needed/g)).toHaveLength(1);
    expect(row?.querySelector("[class~='group-threads__question']")).toBeNull();
    expect(row?.getAttribute("aria-label")?.match(/Credential needed/g)).toHaveLength(1);
  });

  it("draws the avatar of the reply's actual author", () => {
    const view = directory({
      threads: [
        summary("botReply", "Bot topic", "u1", "idle", {
          latest: { author: { kind: "bot", id: "b1" }, preview: "Bot reply" },
        }),
      ],
      drafts: {},
      waitingByThread: new Map(),
      codingThread: (thread) => (thread === "botReply" ? { running: 1, bot: "b2" } : null),
    });
    const row = matching(view, "Bot topic");
    const avatar = row?.querySelector("[data-reading-avatar]");
    expect(avatar?.querySelector("[data-avatar-engine]")).toBeTruthy();
    expect(row?.textContent).toContain("Scout");
  });

  it("labels every section with an existing h2 and keeps fold controls inside it", () => {
    const view = directory({
      threads: [
        summary("direct", "Direct work", "u2", "idle"),
        summary("unread", "Unread work", "u2", "idle"),
        summary("recent", "Recent work", "u2", "idle"),
      ],
      drafts: {},
      unreadThreads: { unread: unread("unread", "Unread work") },
      waitingByThread: new Map([
        ["direct", { prompt: "Ship the release?", bot: "b1", kind: "approval" as const }],
      ]),
    });
    const sections = [...view.container.querySelectorAll<HTMLElement>("section[data-group]")];
    expect(sections.length).toBeGreaterThan(1);
    for (const section of sections) {
      const id = section.getAttribute("aria-labelledby");
      expect(id).toBeTruthy();
      const heading = id ? view.container.querySelector<HTMLElement>(`[id="${id}"]`) : null;
      expect(heading?.tagName).toBe("H2");
      expect(heading?.closest("section")).toBe(section);
    }
    const fold = view.container.querySelector<HTMLButtonElement>(
      'section[data-group="unread"] h2 button[aria-expanded]',
    );
    expect(fold?.closest("h2")?.getAttribute("id")).toBe(
      view.container.querySelector('section[data-group="unread"]')?.getAttribute("aria-labelledby"),
    );
  });

  it("uses an explicit Task title and ignores a canceled Task's title and state", () => {
    const view = directory({
      threads: [
        summary("tracked", "Tracked root", "u2", "idle"),
        summary("dropped", "Someone else's root", "u2", "idle"),
      ],
      tasks: [
        taskOf("tk-tracked", "tracked", "draft", { title: "Ship login polish" }),
        taskOf("tk-dropped", "dropped", "canceled", { title: "Dropped idea" }),
      ],
      drafts: {},
      waitingByThread: new Map(),
    });
    const tracked = matching(view, "Ship login polish");
    expect(tracked).toBeTruthy();
    expect(tracked?.getAttribute("aria-label")).toContain("Draft");
    const dropped = matching(view, "Someone else's root");
    expect(dropped).toBeTruthy();
    expect(dropped?.textContent).not.toContain("Dropped idea");
    expect(dropped?.textContent).not.toContain("Canceled");
    expect(dropped?.getAttribute("aria-label")).not.toContain("Canceled");
  });

  it("filters by Mine and New replies", async () => {
    const view = directory({
      threads: [
        summary("mine", "Mine topic", "u1", "idle"),
        summary("other", "Other topic", "u2", "idle"),
      ],
      drafts: {},
      unreadThreads: { other: unread("other", "Other topic") },
      waitingByThread: new Map(),
    });
    await chooseFilter(view, "Mine");
    expect(rowIds(view)).toEqual(["mine"]);
    await chooseFilter(view, "New replies");
    expect(rowIds(view)).toEqual(["other"]);
  });

  it("hides the bar for a loaded empty Group but keeps it during a refresh failure", () => {
    const empty = directory({ threads: [], drafts: {}, waitingByThread: new Map() });
    expect(empty.queryByRole("button", { name: "Filter" })).toBeNull();
    expect(empty.container.querySelector("[data-reading-bar]")).toBeNull();
    expect(empty.container.textContent).toContain("No Threads yet.");

    const failed = directory({
      threads: [summary("t1", "Kickoff notes", "u2", "idle")],
      drafts: {},
      waitingByThread: new Map(),
      error: "The Space cannot complete this request.",
    });
    expect(failed.queryByRole("button", { name: "Filter" })).toBeTruthy();
    expect(failed.container.textContent).toContain("Kickoff notes");
    expect(failed.container.textContent).toContain("The Space cannot complete this request.");
  });

  it("restores focus to the returned row or the nearest visible neighbour without moving scroll", async () => {
    const [restore, setRestore] = createSignal<string | null>(null);
    const [items, setItems] = createSignal([
      summary("a", "Alpha", "u2", "idle"),
      summary("b", "Beta", "u2", "idle"),
      summary("c", "Gamma", "u2", "idle"),
    ]);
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

    // When the returned row is gone (it moved into a folded group), focus the
    // nearest visible neighbour from the order the reader left.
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
  });
});
