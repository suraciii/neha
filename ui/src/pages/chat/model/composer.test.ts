import { createStore, flush, type StoreSetter } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Bot, Chat, Commands, FileSummary, Group } from "@/shared/api";
import { MAX_FILE_BYTES, ProtocolError } from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import { setLocale } from "@/shared/i18n";
import { type ComposerDeps, createComposer } from "./composer";
import { type ChatState, emptyChatState } from "./store";

function file(name: string, size = 1): File {
  const value = new File(["x"], name, { type: "text/plain" });
  if (size !== 1) Object.defineProperty(value, "size", { configurable: true, value: size });
  return value;
}

function saved(id: string, name: string): FileSummary {
  return {
    id,
    chat: "h1",
    name,
    media_type: "text/plain",
    size: 1,
    sha256: "ab".repeat(32),
    author: { kind: "user", id: "u1" },
    at: "2026-01-01T00:00:00.000Z",
    seq: "1",
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((answer) => {
    resolve = answer;
  });
  return { promise, resolve };
}

function harness(options: { group?: boolean } = {}) {
  const group = options.group
    ? ({
        id: "g1",
        owner: "u1",
        name: "Launch",
        created: "2026-01-01T00:00:00.000Z",
        members: [{ member: { kind: "user", id: "u1" } }],
        status: "idle",
        active_runs: [],
      } as unknown as Group)
    : null;
  const chat: Chat | Group = group ?? ({ id: "h1", bot: "b1" } as Chat);
  const bot = { id: "b1", name: "Scout" } as Bot;
  const [state, setState] = createStore<ChatState>({
    ...emptyChatState(),
    activeChat: group ? null : (chat as Chat),
    activeGroup: group,
    activeBot: bot,
  });
  const fileWrites: string[][] = [];
  const setChatState = ((update: (draft: ChatState) => void) => {
    setState((draft) => {
      const before = new Set(Object.keys(draft.files));
      update(draft);
      const added = Object.keys(draft.files).filter((id) => !before.has(id));
      if (added.length > 0) fileWrites.push(added);
    });
  }) as StoreSetter<ChatState>;
  const command = vi.fn(async () => ({ message: "m1", targets: [] }));
  const updateShell = vi.fn();
  const queueRefresh = vi.fn();
  let current = true;
  const deps: ComposerDeps = {
    commands: {
      command,
      supportsMessageFiles: () => true,
    } as unknown as Commands,
    epochs: { run: () => 1 },
    chat: state,
    setChatState,
    updateChat: (patch) => {
      setState((draft) => Object.assign(draft, patch));
    },
    updateShell,
    activeConversation: () => chat,
    isCurrentChat: () => current,
    accountId: () => "u1",
    noteRun: vi.fn(),
    setThread: vi.fn(),
    isFollowing: () => false,
    advanceRun: vi.fn(),
    followRun: vi.fn(),
    isSettled: () => false,
    followed: () => null,
    queueRefresh,
    refreshActive: vi.fn(async () => {}),
  };
  return {
    composer: createComposer(deps),
    state,
    command,
    updateShell,
    queueRefresh,
    fileWrites,
    switchAway: () => {
      current = false;
    },
  };
}

beforeEach(() => {
  flush(() => setLocale("en-US"));
});

afterEach(() => {
  vi.restoreAllMocks();
  flush(() => setLocale("en-US"));
});

describe("composer File uploads", () => {
  it("validates the whole batch before uploading and names the first oversized File", async () => {
    const world = harness();
    const upload = vi.spyOn(api, "uploadFile");
    const small = file("small.txt");
    const firstLarge = file("first.bin", MAX_FILE_BYTES + 1);
    const secondLarge = file("second.bin", MAX_FILE_BYTES + 2);

    const outcome = await world.composer.sendMessage("", [small, firstLarge, secondLarge]);

    expect(outcome).toBe("failed");
    expect(upload).not.toHaveBeenCalled();
    expect(world.command).not.toHaveBeenCalled();
    expect(world.fileWrites).toEqual([]);
    expect(world.updateShell).toHaveBeenCalledWith({
      error: {
        key: "error.fileTooLarge",
        params: { name: "first.bin", size: "100.1 MB", limit: "100 MB" },
      },
    });
  });

  it("distinguishes an upstream proxy 413 from the Space file limit and supports abort", async () => {
    const world = harness();
    const medium = file("listening.mp3", 45_000_000);
    vi.spyOn(api, "uploadFile").mockRejectedValueOnce(
      new ApiError(413, "http_error", "Request failed (413)"),
    );

    const proxyOutcome = await world.composer.sendMessage("", [medium]);
    expect(proxyOutcome).toBe("failed");
    expect(world.updateShell).toHaveBeenCalledWith({
      error: {
        key: "error.fileRejectedByProxy",
        params: { name: "listening.mp3", size: "45 MB" },
      },
    });

    const controller = new AbortController();
    const progressCalls: Array<{ percent: number } | null> = [];
    vi.spyOn(api, "uploadFile").mockImplementationOnce(
      (_chat, _file, _name, _type, options) =>
        new Promise((_resolve, reject) => {
          options?.onProgress?.({ loaded: 22_500_000, total: 45_000_000 });
          options?.signal?.addEventListener("abort", () =>
            reject(new DOMException("The operation was aborted.", "AbortError")),
          );
        }),
    );

    world.updateShell.mockClear();
    const pending = world.composer.sendMessage("", [medium], undefined, undefined, undefined, {
      signal: controller.signal,
      onUploadProgress: (progress) => progressCalls.push(progress),
    });
    await vi.waitFor(() =>
      expect(progressCalls.some((item) => item !== null && item.percent === 50)).toBe(true),
    );
    controller.abort();
    expect(await pending).toBe("failed");
    expect(progressCalls.at(-1)).toBeNull();
    expect(world.updateShell.mock.calls.filter(([patch]) => patch.error != null)).toEqual([]);
  });

  it("writes nothing and starts no next upload when the Chat changes during the first", async () => {
    const world = harness();
    const pending = deferred<FileSummary>();
    const upload = vi.spyOn(api, "uploadFile").mockReturnValue(pending.promise);
    const sending = world.composer.sendMessage("", [file("a.txt"), file("b.txt")]);
    await vi.waitFor(() => expect(upload).toHaveBeenCalledTimes(1));

    world.switchAway();
    pending.resolve(saved("f1", "a.txt"));
    expect(await sending).toBe("failed");

    expect(upload).toHaveBeenCalledTimes(1);
    expect(world.fileWrites).toEqual([]);
    expect(world.state.files).toEqual({});
    expect(world.command).not.toHaveBeenCalled();
    expect(world.updateShell.mock.calls.filter(([patch]) => patch.error != null)).toEqual([]);
  });

  it("does not write the second File or send when the Chat changes during its upload", async () => {
    const world = harness();
    const pending = deferred<FileSummary>();
    const upload = vi
      .spyOn(api, "uploadFile")
      .mockResolvedValueOnce(saved("f1", "a.txt"))
      .mockReturnValueOnce(pending.promise);
    const sending = world.composer.sendMessage("", [file("a.txt"), file("b.txt")]);
    await vi.waitFor(() => expect(upload).toHaveBeenCalledTimes(2));
    expect(world.fileWrites).toEqual([["f1"]]);

    world.switchAway();
    pending.resolve(saved("f2", "b.txt"));
    expect(await sending).toBe("failed");

    expect(upload).toHaveBeenCalledTimes(2);
    expect(world.fileWrites).toEqual([["f1"]]);
    expect(Object.keys(world.state.files)).toEqual(["f1"]);
    expect(world.command).not.toHaveBeenCalled();
  });

  it("uploads in order, stores each summary, and sends the canonical File plus every File", async () => {
    const world = harness();
    const a = file("a.txt");
    const b = file("b.txt");
    const upload = vi
      .spyOn(api, "uploadFile")
      .mockImplementation(async (_chat, _file, name) =>
        saved(name === "a.txt" ? "f1" : "f2", name),
      );

    expect(await world.composer.sendMessage("both", [a, b])).toBe("sent");

    expect(upload).toHaveBeenNthCalledWith(1, "h1", a, "a.txt", "text/plain");
    expect(upload).toHaveBeenNthCalledWith(2, "h1", b, "b.txt", "text/plain");
    expect(world.fileWrites).toEqual([["f1"], ["f2"]]);
    expect(world.command).toHaveBeenCalledWith("message_send", {
      chat: "h1",
      text: "both",
      file: "f1",
      files: ["f1", "f2"],
      locale: "en-US",
    });
    expect(world.state.messages[0]).toMatchObject({ file: "f1", files: ["f1", "f2"] });
    expect(world.queueRefresh).toHaveBeenCalledTimes(1);
  });

  it("sends the current UI locale with the Message", async () => {
    const world = harness();
    flush(() => setLocale("zh-CN"));

    expect(await world.composer.sendMessage("你好", [])).toBe("sent");

    expect(world.command).toHaveBeenCalledWith("message_send", {
      chat: "h1",
      text: "你好",
      locale: "zh-CN",
    });
  });
});

describe("composer send outcomes", () => {
  it("keeps the shared Banner path for a Group's lost receipt", async () => {
    const world = harness({ group: true });
    const lost = new ProtocolError("timeout", "The Space did not answer in time.", false);
    world.command.mockRejectedValueOnce(lost);

    expect(await world.composer.sendMessage("did it go?", [])).toBe("unknown");

    expect(world.updateShell).toHaveBeenCalledWith({ error: lost });
  });

  it("leaves a single Chat's lost receipt to its composer notice", async () => {
    const world = harness();
    const lost = new ProtocolError("timeout", "The Space did not answer in time.", false);
    world.command.mockRejectedValueOnce(lost);

    expect(await world.composer.sendMessage("did it go?", [])).toBe("unknown");

    expect(world.updateShell.mock.calls.filter(([patch]) => patch.error != null)).toEqual([]);
  });
});
