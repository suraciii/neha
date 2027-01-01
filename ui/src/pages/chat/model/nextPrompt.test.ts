import { createRoot, createSignal, flush } from "solid-js";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import type {
  Approval,
  Commands,
  Group,
  Message,
  QuestionView,
  RecordEvent,
  VaultRequest,
} from "@/shared/api";
import { messageOf } from "@/test/builders";
import {
  createNextPromptController,
  type NextPromptController,
  type NextPromptDeps,
  notifyNextPromptRunFinished,
} from "./nextPrompt";
import type { RecordHost } from "./recordHost";

const NOW_ISO = "2026-01-01T09:00:00.000Z";
const NOW_MS = Date.parse(NOW_ISO);

const userMessage = messageOf({
  id: "m1",
  chat: "chat1",
  author: { kind: "user", id: "u1" },
  acting: "u1",
  text: "帮我写总结",
  at: NOW_ISO,
  seq: "1",
});
const botMessage = messageOf({
  id: "m2",
  chat: "chat1",
  author: { kind: "bot", id: "b1" },
  acting: "u1",
  text: "总结写好了。",
  at: NOW_ISO,
  seq: "2",
  run: "run1",
});

const baseGroup = {
  id: "g1",
  name: "Crew",
  owner: "u1",
  everyone: "post",
  members: [],
  deleted_bots: [],
  archived: false,
} as unknown as Group;

interface SetupOptions {
  messages?: Message[];
  chat?: string | null;
  thread?: string | null;
  group?: Group | null;
  enabled?: boolean;
  supports?: boolean;
  visible?: boolean;
  deferred?: boolean;
  reply?: string | null;
  locale?: "en-US" | "zh-CN";
}

function setup(options: SetupOptions = {}) {
  const [draft, setDraft] = createSignal("");
  const [attachments, setAttachments] = createSignal(0);
  const [mentionOpen, setMentionOpen] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [archived, setArchived] = createSignal(false);
  const [visible, setVisible] = createSignal(options.visible ?? true);
  const [enabled, setEnabled] = createSignal(options.enabled ?? true);
  const [supports, setSupports] = createSignal(options.supports ?? true);
  const [approvals, setApprovals] = createSignal<Approval[]>([]);
  const [credentials, setCredentials] = createSignal<VaultRequest[]>([]);
  const [questions, setQuestions] = createSignal<Record<string, QuestionView>>({});
  const [controlPending, setControlPending] = createSignal(false);
  const [messages, setMessages] = createSignal<Message[]>(
    options.messages ?? [userMessage, botMessage],
  );
  const [chat, setChat] = createSignal<string | null>(
    options.chat === undefined ? (options.group ? options.group.id : "chat1") : options.chat,
  );
  const [thread, setThread] = createSignal<string | null>(options.thread ?? null);
  const [group, setGroup] = createSignal<Group | null>(options.group ?? null);
  const [account] = createSignal<string | null>("u1");
  const [now, setNow] = createSignal(NOW_MS);
  const [locale, setLocale] = createSignal<"en-US" | "zh-CN">(options.locale ?? "en-US");
  const defer = options.deferred ?? false;
  let pendingResolve: ((value: unknown) => void) | null = null;
  const command = vi.fn((name: string, _args?: unknown) => {
    if (name === "chat_next_prompt") {
      if (defer) {
        return new Promise((resolve) => {
          pendingResolve = resolve;
        });
      }
      return Promise.resolve({
        message: options.reply === undefined ? "再画一张竖版封面" : options.reply,
      });
    }
    if (name === "chat_next_prompt_cancel") return Promise.resolve({ cancelled: true });
    return Promise.reject(new Error(`unexpected command ${name}`));
  });
  const deps: NextPromptDeps = {
    commands: {
      command,
      supportsChatNextPrompt: () => supports(),
      connectionRevision: () => 0,
    } as unknown as Commands,
    accountId: () => account(),
    chatId: () => chat(),
    thread: () => thread(),
    messages: () => messages(),
    group: () => group(),
    archived: () => archived(),
    busy: () => busy(),
    approvals: () => approvals(),
    credentials: () => credentials(),
    questions: () => questions(),
    draft: () => draft(),
    attachmentsCount: () => attachments(),
    mentionOpen: () => mentionOpen(),
    controlPending: () => controlPending(),
    now: () => now(),
    locale: () => locale(),
    enabled: () => enabled(),
    supports: () => supports(),
    visible: () => visible(),
  };
  let controller!: NextPromptController;
  const disposeRoot = createRoot((dispose) => {
    controller = createNextPromptController(deps);
    return dispose;
  });
  onTestFinished(() => {
    flush(() => disposeRoot());
  });

  function trigger(
    overrides: {
      chat?: string;
      thread?: string | null;
      run?: string;
      reply?: string;
      status?: "succeeded" | "failed";
      activeChat?: string;
      activeThread?: string | null;
      board?: boolean;
      readsConversation?: boolean;
      chatOfUnknown?: boolean;
    } = {},
  ) {
    const run = overrides.run ?? "run1";
    const triggerChat = overrides.chat ?? chat() ?? "chat1";
    const triggerThread = overrides.thread !== undefined ? overrides.thread : thread();
    const host = {
      activeId: () => overrides.activeChat ?? triggerChat,
      activeThreadId: () =>
        overrides.activeThread !== undefined ? overrides.activeThread : triggerThread,
      isBoardConversation: () => overrides.board === true,
      readsConversation: () => overrides.readsConversation ?? true,
      accountId: () => account(),
      registry: {
        chatOf: (id: string) =>
          overrides.chatOfUnknown === true ? undefined : id === run ? triggerChat : undefined,
        botOf: () => "b1",
        threadOf: (id: string) =>
          id === run ? (triggerThread === null ? undefined : triggerThread) : undefined,
      },
      chat: {
        get messages() {
          return messages();
        },
      },
      retention: {
        withCards: (_conversation: string, listed: readonly Message[]) => listed,
      },
      threadCache:
        triggerThread === null
          ? undefined
          : {
              getThread: () => ({ messages: messages() }),
            },
    } as unknown as RecordHost;
    const event = {
      kind: "neha.run.finished",
      data: { status: overrides.status ?? "succeeded", reply: overrides.reply ?? "m2" },
      at: NOW_ISO,
    } as unknown as RecordEvent;
    notifyNextPromptRunFinished(host, event, run);
  }

  return {
    controller,
    command,
    trigger: (overrides = {}) => flush(() => trigger(overrides)),
    setDraft: (value: string) => flush(() => setDraft(value)),
    setAttachments: (value: number) => flush(() => setAttachments(value)),
    setMentionOpen: (value: boolean) => flush(() => setMentionOpen(value)),
    setBusy: (value: boolean) => flush(() => setBusy(value)),
    setArchived: (value: boolean) => flush(() => setArchived(value)),
    setVisible: (value: boolean) => flush(() => setVisible(value)),
    setEnabled: (value: boolean) => flush(() => setEnabled(value)),
    setSupports: (value: boolean) => flush(() => setSupports(value)),
    setApprovals: (value: Approval[]) => flush(() => setApprovals(value)),
    setCredentials: (value: VaultRequest[]) => flush(() => setCredentials(value)),
    setQuestions: (value: Record<string, QuestionView>) => flush(() => setQuestions(value)),
    setControlPending: (value: boolean) => flush(() => setControlPending(value)),
    setMessages: (value: Message[]) => flush(() => setMessages(value)),
    setChat: (value: string | null) => flush(() => setChat(value)),
    setThread: (value: string | null) => flush(() => setThread(value)),
    setGroup: (value: Group | null) => flush(() => setGroup(value)),
    setNow: (value: number) => flush(() => setNow(value)),
    setLocale: (value: "en-US" | "zh-CN") => flush(() => setLocale(value)),
    resolvePending: async (value: unknown = { message: "再画一张竖版封面" }) => {
      pendingResolve?.(value);
      await settle();
    },
  };
}

async function settle(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
  flush(() => {});
}

function commandCalls(command: ReturnType<typeof vi.fn>, name: string) {
  return command.mock.calls.filter(([called]) => called === name);
}

describe("next prompt controller", () => {
  it("requests the next message for a fresh Bot reply and accepts it without sending", async () => {
    const state = setup();
    state.trigger();
    expect(state.command).toHaveBeenCalledWith("chat_next_prompt", {
      chat: "chat1",
      last_message_id: "m2",
      locale: "en",
    });
    expect(state.controller.pending()).toBe(true);
    await settle();
    expect(state.controller.suggestion()).toBe("再画一张竖版封面");
    expect(state.controller.pending()).toBe(false);

    let accepted: ReturnType<NextPromptController["accept"]> | undefined;
    flush(() => {
      accepted = state.controller.accept();
    });
    expect(accepted).toEqual({ handled: true, text: "再画一张竖版封面" });
    expect(state.controller.acceptedText()).toBe("再画一张竖版封面");
    expect(state.controller.suggestion()).toBeNull();
    flush(() => state.controller.clearAccepted());
    expect(state.controller.acceptedText()).toBeNull();

    // The consumed key is not restored when the draft clears.
    state.setDraft("x");
    state.setDraft("");
    expect(state.controller.suggestion()).toBeNull();
    expect(commandCalls(state.command, "chat_next_prompt")).toHaveLength(1);
  });

  it("uses the reader's locale and restores a cached suggestion after the draft clears", async () => {
    const state = setup({ locale: "zh-CN" });
    state.trigger();
    expect(state.command).toHaveBeenCalledWith("chat_next_prompt", {
      chat: "chat1",
      last_message_id: "m2",
      locale: "zh",
    });
    await settle();
    expect(state.controller.suggestion()).toBe("再画一张竖版封面");

    state.setDraft("再画");
    expect(state.controller.suggestion()).toBeNull();
    state.setDraft("");
    expect(state.controller.suggestion()).toBe("再画一张竖版封面");
    expect(commandCalls(state.command, "chat_next_prompt")).toHaveLength(1);
  });

  it("blocks every client gate before spending a request", async () => {
    const cases: [string, () => ReturnType<typeof setup>][] = [
      ["disabled preference", () => setup({ enabled: false })],
      ["unsupported Space", () => setup({ supports: false })],
      ["hidden page", () => setup({ visible: false })],
      ["archived conversation", () => setup()],
      ["busy run", () => setup()],
      ["pending approval", () => setup()],
      ["pending credential", () => setup()],
      ["pending question", () => setup()],
      ["pending control request", () => setup()],
      ["pending attachments", () => setup()],
      ["mention menu open", () => setup()],
      ["non-empty draft", () => setup()],
      ["whitespace draft", () => setup()],
      ["group main stream", () => setup({ group: baseGroup, thread: null })],
      ["group other member spoke", () => setup({ group: baseGroup, thread: "m1" })],
      [
        "external channel",
        () => setup({ messages: [{ ...userMessage, source_channel: "weixin" }, botMessage] }),
      ],
      ["latest message is not the Bot reply", () => setup({ messages: [botMessage, userMessage] })],
      ["empty Bot reply", () => setup({ messages: [userMessage, { ...botMessage, text: "  " }] })],
    ];
    for (const [label, make] of cases) {
      const state = make();
      if (label === "archived conversation") state.setArchived(true);
      if (label === "busy run") state.setBusy(true);
      if (label === "pending approval")
        state.setApprovals([{ decided: null, expired: false } as unknown as Approval]);
      if (label === "pending credential")
        state.setCredentials([
          {
            request: "r1",
            saved: false,
            declined: false,
            granted_entry: null,
            expired: false,
          } as unknown as VaultRequest,
        ]);
      if (label === "pending question")
        state.setQuestions({
          q1: { question: "q1", decision: null, expired: false, closed: false } as QuestionView,
        });
      if (label === "pending control request") state.setControlPending(true);
      if (label === "pending attachments") state.setAttachments(1);
      if (label === "mention menu open") state.setMentionOpen(true);
      if (label === "non-empty draft") state.setDraft("x");
      if (label === "whitespace draft") state.setDraft(" ");
      if (label === "group other member spoke") {
        state.setMessages([
          {
            ...userMessage,
            author: { kind: "user", id: "u2" },
            chat: "g1",
          },
          { ...botMessage, chat: "g1", thread_id: "m1" },
        ]);
      }
      if (label === "group main stream" || label === "group other member spoke") {
        // A group message list carries the Group id.
        if (label === "group main stream") {
          state.setMessages([
            { ...userMessage, chat: "g1" },
            { ...botMessage, chat: "g1", thread_id: "m1" },
          ]);
        }
      }
      state.trigger();
      await settle();
      expect(commandCalls(state.command, "chat_next_prompt"), label).toHaveLength(0);
      expect(state.controller.suggestion(), label).toBeNull();
      flush(() => state.controller.dispose());
    }

    // A fresh reply outside the five-minute window is also skipped.
    const stale = setup();
    stale.setNow(NOW_MS + 6 * 60_000);
    stale.trigger();
    await settle();
    expect(commandCalls(stale.command, "chat_next_prompt")).toHaveLength(0);
    expect(stale.controller.suggestion()).toBeNull();
  });

  it("allows a Group Thread only when the reader just spoke", async () => {
    const state = setup({ group: baseGroup, thread: "m1" });
    state.setMessages([
      { ...userMessage, chat: "g1" },
      { ...botMessage, chat: "g1", thread_id: "m1", reply_to: "m1" },
    ]);
    state.trigger();
    await settle();
    expect(state.command).toHaveBeenCalledWith("chat_next_prompt", {
      chat: "g1",
      thread: "m1",
      last_message_id: "m2",
      locale: "en",
    });
    expect(state.controller.suggestion()).toBe("再画一张竖版封面");
  });

  it("queues a Tab during an in-flight request and fills only while focused", async () => {
    const state = setup({ deferred: true });
    state.trigger();
    flush(() => state.controller.focus());
    let accepted: ReturnType<NextPromptController["accept"]> | undefined;
    flush(() => {
      accepted = state.controller.accept();
    });
    expect(accepted).toEqual({ handled: true, text: null });
    expect(state.controller.acceptedText()).toBeNull();
    await state.resolvePending({ message: "继续下一步" });
    expect(state.controller.acceptedText()).toBe("继续下一步");
    expect(state.controller.suggestion()).toBeNull();
    expect(commandCalls(state.command, "chat_next_prompt_cancel")).toHaveLength(0);
  });

  it("drops a queued accept on blur and keeps the suggestion for later", async () => {
    const state = setup({ deferred: true });
    state.trigger();
    flush(() => state.controller.focus());
    flush(() => {
      expect(state.controller.accept()).toEqual({ handled: true, text: null });
    });
    flush(() => state.controller.blur());
    await state.resolvePending({ message: "继续下一步" });
    expect(state.controller.acceptedText()).toBeNull();
    expect(state.controller.suggestion()).toBe("继续下一步");
  });

  it("cancels an in-flight request on input and drops its late answer", async () => {
    const state = setup({ deferred: true });
    state.trigger();
    state.setDraft("x");
    flush(() => state.controller.onInput());
    expect(state.command).toHaveBeenCalledWith("chat_next_prompt_cancel", {
      chat: "chat1",
      last_message_id: "m2",
    });
    await state.resolvePending({ message: "迟到的建议" });
    expect(state.controller.suggestion()).toBeNull();
    expect(state.controller.pending()).toBe(false);
  });

  it("cancels on paste, mention menu, composition, visibility, preference, conversation switch, and dispose", async () => {
    const cancel = async (label: string, act: (state: ReturnType<typeof setup>) => void) => {
      const state = setup({ deferred: true });
      state.trigger();
      act(state);
      expect(commandCalls(state.command, "chat_next_prompt_cancel"), label).toHaveLength(1);
      await state.resolvePending({ message: "迟到的建议" });
      expect(state.controller.suggestion(), label).toBeNull();
      flush(() => state.controller.dispose());
    };

    await cancel("paste attachment", (state) => flush(() => state.controller.onPasteAttachment()));
    await cancel("mention menu", (state) => state.setMentionOpen(true));
    await cancel("IME composition", (state) => flush(() => state.controller.onCompositionStart()));
    await cancel("preference off", (state) => state.setEnabled(false));
    await cancel("conversation switch", (state) => state.setChat("chat2"));
    await cancel("cleanup", (state) => flush(() => state.controller.dispose()));

    // Visibility hidden via the real document event and window hidden event.
    const state = setup({ deferred: true });
    state.trigger();
    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      value: "hidden",
    });
    try {
      document.dispatchEvent(new Event("visibilitychange"));
    } finally {
      Reflect.deleteProperty(document, "visibilityState");
    }
    expect(commandCalls(state.command, "chat_next_prompt_cancel")).toHaveLength(1);
    await state.resolvePending({ message: "迟到的建议" });
    expect(state.controller.suggestion()).toBeNull();
    flush(() => state.controller.dispose());

    const hidden = setup({ deferred: true });
    hidden.trigger();
    window.dispatchEvent(new Event("neha:window-hidden"));
    expect(commandCalls(hidden.command, "chat_next_prompt_cancel")).toHaveLength(1);
    await hidden.resolvePending({ message: "迟到的建议" });
    expect(hidden.controller.suggestion()).toBeNull();
    flush(() => hidden.controller.dispose());
  });

  it("dismisses the current reply and never restores it", async () => {
    const state = setup();
    state.trigger();
    await settle();
    expect(state.controller.suggestion()).toBe("再画一张竖版封面");
    flush(() => state.controller.dismiss());
    expect(state.controller.suggestion()).toBeNull();
    state.setDraft("x");
    state.setDraft("");
    expect(state.controller.suggestion()).toBeNull();
    // A fresh trigger for the same dismissed reply stays quiet too.
    state.trigger();
    await settle();
    expect(state.controller.suggestion()).toBeNull();
    expect(commandCalls(state.command, "chat_next_prompt")).toHaveLength(1);
  });

  it("ignores failed, background, Board, or off-screen runs at the bus", async () => {
    const state = setup();
    state.trigger({ status: "failed" });
    state.trigger({ activeChat: "other" });
    state.trigger({ board: true });
    state.trigger({ activeThread: "m1" });
    state.trigger({ readsConversation: false });
    state.trigger({ chatOfUnknown: true });
    await settle();
    expect(commandCalls(state.command, "chat_next_prompt")).toHaveLength(0);
  });

  it("removes its document and window listeners on dispose", async () => {
    const docRemove = vi.spyOn(document, "removeEventListener");
    const winRemove = vi.spyOn(window, "removeEventListener");
    onTestFinished(() => {
      docRemove.mockRestore();
      winRemove.mockRestore();
    });
    const state = setup({ deferred: true });
    state.trigger();
    expect(state.controller.pending()).toBe(true);
    flush(() => state.controller.dispose());
    expect(state.command).toHaveBeenCalledWith("chat_next_prompt_cancel", {
      chat: "chat1",
      last_message_id: "m2",
    });
    expect(docRemove).toHaveBeenCalledWith("visibilitychange", expect.any(Function));
    expect(winRemove).toHaveBeenCalledWith("neha:window-hidden", expect.any(Function));
    expect(winRemove).toHaveBeenCalledWith("focus", expect.any(Function));
    const callsAfterDispose = state.command.mock.calls.length;

    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      value: "hidden",
    });
    try {
      document.dispatchEvent(new Event("visibilitychange"));
    } finally {
      Reflect.deleteProperty(document, "visibilityState");
    }
    window.dispatchEvent(new Event("neha:window-hidden"));
    window.dispatchEvent(new Event("focus"));
    expect(state.command.mock.calls.length).toBe(callsAfterDispose);
    expect(state.controller.suggestion()).toBeNull();
    expect(state.controller.pending()).toBe(false);
  });

  it("triggers once a Group Thread's async messages reach the reply", async () => {
    const state = setup({ messages: [userMessage] });
    state.trigger();
    await settle();
    expect(commandCalls(state.command, "chat_next_prompt")).toHaveLength(0);
    expect(state.controller.pending()).toBe(false);

    state.setMessages([userMessage, botMessage]);
    await settle();
    expect(state.command).toHaveBeenCalledWith("chat_next_prompt", {
      chat: "chat1",
      last_message_id: "m2",
      locale: "en",
    });
    expect(state.controller.suggestion()).toBe("再画一张竖版封面");
  });

  it("clears a stale suggestion and cancels its flight when a newer message arrives", async () => {
    const state = setup();
    state.trigger();
    await settle();
    expect(state.controller.suggestion()).toBe("再画一张竖版封面");
    const next = {
      ...botMessage,
      id: "m3",
      seq: "3",
      author: { kind: "user", id: "u1" },
    } as Message;
    state.setMessages([userMessage, botMessage, next]);
    expect(state.controller.suggestion()).toBeNull();
    expect(commandCalls(state.command, "chat_next_prompt_cancel")).toHaveLength(0);

    const pending = setup({ deferred: true });
    pending.trigger();
    expect(pending.controller.pending()).toBe(true);
    pending.setMessages([userMessage, botMessage, { ...next, chat: "chat1" }]);
    expect(commandCalls(pending.command, "chat_next_prompt_cancel")).toHaveLength(1);
    await pending.resolvePending({ message: "过时的建议" });
    expect(pending.controller.suggestion()).toBeNull();
    expect(pending.controller.pending()).toBe(false);
  });

  it("caches a valid show:no answer and never re-requests on later restores", async () => {
    const state = setup({ reply: null });
    state.trigger();
    await settle();
    expect(state.controller.suggestion()).toBeNull();
    expect(commandCalls(state.command, "chat_next_prompt")).toHaveLength(1);

    state.setDraft("x");
    state.setDraft("");
    state.setVisible(false);
    state.setVisible(true);
    state.setMentionOpen(true);
    state.setMentionOpen(false);
    await settle();
    expect(commandCalls(state.command, "chat_next_prompt")).toHaveLength(1);
    expect(state.controller.suggestion()).toBeNull();
  });

  it("does not restore an expired result cache or issue another request", async () => {
    const future = new Date(NOW_MS + 10 * 60_000).toISOString();
    const state = setup({
      messages: [
        { ...userMessage, at: future },
        { ...botMessage, at: future },
      ],
    });
    state.trigger();
    await settle();
    expect(state.controller.suggestion()).toBe("再画一张竖版封面");
    state.setNow(NOW_MS + 6 * 60_000);
    state.setDraft("x");
    state.setDraft("");
    expect(state.controller.suggestion()).toBeNull();
    expect(commandCalls(state.command, "chat_next_prompt")).toHaveLength(1);
  });

  it("keys the result cache by locale so a language switch cannot restore the old text", async () => {
    const state = setup({ locale: "zh-CN" });
    state.trigger();
    await settle();
    expect(state.controller.suggestion()).toBe("再画一张竖版封面");
    state.setDraft("x");
    state.setDraft("");
    expect(state.controller.suggestion()).toBe("再画一张竖版封面");

    state.setLocale("en-US");
    state.setDraft("x");
    state.setDraft("");
    expect(state.controller.suggestion()).toBeNull();
    expect(commandCalls(state.command, "chat_next_prompt")).toHaveLength(1);
  });
});
