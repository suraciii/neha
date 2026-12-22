// The timeline's reactive boundaries: a Run's tool events must not reparse or
// rebuild historical Bot Markdown, and audio adds no stream-wide observers.
import { cleanup, render, waitFor } from "@solidjs/testing-library";
import { type Accessor, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Account, Bot, Chat, Commands, Group, Message, RunActivity, User } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import {
  type AudioPlaybackController,
  createAudioPlaybackController,
} from "@/shared/lib/interaction";
import { createRunActivity } from "../../model/runActivity";
import { createChatIdentity } from "./identity";
import MessageTimeline from "./MessageTimeline";
import { createChatStatus } from "./status";
import { createMessageTimeline } from "./useMessageTimeline";

const parseCalls = vi.hoisted(() => ({ count: 0 }));

vi.mock("@/shared/ui/Markdown/parse", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/ui/Markdown/parse")>();
  return {
    ...actual,
    parseMarkdown: (text: string) => {
      parseCalls.count += 1;
      return actual.parseMarkdown(text);
    },
  };
});

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };
const bot = { id: "b1", owner: "u1", name: "Scout" } as unknown as Bot;
const chat = { id: "h1", bot: "b1", bot_usable: true } as unknown as Chat;
const group: Group = {
  id: "g1",
  owner: "u1",
  name: "Team",
  created: "2026-01-01T00:00:00.000Z",
  members: [{ member: { kind: "user", id: "u1" } }, { member: { kind: "bot", id: "b1" } }],
  status: "idle",
  active_runs: [],
};

function botMessage(id: string, text: string, run: string | null): Message {
  return {
    id,
    chat: "h1",
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    text,
    at: "2026-01-01T09:00:00.000Z",
    seq: id,
    run,
    file: null,
  };
}

function commands(): Commands {
  return {
    command: vi.fn(async () => ({})),
    supportsVoiceSpeech: () => false,
    connectionRevision: () => 0,
  } as unknown as Commands;
}

interface TimelineOptions {
  messages: Message[];
  group?: Group | null;
  activity?: Accessor<RunActivity | null>;
  playback?: AudioPlaybackController;
}

function renderTimeline(options: TimelineOptions) {
  return render(() => {
    const grouped = options.group ?? null;
    const chatValue = grouped ? null : chat;
    const botValue = grouped ? null : bot;
    const conversationId = grouped ? "g1" : "h1";
    const messages = options.messages;
    const statusSource = {
      account,
      group: grouped,
      bot: botValue,
      chat: chatValue,
      groupApprovals: [],
      approvals: [],
      credentials: [],
      questions: {},
      status: "idle" as const,
      queue: null,
      waiting: null,
      waitingRun: null,
      groupWaitingOn: null,
    };
    const identity = createChatIdentity({
      account,
      bot: botValue,
      chat: chatValue,
      group: grouped,
      bots: [bot],
      users: [{ id: "u1", display_name: "Ada" }] as unknown as User[],
    });
    const status = createChatStatus(statusSource, identity);
    const timeline = createMessageTimeline(
      {
        account,
        activity: null,
        activities: [],
        chat: chatValue,
        conversationId,
        conversationLoaded: true,
        group: grouped,
        messages,
        status: "idle",
        focus: null,
        focusMessage: null,
        onFocused: () => {},
        credentials: [],
        questions: {},
        stopped: null,
        bot: botValue,
      },
      status,
    );
    const props = {
      conversationId,
      conversationLoaded: true,
      account,
      users: [{ id: "u1", display_name: "Ada" }] as unknown as User[],
      commands: commands(),
      pageEvents: 0,
      bot: botValue,
      chat: chatValue,
      group: grouped,
      bots: [bot],
      messages,
      files: {},
      approvals: [],
      credentials: [],
      questions: {},
      submitting: false,
      inFlightMode: "steer" as const,
      queue: null,
      busy: false,
      canStop: false,
      stopping: false,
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
      takeoverPending: false,
      onTakeover: () => {},
      deciding: null,
      answering: null,
      decidingQuestion: null,
      error: null,
      draft: "",
      edits: 0,
      onDraft: () => {},
      onEdit: () => {},
      onSend: async () => "sent" as const,
      onDecide: () => {},
      onDecideQuestion: () => {},
      onSaveCredential: () => {},
      onGrantCredential: () => {},
      onDeclineCredential: () => {},
      onAllowAll: () => {},
      onBack: () => {},
      onBot: () => {},
      computer: null,
      onOpenPage: () => {},
      onReply: () => {},
      hideReply: false,
      tasks: [],
      titles: {},
      identity,
      status,
      timeline,
      get activity() {
        return options.activity?.() ?? null;
      },
      get playback() {
        return options.playback;
      },
    };
    return <MessageTimeline {...(props as unknown as Parameters<typeof MessageTimeline>[0])} />;
  });
}

// A stand-in for the browser's observer APIs so a test can count what the
// stream registers without a layout engine. The mutation observer delegates to
// jsdom so the stream's own re-sync callback still runs as in a browser.
const NativeMutationObserver = globalThis.MutationObserver;

class CountingResizeObserver {
  static instances: CountingResizeObserver[] = [];
  observed: Element[] = [];
  constructor(readonly callback: ResizeObserverCallback) {
    CountingResizeObserver.instances.push(this);
  }
  observe(target: Element) {
    this.observed.push(target);
  }
  unobserve(target: Element) {
    this.observed = this.observed.filter((element) => element !== target);
  }
  disconnect() {
    this.observed = [];
  }
}

class CountingMutationObserver extends NativeMutationObserver {
  static instances: CountingMutationObserver[] = [];
  options: MutationObserverInit | undefined;
  constructor(callback: MutationCallback) {
    super(callback);
    CountingMutationObserver.instances.push(this);
  }
  observe(target: Node, options?: MutationObserverInit) {
    this.options = options;
    super.observe(target, options);
  }
}

function observerCounts() {
  return {
    resizeObservers: CountingResizeObserver.instances.length,
    resizeObserved: CountingResizeObserver.instances.reduce(
      (count, instance) => count + instance.observed.length,
      0,
    ),
    mutationObservers: CountingMutationObserver.instances.length,
    mutationSubtree: CountingMutationObserver.instances.some(
      (instance) => instance.options?.subtree === true,
    ),
  };
}

beforeEach(() => {
  parseCalls.count = 0;
  CountingResizeObserver.instances = [];
  CountingMutationObserver.instances = [];
  vi.stubGlobal("ResizeObserver", CountingResizeObserver);
  vi.stubGlobal("MutationObserver", CountingMutationObserver);
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  flush(() => setLocale("en-US"));
});

describe("Message timeline responsiveness", () => {
  it("neither reparses nor rebuilds historical Bot Markdown when the active Run steps", async () => {
    const history = Array.from({ length: 50 }, (_, index) =>
      botMessage(`m${index}`, `History **note ${index}**\n\n- item ${index}`, `old-${index}`),
    );
    const failure = "the Provider failed (HTTP 500)";
    const active = botMessage("m-active", failure, "r1");
    const runtime = createRunActivity({
      activeId: () => "h1",
      runChatOf: () => "h1",
      botOf: () => "b1",
      usageOf: () => null,
    });
    runtime.setActivity({
      run: "r1",
      bot: "b1",
      step: 1,
      actions: [],
      plan: [],
      files: [],
      error: null,
      usage: null,
    });
    const view = renderTimeline({ messages: [...history, active], activity: runtime.activity });
    await waitFor(() =>
      expect(view.container.querySelectorAll("article[data-message]")).toHaveLength(51),
    );
    flush();
    const parsedAtRest = parseCalls.count;
    expect(parsedAtRest).toBeGreaterThanOrEqual(51);
    const historyRows = history.map((message) => {
      const article = view.container.querySelector(`article[data-message="${message.id}"]`);
      const markdown = article?.querySelector(".chat__text--markdown");
      expect(markdown).not.toBeNull();
      return { article, markdown };
    });

    // 25 run.step snapshots and 25 action.finished snapshots, the same activity
    // changes the live Run model makes for those record events.
    for (let index = 0; index < 25; index += 1) {
      flush(() => runtime.noteStep("r1", index + 2));
      flush(() => runtime.finishAction("r1", index + 2, `a${index}`, "succeeded", null, null));
    }
    flush();

    expect(parseCalls.count - parsedAtRest).toBe(0);
    for (const [index, row] of historyRows.entries()) {
      const article = view.container.querySelector(`article[data-message="m${index}"]`);
      expect(article).toBe(row.article);
      expect(article?.querySelector(".chat__text--markdown")).toBe(row.markdown);
    }

    // A failed Run still rewrites its own sentence in place, and the reader's
    // language still re-renders it, without touching the history around it.
    const failureKey = "chat.failure.provider_unavailable" as const;
    flush(() =>
      runtime.setActivity({
        ...(runtime.activity() as RunActivity),
        failed: true,
        error: failure,
        errorCode: "provider_unavailable",
      }),
    );
    await waitFor(() =>
      expect(
        view.container.querySelector('article[data-message="m-active"] .chat__text')?.textContent,
      ).toBe(t(failureKey)),
    );
    const afterFailureText = view.container.querySelector(
      'article[data-message="m-active"] .chat__text',
    )?.textContent;
    const afterFailure = parseCalls.count;
    expect(afterFailure).toBeGreaterThan(parsedAtRest);

    flush(() => setLocale("zh-CN"));
    await waitFor(() =>
      expect(
        view.container.querySelector('article[data-message="m-active"] .chat__text')?.textContent,
      ).toBe(t(failureKey)),
    );
    expect(parseCalls.count).toBe(afterFailure + 1);
    expect(t(failureKey)).not.toBe(afterFailureText);
    for (const [index, row] of historyRows.entries()) {
      expect(
        view.container.querySelector(`article[data-message="m${index}"] .chat__text--markdown`),
      ).toBe(row.markdown);
    }
  });

  it("watches no part of the single Chat stream for audio geometry", async () => {
    const messages = Array.from({ length: 4 }, (_, index) =>
      botMessage(`m${index}`, `**note ${index}**`, `old-${index}`),
    );
    const playback = createAudioPlaybackController();
    const view = renderTimeline({ messages, playback });
    // Count before any waitFor, whose own MutationObserver is not the stream's.
    await Promise.resolve();
    flush();
    expect(view.container.querySelectorAll("article[data-message]")).toHaveLength(4);
    expect(observerCounts()).toEqual({
      resizeObservers: 0,
      resizeObserved: 0,
      mutationObservers: 0,
      mutationSubtree: false,
    });
  });

  it("watches only the Group stream root, never its rows or subtree mutations", async () => {
    const messages = Array.from({ length: 4 }, (_, index) =>
      botMessage(`m${index}`, `**note ${index}**`, `old-${index}`),
    );
    const playback = createAudioPlaybackController();
    const view = renderTimeline({ messages, group, playback });
    await Promise.resolve();
    flush();
    expect(view.container.querySelectorAll("article[data-message]")).toHaveLength(4);
    const stream = view.container.querySelector(".chat__stream");
    expect(stream).not.toBeNull();
    expect(observerCounts()).toEqual({
      resizeObservers: 1,
      resizeObserved: 1,
      mutationObservers: 0,
      mutationSubtree: false,
    });
    expect(CountingResizeObserver.instances[0]?.observed[0]).toBe(stream);
  });
});
