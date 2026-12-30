import { cleanup, fireEvent, render } from "@solidjs/testing-library";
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
import GroupThreads from "./GroupThreads";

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

afterEach(() => {
  cleanup();
  setLocale("en-US");
});

function rowButtons(view: { getAllByRole: (role: "button") => HTMLElement[] }) {
  return view
    .getAllByRole("button")
    .filter((button) => button.getAttribute("aria-label")?.startsWith("Open Thread:"));
}

function matching(view: { getAllByRole: (role: "button") => HTMLElement[] }, text: string) {
  return view
    .getAllByRole("button")
    .find((button) => button.getAttribute("aria-label")?.startsWith(`Open Thread: ${text}`));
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

  it("narrows the directory by waiting state, participant, or an unsent draft", () => {
    const view = directory();
    expect(rowButtons(view)).toHaveLength(3);
    const chip = (name: string) =>
      view
        .getAllByRole("button")
        .find(
          (button) => button.hasAttribute("aria-pressed") && button.textContent?.includes(name),
        );
    flush(() => fireEvent.click(chip("Mine")!));
    expect(rowButtons(view).map((row) => row.textContent)).toEqual([
      expect.stringContaining("Mine and waiting"),
    ]);
    flush(() => fireEvent.click(chip("Waiting")!));
    expect(rowButtons(view).map((row) => row.textContent)).toEqual([
      expect.stringContaining("Mine and waiting"),
    ]);
    flush(() => fireEvent.click(chip("Drafts")!));
    expect(rowButtons(view).map((row) => row.textContent)).toEqual([
      expect.stringContaining("Draft Thread"),
    ]);
    flush(() => fireEvent.click(chip("All")!));
    expect(rowButtons(view)).toHaveLength(3);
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
    expect(view.getAllByRole("button").some((button) => button.hasAttribute("aria-pressed"))).toBe(
      false,
    );
  });

  it("renders no duplicate subheader and orders filters as all, waiting, mine, draft", () => {
    const view = directory({
      threads,
      onMarkAllRead: () => {},
      unreadThreads: {
        t1: {
          thread: "t1",
          root_preview: "Mine and waiting",
          reply_count: 1,
          read_seq: "1",
          latest_seq: "2",
          latest_at: "2026-01-01T09:05:00.000Z",
          latest_author: { kind: "bot", id: "b1" },
          latest_preview: "Latest reply",
          latest_file: false,
          latest_card: false,
          has_mention: false,
        },
      },
    });
    expect(view.queryByRole("heading", { level: 2 })).toBeNull();
    expect(view.queryByRole("button", { name: "Back to chat" })).toBeNull();
    const chips = view
      .getAllByRole("button")
      .filter((button) => button.hasAttribute("aria-pressed"));
    expect(chips.map((chip) => chip.textContent)).toEqual([
      "All3",
      "Waiting on you1",
      "Mine1",
      "Drafts1",
    ]);
    const markAll = view.getByRole("button", { name: "Mark all read" });
    expect(chips[chips.length - 1]?.nextElementSibling).toBe(markAll);
  });

  it("moves Mark all read into the filters row when unread Threads exist", () => {
    const onMarkAllRead = vi.fn();
    const view = directory({ onMarkAllRead });
    expect(view.queryByRole("button", { name: "Mark all read" })).toBeNull();

    cleanup();
    const unread: UnreadThreadSummary = {
      thread: "t1",
      root_preview: "Mine and waiting",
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
    const withUnread = directory({ onMarkAllRead, unreadThreads: { t1: unread } });
    flush(() => fireEvent.click(withUnread.getByRole("button", { name: "Mark all read" })));
    expect(onMarkAllRead).toHaveBeenCalledTimes(1);
  });

  it("sorts waiting, unread, active or failed, and recent Threads while keeping backend order inside a band", () => {
    const ordered = [
      summary("recentA", "Recent A", "u2", "idle", { lastActivitySeq: "9" }),
      summary("workingB", "Working B", "u2", "working", { lastActivitySeq: "8" }),
      summary("taskFailedC", "Task failed C", "u2", "idle", { lastActivitySeq: "7" }),
      summary("runningD", "Running D", "u2", "idle", { lastActivitySeq: "6" }),
      summary("unreadE", "Unread E", "u2", "idle", { lastActivitySeq: "5" }),
      summary("waitingF", "Waiting F", "u2", "waiting", { lastActivitySeq: "4" }),
      summary("recentG", "Recent G", "u1", "idle", { lastActivitySeq: "3" }),
    ];
    const view = directory({
      threads: ordered,
      unreadThreads: {
        unreadE: {
          thread: "unreadE",
          root_preview: "Unread E",
          reply_count: 1,
          read_seq: "1",
          latest_seq: "2",
          latest_at: "2026-01-01T09:05:00.000Z",
          latest_author: { kind: "bot", id: "b1" },
          latest_preview: "Latest reply",
          latest_file: false,
          latest_card: false,
          has_mention: false,
        },
      },
      codingThread: (thread) => (thread === "runningD" ? { running: 2, bot: "b1" } : null),
      waitingByThread: new Map([
        ["waitingF", { prompt: "Approval needed", bot: "b1", kind: "approval" as const }],
      ]),
      tasks: [
        {
          task: "tk-failed",
          group: "g1",
          root_message: "taskFailedC",
          thread: "taskFailedC",
          title: "Task failed C",
          owner: "u1",
          assignee: "b1",
          tags: [],
          needs: [],
          state: "failed",
          active_run: null,
          claimed_by: null,
          created: "2026-01-01T00:00:00Z",
          changed_seq: "2",
        },
      ],
    });
    expect(
      rowButtons(view).map((row) => row.getAttribute("aria-label")?.replace("Open Thread: ", "")),
    ).toEqual([
      "Waiting F",
      "Unread E",
      "Working B",
      "Task failed C",
      "Running D",
      "Recent A",
      "Recent G",
    ]);
  });

  it("puts a blocked Task without a card first with its reason and keeps in_progress behind waiting and unread", () => {
    const unread: UnreadThreadSummary = {
      thread: "unread",
      root_preview: "Unread work",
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
    const view = directory({
      threads: [
        summary("progress", "In progress work", "u2", "idle", { lastActivitySeq: "9" }),
        summary("recent", "Recent work", "u2", "idle", { lastActivitySeq: "8" }),
        summary("working", "Working work", "u2", "working", { lastActivitySeq: "7" }),
        summary("unread", "Unread work", "u2", "idle", { lastActivitySeq: "6" }),
        summary("blockedFallback", "Blocked fallback", "u2", "idle", { lastActivitySeq: "5" }),
        summary("blockedReason", "Blocked reason", "u2", "idle", { lastActivitySeq: "4" }),
      ],
      unreadThreads: { unread },
      tasks: [
        taskOf("tk-progress", "progress", "in_progress"),
        taskOf("tk-blocked-reason", "blockedReason", "blocked", {
          state_reason: "Waiting on owner D1–D2",
        }),
        taskOf("tk-blocked-fallback", "blockedFallback", "blocked"),
      ],
    });
    const rows = rowButtons(view);
    expect(rows.map((row) => row.getAttribute("aria-label")?.replace("Open Thread: ", ""))).toEqual(
      [
        "Blocked fallback",
        "Blocked reason",
        "Unread work",
        "Working work",
        "In progress work",
        "Recent work",
      ],
    );
    expect(matching(view, "Blocked reason")?.textContent).toContain("Waiting on owner D1–D2");
    expect(matching(view, "Blocked fallback")?.textContent).toContain("Waiting for a reply");
    expect(matching(view, "In progress work")?.textContent).toContain("In progress");
  });

  it("uses the unified Chinese Task state words on Thread badges", () => {
    flush(() => setLocale("zh-CN"));
    const view = directory({
      threads: [
        summary("claimed", "Claimed thread", "u2", "idle"),
        summary("blocked", "Blocked thread", "u2", "idle"),
        summary("waiting", "Waiting thread", "u2", "idle"),
      ],
      tasks: [
        taskOf("tk-claimed", "claimed", "claimed"),
        taskOf("tk-blocked", "blocked", "blocked"),
        taskOf("tk-waiting", "waiting", "waiting"),
      ],
    });
    const rowFor = (text: string) =>
      [...view.container.querySelectorAll<HTMLButtonElement>("button[data-thread-status]")].find(
        (row) => row.textContent?.includes(text),
      );
    const claimedRow = rowFor("Claimed thread");
    expect(claimedRow?.textContent).toContain("进行中");
    expect(claimedRow?.textContent).not.toContain("已认领");
    const blockedRow = rowFor("Blocked thread");
    expect(blockedRow?.textContent).toContain("需要处理");
    expect(blockedRow?.textContent).not.toContain("阻塞中");
    const waitingRow = rowFor("Waiting thread");
    expect(waitingRow?.textContent).toContain("等前置");
    expect(waitingRow?.textContent).not.toContain("等待中");
    flush(() => setLocale("en-US"));
  });

  it("shows 0-reply roots, waiting prompts with honest fallbacks, titles, badges, avatars, time, meta, and coding", () => {
    const quiet = summary("quiet", "Quiet root", "u1", "idle", {
      replies: 0,
      latest: null,
    });
    const waitingPrompt = summary("waitPrompt", "Wait root", "u1", "idle", {
      replies: 2,
      latest: null,
    });
    const waitingFallback = summary("waitFallback", "Wait fallback", "u1", "idle", {
      replies: 1,
      latest: { author: { kind: "bot", id: "b1" }, preview: "Approval needed" },
    });
    const waitingShort = summary("waitShort", "Wait short", "u1", "idle", {
      replies: 0,
      latest: null,
    });
    const tracked = summary("tracked", "Tracked root", "u2", "idle", {
      replies: 3,
      participants: [
        { kind: "user", id: "u2" },
        { kind: "user", id: "u1" },
      ],
    });
    const running = summary("running", "Running root", "u2", "working", { replies: 4 });
    const view = directory({
      threads: [quiet, waitingPrompt, waitingFallback, waitingShort, tracked, running],
      users,
      bots,
      waitingByThread: new Map([
        ["waitPrompt", { prompt: "Ship the release?", bot: "b1", kind: "approval" }],
        ["waitFallback", { prompt: "", bot: "b1", kind: "question" }],
        ["waitShort", { prompt: "", bot: null, kind: "credential" }],
      ]),
      tasks: [
        {
          task: "tk1",
          group: "g1",
          root_message: "tracked",
          thread: "tracked",
          title: "Ship login polish",
          owner: "u1",
          assignee: "b1",
          tags: [],
          needs: [],
          state: "draft",
          active_run: null,
          claimed_by: null,
          created: "2026-01-01T00:00:00Z",
          changed_seq: "2",
        },
      ],
      codingThread: (thread) => (thread === "running" ? { running: 2, bot: "b1" } : null),
      activeThreadId: "tracked",
    });

    const quietRow = matching(view, "Quiet root");
    expect(quietRow).toBeTruthy();
    expect(quietRow?.textContent).toContain("0 replies");

    const promptRow = matching(view, "Wait root");
    expect(promptRow?.textContent).toContain("Ship the release?");
    expect(promptRow?.textContent).toContain("2 replies");
    expect(promptRow?.querySelector("[data-avatar-engine]")).toBeTruthy();

    const fallbackRow = matching(view, "Wait fallback");
    expect(fallbackRow?.textContent).toContain("Approval needed");

    const shortRow = matching(view, "Wait short");
    expect(shortRow?.textContent).toContain("Credential needed");

    const trackedRow = matching(view, "Ship login polish");
    expect(trackedRow?.textContent).toContain("Draft");
    expect(trackedRow?.textContent).toContain("3 replies");
    expect(trackedRow?.textContent).toContain("2 members");
    expect(trackedRow?.classList.contains("is-selected")).toBe(true);
    expect(trackedRow?.getAttribute("aria-current")).toBe("true");
    expect(trackedRow?.querySelector("[aria-hidden='true']")?.textContent?.trim()).toBe("G");

    const runningRow = matching(view, "Running root");
    expect(runningRow?.textContent).toContain("×2");
    expect(runningRow?.textContent).toContain("4 replies");
    expect(runningRow?.querySelector('[href="/sprite.svg#i-coding"]')).toBeTruthy();
  });

  it("shows Task state badges and explicit titles for tracked Threads while omitting canceled Tasks", () => {
    const view = render(() => (
      <GroupThreads
        group={group}
        users={[]}
        bots={[]}
        threads={threads}
        tasks={[
          {
            task: "tk1",
            group: "g1",
            root_message: "t1",
            thread: "t1",
            title: "Ship login polish",
            owner: "u1",
            assignee: "b1",
            tags: [],
            needs: [],
            state: "draft",
            active_run: null,
            claimed_by: null,
            created: "2026-01-01T00:00:00Z",
            changed_seq: "2",
          },
          {
            task: "tk2",
            group: "g1",
            root_message: "t2",
            thread: "t2",
            title: "Dropped idea",
            owner: "u1",
            assignee: null,
            tags: [],
            needs: [],
            state: "canceled",
            active_run: null,
            claimed_by: null,
            created: "2026-01-01T00:00:00Z",
            changed_seq: "3",
          },
        ]}
        loaded
        loading={false}
        error={null}
        onRetry={() => {}}
        onOpen={() => {}}
      />
    ));
    const rows = rowButtons(view);
    const tracked = rows.find((row) => row.textContent?.includes("Ship login polish"));
    expect(tracked?.textContent).toContain("Draft");
    const other = rows.find((row) => row.textContent?.includes("Someone else's"));
    expect(other?.textContent).not.toContain("Dropped idea");
    expect(other?.textContent).not.toContain("Canceled");
  });

  it("resets the filter when switching Groups while preserving it for updates to the same Group", () => {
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
    const chip = (name: string) => {
      const found = view
        .getAllByRole("button")
        .find(
          (button) => button.hasAttribute("aria-pressed") && button.textContent?.includes(name),
        );
      if (!found) throw new Error(`missing filter chip ${name}`);
      return found;
    };

    flush(() => fireEvent.click(chip("Waiting")));
    expect(chip("Waiting").getAttribute("aria-pressed")).toBe("true");
    expect(rowButtons(view)).toHaveLength(1);

    // Updating the same Group preserves the active filter.
    flush(() => setActiveGroup({ ...group, name: "Launch v2" }));
    expect(chip("Waiting").getAttribute("aria-pressed")).toBe("true");
    expect(rowButtons(view)).toHaveLength(1);

    // Switching to another Group resets the filter back to All.
    flush(() => setActiveGroup({ ...group, id: "g2", name: "Operations" }));
    expect(chip("All").getAttribute("aria-pressed")).toBe("true");
    expect(chip("Waiting").getAttribute("aria-pressed")).toBe("false");
    expect(rowButtons(view)).toHaveLength(3);
  });
});
