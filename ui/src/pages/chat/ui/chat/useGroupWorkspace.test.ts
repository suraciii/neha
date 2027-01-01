import { createRoot, createSignal, flush } from "solid-js";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Account, Commands, Group, Message, TaskView, ThreadSummary } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import type { GroupMainView } from "../../model/groupView";
import { createThreadCache } from "../../model/threadCache";
import { chatPortsFromFlat } from "./chatPorts.testkit";
import { useGroupWorkspace } from "./useGroupWorkspace";

const waitingByThreadMock = vi.hoisted(() => vi.fn());
const groupViewRequestMock = vi.hoisted(() => vi.fn(() => null));

vi.mock("../../model/threadWaiting", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../model/threadWaiting")>();
  waitingByThreadMock.mockImplementation(actual.waitingByThread);
  return { ...actual, waitingByThread: waitingByThreadMock };
});

vi.mock("../../model/groupView", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../model/groupView")>();
  return { ...actual, groupViewRequest: groupViewRequestMock };
});

const account = {
  id: "u1",
  display_name: "Ada",
  role: "owner",
  is_admin: true,
} as Account;

const group = {
  id: "g1",
  owner: "u1",
  name: "Team",
  created: "2026-01-01T00:00:00.000Z",
  members: [],
  status: "idle",
  active_runs: [],
} as Group;

// The Group-only inputs a one-to-one Chat must not read while it mounts or
// stays idle. Each getter counts its reads.
function fixture(initial: Group | null) {
  const [groupValue, setGroup] = createSignal<Group | null>(initial);
  const [messages] = createSignal<Message[]>([]);
  const reads = {
    unreadThreads: 0,
    messages: 0,
    attentionEntries: 0,
    questions: 0,
    groupApprovals: 0,
    credentials: 0,
    conversationId: 0,
    account: 0,
    retiring: 0,
  };
  const flat = {
    get group() {
      return groupValue();
    },
    get messages() {
      reads.messages += 1;
      return messages();
    },
    get attentionEntries() {
      reads.attentionEntries += 1;
      return [];
    },
    get questions() {
      reads.questions += 1;
      return {};
    },
    get groupApprovals() {
      reads.groupApprovals += 1;
      return [];
    },
    get credentials() {
      reads.credentials += 1;
      return [];
    },
    get unreadThreads() {
      reads.unreadThreads += 1;
      return undefined;
    },
    get conversationId() {
      reads.conversationId += 1;
      return "h1";
    },
    get retiring() {
      reads.retiring += 1;
      return false;
    },
    get account() {
      reads.account += 1;
      return account;
    },
    users: [],
    commands: { command: vi.fn() } as unknown as Commands,
  };
  const calls = {
    setGroupView: vi.fn(),
    setThreadId: vi.fn(),
    setOpenedThreadFromBoard: vi.fn(),
    setThreadWide: vi.fn(),
    setThreadFocusRequest: vi.fn(),
    setThreadLocateRequest: vi.fn(),
    resetThreadUpload: vi.fn(),
    openCanvas: vi.fn(),
    closeThread: vi.fn(),
    hasRecordedOverlay: vi.fn(() => false),
    restoreRecordedOverlay: vi.fn(),
  };
  const options = {
    groupView: () => "stream" as GroupMainView,
    setGroupView: calls.setGroupView,
    threadId: () => null,
    setThreadId: calls.setThreadId,
    setOpenedThreadFromBoard: calls.setOpenedThreadFromBoard,
    setThreadWide: calls.setThreadWide,
    setThreadFocusRequest: calls.setThreadFocusRequest,
    setThreadLocateRequest: calls.setThreadLocateRequest,
    streamRoot: () => undefined,
    resetThreadUpload: calls.resetThreadUpload,
    openCanvas: calls.openCanvas,
    closeThread: calls.closeThread,
    hasRecordedOverlay: calls.hasRecordedOverlay,
    restoreRecordedOverlay: calls.restoreRecordedOverlay,
  };
  return { setGroup, reads, calls, ports: chatPortsFromFlat(flat), options };
}

beforeEach(() => {
  waitingByThreadMock.mockClear();
  groupViewRequestMock.mockClear();
});

describe("useGroupWorkspace in a one-to-one Chat", () => {
  it("reads no Group data, runs no Group effect, and reuses stable empty projections", () => {
    const { reads, calls, ports, options } = fixture(null);
    let workspace!: ReturnType<typeof useGroupWorkspace>;
    const dispose = createRoot((dispose) => {
      workspace = useGroupWorkspace(ports, options);
      return dispose;
    });
    flush();
    try {
      // Mounting the hook ran no Group derivation or effect.
      expect(waitingByThreadMock).not.toHaveBeenCalled();
      expect(groupViewRequestMock).not.toHaveBeenCalled();
      expect(reads).toEqual({
        unreadThreads: 0,
        messages: 0,
        attentionEntries: 0,
        questions: 0,
        groupApprovals: 0,
        credentials: 0,
        conversationId: 0,
        account: 0,
        retiring: 0,
      });
      for (const spy of Object.values(calls)) expect(spy).not.toHaveBeenCalled();

      // Reading the Group projections still reads no Group data and returns
      // the same empty values instead of rebuilding them.
      expect(workspace.unreadThreadList()).toBe(workspace.unreadThreadList());
      expect(workspace.waitingThreadIds()).toBe(workspace.waitingThreadIds());
      expect(workspace.threadWaitingByThread()).toBe(workspace.threadWaitingByThread());
      expect(workspace.offscreenUnreadThreads()).toBe(workspace.offscreenUnreadThreads());
      expect(workspace.unreadThreadList()).toHaveLength(0);
      expect(workspace.waitingThreadIds().size).toBe(0);
      expect(workspace.threadWaitingByThread().size).toBe(0);
      expect(workspace.offscreenHasWaiting()).toBe(false);
      expect(workspace.threadView()).toEqual({
        threads: [],
        directoryThreads: [],
        loaded: false,
        loading: true,
        error: null,
      });
      expect(reads).toEqual({
        unreadThreads: 0,
        messages: 0,
        attentionEntries: 0,
        questions: 0,
        groupApprovals: 0,
        credentials: 0,
        conversationId: 0,
        account: 0,
        retiring: 0,
      });
      for (const spy of Object.values(calls)) expect(spy).not.toHaveBeenCalled();
    } finally {
      dispose();
    }
  });

  it("opens the Group projections only when the same Chat becomes a Group", () => {
    const { setGroup, reads, calls, ports, options } = fixture(null);
    let workspace!: ReturnType<typeof useGroupWorkspace>;
    const dispose = createRoot((dispose) => {
      workspace = useGroupWorkspace(ports, options);
      return dispose;
    });
    flush();
    try {
      expect(waitingByThreadMock).not.toHaveBeenCalled();
      setGroup(group);
      flush();
      expect(waitingByThreadMock).toHaveBeenCalled();
      expect(waitingByThreadMock.mock.calls.at(-1)?.[0]).toMatchObject({
        group,
        summaries: expect.any(Array),
      });
      expect(groupViewRequestMock).toHaveBeenCalledTimes(2);
      expect(reads.unreadThreads).toBeGreaterThan(0);
      expect(reads.messages).toBeGreaterThan(0);
      expect(reads.attentionEntries).toBeGreaterThan(0);
      expect(reads.questions).toBe(0);
      expect(reads.groupApprovals).toBe(0);
      expect(reads.credentials).toBe(0);
      expect(reads.conversationId).toBeGreaterThan(0);
      expect(reads.account).toBeGreaterThan(0);
      expect(calls.setGroupView).toHaveBeenCalled();
      expect(calls.hasRecordedOverlay).toHaveBeenCalled();

      // The projections now reflect the Group and still update reactively.
      expect(workspace.waitingThreadIds().size).toBe(0);
      setGroup(null);
      flush();
      expect(workspace.waitingThreadIds().size).toBe(0);
      expect(workspace.threadWaitingByThread().size).toBe(0);
    } finally {
      dispose();
    }
  });

  it("evicts cached Group summaries, tasks, and threads when a switched-away load rejects with 403/404", async () => {
    const cache = createThreadCache();
    cache.saveGroup("g1", { summaries: [], tasks: [] });
    cache.saveThread("g1", "t1", {
      messages: [],
      hasEarlierMessages: false,
      olderCursor: null,
    });
    let rejectThreads!: (reason: unknown) => void;
    let rejectTasks!: (reason: unknown) => void;
    const { setGroup, ports, options } = fixture(null);
    (ports.workspace.commands.command as ReturnType<typeof vi.fn>).mockImplementation(
      (name: string) => {
        if (name === "group_threads_list") {
          return new Promise((_, reject) => {
            rejectThreads = reject;
          });
        }
        if (name === "task_list") {
          return new Promise((_, reject) => {
            rejectTasks = reject;
          });
        }
        return Promise.resolve([]);
      },
    );
    let workspace!: ReturnType<typeof useGroupWorkspace>;
    const dispose = createRoot((dispose) => {
      workspace = useGroupWorkspace(ports, { ...options, threadCache: cache });
      flush();
      return dispose;
    });
    try {
      setGroup(group);
      flush();
      const threadsPromise = workspace.loadThreads("g1");
      const tasksPromise = workspace.loadTasks("g1");
      // Switch to another Group before either read settles.
      setGroup({ ...group, id: "g2", name: "Other" });
      flush();

      rejectThreads(new ProtocolError("forbidden", "no access"));
      await threadsPromise;
      expect(cache.getGroup("g1")).toBeUndefined();
      expect(cache.getThread("g1", "t1")).toBeUndefined();

      // Re-seed g1 and verify loadTasks switched-away 404 also evicts both.
      cache.saveGroup("g1", { summaries: [], tasks: [] });
      cache.saveThread("g1", "t2", {
        messages: [],
        hasEarlierMessages: false,
        olderCursor: null,
      });
      rejectTasks(new ProtocolError("not_found", "group deleted"));
      await tasksPromise;
      expect(cache.getGroup("g1")).toBeUndefined();
      expect(cache.getThread("g1", "t2")).toBeUndefined();
    } finally {
      dispose();
    }
  });

  it("trusts has_archived_tasks and does not probe archived Tasks for a pure Group", async () => {
    const { ports, options } = fixture(group);
    const command = ports.workspace.commands.command as ReturnType<typeof vi.fn>;
    command.mockResolvedValue([]);
    let workspace!: ReturnType<typeof useGroupWorkspace>;
    const dispose = createRoot((dispose) => {
      workspace = useGroupWorkspace(ports, options);
      return dispose;
    });
    flush();
    try {
      await workspace.loadTasks("g1");
      expect(command).toHaveBeenCalledTimes(1);
      expect(command).toHaveBeenCalledWith("task_list", { group: "g1" });
      expect(command).not.toHaveBeenCalledWith("task_list", {
        group: "g1",
        archived: "only",
      });
    } finally {
      dispose();
    }
  });

  it("skips the Board fallback probe when has_archived_tasks is true", async () => {
    const { ports, options } = fixture({ ...group, has_archived_tasks: true });
    options.groupView = () => "board" as GroupMainView;
    const command = ports.workspace.commands.command as ReturnType<typeof vi.fn>;
    command.mockResolvedValue([]);
    let workspace!: ReturnType<typeof useGroupWorkspace>;
    const dispose = createRoot((dispose) => {
      workspace = useGroupWorkspace(ports, options);
      return dispose;
    });
    flush();
    try {
      await workspace.loadTasks("g1");
      expect(command).toHaveBeenCalledTimes(1);
      expect(command).toHaveBeenCalledWith("task_list", { group: "g1" });
    } finally {
      dispose();
    }
  });

  it("probes archived Tasks once for an empty Board view without the presence flag", async () => {
    const { ports, options } = fixture(group);
    options.groupView = () => "board" as GroupMainView;
    const command = ports.workspace.commands.command as ReturnType<typeof vi.fn>;
    command.mockImplementation(async (name: string, args?: Record<string, unknown>) => {
      if (name === "task_list" && args?.archived === "only") return [];
      if (name === "task_list") return [];
      return [];
    });
    let workspace!: ReturnType<typeof useGroupWorkspace>;
    const dispose = createRoot((dispose) => {
      workspace = useGroupWorkspace(ports, options);
      return dispose;
    });
    flush();
    try {
      await workspace.loadTasks("g1");
      expect(command).toHaveBeenCalledWith("task_list", { group: "g1" });
      expect(command).toHaveBeenCalledWith("task_list", {
        group: "g1",
        archived: "only",
      });
    } finally {
      dispose();
    }
  });

  it("loads archived Thread previews when an archived Task has no explicit title", async () => {
    const { ports, options } = fixture({ ...group, has_archived_tasks: true });
    const command = ports.workspace.commands.command as ReturnType<typeof vi.fn>;
    const archivedTask = {
      task: "t1",
      group: "g1",
      root_message: "m1",
      thread: "m1",
      owner: "u1",
      assignee: null,
      tags: [],
      needs: [],
      state: "completed",
      active_run: null,
      claimed_by: null,
      created: "2026-01-01T00:00:00.000Z",
      changed_seq: "1",
      archived_at: "2026-01-02T00:00:00.000Z",
    } as TaskView;
    const archivedThread = {
      thread: {
        id: "m1",
        chat: "g1",
        author: { kind: "user", id: "u1" },
        preview: "Archived preview",
        created: "2026-01-01T00:00:00.000Z",
        created_seq: "1",
        reply_count: 0,
        participants: [{ kind: "user", id: "u1" }],
        last_activity: "2026-01-01T00:00:00.000Z",
        last_activity_seq: "1",
        archived_at: "2026-01-02T00:00:00.000Z",
      },
      status: "idle",
    } as ThreadSummary;
    command.mockImplementation(async (name: string, args?: Record<string, unknown>) => {
      if (name === "task_list" && args?.archived === "only") return [archivedTask];
      if (name === "group_threads_list" && args?.archived === "only") return [archivedThread];
      return [];
    });
    let workspace!: ReturnType<typeof useGroupWorkspace>;
    const dispose = createRoot((dispose) => {
      workspace = useGroupWorkspace(ports, options);
      return dispose;
    });
    flush();
    try {
      await workspace.loadArchivedTasks("g1");
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(command).toHaveBeenCalledWith("group_threads_list", {
        group: "g1",
        archived: "only",
        limit: 30,
      });
      expect(workspace.archivedThreads()).toHaveLength(1);
    } finally {
      dispose();
    }
  });
});

function threadSummary(id: string, seq = id, preview = `Preview ${id}`): ThreadSummary {
  return {
    thread: {
      id,
      chat: "g1",
      author: { kind: "user", id: "u1" },
      preview,
      created: "2026-01-01T00:00:00.000Z",
      created_seq: seq,
      reply_count: 0,
      participants: [{ kind: "user", id: "u1" }],
      last_activity: "2026-01-01T00:00:00.000Z",
      last_activity_seq: seq,
    },
    status: "idle",
  } as ThreadSummary;
}

describe("useGroupWorkspace Thread directory paging", () => {
  it("loads the first page and appends the older page with the last Thread cursor", async () => {
    const firstPage = Array.from({ length: 30 }, (_, index) =>
      threadSummary(`t${index + 1}`, `${index + 1}`),
    );
    const olderPage = [threadSummary("t31", "31"), threadSummary("t32", "32")];
    const { ports, options } = fixture(group);
    const command = ports.workspace.commands.command as ReturnType<typeof vi.fn>;
    command.mockImplementation(async (name: string, args?: Record<string, unknown>) => {
      if (name !== "group_threads_list") return [];
      if (args?.before_seq !== undefined) return olderPage;
      if (args?.threads !== undefined) return [];
      return firstPage;
    });
    let workspace!: ReturnType<typeof useGroupWorkspace>;
    const dispose = createRoot((dispose) => {
      workspace = useGroupWorkspace(ports, options);
      return dispose;
    });
    flush();
    try {
      await workspace.loadThreads("g1");
      expect(command).toHaveBeenCalledWith("group_threads_list", { group: "g1", limit: 30 });
      expect(workspace.summaries()).toHaveLength(30);
      expect(workspace.summariesHasMore()).toBe(true);

      await workspace.loadMoreThreads("g1");
      expect(command).toHaveBeenCalledWith("group_threads_list", {
        group: "g1",
        limit: 30,
        before_seq: "30",
        before_thread: "t30",
      });
      expect(workspace.summaries().map((item) => item.thread.id)).toEqual([
        ...firstPage.map((item) => item.thread.id),
        "t31",
        "t32",
      ]);
      expect(workspace.summariesHasMore()).toBe(false);

      const calls = command.mock.calls.length;
      await workspace.loadMoreThreads("g1");
      expect(command.mock.calls.length).toBe(calls);
    } finally {
      dispose();
    }
  });

  it("dedupes older page rows and guards concurrent load more calls", async () => {
    const firstPage = Array.from({ length: 30 }, (_, index) =>
      threadSummary(`t${index + 1}`, `${index + 1}`),
    );
    let releaseOlder!: (rows: ThreadSummary[]) => void;
    const { ports, options } = fixture(group);
    const command = ports.workspace.commands.command as ReturnType<typeof vi.fn>;
    command.mockImplementation(async (name: string, args?: Record<string, unknown>) => {
      if (name !== "group_threads_list") return [];
      if (args?.before_seq !== undefined) {
        return new Promise<ThreadSummary[]>((resolve) => {
          releaseOlder = resolve;
        });
      }
      if (args?.threads !== undefined) return [];
      return firstPage;
    });
    let workspace!: ReturnType<typeof useGroupWorkspace>;
    const dispose = createRoot((dispose) => {
      workspace = useGroupWorkspace(ports, options);
      return dispose;
    });
    flush();
    try {
      await workspace.loadThreads("g1");
      const firstMore = workspace.loadMoreThreads("g1");
      const secondMore = workspace.loadMoreThreads("g1");
      expect(
        command.mock.calls.filter(
          ([, args]) => (args as { before_seq?: unknown } | undefined)?.before_seq !== undefined,
        ),
      ).toHaveLength(1);
      releaseOlder([threadSummary("t30", "30"), threadSummary("t31", "31")]);
      await Promise.all([firstMore, secondMore]);
      expect(workspace.summaries().map((item) => item.thread.id)).toHaveLength(31);
      expect(workspace.summaries().at(-1)?.thread.id).toBe("t31");
      expect(workspace.summariesHasMore()).toBe(false);
    } finally {
      dispose();
    }
  });

  it("reads referenced Threads by id in chunks and lets the directory copy win", async () => {
    const referenced = Array.from({ length: 205 }, (_, index) =>
      threadSummary(`r${index + 1}`, `r${index + 1}`),
    );
    const { ports, options } = fixture(group);
    const command = ports.workspace.commands.command as ReturnType<typeof vi.fn>;
    command.mockImplementation(async (name: string, args?: Record<string, unknown>) => {
      if (name !== "group_threads_list") return [];
      if (Array.isArray(args?.threads)) {
        const ids = args.threads as string[];
        return referenced.filter((item) => ids.includes(item.thread.id));
      }
      return [];
    });
    let workspace!: ReturnType<typeof useGroupWorkspace>;
    const dispose = createRoot((dispose) => {
      workspace = useGroupWorkspace(ports, options);
      return dispose;
    });
    flush();
    try {
      await workspace.loadThreads("g1");
      await workspace.loadThreadSummaries(
        "g1",
        referenced.map((item) => item.thread.id),
      );
      const idCalls = command.mock.calls.filter(([, args]) =>
        Array.isArray((args as { threads?: unknown } | undefined)?.threads),
      );
      expect(idCalls).toHaveLength(2);
      const chunkOf = (call: unknown[] | undefined) =>
        (call?.[1] as { threads?: string[] } | undefined)?.threads ?? [];
      expect(chunkOf(idCalls[0])).toHaveLength(200);
      expect(chunkOf(idCalls[1])).toEqual(["r201", "r202", "r203", "r204", "r205"]);
      expect(workspace.summaries()).toHaveLength(205);

      command.mockImplementation(async (name: string, args?: Record<string, unknown>) => {
        if (name !== "group_threads_list") return [];
        if (Array.isArray(args?.threads)) {
          return (args.threads as string[]).map((id) => threadSummary(id, id, "Stale referenced"));
        }
        return [threadSummary("r1", "r1", "From directory")];
      });
      await workspace.loadThreads("g1");
      await new Promise((resolve) => setTimeout(resolve, 0));
      const merged = workspace.summaries();
      expect(merged.find((item) => item.thread.id === "r1")?.thread.preview).toBe("From directory");
      expect(merged.find((item) => item.thread.id === "r2")?.thread.preview).toBe(
        "Stale referenced",
      );
      expect(merged).toHaveLength(205);
    } finally {
      dispose();
    }
  });

  it("ignores a failed referenced Thread read", async () => {
    const { ports, options } = fixture(group);
    const command = ports.workspace.commands.command as ReturnType<typeof vi.fn>;
    command.mockImplementation(async (name: string, args?: Record<string, unknown>) => {
      if (name !== "group_threads_list") return [];
      if (Array.isArray(args?.threads)) throw new Error("offline");
      return [];
    });
    let workspace!: ReturnType<typeof useGroupWorkspace>;
    const dispose = createRoot((dispose) => {
      workspace = useGroupWorkspace(ports, options);
      return dispose;
    });
    flush();
    try {
      await workspace.loadThreads("g1");
      await expect(workspace.loadThreadSummaries("g1", ["r1"])).resolves.toBeUndefined();
      expect(workspace.summaries()).toHaveLength(0);
    } finally {
      dispose();
    }
  });
});

describe("useGroupWorkspace directory references and history", () => {
  it("keeps the mine filter's Threads out of the directory pages", async () => {
    const { ports, options } = fixture(group);
    const command = ports.workspace.commands.command as ReturnType<typeof vi.fn>;
    command.mockImplementation(async (name: string, args?: Record<string, unknown>) => {
      if (name !== "group_threads_list") return [];
      if (Array.isArray(args?.threads)) {
        const ids = args.threads as string[];
        return ids.map((id) => threadSummary(id, id));
      }
      return [threadSummary("t1", "1")];
    });
    let workspace!: ReturnType<typeof useGroupWorkspace>;
    const dispose = createRoot((dispose) => {
      workspace = useGroupWorkspace(ports, options);
      return dispose;
    });
    flush();
    try {
      await workspace.loadThreads("g1");
      await workspace.loadMineThreadSummaries("g1", ["p1", "p2"]);
      expect(workspace.summaries().map((item) => item.thread.id)).toEqual(["t1", "p1", "p2"]);
      expect(workspace.directoryThreads().map((item) => item.thread.id)).toEqual(["t1"]);

      // Switching away from mine drops its Threads from every list.
      await workspace.loadMineThreadSummaries("g1", []);
      expect(workspace.summaries().map((item) => item.thread.id)).toEqual(["t1"]);
    } finally {
      dispose();
    }
  });

  it("re-reads held referenced Threads when the directory refreshes", async () => {
    const { ports, options } = fixture(group);
    const command = ports.workspace.commands.command as ReturnType<typeof vi.fn>;
    let preview = "First referenced";
    const gone = new Set<string>();
    command.mockImplementation(async (name: string, args?: Record<string, unknown>) => {
      if (name !== "group_threads_list") return [];
      if (Array.isArray(args?.threads)) {
        const ids = (args.threads as string[]).filter((id) => !gone.has(id));
        return ids.map((id) => threadSummary(id, id, `${preview} ${id}`));
      }
      return [threadSummary("t1", "1")];
    });
    let workspace!: ReturnType<typeof useGroupWorkspace>;
    const dispose = createRoot((dispose) => {
      workspace = useGroupWorkspace(ports, options);
      return dispose;
    });
    flush();
    try {
      await workspace.loadThreads("g1");
      await workspace.loadThreadSummaries("g1", ["t2", "t3"]);
      const previewOf = (id: string) =>
        workspace.summaries().find((item) => item.thread.id === id)?.thread.preview;
      expect(previewOf("t2")).toBe("First referenced t2");

      preview = "Second referenced";
      await workspace.loadThreads("g1");
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(previewOf("t2")).toBe("Second referenced t2");
      expect(previewOf("t3")).toBe("Second referenced t3");

      // A held Thread the Space no longer returns (archived or deleted) leaves
      // the list with the refresh.
      gone.add("t3");
      await workspace.loadThreads("g1");
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(previewOf("t2")).toBe("Second referenced t2");
      expect(previewOf("t3")).toBeUndefined();
    } finally {
      dispose();
    }
  });

  it("keeps only the named Threads from an older Space's whole-directory answer", async () => {
    const { ports, options } = fixture(group);
    const command = ports.workspace.commands.command as ReturnType<typeof vi.fn>;
    command.mockImplementation(async (name: string, args?: Record<string, unknown>) => {
      if (name !== "group_threads_list") return [];
      if (Array.isArray(args?.threads)) {
        return [threadSummary("t1", "1"), threadSummary("t2", "2"), threadSummary("t3", "3")];
      }
      return [];
    });
    let workspace!: ReturnType<typeof useGroupWorkspace>;
    const dispose = createRoot((dispose) => {
      workspace = useGroupWorkspace(ports, options);
      return dispose;
    });
    flush();
    try {
      await workspace.loadThreads("g1");
      await workspace.loadThreadSummaries("g1", ["t2"]);
      expect(workspace.summaries().map((item) => item.thread.id)).toEqual(["t2"]);
    } finally {
      dispose();
    }
  });

  it("does not write a referenced Thread back after its reference went away", async () => {
    const { ports, options } = fixture(group);
    const command = ports.workspace.commands.command as ReturnType<typeof vi.fn>;
    const holder: { release: ((rows: ThreadSummary[]) => void) | null } = { release: null };
    command.mockImplementation(async (name: string, args?: Record<string, unknown>) => {
      if (name !== "group_threads_list") return [];
      if (Array.isArray(args?.threads)) {
        return new Promise<ThreadSummary[]>((resolve) => {
          holder.release = resolve;
        });
      }
      return [];
    });
    let workspace!: ReturnType<typeof useGroupWorkspace>;
    const dispose = createRoot((dispose) => {
      workspace = useGroupWorkspace(ports, options);
      return dispose;
    });
    flush();
    try {
      await workspace.loadThreads("g1");
      const pending = workspace.loadThreadSummaries("g1", ["t1"]);
      await workspace.loadThreadSummaries("g1", []);
      holder.release?.([threadSummary("t1", "1")]);
      await pending;
      expect(workspace.summaries()).toHaveLength(0);
    } finally {
      dispose();
    }
  });

  it("does not write a mine Thread back after leaving the filter", async () => {
    const { ports, options } = fixture(group);
    const command = ports.workspace.commands.command as ReturnType<typeof vi.fn>;
    const holder: { release: ((rows: ThreadSummary[]) => void) | null } = { release: null };
    command.mockImplementation(async (name: string, args?: Record<string, unknown>) => {
      if (name !== "group_threads_list") return [];
      if (Array.isArray(args?.threads)) {
        return new Promise<ThreadSummary[]>((resolve) => {
          holder.release = resolve;
        });
      }
      return [];
    });
    let workspace!: ReturnType<typeof useGroupWorkspace>;
    const dispose = createRoot((dispose) => {
      workspace = useGroupWorkspace(ports, options);
      return dispose;
    });
    flush();
    try {
      await workspace.loadThreads("g1");
      const pending = workspace.loadMineThreadSummaries("g1", ["p1"]);
      await workspace.loadMineThreadSummaries("g1", []);
      holder.release?.([threadSummary("p1", "1")]);
      await pending;
      expect(workspace.summaries()).toHaveLength(0);
    } finally {
      dispose();
    }
  });

  it("never pins an active Thread into the archived list and drops a restored pin", async () => {
    const { ports, options } = fixture(group);
    const command = ports.workspace.commands.command as ReturnType<typeof vi.fn>;
    const archivedBase = threadSummary("t-old", "1");
    const archived = {
      ...archivedBase,
      thread: { ...archivedBase.thread, archived_at: "2026-01-02T00:00:00.000Z" },
    };
    let archivedNow = true;
    command.mockImplementation(async (name: string, args?: Record<string, unknown>) => {
      if (name !== "group_threads_list") return [];
      if (Array.isArray(args?.threads)) {
        return args.archived === "only" &&
          archivedNow &&
          (args.threads as string[]).includes("t-old")
          ? [archived]
          : [];
      }
      if (args?.archived === "only") return archivedNow ? [archived] : [];
      return [];
    });
    let workspace!: ReturnType<typeof useGroupWorkspace>;
    const dispose = createRoot((dispose) => {
      workspace = useGroupWorkspace(ports, options);
      return dispose;
    });
    flush();
    try {
      await workspace.loadThreads("g1");
      // An active Thread read by id never joins the archived list.
      await workspace.loadArchivedThread("g1", "t-active");
      expect(workspace.archivedThreads()).toHaveLength(0);

      // An archived deep-linked Thread pins, and a later restore drops it.
      await workspace.loadArchivedThread("g1", "t-old");
      expect(workspace.archivedThreads().map((item) => item.thread.id)).toEqual(["t-old"]);
      archivedNow = false;
      await workspace.loadArchivedThreads("g1", true);
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(workspace.archivedThreads()).toHaveLength(0);
    } finally {
      dispose();
    }
  });

  it("pages the archived directory with the last Thread cursor", async () => {
    const { ports, options } = fixture(group);
    const firstPage = Array.from({ length: 30 }, (_, index) =>
      threadSummary(`a${index + 1}`, `${index + 1}`),
    );
    const olderPage = [threadSummary("a31", "31"), threadSummary("a32", "32")];
    const command = ports.workspace.commands.command as ReturnType<typeof vi.fn>;
    command.mockImplementation(async (name: string, args?: Record<string, unknown>) => {
      if (name !== "group_threads_list") return [];
      if (args?.archived === "only") {
        return args.before_seq !== undefined ? olderPage : firstPage;
      }
      return [];
    });
    let workspace!: ReturnType<typeof useGroupWorkspace>;
    const dispose = createRoot((dispose) => {
      workspace = useGroupWorkspace(ports, options);
      return dispose;
    });
    flush();
    try {
      await workspace.loadArchivedThreads("g1");
      expect(command).toHaveBeenCalledWith("group_threads_list", {
        group: "g1",
        archived: "only",
        limit: 30,
      });
      expect(workspace.archivedThreads()).toHaveLength(30);
      expect(workspace.archivedThreadsHasMore()).toBe(true);

      await workspace.loadMoreArchivedThreads("g1");
      expect(command).toHaveBeenCalledWith("group_threads_list", {
        group: "g1",
        archived: "only",
        limit: 30,
        before_seq: "30",
        before_thread: "a30",
      });
      expect(workspace.archivedThreads().map((item) => item.thread.id)).toContain("a32");
      expect(workspace.archivedThreadsHasMore()).toBe(false);
    } finally {
      dispose();
    }
  });
});
