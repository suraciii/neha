import type { JSX } from "@solidjs/web";
import { createMemo, createRoot, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  BoardView,
  Bot,
  Chat,
  EntityResolve,
  EntityResolveResult,
  FileSummary,
  Group,
  ResolvedEntity,
  TaskView,
} from "@/shared/api";
import type { EntityRefResolution } from "@/shared/ui/Markdown";
import {
  createEntityRefStore,
  type EntityRefBoards,
  type EntityRefChatState,
  type EntityRefCommands,
  entityRefEventInvalidates,
} from "./entityRefStore";

function uuid(n: number): string {
  return `0190a5b0-1234-7abc-8def-${n.toString(16).padStart(12, "0")}`;
}

function emptyChat(): EntityRefChatState {
  return {
    bots: [],
    groups: [],
    chats: [],
    files: {},
    activeChat: null,
    activeGroup: null,
  };
}

function bot(id: string, name: string, extra: Partial<Bot> = {}): Bot {
  return { id, name, ...extra } as Bot;
}

function group(id: string, name: string, extra: Partial<Group> = {}): Group {
  return { id, name, ...extra } as Group;
}

function chat(id: string, bot?: string): Chat {
  return { id, ...(bot === undefined ? {} : { bot }) } as Chat;
}

function board(id: string, name: string, archived = false): BoardView {
  return { board: id, name, archived } as BoardView;
}

function task(id: string, container: string, thread: string, title: string | undefined): TaskView {
  return { task: id, group: container, thread, title } as TaskView;
}

function file(id: string, container: string, name: string, mediaType: string): FileSummary {
  return { id, chat: container, name, media_type: mediaType } as FileSummary;
}

function boardsOf(
  active: BoardView[] = [],
  archived: BoardView[] = [],
  tasks: TaskView[] = [],
): EntityRefBoards {
  return {
    active: () => active,
    archived: () => archived,
    tasks: () => tasks,
  };
}

function resolved(
  id: string,
  kind: ResolvedEntity["kind"],
  title: string,
  extra: Partial<ResolvedEntity> = {},
): ResolvedEntity {
  return { id, kind, title, ...extra };
}

function makeStore(
  options: {
    chat?: EntityRefChatState;
    boards?: EntityRefBoards;
    handler?: (args: EntityResolve) => Promise<EntityResolveResult> | EntityResolveResult;
    open?: (entity: ResolvedEntity) => void;
    renderAvatar?: (entity: ResolvedEntity) => JSX.Element | null;
    now?: () => number;
    ttlMs?: number;
    debounceMs?: number;
  } = {},
) {
  const calls: EntityResolve[] = [];
  let handler = options.handler ?? (() => ({ resolved: [] }));
  const commands: EntityRefCommands = {
    command: (_name, args) => {
      calls.push(args);
      return Promise.resolve().then(() => handler(args));
    },
  };
  const store = createEntityRefStore({
    commands,
    chatState: () => options.chat ?? emptyChat(),
    boards: options.boards ?? boardsOf(),
    open: options.open ?? vi.fn(),
    renderAvatar: options.renderAvatar,
    now: options.now,
    ttlMs: options.ttlMs,
    debounceMs: options.debounceMs ?? 16,
  });
  return {
    store,
    calls,
    setHandler(next: (args: EntityResolve) => Promise<EntityResolveResult> | EntityResolveResult) {
      handler = next;
    },
  };
}

async function settle(ms = 16): Promise<void> {
  vi.advanceTimersByTime(ms);
  for (let index = 0; index < 6; index += 1) {
    await Promise.resolve();
    flush();
  }
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("createEntityRefStore", () => {
  it("answers every hot local entity in L0 without issuing a command", async () => {
    const botId = uuid(1);
    const groupId = uuid(2);
    const boardId = uuid(3);
    const archivedBoardId = uuid(4);
    const taskId = uuid(5);
    const fileId = uuid(6);
    const boardTaskId = uuid(7);
    const chatId = uuid(8);
    const chatFileId = uuid(11);
    const picture = { engine: "grokbot", shape: "blob", gaze: "up", colour: "green" } as const;
    const state: EntityRefChatState = {
      bots: [bot(botId, "Scout", { picture })],
      groups: [group(groupId, "Launch", { archived: true })],
      chats: [chat(chatId, botId)],
      files: {
        [fileId]: file(fileId, groupId, "notes.md", "text/markdown"),
        [chatFileId]: file(chatFileId, chatId, "photo.png", "image/png"),
      },
      activeChat: null,
      activeGroup: null,
    };
    const { store, calls } = makeStore({
      chat: state,
      boards: boardsOf(
        [board(boardId, "Q1")],
        [board(archivedBoardId, "Old", true)],
        [
          task(taskId, groupId, uuid(9), "Ship it"),
          task(boardTaskId, boardId, uuid(10), "Board work"),
        ],
      ),
    });

    const botResult = store.lookup(botId, "bot");
    expect(botResult.status).toBe("resolved");
    if (botResult.status === "resolved") {
      expect(botResult.entity).toMatchObject({
        id: botId,
        kind: "bot",
        title: "Scout",
        bot_picture: picture,
        navigable: true,
      });
    }

    const groupResult = store.lookup(groupId);
    expect(groupResult.status).toBe("resolved");
    if (groupResult.status === "resolved") {
      expect(groupResult.entity).toMatchObject({
        id: groupId,
        kind: "group",
        title: "Launch",
        archived: true,
        navigable: true,
      });
    }

    const boardResult = store.lookup(boardId, "board");
    expect(boardResult.status).toBe("resolved");
    if (boardResult.status === "resolved") {
      expect(boardResult.entity).toMatchObject({
        id: boardId,
        kind: "board",
        title: "Q1",
        navigable: true,
      });
    }
    const archivedBoardResult = store.lookup(archivedBoardId);
    expect(archivedBoardResult.status).toBe("resolved");
    if (archivedBoardResult.status === "resolved") {
      expect(archivedBoardResult.entity).toMatchObject({
        id: archivedBoardId,
        kind: "board",
        archived: true,
      });
    }

    const taskResult = store.lookup(taskId, "task");
    expect(taskResult.status).toBe("resolved");
    if (taskResult.status === "resolved") {
      expect(taskResult.entity).toMatchObject({
        id: taskId,
        kind: "task",
        title: "Ship it",
        subtitle: "Launch",
        container_id: groupId,
        container_kind: "group",
        thread_id: uuid(9),
        navigable: true,
      });
    }
    const boardTaskResult = store.lookup(boardTaskId);
    expect(boardTaskResult.status).toBe("resolved");
    if (boardTaskResult.status === "resolved") {
      expect(boardTaskResult.entity).toMatchObject({
        id: boardTaskId,
        kind: "task",
        title: "Board work",
        subtitle: "Q1",
        container_id: boardId,
        container_kind: "board",
      });
    }

    const fileResult = store.lookup(fileId);
    expect(fileResult.status).toBe("resolved");
    if (fileResult.status === "resolved") {
      expect(fileResult.entity).toMatchObject({
        id: fileId,
        kind: "file",
        title: "notes.md",
        subtitle: "Launch",
        container_id: groupId,
        container_kind: "group",
        media_type: "text/markdown",
        navigable: true,
      });
    }
    const chatFileResult = store.lookup(chatFileId);
    expect(chatFileResult.status).toBe("resolved");
    if (chatFileResult.status === "resolved") {
      expect(chatFileResult.entity).toMatchObject({
        id: chatFileId,
        kind: "file",
        title: "photo.png",
        subtitle: "Scout",
        container_id: chatId,
        container_kind: "chat",
      });
    }
    vi.advanceTimersByTime(16);
    expect(calls).toHaveLength(0);
    store.dispose();
  });

  it("lets an L0 task with no usable title fall through to the L2 fallback title", async () => {
    const taskId = uuid(1);
    const boardId = uuid(2);
    const threadId = uuid(3);
    const { store, calls } = makeStore({
      boards: boardsOf([board(boardId, "Q1")], [], [task(taskId, boardId, threadId, "   ")]),
      handler: (args) => ({
        resolved: args.items.map((item) =>
          resolved(item.id, "task", "Thread preview", {
            subtitle: "Q1",
            container_id: boardId,
            container_kind: "board",
            thread_id: threadId,
          }),
        ),
      }),
    });
    expect(store.lookup(taskId, "task")).toEqual({ status: "loading" });
    await settle(15);
    expect(calls).toHaveLength(0);
    await settle(1);
    expect(calls).toHaveLength(1);
    expect(calls[0]?.items).toEqual([{ id: taskId, kind: "task" }]);
    expect(store.lookup(taskId, "task")).toEqual({
      status: "resolved",
      entity: resolved(taskId, "task", "Thread preview", {
        subtitle: "Q1",
        container_id: boardId,
        container_kind: "board",
        thread_id: threadId,
      }),
    });
    store.dispose();
  });

  it("merges lookups into one debounced batch and preserves bare versus explicit kinds", async () => {
    const bareId = uuid(1);
    const explicitId = uuid(2);
    const missingId = uuid(3);
    const { store, calls } = makeStore({
      handler: (args) => ({
        resolved: args.items.flatMap((item) => {
          if (item.id === bareId) {
            return [resolved(item.id, "task", "Bare task", { container_id: uuid(20) })];
          }
          if (item.id === explicitId) return [resolved(item.id, "thread", "Thread title")];
          return [];
        }),
      }),
    });

    expect(store.lookup(bareId)).toEqual({ status: "loading" });
    expect(store.lookup(explicitId, "thread")).toEqual({ status: "loading" });
    expect(store.lookup(missingId)).toEqual({ status: "loading" });
    expect(store.lookup(bareId)).toEqual({ status: "loading" });
    expect(calls).toHaveLength(0);
    vi.advanceTimersByTime(15);
    expect(calls).toHaveLength(0);
    await settle(1);
    expect(calls).toHaveLength(1);
    expect(calls[0]?.items).toHaveLength(3);
    expect(calls[0]?.items[0]).toEqual({ id: bareId });
    expect("kind" in (calls[0]?.items[0] ?? {})).toBe(false);
    expect(calls[0]?.items[1]).toEqual({ id: explicitId, kind: "thread" });
    expect(calls[0]?.items[2]).toEqual({ id: missingId });

    const bare = store.lookup(bareId);
    expect(bare).toEqual({
      status: "resolved",
      entity: resolved(bareId, "task", "Bare task", { container_id: uuid(20) }),
    });
    expect(store.lookup(bareId, "task")).toEqual(bare);
    expect(store.lookup(explicitId)).toEqual({
      status: "resolved",
      entity: resolved(explicitId, "thread", "Thread title"),
    });
    expect(store.lookup(explicitId, "thread")).toEqual({
      status: "resolved",
      entity: resolved(explicitId, "thread", "Thread title"),
    });
    expect(store.lookup(missingId)).toEqual({ status: "missing" });
    await settle(16);
    expect(calls).toHaveLength(1);
    store.dispose();
  });

  it("splits more than 64 lookups into batches of at most 64", async () => {
    const ids = Array.from({ length: 65 }, (_, index) => uuid(index + 1));
    const { store, calls } = makeStore({
      handler: (args) => ({
        resolved: args.items.map((item) => resolved(item.id, "page", `Page ${item.id}`)),
      }),
    });
    for (const id of ids) expect(store.lookup(id)).toEqual({ status: "loading" });
    await settle();
    expect(calls).toHaveLength(2);
    expect(calls[0]?.items).toHaveLength(64);
    expect(calls[1]?.items).toHaveLength(1);
    expect(calls.flatMap((call) => call.items.map((item) => item.id))).toEqual(ids);
    const first = store.lookup(ids[0] ?? "");
    expect(first.status).toBe("resolved");
    const last = store.lookup(ids[64] ?? "");
    expect(last.status).toBe("resolved");
    if (last.status === "resolved") expect(last.entity.title).toBe(`Page ${ids[64]}`);
    store.dispose();
  });

  it("dedups repeated lookups while their batch is in flight", async () => {
    const id = uuid(1);
    let finishCommand!: (result: EntityResolveResult) => void;
    const calls: EntityResolve[] = [];
    const commands: EntityRefCommands = {
      command: (_name, args) => {
        calls.push(args);
        return new Promise<EntityResolveResult>((resolve) => {
          finishCommand = resolve;
        });
      },
    };
    const store = createEntityRefStore({
      commands,
      chatState: () => emptyChat(),
      boards: boardsOf(),
      open: vi.fn(),
      debounceMs: 16,
    });
    expect(store.lookup(id)).toEqual({ status: "loading" });
    vi.advanceTimersByTime(16);
    expect(calls).toHaveLength(1);
    expect(store.lookup(id)).toEqual({ status: "loading" });
    expect(calls).toHaveLength(1);
    finishCommand({ resolved: [resolved(id, "page", "In-flight page")] });
    for (let index = 0; index < 6; index += 1) {
      await Promise.resolve();
      flush();
    }
    expect(store.lookup(id)).toEqual({
      status: "resolved",
      entity: resolved(id, "page", "In-flight page"),
    });
    expect(calls).toHaveLength(1);
    store.dispose();
  });

  it("serves a resolved answer from cache until its TTL expires", async () => {
    const id = uuid(1);
    let current = 1_000;
    const { store, calls } = makeStore({
      now: () => current,
      ttlMs: 100,
      handler: () => ({ resolved: [resolved(id, "board", "Cached board")] }),
    });
    expect(store.lookup(id, "board")).toEqual({ status: "loading" });
    await settle();
    expect(calls).toHaveLength(1);
    const cached = store.lookup(id, "board");
    expect(cached.status).toBe("resolved");
    await settle(100);
    expect(calls).toHaveLength(1);

    current = 1_100;
    expect(store.lookup(id, "board")).toEqual({ status: "loading" });
    await settle();
    expect(calls).toHaveLength(2);
    expect(store.lookup(id, "board").status).toBe("resolved");
    store.dispose();
  });

  it("caches missing answers and re-asks after their TTL", async () => {
    const id = uuid(1);
    let current = 500;
    const { store, calls } = makeStore({
      now: () => current,
      ttlMs: 50,
      handler: () => ({ resolved: [] }),
    });
    expect(store.lookup(id)).toEqual({ status: "loading" });
    await settle();
    expect(calls).toHaveLength(1);
    expect(store.lookup(id)).toEqual({ status: "missing" });
    await settle(50);
    expect(calls).toHaveLength(1);

    current = 550;
    expect(store.lookup(id)).toEqual({ status: "loading" });
    await settle();
    expect(calls).toHaveLength(2);
    expect(store.lookup(id)).toEqual({ status: "missing" });
    store.dispose();
  });

  it("keeps bare and explicit kind cache keys separate", async () => {
    const id = uuid(1);
    let answer: ResolvedEntity[] = [];
    const { store, calls } = makeStore({ handler: () => ({ resolved: answer }) });
    expect(store.lookup(id, "thread")).toEqual({ status: "loading" });
    await settle();
    expect(store.lookup(id, "thread")).toEqual({ status: "missing" });
    // An explicit miss does not turn the bare id into a miss.
    expect(store.lookup(id)).toEqual({ status: "loading" });
    answer = [resolved(id, "page", "Actual page")];
    await settle();
    expect(calls).toHaveLength(2);
    expect(calls[1]?.items).toEqual([{ id }]);
    const page = { status: "resolved", entity: resolved(id, "page", "Actual page") };
    expect(store.lookup(id)).toEqual(page);
    // A resolved entity answers both its bare id and its canonical kind key.
    expect(store.lookup(id, "page")).toEqual(page);
    expect(store.lookup(id, "thread")).toEqual({ status: "missing" });
    store.dispose();
  });

  it("marks failed lookups missing briefly, then retries after the short TTL", async () => {
    const id = uuid(1);
    const { store, calls } = makeStore({
      handler: () => Promise.reject(new Error("entity_resolve failed")),
    });
    expect(store.lookup(id, "file")).toEqual({ status: "loading" });
    await settle();
    expect(calls).toHaveLength(1);
    expect(store.lookup(id, "file")).toEqual({ status: "missing" });
    vi.advanceTimersByTime(4_900);
    expect(store.lookup(id, "file")).toEqual({ status: "missing" });
    expect(calls).toHaveLength(1);
    vi.advanceTimersByTime(100);
    expect(store.lookup(id, "file")).toEqual({ status: "loading" });
    await settle();
    expect(calls).toHaveLength(2);
    store.dispose();
  });

  it("invalidates only on record events that can change titles, access, or existence", () => {
    for (const kind of [
      "neha.bot.renamed",
      "neha.bot.deleted",
      "neha.group.grant_revoked",
      "neha.thread.archived",
      "neha.board.archived",
      "neha.task.updated",
      "neha.page.access.changed",
      "neha.page.deleted",
      "neha.file.deleted",
    ]) {
      expect(entityRefEventInvalidates(kind), kind).toBe(true);
    }
    for (const kind of [
      "neha.group.state_changed",
      "neha.group.canvas_saved",
      "neha.board.canvas_saved",
      "neha.task.state_changed",
      "neha.page.saved",
      "neha.bot.template_link_published",
      "neha.bot.template_link_revoked",
      "neha.message.added",
    ]) {
      expect(entityRefEventInvalidates(kind), kind).toBe(false);
    }
  });

  it("notifies reactive readers when a batch answer lands", async () => {
    const id = uuid(1);
    const { store } = makeStore({
      handler: () => ({ resolved: [resolved(id, "page", "Reactive page")] }),
    });
    let dispose = () => {};
    let lookup!: () => EntityRefResolution;
    createRoot((cleanup) => {
      dispose = cleanup;
      lookup = createMemo(() => store.lookup(id));
    });
    expect(lookup()).toEqual({ status: "loading" });
    await settle();
    expect(lookup()).toEqual({
      status: "resolved",
      entity: resolved(id, "page", "Reactive page"),
    });
    dispose();
    store.dispose();
  });

  it("invalidates cached answers on request and delegates open and avatar rendering", async () => {
    const id = uuid(1);
    const opened: ResolvedEntity[] = [];
    const avatar = () => null;
    const { store, calls } = makeStore({
      open: (entity) => opened.push(entity),
      renderAvatar: avatar,
      handler: () => ({ resolved: [resolved(id, "group", "Fresh group")] }),
    });
    expect(store.lookup(id)).toEqual({ status: "loading" });
    await settle();
    const first = store.lookup(id);
    expect(first.status).toBe("resolved");
    if (first.status === "resolved") {
      store.open(first.entity);
      expect(opened).toEqual([first.entity]);
    }
    expect(store.renderAvatar?.(resolved(id, "bot", "Scout"))).toBeNull();

    store.invalidate();
    expect(store.lookup(id)).toEqual({ status: "loading" });
    await settle();
    expect(calls).toHaveLength(2);
    expect(store.lookup(id).status).toBe("resolved");
    store.invalidateAll();
    expect(store.lookup(id)).toEqual({ status: "loading" });
    store.dispose();
  });

  it("resolve answers L0 and L1 immediately and awaits the shared batch for thread and page", async () => {
    const botId = uuid(1);
    const threadId = uuid(2);
    const pageId = uuid(3);
    const state: EntityRefChatState = {
      ...emptyChat(),
      bots: [bot(botId, "Scout")],
    };
    const { store, calls } = makeStore({
      chat: state,
      handler: (args) => ({
        resolved: args.items.map((item) =>
          item.kind === "thread"
            ? resolved(item.id, "thread", "Topic title", { container_id: uuid(9) })
            : resolved(item.id, "page", "Page title"),
        ),
      }),
    });

    // L0 answers without a command.
    await expect(store.resolve(botId, "bot")).resolves.toEqual(
      resolved(botId, "bot", "Scout", { navigable: true }),
    );
    expect(calls).toHaveLength(0);

    // Thread and page are not in L0, so both first clicks wait for one batch.
    const threadPromise = store.resolve(threadId, "thread");
    const pagePromise = store.resolve(pageId, "page");
    const duplicatePromise = store.resolve(threadId, "thread");
    expect(calls).toHaveLength(0);
    await settle();
    expect(calls).toHaveLength(1);
    expect(calls[0]?.items).toEqual([
      { id: threadId, kind: "thread" },
      { id: pageId, kind: "page" },
    ]);
    await expect(threadPromise).resolves.toEqual(
      resolved(threadId, "thread", "Topic title", { container_id: uuid(9) }),
    );
    await expect(duplicatePromise).resolves.toEqual(
      resolved(threadId, "thread", "Topic title", { container_id: uuid(9) }),
    );
    await expect(pagePromise).resolves.toEqual(resolved(pageId, "page", "Page title"));

    // L1 answers the next click without another batch.
    await expect(store.resolve(threadId, "thread")).resolves.toEqual(
      resolved(threadId, "thread", "Topic title", { container_id: uuid(9) }),
    );
    await expect(store.resolve(pageId, "page")).resolves.toEqual(
      resolved(pageId, "page", "Page title"),
    );
    expect(calls).toHaveLength(1);
    store.dispose();
  });

  it("resolve returns null for missing and failed lookups, requeues on invalidate, and settles dispose as null", async () => {
    const missingId = uuid(1);
    const failedId = uuid(2);
    const cancelledId = uuid(3);
    const disposedId = uuid(4);
    const fresh = resolved(cancelledId, "thread", "Fresh topic");
    const { store } = makeStore({
      handler: (args) => {
        if (args.items.some((item) => item.id === failedId)) {
          return Promise.reject(new Error("entity_resolve failed"));
        }
        return {
          resolved: args.items.flatMap((item) => {
            if (item.id === cancelledId) return [fresh];
            if (item.id === disposedId) return [resolved(disposedId, "page", "Page")];
            return [];
          }),
        };
      },
    });

    const missing = store.resolve(missingId, "page");
    await settle();
    await expect(missing).resolves.toBeNull();

    const failed = store.resolve(failedId, "file");
    await settle();
    await expect(failed).resolves.toBeNull();

    const requeued = store.resolve(cancelledId, "thread");
    store.invalidate();
    await settle();
    await expect(requeued).resolves.toEqual(fresh);

    const disposed = store.resolve(disposedId, "page");
    store.dispose();
    await expect(disposed).resolves.toBeNull();
  });
});
