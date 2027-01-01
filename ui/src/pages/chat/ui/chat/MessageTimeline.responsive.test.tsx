// The timeline's reactive boundaries: a Run's tool events must not reparse or
// rebuild historical Bot Markdown, and audio adds no stream-wide observers.
import { cleanup, render, waitFor } from "@solidjs/testing-library";
import { type Accessor, createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  Bot,
  Chat,
  Commands,
  Group,
  Message,
  RunActivity,
  ThreadSummary,
  User,
} from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import {
  type AudioPlaybackController,
  createAudioPlaybackController,
} from "@/shared/lib/interaction";
import { installStreamLayout, type StreamLayout } from "@/test/readingLayout";
import { createRunActivity } from "../../model/runActivity";
import {
  chatPortsFromFlat,
  messageTimelineActionsFromFlat,
  messageTimelineViewFromFlat,
  rootSummaries,
} from "./chatPorts.testkit";
import { ChatViewProvider } from "./context";
import { createChatIdentity } from "./identity";
import MessageTimeline from "./MessageTimeline";
import { createChatStatus } from "./status";
import { createMessageTimeline } from "./useMessageTimeline";

const parseCalls = vi.hoisted(() => ({ count: 0 }));
const failureChecks = vi.hoisted(() => ({ code: 0, quota: 0 }));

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

vi.mock("@/shared/lib/errors", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/lib/errors")>();
  return {
    ...actual,
    failureCodeOf: (...args: Parameters<typeof actual.failureCodeOf>) => {
      failureChecks.code += 1;
      return actual.failureCodeOf(...args);
    },
    quotaFailureOf: (...args: Parameters<typeof actual.quotaFailureOf>) => {
      failureChecks.quota += 1;
      return actual.quotaFailureOf(...args);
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
  conversation?: Accessor<string>;
  threadSummaries?: () => ThreadSummary[];
}

function renderTimeline(options: TimelineOptions) {
  return render(() => {
    const grouped = options.group ?? null;
    const chatValue = grouped ? null : chat;
    const botValue = grouped ? null : bot;
    const conversationId = () => options.conversation?.() ?? (grouped ? "g1" : "h1");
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
        get conversationId() {
          return conversationId();
        },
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
      get conversationId() {
        return conversationId();
      },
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
      get threadSummaries() {
        return options.threadSummaries?.();
      },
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
    return (
      <ChatViewProvider value={chatPortsFromFlat(props)}>
        <MessageTimeline
          timeline={timeline}
          identity={identity}
          status={status}
          view={messageTimelineViewFromFlat(props)}
          actions={messageTimelineActionsFromFlat(props)}
        />
      </ChatViewProvider>
    );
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

class CountingIntersectionObserver {
  static instances: CountingIntersectionObserver[] = [];
  readonly root: Element | Document | null;
  readonly rootMargin: string;
  readonly thresholds: ReadonlyArray<number>;
  readonly callback: IntersectionObserverCallback;
  readonly observed: Element[] = [];
  constructor(callback: IntersectionObserverCallback, options: IntersectionObserverInit = {}) {
    this.callback = callback;
    this.root = options.root ?? null;
    this.rootMargin = options.rootMargin ?? "0px";
    const threshold = options.threshold;
    this.thresholds = Array.isArray(threshold) ? threshold : [threshold ?? 0];
    CountingIntersectionObserver.instances.push(this);
  }
  observe(target: Element) {
    this.observed.push(target);
  }
  unobserve(target: Element) {
    const index = this.observed.indexOf(target);
    if (index !== -1) this.observed.splice(index, 1);
  }
  disconnect() {
    this.observed.length = 0;
  }
  takeRecords(): IntersectionObserverEntry[] {
    return [];
  }
  report(isIntersecting: boolean) {
    const target = this.observed[0];
    if (!target) throw new Error("no observed intersection target");
    this.callback(
      [{ isIntersecting, target } as IntersectionObserverEntry],
      this as unknown as IntersectionObserver,
    );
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
    intersectionObservers: CountingIntersectionObserver.instances.length,
    intersectionObserved: CountingIntersectionObserver.instances.reduce(
      (count, instance) => count + instance.observed.length,
      0,
    ),
  };
}

beforeEach(() => {
  parseCalls.count = 0;
  failureChecks.code = 0;
  failureChecks.quota = 0;
  CountingResizeObserver.instances = [];
  CountingMutationObserver.instances = [];
  CountingIntersectionObserver.instances = [];
  vi.stubGlobal("ResizeObserver", CountingResizeObserver);
  vi.stubGlobal("MutationObserver", CountingMutationObserver);
  vi.stubGlobal("IntersectionObserver", CountingIntersectionObserver);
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
    const failuresAtRest = { ...failureChecks };
    expect(parsedAtRest).toBeGreaterThanOrEqual(51);
    expect(failuresAtRest.code).toBeGreaterThan(0);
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
    // A history row's Run activity is the same value after another Run's tool
    // events, so its text memo does not recompute its failure checks either.
    expect(failureChecks.code - failuresAtRest.code).toBe(0);
    expect(failureChecks.quota - failuresAtRest.quota).toBe(0);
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
    expect(view.container.querySelector(".chat__stream-end")).toBeNull();
    // One ResizeObserver measures the single stream's content box for the
    // desktop columns' 640px container decision; audio adds none beyond it.
    expect(observerCounts()).toEqual({
      resizeObservers: 1,
      resizeObserved: 1,
      mutationObservers: 0,
      mutationSubtree: false,
      intersectionObservers: 0,
      intersectionObserved: 0,
    });
  });

  it("watches only one end mark and the stream width in a Group, never its rows or subtree mutations", async () => {
    const messages = Array.from({ length: 4 }, (_, index) =>
      botMessage(`m${index}`, `**note ${index}**`, `old-${index}`),
    );
    const view = renderTimeline({ messages, group });
    await Promise.resolve();
    flush();
    expect(view.container.querySelectorAll("article[data-message]")).toHaveLength(4);
    const stream = view.container.querySelector(".chat__stream");
    const end = view.container.querySelector(".chat__stream-end");
    expect(stream).not.toBeNull();
    expect(end).not.toBeNull();
    expect(end).toBe(stream?.lastElementChild);
    expect(observerCounts()).toEqual({
      resizeObservers: 1,
      resizeObserved: 1,
      mutationObservers: 0,
      mutationSubtree: false,
      intersectionObservers: 1,
      intersectionObserved: 1,
    });
    // The only resize observer measures the stream's own column for the
    // narrow-column action fold; it never watches a row.
    expect(CountingResizeObserver.instances[0]?.observed).toEqual([stream]);
    const observer = CountingIntersectionObserver.instances[0];
    expect(observer?.root).toBe(stream);
    expect(observer?.observed).toEqual([end]);
    expect(observer?.thresholds).toEqual([0]);
  });

  it("keeps a Group at its foot as content grows and leaves a scrolled-up reader alone", async () => {
    const messages = Array.from({ length: 4 }, (_, index) =>
      botMessage(`m${index}`, `**note ${index}**`, `old-${index}`),
    );
    const view = renderTimeline({ messages, group });
    await Promise.resolve();
    await Promise.resolve();
    flush();
    const stream = view.container.querySelector<HTMLElement>(".chat__stream");
    if (!stream) throw new Error("no Group stream");
    const observer = CountingIntersectionObserver.instances[0];
    if (!observer) throw new Error("no sentinel observer");
    const end = view.container.querySelector<HTMLElement>(".chat__stream-end");
    if (!end) throw new Error("no end mark");
    const pin = () => end.style.getPropertyValue("--chat-stream-end-pin");
    const layout: StreamLayout = {
      scrollTop: 0,
      scrollHeight: 2000,
      clientHeight: 400,
      tops: {},
    };
    installStreamLayout(stream, layout);

    // The reader is at the foot; a row grows below the fold (data-open, a
    // chart painting, a reply arriving) and the footer mark leaves the view.
    layout.scrollTop = 1600;
    flush(() => observer.report(true));
    layout.scrollHeight = 2300;
    flush(() => observer.report(false));
    expect(layout.scrollTop).toBe(2300);

    // The stream's own viewport shrinking (the composer's wrapped draft) is
    // the same kind of growth for the foot.
    layout.scrollHeight = 2300;
    layout.clientHeight = 400;
    layout.scrollTop = 1900;
    flush(() => observer.report(true));
    layout.clientHeight = 220;
    flush(() => observer.report(false));
    expect(layout.scrollTop).toBe(2300);

    // The browser's scroll anchoring can move scrollTop while a row grows;
    // that is still content growth, not the reader scrolling up.
    layout.clientHeight = 400;
    layout.scrollHeight = 2000;
    layout.scrollTop = 1600;
    flush(() => observer.report(true));
    layout.scrollHeight = 2300;
    layout.scrollTop = 1634;
    flush(() => stream.dispatchEvent(new Event("scroll")));
    flush(() => observer.report(false));
    expect(layout.scrollTop).toBe(2300);

    // A content shrink clamps the reader to the new foot; that is a landing,
    // not the reader leaving, and a later growth is still followed.
    layout.clientHeight = 400;
    layout.scrollHeight = 2300;
    layout.scrollTop = 1900;
    flush(() => observer.report(true));
    layout.scrollHeight = 2000;
    layout.scrollTop = 1600;
    flush(() => stream.dispatchEvent(new Event("scroll")));
    layout.scrollHeight = 2300;
    flush(() => observer.report(false));
    expect(layout.scrollTop).toBe(2300);

    // A reader a few pixels above the foot is still following: 5, 10, and
    // 20px inside the timeline's 24px band all return to the new foot when
    // content grows.
    for (const scrollUp of [5, 10, 20]) {
      layout.clientHeight = 400;
      layout.scrollHeight = 2000;
      layout.scrollTop = 1600;
      flush(() => observer.report(true));
      layout.scrollTop = 1600 - scrollUp;
      flush(() => stream.dispatchEvent(new Event("scroll")));
      expect(pin()).toBe(`${scrollUp}px`);
      layout.scrollHeight = 2400;
      flush(() => observer.report(false));
      expect(layout.scrollTop).toBe(2400);
    }

    // A full 24px above the foot is outside the follow band: content growth
    // leaves the reader where they are.
    for (const scrollUp of [24, 30]) {
      layout.clientHeight = 400;
      layout.scrollHeight = 2000;
      layout.scrollTop = 1600;
      flush(() => observer.report(true));
      layout.scrollTop = 1600 - scrollUp;
      flush(() => stream.dispatchEvent(new Event("scroll")));
      expect(pin()).toBe("0px");
      layout.scrollHeight = 2400;
      flush(() => observer.report(false));
      expect(layout.scrollTop).toBe(1600 - scrollUp);
    }

    // A reader who scrolls up is not dragged back when content grows.
    layout.clientHeight = 400;
    layout.scrollHeight = 2000;
    layout.scrollTop = 1600;
    flush(() => observer.report(true));
    layout.scrollTop = 200;
    flush(() => stream.dispatchEvent(new Event("scroll")));
    expect(pin()).toBe("0px");
    layout.scrollHeight = 2600;
    flush(() => observer.report(false));
    expect(layout.scrollTop).toBe(200);
  });

  it("follows small and two-step asynchronous Group growth at the foot", async () => {
    const messages = Array.from({ length: 4 }, (_, index) =>
      botMessage(`m${index}`, `**note ${index}**`, `old-${index}`),
    );
    const view = renderTimeline({ messages, group });
    await Promise.resolve();
    await Promise.resolve();
    flush();
    const stream = view.container.querySelector<HTMLElement>(".chat__stream");
    if (!stream) throw new Error("no Group stream");
    const observer = CountingIntersectionObserver.instances[0];
    if (!observer) throw new Error("no sentinel observer");
    const layout: StreamLayout = {
      scrollTop: 0,
      scrollHeight: 2000,
      clientHeight: 400,
      tops: {},
    };
    installStreamLayout(stream, layout);

    // Growth smaller than the old 23px shifted band: 12px and 20px at the
    // exact foot both push the end mark out and return the reader to it.
    for (const grow of [12, 20]) {
      layout.scrollHeight = 2000;
      layout.scrollTop = 1600;
      flush(() => observer.report(true));
      layout.scrollHeight = 2000 + grow;
      flush(() => observer.report(false));
      expect(layout.scrollTop).toBe(layout.scrollHeight);
    }

    // Growth #1 asks the timeline to follow; the browser clamps the queued
    // programmatic scroll to the foot that exists before growth #2 arrives.
    layout.scrollHeight = 2000;
    layout.scrollTop = 1600;
    flush(() => observer.report(true));
    layout.scrollHeight = 2400;
    flush(() => observer.report(false));
    expect(layout.scrollTop).toBe(2400);
    layout.scrollTop = 2400 - layout.clientHeight;

    // Growth #2 arrives before the queued scroll event; the scroll that then
    // lands is programmatic, not the reader moving up. Following stays on and
    // catches up with the new foot instead of being cancelled for good.
    layout.scrollHeight = 2600;
    layout.scrollTop = 2000;
    flush(() => stream.dispatchEvent(new Event("scroll")));
    expect(layout.scrollTop).toBe(2600);
    layout.scrollTop = 2600 - layout.clientHeight;
    flush(() => stream.dispatchEvent(new Event("scroll")));
    expect(layout.scrollTop).toBe(layout.scrollHeight - layout.clientHeight);

    // The two-step sequence left followFoot on: another growth is followed.
    layout.scrollHeight = 2800;
    flush(() => observer.report(false));
    expect(layout.scrollTop).toBe(2800);
    layout.scrollTop = 2800 - layout.clientHeight;

    // A small (2–24px) growth #2 arriving before the queued programmatic scroll
    // fires must also catch up to the foot instead of stalling short inside
    // the tolerance band.
    layout.scrollHeight = 2816;
    layout.scrollTop = 2400;
    flush(() => stream.dispatchEvent(new Event("scroll")));
    expect(layout.scrollTop).toBe(2816);
    layout.scrollTop = 2816 - layout.clientHeight;
    flush(() => stream.dispatchEvent(new Event("scroll")));
    expect(layout.scrollTop).toBe(2416);

    // A same-frame gentle (<24px) scroll up after a programmatic jump must keep
    // the new foot as reference so an observer callback with no further growth
    // does not snap the reader back down, while genuine later growth still
    // follows.
    layout.scrollHeight = 2900;
    flush(() => observer.report(false));
    expect(layout.scrollTop).toBe(2900);
    layout.scrollTop = 2500 - 10;
    flush(() => stream.dispatchEvent(new Event("scroll")));
    expect(layout.scrollTop).toBe(2490);
    flush(() => observer.report(false));
    expect(layout.scrollTop).toBe(2490);
    layout.scrollHeight = 2920;
    flush(() => observer.report(false));
    expect(layout.scrollTop).toBe(2920);
    layout.scrollTop = 2920 - layout.clientHeight;
    flush(() => stream.dispatchEvent(new Event("scroll")));
    expect(layout.scrollTop).toBe(2520);

    // A same-frame user scroll up after a programmatic jump must be recognized
    // as leaving the foot instead of pulling the reader back down.
    layout.scrollHeight = 3000;
    flush(() => observer.report(false));
    expect(layout.scrollTop).toBe(3000);
    layout.scrollTop = 2600 - 40;
    flush(() => stream.dispatchEvent(new Event("scroll")));
    expect(layout.scrollTop).toBe(2560);
    layout.scrollHeight = 3200;
    flush(() => observer.report(false));
    expect(layout.scrollTop).toBe(2560);
  });

  it("keeps following when a late summary split grows the Group before the observer fires", async () => {
    const messages = [1, 2].map((n) => ({
      ...botMessage(`g${n}`, `Line ${n}.`, `old-${n}`),
      chat: group.id,
      thread_id: `g${n}`,
      seq: String(n),
      at: new Date(2026, 0, 1, 9, n - 1).toISOString(),
    }));
    const [threadSummaries, setSummaries] = createSignal(rootSummaries(messages));
    const view = renderTimeline({ messages, group, threadSummaries });
    await Promise.resolve();
    await Promise.resolve();
    flush();
    const stream = view.container.querySelector<HTMLElement>("[data-chat-stream]");
    if (!stream) throw new Error("no Group stream");
    const observer = CountingIntersectionObserver.instances[0];
    if (!observer) throw new Error("no sentinel observer");
    const second = view.container.querySelector<HTMLElement>('article[data-message="g2"]');
    if (!second) throw new Error("no second Group row");
    const continuation = view.getByRole("button", { name: /Scout, 09:01, message actions/ });
    expect(view.queryByRole("button", { name: /Open Thread: Line 2/ })).toBeNull();
    const layout: StreamLayout = {
      scrollTop: 600,
      scrollHeight: 1000,
      clientHeight: 400,
      tops: { g1: 100, g2: 620 },
    };
    installStreamLayout(stream, layout);
    // Model the browser clamping scrollTop to the stream's scrollable range.
    Object.defineProperty(stream, "scrollTop", {
      configurable: true,
      get: () => layout.scrollTop,
      set: (value: number) => {
        layout.scrollTop = Math.max(0, Math.min(value, layout.scrollHeight - layout.clientHeight));
      },
    });
    const bubble = view.getByText("Line 2.").closest<HTMLElement>('[tabindex="-1"]');
    if (!bubble) throw new Error("no keyboard target for the second bubble");
    bubble.getBoundingClientRect = second.getBoundingClientRect;
    // The observer records the foot before the split.
    flush(() => observer.report(true));
    flush(() => stream.dispatchEvent(new Event("scroll")));

    vi.useFakeTimers();
    try {
      // A late 0 -> 1 reply summary splits g2: +52px byline above its bubble
      // and +36px topic row below it, growing the foot by 88px.
      flush(() => setSummaries(rootSummaries(messages, "g2")));
      expect(continuation.isConnected).toBe(false);
      expect(view.getByRole("button", { name: /1 reply.*Open Thread: Line 2/ })).toBeTruthy();
      layout.tops.g2 = 620 + 52;
      layout.scrollHeight = 1000 + 52 + 36;

      // The split's rAF anchor restore runs before the IntersectionObserver
      // callback that reports the end mark pushed out of view.
      vi.advanceTimersToNextFrame();
      vi.advanceTimersToNextFrame();
      expect(layout.scrollTop).toBe(600);
      flush(() => observer.report(false));
      expect(layout.scrollTop).toBe(layout.scrollHeight - layout.clientHeight);

      // Following stayed on: the next growth also reaches the new foot.
      layout.scrollHeight += 80;
      flush(() => observer.report(false));
      expect(layout.scrollTop).toBe(layout.scrollHeight - layout.clientHeight);
    } finally {
      vi.useRealTimers();
    }
  });

  it("resets the Group foot reference on a conversation switch and releases the mark on unmount", async () => {
    const [conversation, setConversation] = createSignal("g1");
    const messages = Array.from({ length: 4 }, (_, index) =>
      botMessage(`m${index}`, `**note ${index}**`, `old-${index}`),
    );
    const view = renderTimeline({ messages, group, conversation });
    await Promise.resolve();
    await Promise.resolve();
    flush();
    const stream = view.container.querySelector<HTMLElement>(".chat__stream");
    if (!stream) throw new Error("no Group stream");
    const layout: StreamLayout = {
      scrollTop: 0,
      scrollHeight: 2000,
      clientHeight: 400,
      tops: {},
    };
    installStreamLayout(stream, layout);
    const first = CountingIntersectionObserver.instances[0];
    if (!first) throw new Error("no sentinel observer");
    layout.scrollTop = 1600;
    flush(() => first.report(true));

    // Switching Group: the sentinel effect resets the old Group's foot
    // reference and re-arms the observer for the new conversation.
    flush(() => setConversation("g2"));
    await Promise.resolve();
    flush();
    const second = CountingIntersectionObserver.instances[1];
    if (!second) throw new Error("no replacement sentinel observer");
    expect(first.observed).toEqual([]);
    expect(second.observed).toEqual([view.container.querySelector(".chat__stream-end")]);

    // A growth reported before the new Group lands at its foot is not
    // followed from the previous Group's foot reference.
    layout.scrollHeight = 2300;
    layout.scrollTop = 1600;
    flush(() => second.report(false));
    expect(layout.scrollTop).toBe(1600);

    // Unmount disconnects the observer and releases the mark.
    view.unmount();
    expect(second.observed).toEqual([]);
  });
});

describe("Message timeline queue-exhausted failure", () => {
  const QUEUE_BUSY = "the Hosted Computer is busy and could not start right now";

  it("explains the queue-exhausted sentence in Chinese without leaking the English one", async () => {
    flush(() => setLocale("zh-CN"));
    const activity: RunActivity = {
      run: "r1",
      bot: "b1",
      step: 0,
      actions: [],
      plan: [],
      files: [],
      error: QUEUE_BUSY,
      failed: true,
      usage: null,
    };
    const view = renderTimeline({
      messages: [botMessage("m-queue", QUEUE_BUSY, "r1")],
      activity: () => activity,
    });
    await waitFor(() =>
      expect(
        view.container.querySelector('article[data-message="m-queue"] .chat__text'),
      ).toBeTruthy(),
    );
    expect(
      view.container.querySelector('article[data-message="m-queue"] .chat__text')?.textContent,
    ).toBe("托管电脑正忙，暂时无法启动。");
    expect(view.container.textContent).not.toContain(QUEUE_BUSY);
  });

  it("keeps another failure's own words", async () => {
    const failure = "the shell exited with code 1";
    const view = renderTimeline({
      messages: [botMessage("m-other", failure, "r2")],
    });
    await waitFor(() =>
      expect(
        view.container.querySelector('article[data-message="m-other"] .chat__text'),
      ).toBeTruthy(),
    );
    expect(
      view.container.querySelector('article[data-message="m-other"] .chat__text')?.textContent,
    ).toBe(failure);
  });
});

function userMessage(id: string, text: string, extra: Partial<Message> = {}): Message {
  return {
    id,
    chat: "h1",
    author: { kind: "user", id: "u1" },
    acting: null,
    text,
    at: "2026-01-01T09:00:00.000Z",
    seq: id,
    run: null,
    file: null,
    ...extra,
  } as Message;
}

describe("Message timeline external channel attribution", () => {
  const markerOf = (container: HTMLElement, id: string) =>
    container.querySelector<HTMLElement>(`article[data-message="${id}"] .chat__source-channel`);

  it("marks the User's own WeChat text bubble with a quiet channel icon", async () => {
    const view = renderTimeline({
      messages: [userMessage("m1", "hello", { source_channel: "weixin" })],
    });
    await waitFor(() => expect(markerOf(view.container, "m1")).toBeTruthy());
    const marker = markerOf(view.container, "m1")!;
    expect(marker.getAttribute("aria-label")).toBe("Sent from WeChat");
    expect(marker.getAttribute("title")).toBeNull();
    expect(marker.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-channel-weixin");
    expect(marker.querySelector("svg")?.classList.contains("icon")).toBe(true);
  });

  it("marks the User's own Telegram attachment-only Message before its files", async () => {
    const view = renderTimeline({
      messages: [
        userMessage("m2", "", {
          source_channel: "telegram",
          file: "f1",
          files: ["f1"],
        }),
      ],
    });
    await waitFor(() => expect(markerOf(view.container, "m2")).toBeTruthy());
    const marker = markerOf(view.container, "m2")!;
    expect(marker.getAttribute("aria-label")).toBe("Sent from Telegram");
    expect(marker.querySelector("use")?.getAttribute("href")).toBe(
      "/sprite.svg#i-channel-telegram",
    );
    const files = view.container.querySelector<HTMLElement>(
      'article[data-message="m2"] .chat__files-row .message-files',
    );
    expect(files).toBeTruthy();
    expect(Boolean(marker.compareDocumentPosition(files!) & Node.DOCUMENT_POSITION_FOLLOWING)).toBe(
      true,
    );
  });

  it("leaves native User, Bot, and another Member's Messages unmarked", async () => {
    const view = renderTimeline({
      messages: [
        userMessage("m-native", "typed in Neha"),
        userMessage("m-other", "from another Member", {
          author: { kind: "user", id: "u2" },
          source_channel: "weixin",
        }),
        botMessage("m-bot", "Bot reply", "r1"),
      ],
    });
    await waitFor(() =>
      expect(view.container.querySelectorAll("article[data-message]")).toHaveLength(3),
    );
    expect(view.container.querySelectorAll(".chat__source-channel")).toHaveLength(0);
  });
});
