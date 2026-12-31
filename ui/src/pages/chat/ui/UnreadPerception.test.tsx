import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { describe, expect, it, vi } from "vitest";
import type {
  Account,
  Bot,
  Group,
  Message,
  ThreadSummary,
  UnreadThreadSummary,
  User,
} from "@/shared/api";
import { commandsOf } from "@/test/builders";
import ChatView from "./ChatView";
import { chatPortsFromFlat } from "./chat/chatPorts.testkit";
import GroupThreads from "./GroupThreads";

const account: Account = {
  id: "u1",
  display_name: "Alice",
  role: "owner",
  is_admin: true,
};

const group: Group = {
  id: "g1",
  name: "Launch",
  owner: "u1",
  created: "2026-01-01T00:00:00Z",
  members: [
    { member: { kind: "user", id: "u1" }, role: "manage" },
    { member: { kind: "bot", id: "b1" }, role: "post" },
  ],
  status: "idle",
  active_runs: [],
};

const users: User[] = [{ id: "u1", display_name: "Alice", role: "owner", authenticator: false }];
const bots: Bot[] = [
  {
    id: "b1",
    name: "Scout",
    owner: "u1",
    chat: "h1",
    computer: "c1",
    access: { kind: "owner_only" },
    manage_bots: false,
    created: "2026-01-01T00:00:00Z",
    full_access: false,
    grants: [],
    read_grants: [],
    computer_access: {},
    thinking: null,
    model: null,
    skills: [],
    mcps: [],
    usage: {
      total: {
        uncached_input: 0,
        cache_read: 0,
        cache_write: 0,
        output: 0,
        reasoning: 0,
        web_search_requests: 0,
      },
      last_7_days: {
        uncached_input: 0,
        cache_read: 0,
        cache_write: 0,
        output: 0,
        reasoning: 0,
        web_search_requests: 0,
      },
      last_30_days: {
        uncached_input: 0,
        cache_read: 0,
        cache_write: 0,
        output: 0,
        reasoning: 0,
        web_search_requests: 0,
      },
      since: null,
    },
  },
];

function summary(id: string, preview: string, latestText: string): ThreadSummary {
  return {
    thread: {
      id,
      chat: "g1",
      author: { kind: "user", id: "u1" },
      preview,
      created: "2026-01-01T00:00:00Z",
      created_seq: "5",
      reply_count: 2,
      participants: [
        { kind: "user", id: "u1" },
        { kind: "bot", id: "b1" },
      ],
      latest: {
        author: { kind: "bot", id: "b1" },
        preview: latestText,
        at: "2026-01-01T00:05:00Z",
        seq: "14",
      },
      last_activity: "2026-01-01T00:05:00Z",
      last_activity_seq: "14",
    },
    status: "idle",
  };
}

describe("GroupThreads and ChatView unread perception", () => {
  it("keeps the time order with an unread dot and invokes Mark all read", async () => {
    const onOpen = vi.fn();
    const onMarkAllRead = vi.fn();
    const unreadThreads: Record<string, UnreadThreadSummary> = {
      t2: {
        thread: "t2",
        root_preview: "Second topic",
        reply_count: 2,
        read_seq: "10",
        latest_seq: "15",
        latest_at: "2026-01-01T00:05:00Z",
        latest_author: { kind: "bot", id: "b1" },
        latest_preview: "Fresh reply",
        latest_file: false,
        latest_card: false,
        has_mention: false,
      },
    };

    const view = render(() => (
      <GroupThreads
        group={group}
        users={users}
        bots={bots}
        threads={[
          summary("t1", "First topic", "Older reply"),
          summary("t2", "Second topic", "Fresh reply"),
        ]}
        loaded={true}
        loading={false}
        error={null}
        onRetry={() => {}}
        onOpen={onOpen}
        accountId="u1"
        unreadThreads={unreadThreads}
        onMarkAllRead={onMarkAllRead}
      />
    ));

    const threadButtons = [
      ...view.container.querySelectorAll<HTMLButtonElement>("button[data-thread-id]"),
    ];
    expect(threadButtons).toHaveLength(2);
    // Same last-Message time: stable Thread ID order, with unread shown in place.
    expect(threadButtons[0]?.textContent).toContain("First topic");
    expect(threadButtons[0]?.getAttribute("data-thread-unread")).toBeNull();
    expect(threadButtons[1]?.textContent).toContain("Second topic");
    expect(threadButtons[1]?.getAttribute("data-thread-unread")).toBe("true");
    expect(threadButtons[1]?.textContent).not.toContain("New replies");
    expect(view.container.querySelector("section[data-group]")).toBeNull();

    fireEvent.click(view.getByRole("button", { name: "Filter" }));
    const mark = await waitFor(() => {
      const found = [
        ...document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button'),
      ].find((option) => option.textContent?.includes("Mark all read"));
      if (!found) throw new Error("no Mark all read option");
      return found;
    });
    fireEvent.click(mark);
    expect(onMarkAllRead).toHaveBeenCalledOnce();
  });

  it("shows continuity divider, unread Thread pill, and off-screen unread Thread strip in ChatView", async () => {
    const messages: Message[] = [
      {
        id: "m1",
        chat: "g1",
        author: { kind: "user", id: "u1" },
        acting: null,
        text: "Earlier root",
        at: "2026-01-01T00:00:00Z",
        seq: "5",
        run: null,
        runs: [],
        file: null,
        files: [],
        card: null,
        mentions: [],
        all_bots: false,
        compacted: false,
      },
      {
        id: "m2",
        chat: "g1",
        author: { kind: "bot", id: "b1" },
        acting: null,
        text: "Fresh group reply",
        at: "2026-01-01T00:02:00Z",
        seq: "12",
        run: null,
        runs: [],
        file: null,
        files: [],
        card: null,
        mentions: [],
        all_bots: false,
        compacted: false,
      },
    ];
    const commands = commandsOf(async (name) => {
      if (name === "group_threads_list") {
        return [summary("m1", "Earlier root", "Latest in thread")];
      }
      if (name === "task_list") return [];
      if (name === "background_process_list") return { processes: [] };
      return {};
    });
    const unreadThreads: Record<string, UnreadThreadSummary> = {
      m1: {
        thread: "m1",
        root_preview: "Earlier root",
        reply_count: 2,
        read_seq: "8",
        latest_seq: "14",
        latest_at: "2026-01-01T00:04:00Z",
        latest_author: { kind: "bot", id: "b1" },
        latest_preview: "Latest in thread",
        latest_file: false,
        latest_card: false,
        has_mention: false,
      },
      "t-older": {
        thread: "t-older",
        root_preview: "Archived topic",
        reply_count: 3,
        read_seq: "3",
        latest_seq: "15",
        latest_at: "2026-01-01T00:05:00Z",
        latest_author: { kind: "bot", id: "b1" },
        latest_preview: "Ping from older thread",
        latest_file: false,
        latest_card: false,
        has_mention: false,
      },
    };

    const view = render(() => {
      const ports = chatPortsFromFlat({
        conversationId: "g1",
        conversationLoaded: true,
        account: account,
        users: users,
        bots: bots,
        groups: [group],
        commands: commands,
        pageEvents: 0,
        bot: null,
        group: group,
        computer: null,
        messages: messages,
        files: {},
        approvals: [],
        credentials: [],
        questions: {},
        submitting: false,
        status: "idle",
        inFlightMode: "queue",
        queue: null,
        busy: false,
        canStop: false,
        stopping: false,
        onStop: () => {},
        activity: null,
        stopped: null,
        focus: null,
        focusMessage: null,
        onFocused: () => {},
        screenOpen: false,
        onScreenToggle: () => {},
        waiting: null,
        waitingRun: null,
        claim: false,
        onClaimed: () => {},
        controlRequestPending: false,
        onControlRequest: () => {},
        deciding: null,
        answering: null,
        decidingQuestion: null,
        error: null,
        draft: "",
        edits: 0,
        onDraft: () => {},
        onEdit: () => {},
        onSend: async () => "sent",
        onDecide: () => {},
        onDecideQuestion: () => {},
        onSaveCredential: () => {},
        onGrantCredential: () => {},
        onDeclineCredential: () => {},
        onAllowAll: () => {},
        onBack: () => {},
        onBot: () => {},
        unreadThreads: unreadThreads,
        openReadSeq: "8",
      });
      return <ChatView {...ports} />;
    });

    // Continuity divider sits above the first unread non-self message (m2, seq 12 > 8).
    expect(view.getByText("New since last visit")).toBeTruthy();

    // Off-screen unread Thread strip names the unloaded older Thread (`t-older`).
    expect(view.getByText(/New replies in “Archived topic”/)).toBeTruthy();

    // On-screen Thread root pill (`m1`) marks unread in its accessible name
    // without showing preview text or a visible "New replies" sticker.
    await waitFor(() => {
      const pill = view.getByRole("button", { name: /Open Thread: Earlier root/ });
      expect(pill.getAttribute("data-thread-unread")).toBe("true");
      expect(pill.getAttribute("aria-label")).toContain("New replies");
      expect(pill.textContent).not.toContain("New replies");
      expect(pill.textContent).not.toContain("Latest in thread");
    });
  });
});
