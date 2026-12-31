import { createRoot, createSignal, flush } from "solid-js";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Account, Commands, Group, Message } from "@/shared/api";
import type { GroupMainView } from "../../model/groupView";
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
      flush();
      return dispose;
    });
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
      flush();
      return dispose;
    });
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
});
