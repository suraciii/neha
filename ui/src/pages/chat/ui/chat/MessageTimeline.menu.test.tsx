import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createRoot, createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  Approval,
  Card,
  ChatStatus,
  Commands,
  FileSummary,
  Group,
  Message,
  QuestionView,
  RunActivity,
  RunSummary,
  SummonAttentionItem,
  TaskView,
  ThreadSummary,
  User,
  VaultRequest,
} from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { closeShortcutLayer } from "@/shared/lib/interaction";
import { speakText, stopSpeak, stopVoiceSession } from "@/shared/voice";
import { stubClipboard, stubMatchMedia } from "@/test/browserEnv";
import { accountOf, botOf, chatOf, commandsOf, fileOf, messageOf, pageOf } from "@/test/builders";
import { domRect, installStreamLayout } from "@/test/readingLayout";
import {
  type ChatFlatProps,
  chatPortsFromFlat,
  messageTimelineActionsFromFlat,
  messageTimelineViewFromFlat,
  rootSummaries,
} from "./chatPorts.testkit";
import { ChatViewProvider } from "./context";
import { createDmInteraction, type DmInteractionController } from "./dmInteraction";
import { createChatIdentity } from "./identity";
import MessageTimeline, {
  type MessageTimelineActions,
  type MessageTimelineView,
} from "./MessageTimeline";
import { createChatStatus } from "./status";
import { createMessageTimeline } from "./useMessageTimeline";

vi.mock("@/shared/voice", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/voice")>();
  return {
    ...actual,
    speakText: vi.fn(),
    stopSpeak: vi.fn(),
    stopVoiceSession: vi.fn(),
    currentSpeakId: vi.fn(() => null),
  };
});

const account = accountOf();
const bot = botOf();
const chat = chatOf({ bot_usable: true });
const group: Group = {
  id: "g1",
  owner: "u1",
  name: "Team",
  created: "2026-01-01T00:00:00.000Z",
  members: [{ member: { kind: "user", id: "u1" } }, { member: { kind: "bot", id: "b1" } }],
  status: "idle",
  active_runs: [],
};

const source = "### Notes\n\n**bold** and `code`";

function userMessage(id: string, text: string, overrides: Partial<Message> = {}): Message {
  return messageOf({ id, text, seq: id, ...overrides });
}

function botMessage(id: string, text: string, overrides: Partial<Message> = {}): Message {
  return messageOf({ id, author: { kind: "bot", id: "b1" }, text, seq: id, ...overrides });
}

function threadTask(thread: string, title: string): TaskView {
  return {
    task: `tk-${thread}`,
    group: "g1",
    root_message: thread,
    thread,
    title,
    owner: "u1",
    assignee: "b1",
    tags: [],
    needs: [],
    state: "in_progress",
    active_run: null,
    claimed_by: "b1",
    created: "2026-01-01T09:00:00.000Z",
    changed_seq: "1",
  };
}

function failedActivity(run: string, error: string, errorCode: string | null = null): RunActivity {
  return {
    run,
    bot: bot.id,
    step: 1,
    actions: [],
    plan: [],
    files: [],
    error,
    errorCode,
    failed: true,
    usage: null,
  };
}

function runningActivity(run = "r1"): RunActivity {
  return {
    run,
    bot: bot.id,
    step: 2,
    actions: [],
    plan: [],
    files: [],
    error: null,
    usage: null,
  };
}

function commandsWith(voice = false): Commands {
  return commandsOf({
    command: async (name) => {
      if (name === "page_show") return pageOf({ id: "pg1", title: "Notes" });
      return {};
    },
    supportsVoiceSpeech: () => voice,
  });
}

interface TimelineOptions {
  messages: Message[];
  group?: Group | null;
  thread?: string;
  mobile?: boolean;
  hideReply?: boolean;
  account?: Account;
  bots?: ReturnType<typeof botOf>[];
  commands?: Commands;
  files?: Record<string, FileSummary>;
  tasks?: TaskView[];
  onQuoteSelection?: MessageTimelineActions["onQuoteSelection"];
  onReply?: (message: Message) => void;
  onPromoteTask?: (message: Message) => void;
  onOpenRun?: ChatFlatProps["onOpenRun"];
  onCreatedBot?: ChatFlatProps["onCreatedBot"];
  onOpenThread?: MessageTimelineActions["onOpenThread"];
  onSend?: ChatFlatProps["onSend"];
  unreadThreads?: ChatFlatProps["unreadThreads"];
  threadDrafts?: ChatFlatProps["threadDrafts"];
  activeThread?: MessageTimelineView["activeThread"];
  waitingThreadIds?: MessageTimelineView["waitingThreadIds"];
  busy?: boolean;
  canStop?: boolean;
  stopped?: RunActivity | null;
  background?: ChatFlatProps["background"];
  connectionUncertain?: boolean;
  botUsable?: boolean;
  onOpenPage?: (page: string) => void;
  primary?: boolean;
  activities?: RunActivity[];
  status?: ChatStatus;
  featureFlags?: Record<string, boolean>;
  conversationLoaded?: boolean;
  onOpenChannels?: () => void;
  onSuggest?: (text: string) => void;
  approvals?: Approval[];
  credentials?: VaultRequest[];
  approvalSeqs?: Record<string, string>;
  credentialSeqs?: Record<string, string>;
  threadSummaries?: ThreadSummary[] | (() => ThreadSummary[]);
  codingAction?: MessageTimelineView["codingAction"];
  codingThread?: MessageTimelineView["codingThread"];
  questions?: Record<string, QuestionView>;
  groupApprovals?: ChatFlatProps["groupApprovals"];
  attentionEntries?: ChatFlatProps["attentionEntries"];
  attentionSummons?: ChatFlatProps["attentionSummons"];
  attentionTaskRequests?: ChatFlatProps["attentionTaskRequests"];
  handledSummons?: ChatFlatProps["handledSummons"];
  onSummonDismissed?: ChatFlatProps["onSummonDismissed"];
  onRefreshAttention?: ChatFlatProps["onRefreshAttention"];
  canTrackFromChat?: boolean;
  messageInteraction?: DmInteractionController;
}

function renderTimeline(options: TimelineOptions) {
  return render(() => {
    const viewer = options.account ?? account;
    const grouped = options.group ?? null;
    const chatValue = grouped
      ? null
      : options.botUsable === undefined
        ? chat
        : { ...chat, bot_usable: options.botUsable };
    const botValue = grouped
      ? null
      : options.primary === undefined
        ? bot
        : { ...bot, primary: options.primary };
    const bots = options.bots ?? [bot];
    const users = [{ id: "u1", display_name: "Ada" }] as unknown as User[];
    const commands = options.commands ?? commandsWith();
    const approvals = options.approvals ?? [];
    const credentials = options.credentials ?? [];
    const approvalSeqs = options.approvalSeqs ?? {};
    const credentialSeqs = options.credentialSeqs ?? {};
    const questions = options.questions ?? {};
    const groupApprovals = options.groupApprovals ?? [];
    const conversationId = grouped ? "g1" : "h1";
    const conversationLoaded = options.conversationLoaded ?? true;
    const statusSource = {
      account: viewer,
      group: grouped,
      bot: botValue,
      chat: chatValue,
      groupApprovals,
      approvals,
      credentials,
      questions,
      status: options.status ?? ("idle" as const),
      queue: null,
      waiting: null,
      waitingRun: null,
    };
    const identity = createChatIdentity({
      account: viewer,
      bot: botValue,
      chat: chatValue,
      group: grouped,
      bots,
      users,
    });
    const status = createChatStatus(statusSource, identity);
    const timeline = createMessageTimeline(
      {
        account: viewer,
        activity: options.activities?.[0] ?? null,
        activities: options.activities ?? [],
        chat: chatValue,
        conversationId,
        conversationLoaded,
        group: grouped,
        get messages() {
          return options.messages;
        },
        status: options.status ?? ("idle" as const),
        focus: null,
        focusMessage: null,
        onFocused: () => {},
        credentials,
        questions,
        stopped: options.stopped ?? null,
        bot: botValue,
        thread: options.thread,
      },
      status,
    );
    const props = {
      conversationId,
      conversationLoaded,
      account: viewer,
      users,
      commands,
      pageEvents: 0,
      bot: botValue,
      chat: chatValue,
      group: grouped,
      bots,
      get messages() {
        return options.messages;
      },
      files: options.files ?? {},
      approvals,
      approvalSeqs,
      credentials,
      credentialSeqs,
      questions,
      groupApprovals,
      attentionEntries: options.attentionEntries ?? [],
      attentionSummons: options.attentionSummons ?? [],
      attentionTaskRequests: options.attentionTaskRequests ?? [],
      handledSummons: options.handledSummons,
      onSummonDismissed: options.onSummonDismissed,
      onRefreshAttention: options.onRefreshAttention,
      submitting: false,
      inFlightMode: "steer" as const,
      queue: null,
      busy: options.busy ?? false,
      background: options.background,
      connectionUncertain: options.connectionUncertain,
      canStop: options.canStop ?? false,
      stopping: false,
      activity: options.activities?.[0] ?? null,
      activities: options.activities ?? [],
      stopped: options.stopped ?? null,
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
      onSend: options.onSend ?? (async () => "sent" as const),
      onDecide: () => {},
      onDecideQuestion: () => {},
      onSaveCredential: () => {},
      onGrantCredential: () => {},
      onDeclineCredential: () => {},
      onAllowAll: () => {},
      onBack: () => {},
      onBot: () => {},
      computer: null,
      onOpenPage: options.onOpenPage ?? (() => {}),
      onReply: options.onReply ?? (() => {}),
      onPromoteTask: options.onPromoteTask,
      onOpenRun: options.onOpenRun,
      onCreatedBot: options.onCreatedBot,
      mobile: options.mobile,
      onOpenThread: options.onOpenThread,
      get threadSummaries() {
        return typeof options.threadSummaries === "function"
          ? options.threadSummaries()
          : options.threadSummaries;
      },
      unreadThreads: options.unreadThreads,
      threadDrafts: options.threadDrafts,
      activeThread: options.activeThread,
      waitingThreadIds: options.waitingThreadIds,
      codingAction: options.codingAction,
      codingThread: options.codingThread,
      onOpenChannels: options.onOpenChannels,
      onSuggest: options.onSuggest,
      featureFlags: options.featureFlags,
      onQuoteSelection: options.onQuoteSelection,
      hideReply: options.hideReply,
      tasks: options.tasks ?? [],
      titles: {},
      thread: options.thread,
      canTrackFromChat: options.canTrackFromChat,
      messageInteraction: options.messageInteraction,
      identity,
      status,
      timeline,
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

function element<T extends Element>(container: HTMLElement, selector: string): T {
  const found = container.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} in the view`);
  return found;
}

function bubble(container: HTMLElement, id: string): HTMLElement {
  const found = container.querySelector<HTMLElement>(`article[data-message="${id}"] .chat__bubble`);
  if (!found) throw new Error(`no bubble for ${id}`);
  return found;
}

function rightClick(target: Element): MouseEvent {
  const event = new MouseEvent("contextmenu", {
    bubbles: true,
    cancelable: true,
    button: 2,
    clientX: 30,
    clientY: 40,
  });
  flush(() => target.dispatchEvent(event));
  return event;
}

function pointEvent(
  type: string,
  init: {
    pointerType?: string;
    pointerId?: number;
    isPrimary?: boolean;
    clientX?: number;
    clientY?: number;
    button?: number;
  } = {},
): MouseEvent {
  const event = new MouseEvent(type, {
    bubbles: true,
    cancelable: true,
    button: init.button ?? 0,
    clientX: init.clientX ?? 20,
    clientY: init.clientY ?? 20,
  });
  Object.defineProperties(event, {
    pointerType: { value: init.pointerType ?? "touch" },
    pointerId: { value: init.pointerId ?? 1 },
    isPrimary: { value: init.isPrimary ?? true },
  });
  return event;
}

function pointTouch(
  target: EventTarget,
  type: string,
  init: Parameters<typeof pointEvent>[1] = {},
) {
  const event = pointEvent(type, init);
  flush(() => target.dispatchEvent(event));
  return event;
}

function clickAt(target: EventTarget, clientX = 20, clientY = 20): MouseEvent {
  const event = new MouseEvent("click", {
    bubbles: true,
    cancelable: true,
    detail: 1,
    clientX,
    clientY,
  });
  flush(() => target.dispatchEvent(event));
  return event;
}

function menuItems(): HTMLButtonElement[] {
  return [...document.querySelectorAll<HTMLButtonElement>("[data-message-menu-action]")];
}

function menuLabels(): string[] {
  return menuItems().map((item) => item.textContent?.trim() ?? "");
}

function menuFor(messageId: string): HTMLElement | null {
  return document.querySelector<HTMLElement>(`[data-message-menu="${messageId}"]`);
}

function clipboard(writeText?: (text: string) => Promise<void>) {
  return stubClipboard(writeText ? { writeText } : {}).writeText;
}

beforeEach(() => {
  setLocale("en-US");
  vi.mocked(speakText).mockReset();
  vi.mocked(stopSpeak).mockReset();
  vi.mocked(stopVoiceSession).mockReset();
});

afterEach(() => {
  vi.useRealTimers();
  cleanup();
  document.body.replaceChildren();
  window.getSelection()?.removeAllRanges();
  vi.clearAllMocks();
  setLocale("en-US");
});

describe("Primary Bot channel shortcut", () => {
  it("sits below the empty Chat's suggestions and opens Channels", () => {
    const onOpenChannels = vi.fn();
    const view = renderTimeline({
      messages: [],
      primary: true,
      featureFlags: { channel_telegram: true },
      onOpenChannels,
      onSuggest: vi.fn(),
    });

    const link = view.getByRole("button", { name: "Chat on WeChat or Telegram" });
    const suggestions = view.container.querySelector(".chat__suggestions");
    expect(suggestions).toBeTruthy();
    expect(
      link.compareDocumentPosition(suggestions!) & Node.DOCUMENT_POSITION_PRECEDING,
    ).toBeTruthy();
    flush(() => fireEvent.click(link));
    expect(onOpenChannels).toHaveBeenCalledOnce();
  });

  it("stays hidden outside a loaded, empty Primary Bot Chat with channels and a handler", () => {
    const cases: Array<{ name: string; options: Partial<TimelineOptions> }> = [
      { name: "ordinary Bot", options: { primary: false } },
      {
        name: "both flags off",
        options: { featureFlags: { channel_weixin: false, channel_telegram: false } },
      },
      { name: "Group", options: { group } },
      { name: "loading Conversation", options: { conversationLoaded: false } },
      { name: "existing Message", options: { messages: [userMessage("m1", "Hello")] } },
      { name: "no Settings route", options: { onOpenChannels: undefined } },
    ];
    for (const { name, options } of cases) {
      const view = renderTimeline({
        messages: [],
        primary: true,
        featureFlags: { channel_weixin: true },
        onOpenChannels: vi.fn(),
        ...options,
      });
      expect(view.queryByRole("button", { name: "Chat on WeChat or Telegram" }), name).toBeNull();
      view.unmount();
    }
  });
});

describe("Message bubble context menu", () => {
  it("offers a 1:1 Bot's copy, Markdown, quote, read-aloud, and process actions from one controller", async () => {
    const writeText = clipboard();
    const onQuoteSelection = vi.fn();
    const onOpenRun = vi.fn();
    const summary = {
      run: "r1",
      action_count: 2,
      has_details: true,
    } as unknown as RunSummary;
    const view = renderTimeline({
      messages: [botMessage("m1", source, { chat: "h1", run: "r1", run_summary: summary })],
      commands: commandsWith(true),
      onQuoteSelection,
      onOpenRun,
    });
    await waitFor(() => expect(view.container.querySelector(".chat__bubble")).toBeTruthy());

    const target = bubble(view.container, "m1");
    const event = rightClick(target);
    expect(event.defaultPrevented).toBe(true);
    await waitFor(() => expect(menuFor("m1")).toBeTruthy());
    expect(menuLabels()).toEqual([
      "Copy message",
      "Copy Markdown",
      "Quote message",
      "Read aloud",
      "View process · 2 actions",
    ]);

    // Copy writes the shared rich/plain projection through the same controller
    // the hover copy button uses.
    flush(() => fireEvent.click(document.querySelector('[data-message-menu-action="copy"]')!));
    await waitFor(() => expect(writeText).toHaveBeenCalledTimes(1));
    expect(String(writeText.mock.calls[0]?.[0])).toContain("bold and code");
    expect(String(writeText.mock.calls[0]?.[0])).not.toContain("**");
    await waitFor(() =>
      expect(view.container.querySelector(".chat__bot-actions")?.getAttribute("data-state")).toBe(
        "copied",
      ),
    );
    await waitFor(() => expect(menuFor("m1")).toBeNull());

    rightClick(bubble(view.container, "m1"));
    await waitFor(() => expect(menuFor("m1")).toBeTruthy());
    flush(() =>
      fireEvent.click(document.querySelector('[data-message-menu-action="copyMarkdown"]')!),
    );
    await waitFor(() => expect(writeText).toHaveBeenLastCalledWith(source));

    rightClick(bubble(view.container, "m1"));
    await waitFor(() => expect(menuFor("m1")).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector('[data-message-menu-action="quote"]')!));
    expect(onQuoteSelection).toHaveBeenCalledTimes(1);
    const quote = onQuoteSelection.mock.calls[0]?.[0] as { messageId: string; text: string };
    expect(quote.messageId).toBe("m1");
    expect(quote.text).toContain("bold and code");
    expect(quote.text).not.toContain("**");
    expect(quote.text).not.toContain("###");

    rightClick(bubble(view.container, "m1"));
    await waitFor(() => expect(menuFor("m1")).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector('[data-message-menu-action="speech"]')!));
    expect(vi.mocked(speakText)).toHaveBeenCalledTimes(1);
    expect(vi.mocked(speakText).mock.calls[0]?.[0]).toMatchObject({
      id: "m1",
      text: source,
      botId: "b1",
      messageId: "m1",
    });
    // The pinned toolbar reflects the same loading state and stays visible.
    await waitFor(() =>
      expect(
        view.container
          .querySelector<HTMLElement>(".chat__bot-actions")
          ?.getAttribute("data-speech-state"),
      ).toBe("loading"),
    );

    rightClick(bubble(view.container, "m1"));
    await waitFor(() => expect(menuFor("m1")).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector('[data-message-menu-action="process"]')!));
    expect(onOpenRun).toHaveBeenCalledTimes(1);
    const runCall = onOpenRun.mock.calls[0];
    expect(runCall?.[0]).toBe("r1");
    expect(runCall?.[1]).toBe(view.container.querySelector(".chat__message-menu"));

    // Escape closes the menu and hands the keyboard back to the message's own
    // action control, never the page body.
    rightClick(bubble(view.container, "m1"));
    await waitFor(() => expect(menuFor("m1")).toBeTruthy());
    await waitFor(() => expect(document.activeElement?.getAttribute("role")).toBe("menuitem"));
    expect(closeShortcutLayer()).toBe(true);
    await waitFor(() => expect(menuFor("m1")).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.container.querySelector(".chat__message-menu")),
    );
    expect(document.activeElement).not.toBe(document.body);
  });

  it("leaves a 1:1 User bubble's native menu alone and copies from its hover control", async () => {
    const writeText = clipboard();
    const onQuoteSelection = vi.fn();
    const view = renderTimeline({
      messages: [userMessage("u1", "Signed, Ada", { chat: "h1" })],
      onQuoteSelection,
    });
    await waitFor(() => expect(view.container.querySelector(".chat__bubble")).toBeTruthy());

    const target = bubble(view.container, "u1");
    const event = rightClick(target);
    expect(event.defaultPrevented).toBe(false);
    expect(menuFor("u1")).toBeNull();
    expect(document.querySelector("[data-message-menu]")).toBeNull();

    const copy = view.container.querySelector<HTMLButtonElement>(".chat__user-actions .chat__copy");
    expect(copy).toBeTruthy();
    expect(copy?.getAttribute("aria-label")).toBe("Copy message");
    expect(view.container.querySelector(".chat__bot-actions")).toBeNull();
    flush(() => fireEvent.click(copy!));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("Signed, Ada"));
    await waitFor(() =>
      expect(view.container.querySelector(".chat__user-actions")?.getAttribute("data-state")).toBe(
        "copied",
      ),
    );
    await waitFor(() => expect(copy?.getAttribute("aria-label")).toBe("Message copied"));
    expect(view.container.querySelector(".chat__user-actions [role='status']")?.textContent).toBe(
      "Message copied",
    );
  });

  it("shows Group and Thread menus per message kind and authority, with visible controls for each action", async () => {
    const onReply = vi.fn();
    const onPromoteTask = vi.fn();
    const onOpenRun = vi.fn();
    const summary = {
      run: "r1",
      action_count: 2,
      has_details: true,
    } as unknown as RunSummary;
    const view = renderTimeline({
      group,
      thread: "t1",
      commands: commandsWith(true),
      tasks: [],
      onReply,
      onPromoteTask,
      onOpenRun,
      messages: [
        userMessage("t1", "Research this", {
          chat: "g1",
          thread_id: "t1",
          seq: "t1",
        }),
        userMessage("r-user", "A follow-up", {
          chat: "g1",
          thread_id: "t1",
          seq: "t2",
          author: { kind: "user", id: "u1" },
        }),
        botMessage("r-bot", "Found it", {
          chat: "g1",
          thread_id: "t1",
          seq: "t3",
          run: "r1",
          run_summary: summary,
        }),
      ],
    });
    await waitFor(() => expect(view.container.querySelector(".chat__bubble")).toBeTruthy());

    // Root User message: reply, promote, copy; no Bot-only actions.
    rightClick(bubble(view.container, "t1"));
    await waitFor(() => expect(menuFor("t1")).toBeTruthy());
    expect(menuLabels()).toEqual(["Reply to Ada", "Track as Task", "Copy message"]);
    flush(() => fireEvent.click(document.querySelector('[data-message-menu-action="reply"]')!));
    expect(onReply).toHaveBeenCalledTimes(1);
    expect(onReply.mock.calls[0]?.[0]?.id).toBe("t1");
    rightClick(bubble(view.container, "t1"));
    await waitFor(() => expect(menuFor("t1")).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector('[data-message-menu-action="promote"]')!));
    expect(onPromoteTask).toHaveBeenCalledTimes(1);
    expect(onPromoteTask.mock.calls[0]?.[0]?.id).toBe("t1");

    // A non-root User message loses promote but keeps reply and copy.
    rightClick(bubble(view.container, "r-user"));
    await waitFor(() => expect(menuFor("r-user")).toBeTruthy());
    expect(menuLabels()).toEqual(["Reply to Ada", "Copy message"]);
    flush(() => fireEvent.click(document.querySelector('[data-message-menu-action="copy"]')!));

    // A non-root Bot message keeps its Bot-only actions.
    rightClick(bubble(view.container, "r-bot"));
    await waitFor(() => expect(menuFor("r-bot")).toBeTruthy());
    expect(menuLabels()).toEqual([
      "Reply to Scout",
      "Copy message",
      "Copy Markdown",
      "Read aloud",
      "View process · 2 actions",
    ]);
    flush(() => fireEvent.click(document.querySelector('[data-message-menu-action="process"]')!));
    expect(onOpenRun).toHaveBeenCalledWith("r1", expect.any(HTMLElement));

    // The visible Group User copy control shares one handler with the menu.
    const visibleCopy = view.container.querySelector<HTMLButtonElement>(
      'article[data-message="t1"] .chat__turn-copy',
    );
    expect(visibleCopy?.getAttribute("aria-label")).toBe("Copy message");
    // A right-click on the article itself never opens the bubble menu.
    const article = view.container.querySelector<HTMLElement>('article[data-message="t1"]')!;
    const event = rightClick(article);
    expect(event.defaultPrevented).toBe(false);
    expect(document.querySelector("[data-message-menu]")).toBeNull();
  });

  it("keeps a readable 1:1 own copy key's in-place check and leaves failure to its alert", async () => {
    const writeText = clipboard();
    let dm!: DmInteractionController;
    const dispose = createRoot((done) => {
      dm = createDmInteraction();
      return done;
    });
    try {
      const view = renderTimeline({
        messages: [userMessage("u1", "Signed, Ada", { chat: "h1" })],
        canTrackFromChat: true,
        messageInteraction: dm,
      });
      await waitFor(() =>
        expect(view.container.querySelector('article[data-message="u1"]')).toBeTruthy(),
      );
      const stream = element<HTMLElement>(view.container, "[data-chat-stream]");
      stream.getBoundingClientRect = () => domRect(0, 700, 600);
      const copy = view.getByRole("button", { name: "Copy message" });
      copy.getBoundingClientRect = () => domRect(200, 28, 28);

      const target = bubble(view.container, "u1");
      const event = rightClick(target);
      expect(event.defaultPrevented).toBe(true);
      await waitFor(() => expect(menuFor("u1")).toBeTruthy());
      expect(menuLabels()).toEqual(["Track as Task", "Copy message"]);
      flush(() => fireEvent.click(document.querySelector('[data-message-menu-action="copy"]')!));
      await waitFor(() => expect(copy.parentElement?.getAttribute("data-state")).toBe("copied"));
      expect(copy.querySelector('use[href*="#i-check"]')).toBeTruthy();
      expect(copy.getAttribute("aria-label")).toBe("Message copied");
      expect(dm.receipt()).toBe("");
      expect(
        view
          .getAllByRole("status")
          .map((node) => node.textContent?.trim())
          .filter(Boolean),
      ).toEqual(["Message copied"]);
      expect(writeText).toHaveBeenCalledWith("Signed, Ada");
      view.unmount();
    } finally {
      dispose();
    }
  });

  it("announces a 1:1 own copy failure only through its alert", async () => {
    const writeText = clipboard(async () => {
      throw new Error("denied");
    });
    let dm!: DmInteractionController;
    const dispose = createRoot((done) => {
      dm = createDmInteraction();
      return done;
    });
    try {
      const view = renderTimeline({
        messages: [userMessage("u1", "Signed, Ada", { chat: "h1" })],
        canTrackFromChat: true,
        messageInteraction: dm,
      });
      await waitFor(() =>
        expect(view.container.querySelector('article[data-message="u1"]')).toBeTruthy(),
      );
      const stream = element<HTMLElement>(view.container, "[data-chat-stream]");
      stream.getBoundingClientRect = () => domRect(0, 700, 600);
      const copy = view.getByRole("button", { name: "Copy message" });
      copy.getBoundingClientRect = () => domRect(200, 28, 28);

      rightClick(bubble(view.container, "u1"));
      await waitFor(() => expect(menuFor("u1")).toBeTruthy());
      flush(() => fireEvent.click(document.querySelector('[data-message-menu-action="copy"]')!));
      await waitFor(() =>
        expect(view.container.querySelector('[data-copy-failure-inline="u1"]')).toBeTruthy(),
      );
      expect(writeText).toHaveBeenCalledTimes(1);
      expect(copy.parentElement?.querySelector("[role='status']")?.textContent).toBe("");
      expect(
        view.getAllByRole("status").filter((node) => node.textContent?.trim() === "Copy failed"),
      ).toHaveLength(0);
      expect(dm.receipt()).toBe("");
      view.unmount();
    } finally {
      dispose();
    }
  });

  it("keeps Group real-user and Thread copy feedback on their own keys without a private receipt", async () => {
    const writeText = clipboard();
    let dm!: DmInteractionController;
    const dispose = createRoot((done) => {
      dm = createDmInteraction();
      return done;
    });
    try {
      const groupView = renderTimeline({
        group,
        messages: [userMessage("g-u1", "Group note", { chat: "g1", seq: "1" })],
        messageInteraction: dm,
      });
      await waitFor(() =>
        expect(groupView.container.querySelector('article[data-message="g-u1"]')).toBeTruthy(),
      );
      const groupArticle = element<HTMLElement>(
        groupView.container,
        'article[data-message="g-u1"]',
      );
      const turnCopy = within(groupArticle).getByRole("button", { name: "Copy message" });
      element<HTMLElement>(groupView.container, "[data-chat-stream]").getBoundingClientRect = () =>
        domRect(0, 700, 600);
      turnCopy.getBoundingClientRect = () => domRect(200, 28, 28);
      rightClick(bubble(groupView.container, "g-u1"));
      await waitFor(() => expect(menuFor("g-u1")).toBeTruthy());
      expect(menuLabels()).toEqual(["Reply to Ada", "Track as Task", "Copy message"]);
      flush(() => fireEvent.click(document.querySelector('[data-message-menu-action="copy"]')!));
      await waitFor(() => expect(turnCopy.getAttribute("data-state")).toBe("copied"));
      expect(turnCopy.querySelector('use[href*="#i-check"]')).toBeTruthy();
      expect(turnCopy.getAttribute("aria-label")).toBe("Message copied");
      expect(dm.receipt()).toBe("");
      expect(
        groupView
          .getAllByRole("status")
          .map((node) => node.textContent?.trim())
          .filter(Boolean),
      ).toEqual(["Message copied"]);
      expect(writeText).toHaveBeenLastCalledWith("Group note");
      groupView.unmount();

      const threadView = renderTimeline({
        group,
        thread: "t1",
        commands: commandsWith(true),
        messages: [
          botMessage("t1", "Thread answer", {
            chat: "g1",
            thread_id: "t1",
            seq: "t1",
          }),
        ],
        messageInteraction: dm,
      });
      await waitFor(() =>
        expect(threadView.container.querySelector('article[data-message="t1"]')).toBeTruthy(),
      );
      const threadArticle = element<HTMLElement>(
        threadView.container,
        'article[data-message="t1"]',
      );
      const threadCopy = within(threadArticle).getByRole("button", { name: "Copy message" });
      rightClick(bubble(threadView.container, "t1"));
      await waitFor(() => expect(menuFor("t1")).toBeTruthy());
      flush(() => fireEvent.click(document.querySelector('[data-message-menu-action="copy"]')!));
      await waitFor(() => expect(threadCopy.getAttribute("aria-label")).toBe("Message copied"));
      expect(threadCopy.querySelector('use[href*="#i-check"]')).toBeTruthy();
      expect(dm.receipt()).toBe("");
      expect(
        threadView
          .getAllByRole("status")
          .map((node) => node.textContent?.trim())
          .filter(Boolean),
      ).toEqual(["Message copied"]);
      expect(writeText).toHaveBeenLastCalledWith("Thread answer");
      threadView.unmount();
    } finally {
      dispose();
    }
  });

  it("restores Group and Thread Bot Markdown copy icons without a private receipt", async () => {
    const writeText = clipboard();
    let dm!: DmInteractionController;
    const dispose = createRoot((done) => {
      dm = createDmInteraction();
      return done;
    });
    try {
      // A Group Bot's right-click Copy Markdown flips the toolbar copy key to
      // its check and resets, without the one-to-one receipt or failure row.
      const groupView = renderTimeline({
        group,
        messages: [botMessage("g-bot", "**Bold** group answer", { chat: "g1", seq: "1" })],
        messageInteraction: dm,
      });
      await waitFor(() =>
        expect(groupView.container.querySelector('article[data-message="g-bot"]')).toBeTruthy(),
      );
      const groupArticle = element<HTMLElement>(
        groupView.container,
        'article[data-message="g-bot"]',
      );
      const groupCopy = within(groupArticle).getByRole("button", { name: "Copy message" });
      element<HTMLElement>(groupView.container, "[data-chat-stream]").getBoundingClientRect = () =>
        domRect(0, 700, 600);
      groupCopy.getBoundingClientRect = () => domRect(200, 28, 28);
      rightClick(bubble(groupView.container, "g-bot"));
      await waitFor(() => expect(menuFor("g-bot")).toBeTruthy());
      expect(menuLabels()).toContain("Copy Markdown");
      flush(() =>
        fireEvent.click(document.querySelector('[data-message-menu-action="copyMarkdown"]')!),
      );
      await waitFor(() => expect(groupCopy.querySelector('use[href*="#i-check"]')).toBeTruthy());
      expect(groupCopy.getAttribute("aria-label")).toBe("Markdown copied");
      expect(writeText).toHaveBeenLastCalledWith("**Bold** group answer");
      expect(dm.receipt()).toBe("");
      expect(groupArticle.querySelector("[data-copy-failure-inline]")).toBeNull();
      expect(
        groupView
          .getAllByRole("status")
          .map((node) => node.textContent?.trim())
          .filter(Boolean),
      ).toEqual(["Markdown copied"]);
      await waitFor(() => expect(groupCopy.querySelector('use[href*="#i-copy"]')).toBeTruthy(), {
        timeout: 2500,
      });
      expect(groupCopy.getAttribute("aria-label")).toBe("Copy message");
      groupView.unmount();

      // A Thread Bot's ellipsis-menu Copy Markdown shows the alert on its own
      // copy key, then resets to copy without any private failure surface.
      const failing = clipboard(async () => {
        throw new Error("denied");
      });
      const threadView = renderTimeline({
        group,
        thread: "t1",
        commands: commandsWith(true),
        messages: [
          botMessage("t1", "**Bold** thread answer", {
            chat: "g1",
            thread_id: "t1",
            seq: "t1",
          }),
        ],
        messageInteraction: dm,
      });
      await waitFor(() =>
        expect(threadView.container.querySelector('article[data-message="t1"]')).toBeTruthy(),
      );
      const threadArticle = element<HTMLElement>(
        threadView.container,
        'article[data-message="t1"]',
      );
      const threadCopy = within(threadArticle).getByRole("button", { name: "Copy message" });
      const menuTrigger = within(threadArticle).getByRole("button", { name: "Message actions" });
      flush(() => fireEvent.click(menuTrigger));
      await waitFor(() =>
        expect(allMenuItems().map((item) => item.textContent?.trim())).toContain("Copy Markdown"),
      );
      const threadMarkdown = allMenuItems().find(
        (item) => item.textContent?.trim() === "Copy Markdown",
      )!;
      flush(() => fireEvent.click(threadMarkdown));
      await waitFor(() => expect(threadCopy.querySelector('use[href*="#i-alert"]')).toBeTruthy());
      expect(threadCopy.getAttribute("aria-label")).toBe("Copy failed");
      expect(failing).toHaveBeenCalledWith("**Bold** thread answer");
      expect(dm.receipt()).toBe("");
      expect(threadArticle.querySelector("[data-copy-failure-inline]")).toBeNull();
      expect(
        threadView
          .getAllByRole("status")
          .map((node) => node.textContent?.trim())
          .filter(Boolean),
      ).toEqual(["Copy failed"]);
      await waitFor(() => expect(threadCopy.querySelector('use[href*="#i-copy"]')).toBeTruthy(), {
        timeout: 2500,
      });
      expect(threadCopy.getAttribute("aria-label")).toBe("Copy message");
      threadView.unmount();
    } finally {
      dispose();
    }
  });

  it("leaves fewer than two actions to the native menu", async () => {
    const view = renderTimeline({
      group,
      thread: "t1",
      hideReply: true,
      messages: [
        userMessage("t1", "Root", { chat: "g1", thread_id: "t1" }),
        userMessage("r-user", "Only copy remains", { chat: "g1", thread_id: "t1" }),
      ],
    });
    await waitFor(() => expect(view.container.querySelector(".chat__bubble")).toBeTruthy());

    const nonRoot = bubble(view.container, "r-user");
    const event = rightClick(nonRoot);
    expect(event.defaultPrevented).toBe(false);
    expect(document.querySelector("[data-message-menu]")).toBeNull();
    expect(document.querySelector("[role='menu']")).toBeNull();
  });

  it("offers no Promote to a Group member who cannot post", async () => {
    const reader = accountOf({ id: "u2", display_name: "Lin", is_admin: false, role: "member" });
    const readOnlyGroup: Group = {
      ...group,
      owner: "u9",
      members: [{ member: { kind: "user", id: "u2" } }, { member: { kind: "bot", id: "b1" } }],
    };
    const view = renderTimeline({
      group: readOnlyGroup,
      account: reader,
      thread: "t1",
      messages: [
        userMessage("t1", "A question from a reader", {
          chat: "g1",
          thread_id: "t1",
          author: { kind: "user", id: "u2" },
        }),
      ],
    });
    await waitFor(() => expect(view.container.querySelector(".chat__bubble")).toBeTruthy());

    rightClick(bubble(view.container, "t1"));
    await waitFor(() => expect(menuFor("t1")).toBeTruthy());
    const actions = [
      ...document.querySelectorAll<HTMLElement>("[data-message-menu] [data-message-menu-action]"),
    ].map((item) => item.dataset.messageMenuAction);
    expect(actions).toEqual(["reply", "copy"]);
  });

  it("allows single-action bubble sheets on phone and restores focus to the keyboard/AT trigger", async () => {
    const view = renderTimeline({
      group,
      thread: "t1",
      mobile: true,
      hideReply: true,
      messages: [
        userMessage("t1", "Root", { chat: "g1", thread_id: "t1" }),
        userMessage("r-user", "Only copy remains", { chat: "g1", thread_id: "t1" }),
      ],
    });
    await waitFor(() => expect(view.getByText("Only copy remains")).toBeTruthy());

    const article = element<HTMLElement>(view.container, 'article[data-message="r-user"]');
    const trigger = within(article).getByRole("button", { name: "Message actions" });
    expect(trigger.getAttribute("aria-label")).toBe("Message actions");
    expect(trigger.getAttribute("aria-haspopup")).toBe("menu");
    // Sibling of .chat__body inside <article>, never inside hidden .chat__turn-actions.
    expect(trigger.parentElement).toBe(article);

    // Tapping a 1-action bubble opens the bottom sheet on phone.
    const target = bubble(view.container, "r-user");
    flush(() => fireEvent.click(target));
    const sheet = await waitFor(() => {
      const found = menuFor("r-user");
      if (!found) throw new Error("no single-action phone bubble sheet");
      return found;
    });
    expect(sheet.classList.contains("message-sheet")).toBe(true);
    expect(sheet.classList.contains("popover--sheet")).toBe(true);
    expect(menuLabels()).toEqual(["Copy message"]);

    // Escape closes the sheet and restores focus to the non-hidden sibling trigger.
    await waitFor(() => expect(document.activeElement?.getAttribute("role")).toBe("menuitem"));
    expect(closeShortcutLayer()).toBe(true);
    await waitFor(() => expect(menuFor("r-user")).toBeNull());
    expect(document.activeElement).toBe(trigger);

    // Keyboard Shift+F10 on the bubble also opens the 1-action sheet in phone mode.
    target.focus();
    flush(() => fireEvent.keyDown(target, { key: "F10", shiftKey: true }));
    await waitFor(() => expect(menuFor("r-user")?.classList.contains("popover--sheet")).toBe(true));
    expect(closeShortcutLayer()).toBe(true);
    await waitFor(() => expect(menuFor("r-user")).toBeNull());
    expect(document.activeElement).toBe(trigger);

    // Activating the sibling trigger button directly opens and toggles the sheet.
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(menuFor("r-user")).toBeTruthy());
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(menuFor("r-user")).toBeNull());
  });

  it("opens the Group Sheet on a phone long press and keeps a light tap inert", async () => {
    stubMatchMedia({ width: 390 });
    const onReply = vi.fn();
    const onPromoteTask = vi.fn();
    const view = renderTimeline({
      group,
      onReply,
      onPromoteTask,
      messages: [userMessage("t-fresh", "Fresh topic", { chat: "g1", seq: "t-fresh" })],
    });
    await waitFor(() => expect(view.getByText("Fresh topic")).toBeTruthy());

    const target = bubble(view.container, "t-fresh");
    const context = rightClick(target);
    expect(context.defaultPrevented).toBe(false);
    expect(document.querySelector("[data-message-menu]")).toBeNull();

    flush(() => fireEvent.click(target));
    expect(document.querySelector("[data-message-menu]")).toBeNull();

    vi.useFakeTimers();
    const paragraph = target.querySelector<HTMLElement>("p")!;
    pointTouch(paragraph, "pointerdown");
    vi.advanceTimersByTime(449);
    flush();
    expect(menuFor("t-fresh")).toBeNull();
    vi.advanceTimersByTime(1);
    flush();
    vi.useRealTimers();
    const sheet = await waitFor(() => {
      const found = menuFor("t-fresh");
      if (!found) throw new Error("no phone Group action sheet");
      return found;
    });
    expect(sheet.className).toContain("message-sheet--dm");
    expect(sheet.querySelector("b")?.textContent).toBe("You");
    expect(sheet.querySelector("time")?.textContent).toMatch(/\d{2}:\d{2}/);
    expect(within(sheet).getByText("Fresh topic")).toBeTruthy();
    expect(menuLabels()).toEqual(["Reply", "Copy", "Select text"]);

    flush(() => fireEvent.click(document.querySelector('[data-message-menu-action="reply"]')!));
    expect(onReply).toHaveBeenCalledWith(expect.objectContaining({ id: "t-fresh" }));
    await waitFor(() => expect(menuFor("t-fresh")).toBeNull());

    vi.useFakeTimers();
    pointTouch(paragraph, "pointerdown");
    vi.advanceTimersByTime(450);
    flush();
    vi.useRealTimers();
    await waitFor(() => expect(menuFor("t-fresh")).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector('[data-message-menu-submenu="more"]')!));
    await waitFor(() =>
      expect(document.querySelector('[data-message-menu-action="promote"]')).toBeTruthy(),
    );
    flush(() => fireEvent.click(document.querySelector('[data-message-menu-action="promote"]')!));
    expect(onPromoteTask).toHaveBeenCalledWith(expect.objectContaining({ id: "t-fresh" }));
  });

  it("keeps the phone tap sheet off the desktop Group stream and off a Thread without the phone flag", async () => {
    const view = renderTimeline({
      group,
      messages: [userMessage("t-desktop", "Desktop root", { chat: "g1", seq: "t-desktop" })],
    });
    await waitFor(() => expect(view.getByText("Desktop root")).toBeTruthy());
    const desktopBubble = bubble(view.container, "t-desktop");
    flush(() => fireEvent.click(desktopBubble));
    expect(document.querySelector("[data-message-menu]")).toBeNull();
    expect(rightClick(desktopBubble).defaultPrevented).toBe(true);
    await waitFor(() => expect(menuFor("t-desktop")).toBeTruthy());
    expect(menuFor("t-desktop")?.className).not.toContain("message-sheet");
    view.unmount();
    document.body.replaceChildren();

    stubMatchMedia({ width: 390 });
    const threadView = renderTimeline({
      group,
      thread: "t1",
      messages: [userMessage("t1", "Thread root", { chat: "g1", thread_id: "t1", seq: "t1" })],
    });
    await waitFor(() => expect(threadView.getByText("Thread root")).toBeTruthy());
    const threadBubble = bubble(threadView.container, "t1");
    flush(() => fireEvent.click(threadBubble));
    expect(document.querySelector("[data-message-menu]")).toBeNull();
    expect(rightClick(threadBubble).defaultPrevented).toBe(true);
    await waitFor(() => expect(menuFor("t1")).toBeTruthy());
  });

  it("yields to the native menu inside a selection, link, code, and editable target", async () => {
    const view = renderTimeline({
      messages: [
        botMessage("m1", "Read [docs](https://example.com) and `code` here.", { chat: "h1" }),
      ],
    });
    await waitFor(() => expect(view.container.querySelector(".chat__bubble")).toBeTruthy());
    const target = bubble(view.container, "m1");

    const link = target.querySelector<HTMLElement>("a")!;
    expect(rightClick(link).defaultPrevented).toBe(false);
    expect(document.querySelector("[data-message-menu]")).toBeNull();

    const code = target.querySelector<HTMLElement>("code")!;
    expect(rightClick(code).defaultPrevented).toBe(false);
    expect(document.querySelector("[data-message-menu]")).toBeNull();

    const paragraph = target.querySelector<HTMLElement>("p")!;
    const range = document.createRange();
    range.selectNodeContents(paragraph);
    const selection = window.getSelection();
    selection?.removeAllRanges();
    selection?.addRange(range);
    expect(rightClick(paragraph).defaultPrevented).toBe(false);
    expect(document.querySelector("[data-message-menu]")).toBeNull();
    selection?.removeAllRanges();

    // An editable nested in the bubble keeps its own native menu too.
    const input = document.createElement("input");
    target.append(input);
    expect(rightClick(input).defaultPrevented).toBe(false);
    expect(document.querySelector("[data-message-menu]")).toBeNull();
    input.remove();

    // A plain right-click on the bubble still opens the menu.
    expect(rightClick(target).defaultPrevented).toBe(true);
    await waitFor(() => expect(menuFor("m1")).toBeTruthy());
  });

  it("never opens the bubble menu from an embedded Page Card or File card", async () => {
    const card = {
      kind: "page",
      file: null,
      result: null,
      csp: null,
      input: { page: "pg1", version: 1 },
    } as unknown as Card;
    const files = {
      f1: fileOf({
        id: "f1",
        chat: "h1",
        name: "notes.pdf",
        media_type: "application/pdf",
        author: { kind: "bot", id: "b1" },
      }),
    };
    const view = renderTimeline({
      messages: [
        botMessage("m1", "With a page", { chat: "h1", card }),
        botMessage("m2", "With a file", { chat: "h1", file: "f1", files: ["f1"] }),
      ],
      files,
    });
    await waitFor(() => expect(view.container.querySelector(".page-card")).toBeTruthy());
    await waitFor(() => expect(view.container.querySelector(".message-files")).toBeTruthy());

    for (const embedded of [
      view.container.querySelector<HTMLElement>(".page-card")!,
      view.container.querySelector<HTMLElement>(".message-files")!,
      view.container.querySelector<HTMLElement>(".message-files button")!,
    ]) {
      flush(() => rightClick(embedded));
      expect(document.querySelector("[data-message-menu]")).toBeNull();
      expect(document.querySelector("[data-message-menu-action]")).toBeNull();
    }
  });

  it("opens the menu from a focused bubble with Shift+F10 and the ContextMenu key", async () => {
    const view = renderTimeline({
      messages: [botMessage("m1", source, { chat: "h1" })],
    });
    await waitFor(() => expect(view.container.querySelector(".chat__bubble")).toBeTruthy());
    const target = bubble(view.container, "m1");
    target.focus();

    flush(() => fireEvent.keyDown(target, { key: "F10", shiftKey: true }));
    expect(document.querySelector("[data-message-menu]")).toBeTruthy();
    await waitFor(() => expect(menuFor("m1")).toBeTruthy());
    // Without quote, speech, or Run details, only the two copy actions remain.
    expect(menuLabels()).toEqual(["Copy message", "Copy Markdown"]);
    expect(closeShortcutLayer()).toBe(true);
    await waitFor(() => expect(menuFor("m1")).toBeNull());
    expect(document.activeElement).toBe(view.container.querySelector(".chat__message-menu"));

    target.focus();
    flush(() => fireEvent.keyDown(target, { key: "ContextMenu" }));
    await waitFor(() => expect(menuFor("m1")).toBeTruthy());
    expect(closeShortcutLayer()).toBe(true);
    await waitFor(() => expect(menuFor("m1")).toBeNull());
  });
});

describe("text and Files share one bubble", () => {
  const files = {
    f1: fileOf({
      id: "f1",
      chat: "h1",
      name: "shot.png",
      media_type: "image/png",
    }),
  };

  it("keeps Files inside the bubble when a Message has text and Files", async () => {
    const view = renderTimeline({
      messages: [userMessage("m1", "look here", { chat: "h1", file: "f1", files: ["f1"] })],
      files,
    });
    await waitFor(() => expect(view.getByText("look here")).toBeTruthy());
    const article = view.container.querySelector<HTMLElement>('article[data-message="m1"]');
    if (!article) throw new Error("no message article");
    expect(article.textContent).toContain("look here");
    expect(article.querySelector("img")).toBeTruthy();
    // The image is a child of the bubble itself, never a sibling row.
    const text = view.getByText("look here");
    expect(text.closest("[tabindex]")?.querySelector("img")).toBeTruthy();
  });

  it("keeps attachment-only Messages out of any bubble", async () => {
    const view = renderTimeline({
      messages: [userMessage("m1", "", { chat: "h1", file: "f1", files: ["f1"] })],
      files,
    });
    await waitFor(() => expect(view.container.querySelector("img")).toBeTruthy());
    expect(view.container.textContent).not.toContain("look here");
    expect(view.container.querySelector('button[aria-label*="shot.png"]')).toBeTruthy();
  });
});

describe("Skill save Cards", () => {
  const draft = "a".repeat(64);
  const snapshot = "b".repeat(64);
  const pending = {
    kind: "skill_save",
    input: {
      state: "pending",
      draft,
      name: "weekly-report",
      title: "Weekly report",
      description: "Write the weekly status report.",
      summary_steps: ["Collect the docs.", "Draft one page.", "Send it."],
      scope: "bot",
      script_names: [],
      reasons: ["external_content"],
      updated: false,
    },
  } as unknown as Card;
  const saved = {
    kind: "skill_save",
    input: {
      state: "saved",
      draft,
      name: "weekly-report",
      title: "Weekly report",
      description: "Write the weekly status report.",
      summary_steps: ["Collect the docs.", "Draft one page.", "Send it."],
      scope: "bot",
      script_names: [],
      reasons: [],
      skill: "skill-1",
      updated: false,
      snapshot,
    },
  } as unknown as Card;

  it("draws a pending Card in place of the Message's empty bubble", async () => {
    const view = renderTimeline({
      messages: [
        userMessage("m1", "Remember this routine"),
        botMessage("m2", "", { card: pending, seq: "m2" }),
      ],
    });
    await waitFor(() =>
      expect(view.container.querySelector('[data-skill-save-card="pending"]')).toBeTruthy(),
    );
    expect(view.container.querySelector('article[data-message="m2"] .chat__bubble')).toBeNull();
    expect(view.container.querySelector(".skill-save-card__heading")?.textContent).toBe(
      "Remember this Skill",
    );
    expect(view.container.querySelector('input[name="skill_save_title"]')).toBeTruthy();
  });

  it("freezes the pending Card to Saved and hides the terminal Card's whole row", async () => {
    const view = renderTimeline({
      messages: [
        userMessage("m1", "Remember this routine"),
        botMessage("m2", "", { card: pending, seq: "m2" }),
        botMessage("m3", "", { card: saved, seq: "m3" }),
      ],
    });
    await waitFor(() =>
      expect(view.container.querySelector("[data-skill-save-card]")).toBeTruthy(),
    );
    const cards = [...view.container.querySelectorAll("[data-skill-save-card]")];
    expect(cards).toHaveLength(1);
    expect(cards[0]?.getAttribute("data-skill-save-card")).toBe("saved");
    expect(cards[0]?.closest("article[data-message]")?.getAttribute("data-message")).toBe("m2");
    expect(view.container.querySelector('article[data-message="m2"] .chat__bubble')).toBeNull();
    expect(view.container.querySelector('article[data-message="m3"]')).toBeNull();
    expect(
      [...(cards[0]?.querySelectorAll("button") ?? [])].map((button) => button.textContent),
    ).toEqual(["View", "Undo"]);
  });

  const endedApproval: Approval = {
    approval: "ae1",
    run: "r1",
    bot: "b1",
    chat: "h1",
    action: "act1",
    step: 1,
    tool: "shell",
    summary: "printf hi > a.txt",
    reason: "first_use_local",
    rule: null,
    seq: "15",
    decided: true,
  };

  const endedCredential: VaultRequest = {
    request: "v1",
    run: "r1",
    chat: "h1",
    bot: "b1",
    kind: "secret",
    name: "API_KEY",
    label: "Server key",
    purpose: "Call the server.",
    saved: true,
    declined: false,
    seq: "18",
  };

  function streamOrder(container: HTMLElement): string[] {
    const stream = container.querySelector<HTMLElement>(".chat__stream");
    if (!stream) throw new Error("no chat stream");
    return [...stream.children].flatMap((node) => {
      if (node.matches("[data-approval]")) {
        return [`approval:${node.getAttribute("data-approval")}`];
      }
      if (node.matches("[data-request]")) {
        return [`credential:${node.getAttribute("data-request")}`];
      }
      if (!node.classList.contains("chat-row")) return [];
      const article = node.querySelector("article[data-message]");
      return article ? [`row:${article.getAttribute("data-message")}`] : [];
    });
  }

  it("places ended Approval and Credential Cards after a hidden terminal Card at the next visible row", async () => {
    const view = renderTimeline({
      messages: [
        botMessage("m1", "", {
          card: pending,
          seq: "10",
          at: "2026-01-02T11:50:00.000Z",
        }),
        botMessage("m2", "", {
          card: saved,
          seq: "20",
          at: "2026-01-02T12:00:00.000Z",
        }),
        userMessage("m3", "Next", { seq: "30", at: "2026-01-02T12:01:00.000Z" }),
      ],
      approvals: [endedApproval],
      credentials: [endedCredential],
    });
    await waitFor(() =>
      expect(view.container.querySelector("[data-skill-save-card]")).toBeTruthy(),
    );
    expect(streamOrder(view.container)).toEqual([
      "row:m1",
      "approval:ae1",
      "credential:v1",
      "row:m3",
    ]);
    expect(view.container.querySelector('article[data-message="m2"]')).toBeNull();
    // The previous visible Message opens the next day/time group; the hidden
    // terminal row in between must not suppress it.
    const nextRow = view.container
      .querySelector('article[data-message="m3"]')
      ?.closest(".chat-row");
    expect(nextRow?.querySelector(".chat__day, .chat__time")).toBeTruthy();
  });

  it("trails an ended Card when a hidden terminal row ends the stream", async () => {
    const view = renderTimeline({
      messages: [
        botMessage("m1", "", {
          card: pending,
          seq: "10",
          at: "2026-01-02T11:50:00.000Z",
        }),
        botMessage("m2", "", {
          card: saved,
          seq: "20",
          at: "2026-01-02T12:00:00.000Z",
        }),
      ],
      approvals: [endedApproval],
    });
    await waitFor(() =>
      expect(view.container.querySelector("[data-skill-save-card]")).toBeTruthy(),
    );
    expect(streamOrder(view.container)).toEqual(["row:m1", "approval:ae1"]);
    expect(view.container.querySelector('article[data-message="m2"]')).toBeNull();
  });
});

describe("transient failure recovery action", () => {
  it("offers Retry on a 0-step provider 502 failure and re-sends the preceding User message", () => {
    const onSend = vi.fn(async () => "sent" as const);
    const view = renderTimeline({
      onSend,
      messages: [
        userMessage("u1", "Check the latest deploy", { seq: "10" }),
        botMessage("b1", "I could not answer: the Provider failed (HTTP 502): error code: 502", {
          seq: "20",
          run: "r1",
          run_summary: {
            run: "r1",
            action_count: 0,
            has_reasoning: false,
            has_details: false,
            actions: [],
            action_counts: [],
          },
        }),
      ],
    });
    const button = view.getByRole("button", { name: "Retry" });
    button.click();
    expect(onSend).toHaveBeenCalledWith("Check the latest deploy", [], undefined);
  });

  it("offers Continue on a multi-step stream_ended failure in a Group with prior thread replies and stays in the same Thread", () => {
    const onSend = vi.fn(async () => "sent" as const);
    const view = renderTimeline({
      group,
      onSend,
      messages: [
        userMessage("u0", "Earlier root", { seq: "5" }),
        botMessage("b0", "Earlier reply in thread", { seq: "6", thread_id: "u0", reply_to: "u0" }),
        userMessage("u1", `@${bot.name} Ship PR 2`, { seq: "10", mentions: [bot.id] }),
        botMessage(
          "b1",
          "I could not answer: the Provider closed the stream before the reply was complete",
          {
            seq: "20",
            run: "r1",
            run_summary: {
              run: "r1",
              action_count: 14,
              has_reasoning: true,
              has_details: true,
              actions: [],
              action_counts: [],
            },
          },
        ),
      ],
    });
    // Because b0 is filtered out of the Group main stream, timeline rows are shorter than props.messages.
    const button = view.getByRole("button", { name: "Continue" });
    button.click();
    expect(onSend).toHaveBeenCalledWith(`@${bot.name} Continue`, [], {
      mentions: [bot.id],
      replyTo: "b1",
      thread: "b1",
    });
  });

  it("retries only the failed Bot in a multi-Bot Group Thread without re-triggering allBots", () => {
    const onSend = vi.fn(async () => "sent" as const);
    const view = renderTimeline({
      group,
      thread: "u1",
      onSend,
      messages: [
        userMessage("u1", "@all Check status", {
          seq: "10",
          all_bots: true,
          mentions: [bot.id, "b2"],
          runs: ["r1", "r2"],
        }),
        botMessage("b1", "I could not answer: the Provider failed (HTTP 502): error code: 502", {
          seq: "20",
          run: "r1",
          thread_id: "u1",
          reply_to: "u1",
          run_summary: {
            run: "r1",
            action_count: 0,
            has_reasoning: false,
            has_details: false,
            actions: [],
            action_counts: [],
          },
        }),
      ],
    });
    const button = view.getByRole("button", { name: "Retry" });
    button.click();
    expect(onSend).toHaveBeenCalledWith("@all Check status", [], {
      mentions: [bot.id],
    });
  });

  it("falls back to Continue instead of replaying unrelated User text on Group main stream, Automation failures, or mismatched runs", async () => {
    // Group main stream: uses Continue and opens the Thread once sent.
    const onSendGroup = vi.fn(async () => "sent" as const);
    const onOpenThread = vi.fn();
    const groupView = renderTimeline({
      group,
      onSend: onSendGroup,
      onOpenThread,
      messages: [
        userMessage("u1", "Unrelated earlier thread root", { seq: "10", runs: ["r0"] }),
        botMessage("b1", "I could not answer: the Provider failed (HTTP 502): error code: 502", {
          seq: "20",
          run: "r1",
        }),
      ],
    });
    expect(groupView.queryByRole("button", { name: "Retry" })).toBeNull();
    const groupContinue = groupView.getByRole("button", {
      name: "Continue",
    });
    groupContinue.click();
    expect(onSendGroup).toHaveBeenCalledWith(`@${bot.name} Continue`, [], {
      mentions: [bot.id],
      replyTo: "b1",
      thread: "b1",
    });
    await Promise.resolve();
    await Promise.resolve();
    expect(onOpenThread).toHaveBeenCalledWith("b1", false);

    // Automation failure: never replays the preceding User message.
    const onSendAuto = vi.fn(async () => "sent" as const);
    const autoView = renderTimeline({
      onSend: onSendAuto,
      messages: [
        userMessage("u1", "User prompt", { seq: "10" }),
        botMessage("b1", "I could not answer: the Provider failed (HTTP 502): error code: 502", {
          seq: "20",
          run: "r-auto",
          automation: {
            id: "a1",
            name: "Daily brief",
          },
        }),
      ],
    });
    expect(autoView.queryByRole("button", { name: "Retry" })).toBeNull();
    autoView.getByRole("button", { name: "Continue" }).click();
    expect(onSendAuto).toHaveBeenCalledWith("Continue", [], undefined);

    // Mismatched prev.runs: never replays a User message whose runs do not include the failed run.
    const onSendMismatch = vi.fn(async () => "sent" as const);
    const mismatchView = renderTimeline({
      onSend: onSendMismatch,
      messages: [
        userMessage("u1", "Earlier prompt", { seq: "10", runs: ["r-other"] }),
        botMessage("b1", "I could not answer: the Provider failed (HTTP 502): error code: 502", {
          seq: "20",
          run: "r1",
        }),
      ],
    });
    expect(mismatchView.queryByRole("button", { name: "Retry" })).toBeNull();
    mismatchView.getByRole("button", { name: "Continue" }).click();
    expect(onSendMismatch).toHaveBeenCalledWith("Continue", [], undefined);
  });

  it("hides the recovery button on non-transient failures, superseded turns, busy chats, or unusable bots", () => {
    const authView = renderTimeline({
      messages: [
        userMessage("u1", "Hello", { seq: "10" }),
        botMessage(
          "b1",
          "I could not answer: the Provider rejected the credential (HTTP 401): invalid key",
          { seq: "20", run: "r1" },
        ),
      ],
    });
    expect(authView.queryByRole("button", { name: "Retry" })).toBeNull();
    expect(authView.queryByRole("button", { name: "Continue" })).toBeNull();

    const supersededView = renderTimeline({
      messages: [
        userMessage("u1", "Hello", { seq: "10" }),
        botMessage("b1", "I could not answer: the Provider failed (HTTP 502): error code: 502", {
          seq: "20",
          run: "r1",
        }),
        userMessage("u2", "Never mind", { seq: "30" }),
      ],
    });
    expect(supersededView.queryByRole("button", { name: "Retry" })).toBeNull();
    expect(supersededView.queryByRole("button", { name: "Continue" })).toBeNull();

    const busyView = renderTimeline({
      busy: true,
      messages: [
        userMessage("u1", "Hello", { seq: "10" }),
        botMessage("b1", "I could not answer: the Provider failed (HTTP 502): error code: 502", {
          seq: "20",
          run: "r1",
        }),
      ],
    });
    expect(busyView.queryByRole("button", { name: "Retry" })).toBeNull();

    const unusableView = renderTimeline({
      botUsable: false,
      messages: [
        userMessage("u1", "Hello", { seq: "10" }),
        botMessage("b1", "I could not answer: the Provider failed (HTTP 502): error code: 502", {
          seq: "20",
          run: "r1",
        }),
      ],
    });
    expect(unusableView.queryByRole("button", { name: "Retry" })).toBeNull();
  });

  it("localizes a historical interrupted failure in a Group thread, copies Chinese, and sends Continue to the same Thread", async () => {
    setLocale("zh-CN");
    const writeText = clipboard();
    const onSend = vi.fn(async () => "sent" as const);
    const onOpenThread = vi.fn();
    const raw =
      "I could not continue after the interruption: step 35's shell action never returned and cannot be verified.";
    const error =
      "the Space stopped before the run finished: step 35's shell action never returned and cannot be verified";
    const view = renderTimeline({
      group,
      onSend,
      onOpenThread,
      activities: [failedActivity("r1", error)],
      messages: [
        userMessage("u1", `@${bot.name} Finish the task`, { seq: "10", mentions: [bot.id] }),
        botMessage("b1", raw, {
          seq: "20",
          run: "r1",
          reply_to: "u1",
          run_summary: {
            run: "r1",
            action_count: 35,
            has_reasoning: true,
            has_details: true,
            actions: [],
            action_counts: [],
          },
        }),
      ],
    });
    expect(view.container.textContent).toContain(t("chat.failure.interrupted"));
    expect(view.container.textContent).not.toContain("I could not continue");
    expect(view.container.textContent).not.toContain("shell action");

    rightClick(bubble(view.container, "b1"));
    await waitFor(() => expect(menuFor("b1")).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector('[data-message-menu-action="copy"]')!));
    await waitFor(() => expect(writeText).toHaveBeenCalledTimes(1));
    const copied = String(writeText.mock.calls[0]?.[0]);
    expect(copied).toContain(t("chat.failure.interrupted"));
    expect(copied).not.toContain("I could not continue");

    const button = view.getByRole("button", { name: t("chat.failure.interrupted.continue") });
    button.click();
    expect(onSend).toHaveBeenCalledWith(
      `@${bot.name} ${t("chat.failure.interrupted.continuePrompt")}`,
      [],
      { mentions: [bot.id], replyTo: "u1", thread: "u1" },
    );
    await Promise.resolve();
    await Promise.resolve();
    expect(onOpenThread).toHaveBeenCalledWith("u1", false);
  });

  it("keeps a single localized voice for a 1:1 failed ActivityCard", () => {
    setLocale("zh-CN");
    const onSend = vi.fn(async () => "sent" as const);
    const raw =
      "I could not continue after the interruption: step 35's shell action never returned and cannot be verified.";
    const error =
      "the Space stopped before the run finished: step 35's shell action never returned and cannot be verified";
    const view = renderTimeline({
      onSend,
      status: "failed",
      activities: [failedActivity("r1", error)],
      messages: [
        userMessage("u1", "Finish the task", { seq: "10" }),
        botMessage("b1", raw, { seq: "20", run: "r1" }),
      ],
    });
    // The failed card keeps its Step log collapsed and surfaces the reason
    // directly; the bubble does not repeat the same failure sentence.
    expect(view.queryByText(t("chat.failure.interrupted"))).toBeNull();
    expect(view.getAllByRole("alert")).toHaveLength(1);
    expect(view.getByRole("alert").textContent).toContain(t("chat.failure.interrupted"));
    const continueButton = view.getByRole("button", { name: t("chat.activity.continue") });
    flush(() => fireEvent.click(continueButton));
    expect(onSend).toHaveBeenCalledWith(t("chat.activity.continuePrompt"), []);
  });

  it("keeps Continue reachable after up to two later Group messages and routes back to the topic", () => {
    setLocale("zh-CN");
    const onSend = vi.fn(async () => "sent" as const);
    const failure = "I could not answer: the Provider cut the reply at its output limit";
    const view = renderTimeline({
      group,
      onSend,
      messages: [
        userMessage("u1", `@${bot.name} 帮我处理`, { seq: "10", mentions: [bot.id] }),
        botMessage("b1", failure, { seq: "20", run: "r1", reply_to: "u1" }),
        userMessage("u2", "插话一", { seq: "30", author: { kind: "user", id: "u2" } }),
        userMessage("u3", "插话二", { seq: "40", author: { kind: "user", id: "u3" } }),
      ],
    });
    const button = view.getByRole("button", { name: "接着写" });
    button.click();
    expect(onSend).toHaveBeenCalledWith(`@${bot.name} 接着写`, [], {
      mentions: [bot.id],
      replyTo: "u1",
      thread: "u1",
    });
  });

  it("hides Continue after three later Group messages or a newer reply from the same Bot", () => {
    setLocale("zh-CN");
    const failure = "I could not answer: the Provider cut the reply at its output limit";
    const threeLater = renderTimeline({
      group,
      messages: [
        userMessage("u1", "Task", { seq: "10" }),
        botMessage("b1", failure, { seq: "20", run: "r1" }),
        userMessage("u2", "1", { seq: "30", author: { kind: "user", id: "u2" } }),
        userMessage("u3", "2", { seq: "40", author: { kind: "user", id: "u3" } }),
        userMessage("u4", "3", { seq: "50", author: { kind: "user", id: "u4" } }),
      ],
    });
    expect(threeLater.queryByRole("button", { name: "接着写" })).toBeNull();
    threeLater.unmount();

    const newer = renderTimeline({
      group,
      messages: [
        userMessage("u1", "Task", { seq: "10" }),
        botMessage("b1", failure, { seq: "20", run: "r1" }),
        botMessage("b2", "A newer reply from the same Bot", { seq: "30", run: "r2" }),
      ],
    });
    expect(newer.queryByRole("button", { name: "接着写" })).toBeNull();
  });

  it("converges two consecutive transient failures from the same Bot to repeated copy and Retry", () => {
    setLocale("zh-CN");
    const onSend = vi.fn(async () => "sent" as const);
    const view = renderTimeline({
      group,
      onSend,
      messages: [
        userMessage("u1", "Do the task", { seq: "10" }),
        botMessage("b1", "I could not answer: the Provider cut the reply at its output limit", {
          seq: "20",
          run: "r1",
        }),
        userMessage("u2", "接着写", { seq: "30" }),
        botMessage("b2", "The Model returned an empty reply.", { seq: "40", run: "r2" }),
      ],
    });
    expect(bubble(view.container, "b1").textContent).toContain(t("chat.failure.truncated"));
    expect(bubble(view.container, "b2").textContent).toContain(t("chat.failure.repeated"));
    expect(bubble(view.container, "b2").textContent).not.toContain(t("chat.failure.empty_reply"));
    expect(view.container.textContent).not.toContain("Provider cut");
    expect(view.container.textContent).not.toContain("The Model returned an empty reply.");
    expect(view.queryByRole("button", { name: "接着写" })).toBeNull();
    const retry = view.getByRole("button", { name: t("chat.failure.retry") });
    retry.click();
    expect(onSend).toHaveBeenCalledWith(`@${bot.name} ${t("chat.activity.continuePrompt")}`, [], {
      mentions: [bot.id],
      replyTo: "b2",
      thread: "b2",
    });
  });

  it("converges consecutive transient failures in a 1:1 failed ActivityCard to repeated copy and Retry", () => {
    setLocale("zh-CN");
    const onSend = vi.fn(async () => "sent" as const);
    const view = renderTimeline({
      onSend,
      status: "failed",
      activities: [failedActivity("r2", "The Model returned an empty reply.", "empty_reply")],
      messages: [
        userMessage("u1", "Do the task", { seq: "10" }),
        botMessage("b1", "I could not answer: the Provider cut the reply at its output limit", {
          seq: "20",
          run: "r1",
        }),
        userMessage("u2", "接着写", { seq: "30" }),
        botMessage("b2", "The Model returned an empty reply.", { seq: "40", run: "r2" }),
      ],
    });
    expect(view.container.querySelector("[data-run]")).toBeTruthy();
    expect(view.queryByText(t("chat.failure.empty_reply"))).toBeNull();
    expect(view.container.textContent).toContain(t("chat.failure.repeated"));
    expect(view.container.textContent).not.toContain("Provider cut");
    expect(view.container.textContent).not.toContain("The Model returned an empty reply.");
    expect(view.getAllByRole("button", { name: t("chat.failure.retry") })).toHaveLength(1);
    expect(view.queryByRole("button", { name: "接着写" })).toBeNull();
    flush(() => fireEvent.click(view.getByRole("button", { name: t("chat.failure.retry") })));
    expect(onSend).toHaveBeenCalledWith("接着写", []);
  });

  it("offers one recovery button in a Group Thread when the failed ActivityCard is also visible", () => {
    setLocale("zh-CN");
    const failure = "I could not answer: the Provider cut the reply at its output limit";
    const view = renderTimeline({
      group,
      thread: "u1",
      status: "failed",
      onOpenRun: vi.fn(),
      activities: [failedActivity("r1", failure, "truncated")],
      messages: [
        userMessage("u1", `@${bot.name} 处理`, {
          seq: "10",
          mentions: [bot.id],
          runs: ["r1"],
        }),
        botMessage("b1", failure, {
          seq: "20",
          run: "r1",
          thread_id: "u1",
          reply_to: "u1",
        }),
      ],
    });
    expect(view.container.querySelector("[data-run]")).toBeTruthy();
    expect(view.container.textContent).not.toContain("Provider cut");
    expect(view.container.textContent).not.toContain("I could not answer");
    expect(view.getAllByRole("button", { name: "接着写" })).toHaveLength(1);
  });

  it("keeps the ActivityCard Continue action in a Group Thread for a non-transient failure", () => {
    setLocale("zh-CN");
    const onSend = vi.fn(async () => "sent" as const);
    const raw = "The Provider rejected the request.";
    const view = renderTimeline({
      group,
      thread: "u1",
      status: "failed",
      onSend,
      onOpenRun: vi.fn(),
      activities: [failedActivity("r1", raw, "auth_failed")],
      messages: [
        userMessage("u1", `@${bot.name} 处理`, {
          seq: "10",
          mentions: [bot.id],
          runs: ["r1"],
        }),
        botMessage("b1", raw, {
          seq: "20",
          run: "r1",
          thread_id: "u1",
          reply_to: "u1",
        }),
      ],
    });
    expect(view.container.querySelector("[data-run]")).toBeTruthy();
    expect(view.queryByRole("button", { name: t("chat.failure.continue") })).toBeNull();
    const button = view.getByRole("button", { name: t("chat.activity.continue") });
    flush(() => fireEvent.click(button));
    expect(onSend).toHaveBeenCalledWith(`@${bot.name} ${t("chat.activity.continuePrompt")}`, [], {
      mentions: [bot.id],
    });
  });

  it("renders one Continue action when a 1:1 truncated reply keeps its partial prose", () => {
    setLocale("zh-CN");
    const onSend = vi.fn(async () => "sent" as const);
    const raw = "I could not answer: the Provider cut the reply at its output limit";
    const view = renderTimeline({
      onSend,
      status: "failed",
      activities: [failedActivity("r1", raw, "truncated")],
      messages: [
        userMessage("u1", "Do the task", { seq: "10" }),
        botMessage("b1", "Partial answer kept", { seq: "20", run: "r1" }),
      ],
    });
    expect(view.container.textContent).toContain("Partial answer kept");
    expect(view.container.querySelector("[data-run]")).toBeTruthy();
    expect(element<HTMLElement>(view.container, ".activity__reason").textContent).toContain(
      t("chat.failure.truncated.partial"),
    );
    expect(view.getAllByRole("button", { name: t("chat.failure.continue") })).toHaveLength(1);
    expect(view.queryByRole("button", { name: t("chat.activity.continue") })).toBeNull();
    flush(() => fireEvent.click(view.getByRole("button", { name: t("chat.failure.continue") })));
    expect(onSend).toHaveBeenCalledWith(t("chat.failure.continuePrompt"), [], undefined);
  });

  it("renders the non-partial truncated reason when the Bot reply is only the failure sentence", () => {
    setLocale("zh-CN");
    const raw = "I could not answer: the Provider cut the reply at its output limit";
    const view = renderTimeline({
      status: "failed",
      activities: [failedActivity("r1", raw, "truncated")],
      messages: [
        userMessage("u1", "Do the task", { seq: "10" }),
        botMessage("b1", raw, { seq: "20", run: "r1" }),
      ],
    });
    const reason = element<HTMLElement>(view.container, ".activity__reason").textContent ?? "";
    expect(reason).toContain(t("chat.failure.truncated"));
    expect(reason).not.toContain(t("chat.failure.truncated.partial"));
  });

  it("labels a first empty_reply ActivityCard Retry and resends the preceding User message", () => {
    setLocale("zh-CN");
    const onSend = vi.fn(async () => "sent" as const);
    const raw = "The Model returned an empty reply.";
    const view = renderTimeline({
      onSend,
      status: "failed",
      activities: [failedActivity("r1", raw, "empty_reply")],
      messages: [
        userMessage("u1", "Do the task", { seq: "10" }),
        botMessage("b1", raw, { seq: "20", run: "r1" }),
      ],
    });
    expect(view.container.querySelector("[data-run]")).toBeTruthy();
    expect(view.queryByRole("button", { name: "接着写" })).toBeNull();
    const retry = view.getByRole("button", { name: t("chat.failure.retry") });
    flush(() => fireEvent.click(retry));
    expect(onSend).toHaveBeenCalledWith("Do the task", []);
  });

  it("keeps generated prose on a budget-exceeded failure and localizes the ActivityCard reason", () => {
    setLocale("zh-CN");
    const wallClock =
      "I stopped this run at its next safe point because it reached its wall-clock limit: 3731.533s elapsed (limit: 3600s).";
    const view = renderTimeline({
      status: "failed",
      activities: [failedActivity("r1", wallClock, "budget_exceeded")],
      messages: [
        userMessage("u1", "Do the task", { seq: "10" }),
        botMessage("b1", "kept prose", { seq: "20", run: "r1" }),
      ],
    });
    expect(bubble(view.container, "b1").textContent).toContain("kept prose");
    expect(view.container.querySelector("[data-run]")).toBeTruthy();
    expect(view.container.textContent).toContain("1 小时");
    expect(view.container.textContent).not.toContain("wall-clock");
  });

  it("deduplicates a historical 1:1 fixed Computer sentence when only the answer prefix differs", () => {
    setLocale("zh-CN");
    const raw = "the Hosted Computer is busy and could not start right now";
    const activityError = `I could not answer: ${raw}`;
    const view = renderTimeline({
      status: "failed",
      activities: [failedActivity("r1", activityError, null)],
      messages: [
        userMessage("u1", "Do the task", { seq: "10" }),
        botMessage("b1", raw, { seq: "20", run: "r1" }),
      ],
    });
    expect(view.container.querySelectorAll("[data-run]")).toHaveLength(1);
    expect(view.container.querySelector('[data-message="b1"]')?.textContent).not.toContain(
      t("chat.activity.queueExhausted"),
    );
    expect(view.container.textContent).toContain(t("chat.activity.queueExhausted"));
    expect(view.container.textContent).not.toContain("Hosted Computer is busy");
  });

  it("labels a Group main-stream empty_reply bubble Retry while sending the continue prompt", () => {
    setLocale("zh-CN");
    const onSend = vi.fn(async () => "sent" as const);
    const raw = "The Model returned an empty reply.";
    const view = renderTimeline({
      group,
      onSend,
      messages: [
        userMessage("u1", `@${bot.name} Do it`, { seq: "10", mentions: [bot.id] }),
        botMessage("b1", raw, { seq: "20", run: "r1" }),
      ],
    });
    expect(view.queryByRole("button", { name: "接着写" })).toBeNull();
    const retry = view.getByRole("button", { name: t("chat.failure.retry") });
    flush(() => fireEvent.click(retry));
    expect(onSend).toHaveBeenCalledWith(`@${bot.name} ${t("chat.activity.continuePrompt")}`, [], {
      mentions: [bot.id],
      replyTo: "b1",
      thread: "b1",
    });
  });

  it("labels a Group main-stream rate_limited fallback Continue and sends the generic continue prompt", () => {
    setLocale("zh-CN");
    const onSend = vi.fn(async () => "sent" as const);
    const raw = "The Provider rate-limited the call.";
    const view = renderTimeline({
      group,
      onSend,
      activities: [failedActivity("r1", raw, "rate_limited")],
      messages: [
        userMessage("u1", `@${bot.name} Do it`, { seq: "10", mentions: [bot.id] }),
        botMessage("b1", raw, { seq: "20", run: "r1" }),
      ],
    });
    expect(view.queryByRole("button", { name: "接着写" })).toBeNull();
    const button = view.getByRole("button", { name: t("chat.activity.continue") });
    flush(() => fireEvent.click(button));
    expect(onSend).toHaveBeenCalledWith(`@${bot.name} ${t("chat.activity.continuePrompt")}`, [], {
      mentions: [bot.id],
      replyTo: "b1",
      thread: "b1",
    });
  });

  it("copies the localized failure text and keeps raw Markdown for a normal bubble", async () => {
    setLocale("zh-CN");
    const writeText = clipboard();
    const view = renderTimeline({
      messages: [
        userMessage("u1", "Do it", { seq: "10" }),
        botMessage("b1", "The Model returned an empty reply.", { seq: "20", run: "r1" }),
        botMessage("b2", source, { seq: "30", run: "r2" }),
      ],
    });
    rightClick(bubble(view.container, "b1"));
    await waitFor(() => expect(menuFor("b1")).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector('[data-message-menu-action="copy"]')!));
    await waitFor(() => expect(writeText).toHaveBeenCalledTimes(1));
    const copiedFailure = String(writeText.mock.calls[0]?.[0]);
    expect(copiedFailure).toContain(t("chat.failure.empty_reply"));
    expect(copiedFailure).not.toContain("The Model returned an empty reply.");

    rightClick(bubble(view.container, "b2"));
    await waitFor(() => expect(menuFor("b2")).toBeTruthy());
    flush(() =>
      fireEvent.click(document.querySelector('[data-message-menu-action="copyMarkdown"]')!),
    );
    await waitFor(() => expect(writeText).toHaveBeenLastCalledWith(source));
  });

  it("translates historical failure mismatches and fixed Computer sentences instead of treating them as kept prose", () => {
    setLocale("zh-CN");
    const mismatch = renderTimeline({
      group,
      activities: [failedActivity("r1", "the Model returned an empty reply", "empty_reply")],
      messages: [
        userMessage("u1", "Do it", { seq: "10" }),
        botMessage("b1", "The Model returned an empty reply.", { seq: "20", run: "r1" }),
      ],
    });
    expect(bubble(mismatch.container, "b1").textContent).toContain(t("chat.failure.empty_reply"));
    expect(bubble(mismatch.container, "b1").textContent).not.toContain(
      "The Model returned an empty reply.",
    );
    mismatch.unmount();

    const queue = renderTimeline({
      group,
      activities: [
        failedActivity(
          "r1",
          "I could not answer: the Hosted Computer is busy and could not start right now",
        ),
      ],
      messages: [
        userMessage("u1", "Do it", { seq: "10" }),
        botMessage("b1", "the Hosted Computer is busy and could not start right now", {
          seq: "20",
          run: "r1",
        }),
      ],
    });
    expect(bubble(queue.container, "b1").textContent).toContain(t("chat.activity.queueExhausted"));
    expect(bubble(queue.container, "b1").textContent).not.toContain("Hosted Computer is busy");
  });
});

describe("quiet Group main stream", () => {
  it("shows no live strip, Activity card, or stop control in the Group main stream", async () => {
    stubMatchMedia({ width: 390 });
    const root = userMessage("t-live", "Start investigating", { chat: "g1", seq: "t-live" });
    const view = renderTimeline({
      group,
      status: "working",
      busy: true,
      canStop: true,
      activities: [runningActivity("r1")],
      messages: [root],
      threadSummaries: [
        {
          thread: {
            id: "t-live",
            chat: "g1",
            author: { kind: "user", id: "u1" },
            preview: "Start investigating",
            created: "2026-01-01T09:00:00.000Z",
            created_seq: "t-live",
            reply_count: 0,
            participants: [{ kind: "user", id: "u1" }],
            last_activity: "2026-01-01T09:00:00.000Z",
            last_activity_seq: "t-live",
          },
          status: "working",
        },
      ],
    });
    const row = await waitFor(() => {
      const found = view.container.querySelector<HTMLButtonElement>("button[data-thread-state]");
      if (!found) throw new Error("no Group thread row");
      return found;
    });
    expect(row.textContent).toContain("View Thread");
    expect(view.container.querySelector("[data-chat-live]")).toBeNull();
    expect(view.container.querySelector("[data-run]")).toBeNull();
    expect(view.queryByRole("button", { name: t("chat.work.stopChatAria") })).toBeNull();
  });

  it("keeps Group failures, waiting cards, and their recovery while dropping Activity cards", async () => {
    setLocale("zh-CN");
    const onSend = vi.fn(async () => "sent" as const);
    const raw = "The Model returned an empty reply.";
    const approval: Approval = {
      approval: "a-group",
      run: "r2",
      bot: "b1",
      chat: "g1",
      action: "act",
      step: 1,
      tool: "shell",
      summary: "shell: npm test",
      reason: "rule",
      rule: null,
    };
    const view = renderTimeline({
      group,
      onSend,
      status: "failed",
      activities: [failedActivity("r1", raw, "empty_reply")],
      messages: [
        userMessage("u1", `@${bot.name} Do it`, { seq: "10", mentions: [bot.id] }),
        botMessage("b1", raw, { seq: "20", run: "r1" }),
      ],
    });
    expect(view.container.querySelector("[data-run]")).toBeNull();
    expect(view.container.querySelector("[data-chat-live]")).toBeNull();
    const retry = view.getByRole("button", { name: t("chat.failure.retry") });
    flush(() => fireEvent.click(retry));
    expect(onSend).toHaveBeenCalledWith(`@${bot.name} ${t("chat.activity.continuePrompt")}`, [], {
      mentions: [bot.id],
      replyTo: "b1",
      thread: "b1",
    });
    view.unmount();

    const waiting = renderTimeline({
      group,
      messages: [],
      groupApprovals: [approval],
    });
    expect(waiting.container.querySelector('[data-approval="a-group"]')).toBeTruthy();
  });

  it("drops a stopped Group Activity card while keeping one-to-one Chats and Threads live", async () => {
    const stopped = renderTimeline({
      group,
      stopped: runningActivity("r-stop"),
      messages: [userMessage("u1", "Do it", { seq: "10" })],
    });
    expect(stopped.container.querySelector("[data-run]")).toBeNull();
    expect(stopped.container.querySelector("[data-chat-live]")).toBeNull();
    stopped.unmount();

    const direct = renderTimeline({
      status: "working",
      busy: true,
      canStop: true,
      activities: [runningActivity("r-dm")],
      messages: [userMessage("u1", "Do it", { seq: "10" })],
    });
    expect(direct.container.querySelector("[data-chat-live]")).toBeTruthy();
    expect(direct.container.querySelector('[data-run="r-dm"]')).toBeTruthy();
    direct.unmount();

    const thread = renderTimeline({
      group,
      thread: "t1",
      status: "working",
      busy: true,
      canStop: true,
      activities: [runningActivity("r-thread")],
      messages: [
        userMessage("u1", "Do it", { seq: "10" }),
        botMessage("b1", "Working", { seq: "20", thread_id: "t1", run: "r-thread" }),
      ],
    });
    expect(thread.container.querySelector("[data-chat-live]")).toBeTruthy();
    expect(thread.container.querySelector('[data-run="r-thread"]')).toBeTruthy();
  });
});

describe("phone Group thread rows", () => {
  function threadSummary(
    id: string,
    options: { replies?: number; status?: ThreadSummary["status"]; latest?: boolean } = {},
  ): ThreadSummary {
    const replies = options.replies ?? 2;
    const latest =
      options.latest === false
        ? undefined
        : {
            author: { kind: "bot" as const, id: "b1" },
            preview: "Latest reply",
            at: "2026-01-01T09:05:00.000Z",
            seq: "r-latest",
          };
    return {
      thread: {
        id,
        chat: "g1",
        author: { kind: "user", id: "u1" },
        preview: "Root",
        created: "2026-01-01T09:00:00.000Z",
        created_seq: id,
        reply_count: replies,
        latest,
        participants: [
          { kind: "user", id: "u1" },
          { kind: "bot", id: "b1" },
        ],
        last_activity: "2026-01-01T09:05:00.000Z",
        last_activity_seq: "r-latest",
      },
      status: options.status ?? "idle",
    };
  }

  function threadRow(container: HTMLElement): HTMLButtonElement {
    const found = container.querySelector<HTMLButtonElement>("button[data-thread-state]");
    if (!found) throw new Error("no Group thread row");
    return found;
  }

  it("draws no row for a fresh topic, only its time", async () => {
    stubMatchMedia({ width: 390 });
    const fresh = userMessage("t-fresh", "Fresh topic", { chat: "g1", seq: "t-fresh" });
    const view = renderTimeline({ group, messages: [fresh] });
    await waitFor(() =>
      expect(view.container.querySelector('[data-message="t-fresh"]')).toBeTruthy(),
    );
    expect(view.container.querySelector("button[data-thread-state]")).toBeNull();
    expect(view.container.textContent).toMatch(/\d{1,2}:\d{2}/);
  });

  it("draws one settled row with count, time, chevron and opens the Thread", async () => {
    stubMatchMedia({ width: 390 });
    const root = userMessage("t1", "Root one", { chat: "g1", seq: "t1" });
    const onOpenThread = vi.fn();
    const view = renderTimeline({
      group,
      onOpenThread,
      threadSummaries: [threadSummary("t1", { replies: 2 })],
      messages: [root],
    });
    const row = await waitFor(() => threadRow(view.container));
    expect(row.dataset.threadState).toBe("settled");
    expect(row.textContent).toContain("2 replies");
    expect(row.textContent).toMatch(/· \d{1,2}:\d{2}/);
    expect(row.textContent).not.toContain("Latest reply");
    expect(row.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-chevron-right");
    flush(() => fireEvent.click(row));
    expect(onOpenThread).toHaveBeenCalledWith("t1");
  });

  it("marks an unread phone row with its dot and accessible label instead of a text sticker", async () => {
    stubMatchMedia({ width: 390 });
    const root = userMessage("t1", "Unread root", { chat: "g1", seq: "t1" });
    const view = renderTimeline({
      group,
      threadSummaries: [threadSummary("t1", { replies: 2 })],
      unreadThreads: {
        t1: {
          thread: "t1",
          root_preview: "Unread root",
          reply_count: 2,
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
      messages: [root],
    });
    const row = await waitFor(() => threadRow(view.container));
    expect(row.dataset.threadUnread).toBe("true");
    expect(row.textContent).not.toContain("New replies");
    expect(row.textContent).toContain("2 replies");
    expect(row.getAttribute("aria-label")).toContain("New replies");
    expect(row.getAttribute("aria-label")).toContain("2 replies");
    expect(
      [...row.querySelectorAll("[aria-hidden='true']")].some(
        (node) => node.childElementCount === 0 && (node.textContent ?? "") === "",
      ),
    ).toBe(true);
  });

  it("marks a working topic running with its reply count and no live coding count", async () => {
    stubMatchMedia({ width: 390 });
    const root = userMessage("t1", "Running root", { chat: "g1", seq: "t1" });
    const view = renderTimeline({
      group,
      threadSummaries: [threadSummary("t1", { replies: 3, status: "working" })],
      codingThread: (thread) => (thread === "t1" ? { running: 2, bot: "b1" } : null),
      messages: [root],
    });
    const row = await waitFor(() => threadRow(view.container));
    expect(row.dataset.threadState).toBe("running");
    expect(row.textContent).toContain("3 replies");
    expect(row.textContent).not.toContain("×2");
    expect(row.textContent).not.toContain("Working");
    expect(row.textContent).not.toContain("Latest reply");
    expect([...row.querySelectorAll("use")].map((use) => use.getAttribute("href"))).not.toContain(
      "/sprite.svg#i-coding",
    );
    expect(row.querySelector("use[href='/sprite.svg#i-chevron-right']")).toBeTruthy();
    expect(row.getAttribute("aria-label")).not.toContain("Working");
    expect(row.getAttribute("aria-label")).not.toContain("coding");
  });

  it("swaps a waiting topic's metadata for the Bot prompt and an arrow, without a card", async () => {
    stubMatchMedia({ width: 390 });
    const root = userMessage("t-wait", "Waiting root", { chat: "g1", seq: "t-wait" });
    const questionMessage = botMessage("q-msg", "Ship it?", {
      chat: "g1",
      thread_id: "t-wait",
      seq: "q-seq",
      card: { kind: "question", question: "q1" },
    });
    const question: QuestionView = {
      question: "q1",
      answer: null,
      message: "q-msg",
      run: "r-wait",
      chat: "g1",
      bot: "b1",
      acting: "u1",
      step: 1,
      index: 0,
      call: "ask",
      input: { text: "Ship the phone layout?", options: ["Yes", "No"] },
      decision: null,
      expired: false,
      expires_at: null,
      closed: false,
      seq: "2",
    };
    const view = renderTimeline({
      group,
      questions: { q1: question },
      messages: [root, questionMessage],
      attentionEntries: [
        {
          kind: "question",
          question: { ...question, direct: true, can_answer: true, waiting_on: "u1" },
          conversation: group,
          conversationId: "g1",
          bot: "b1",
          botName: "Scout",
          detail: "Question for you",
          waitingOn: "u1",
        },
      ],
    });
    const row = await waitFor(() =>
      element<HTMLButtonElement>(view.container, 'button[data-thread-state="waiting"]'),
    );
    expect(row.dataset.threadState).toBe("waiting");
    expect(row.textContent).toContain("Ship the phone layout?");
    expect(row.textContent).not.toContain("replies");
    expect(row.textContent).not.toContain("·");
    expect(row.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-arrow-right");
    expect(view.container.querySelector("form, [role='dialog']")).toBeNull();
    expect(view.container.textContent).not.toContain("This is the start of");
  });

  it("falls back to settled when a pending Question cannot be placed on a topic", async () => {
    stubMatchMedia({ width: 390 });
    const root = userMessage("t1", "Placed root", { chat: "g1", seq: "t1" });
    const question: QuestionView = {
      question: "q-orphan",
      answer: null,
      message: "unknown-message",
      run: "run-unknown",
      chat: "g1",
      bot: "b1",
      acting: "u1",
      step: 1,
      index: 0,
      call: "ask",
      input: { text: "Unplaced question", options: ["Yes", "No"] },
      decision: null,
      expired: false,
      expires_at: null,
      closed: false,
      seq: "2",
    };
    const view = renderTimeline({
      group,
      questions: { "q-orphan": question },
      threadSummaries: [threadSummary("t1", { replies: 1 })],
      messages: [root],
    });
    const row = await waitFor(() => threadRow(view.container));
    expect(row.dataset.threadState).toBe("settled");
    expect(row.textContent).toContain("1 reply");
    expect(row.textContent).not.toContain("Unplaced question");
  });

  it("shows a 0-reply working topic as running with View Thread copy instead of Draft", async () => {
    stubMatchMedia({ width: 390 });
    const root = userMessage("t-work0", "Start investigating", { chat: "g1", seq: "t-work0" });
    const view = renderTimeline({
      group,
      threadSummaries: [threadSummary("t-work0", { replies: 0, status: "working", latest: false })],
      messages: [root],
    });
    const row = await waitFor(() => threadRow(view.container));
    expect(row.dataset.threadState).toBe("running");
    expect(row.textContent).toContain("View Thread");
    expect(row.textContent).not.toContain("Working");
    expect(row.textContent).not.toContain("Draft");
    expect(row.getAttribute("aria-label")).toContain("View Thread");
    expect(row.getAttribute("aria-label")?.match(/View Thread/g)).toHaveLength(1);
    expect(row.getAttribute("aria-label")).not.toContain("Working");
  });

  it("shows a 0-reply waiting topic and open credential requests as waiting on phone", async () => {
    stubMatchMedia({ width: 390 });
    const waitRoot = userMessage("t-wait0", "Wait without replies", { chat: "g1", seq: "t-wait0" });
    const credRoot = userMessage("t-cred", "Deploy key", { chat: "g1", seq: "t-cred" });
    const closedCredRoot = userMessage("t-cred-closed", "Already saved", {
      chat: "g1",
      seq: "t-cred-closed",
    });
    const openCred: VaultRequest = {
      request: "req-open",
      run: "r-cred",
      chat: "g1",
      thread: "t-cred",
      bot: "b1",
      kind: "secret",
      name: "github",
      label: "GitHub token",
      purpose: "Push release tag",
      saved: false,
      declined: false,
      seq: "10",
    };
    const closedCred: VaultRequest = {
      ...openCred,
      request: "req-closed",
      thread: "t-cred-closed",
      label: "Old token",
      saved: true,
    };
    const view = renderTimeline({
      group,
      threadSummaries: [threadSummary("t-wait0", { replies: 0, status: "waiting", latest: false })],
      credentials: [openCred, closedCred],
      messages: [waitRoot, credRoot, closedCredRoot],
      attentionEntries: [
        {
          kind: "approval",
          approval: {
            approval: "a-wait0",
            run: "r-wait0",
            bot: "b1",
            chat: "g1",
            thread: "t-wait0",
            action: "act",
            step: 1,
            tool: "shell",
            summary: "Waiting for review",
            reason: "rule",
            rule: null,
            decided: null,
          },
          conversation: group,
          conversationId: "g1",
          bot: "b1",
          botName: "Scout",
          detail: "Waiting for review",
          waitingOn: "u1",
        },
        {
          kind: "credential",
          request: openCred,
          conversation: group,
          conversationId: "g1",
          bot: "b1",
          botName: "Scout",
          detail: "GitHub token",
          waitingOn: "u1",
        },
      ],
    });

    const waitRow = await waitFor(() =>
      element<HTMLButtonElement>(
        view.container,
        'article[data-message="t-wait0"] button[data-thread-state="waiting"]',
      ),
    );
    expect(waitRow.textContent).toContain("Waiting");

    const credRow = element<HTMLButtonElement>(
      view.container,
      'article[data-message="t-cred"] button[data-thread-state="waiting"]',
    );
    expect(credRow.textContent).toContain("GitHub token");

    expect(
      view.container.querySelector(
        'article[data-message="t-cred-closed"] button[data-thread-state]',
      ),
    ).toBeNull();
  });

  it("marks a failed phone Group row with a danger dot and the failure word", async () => {
    stubMatchMedia({ width: 390 });
    const root = userMessage("t-failed", "Failed root", { chat: "g1", seq: "t-failed" });
    const view = renderTimeline({
      group,
      threadSummaries: [threadSummary("t-failed", { replies: 1, status: "failed" })],
      messages: [root],
    });
    const row = await waitFor(() => threadRow(view.container));
    expect(row.dataset.threadState).toBe("failed");
    expect(row.textContent).toContain("Failed");
    expect(row.getAttribute("aria-label")).toContain("Failed");
    const failedDot = [...row.querySelectorAll("span[aria-hidden='true']")].find((span) =>
      span.getAttribute("class")?.includes("group-thread-root__dot--failed"),
    );
    expect(failedDot).toBeTruthy();
  });

  it("shows desktop running reply count without live coding or a static coding entry", async () => {
    stubMatchMedia({ width: 1200 });
    const root = userMessage("t-running", "Running root", { chat: "g1", seq: "t-running" });
    const onOpenThread = vi.fn();
    const view = renderTimeline({
      group,
      messages: [root],
      threadSummaries: [threadSummary("t-running", { replies: 3, status: "working" })],
      codingThread: (thread) => (thread === "t-running" ? { running: 2, bot: "b1" } : null),
      onOpenThread,
    });
    const row = await waitFor(() =>
      element<HTMLButtonElement>(view.container, "button[data-thread-state]"),
    );
    expect(row.dataset.threadState).toBe("running");
    expect(row.textContent).toContain("3 replies");
    expect(row.textContent).not.toContain("×2");
    expect(row.textContent).not.toContain("Working");
    expect(row.textContent).not.toContain("Latest reply");
    expect(row.textContent).not.toMatch(/\d{1,2}:\d{2}/);
    expect(row.querySelector('use[href="/sprite.svg#i-coding"]')).toBeNull();
    expect(within(row).queryByText("Working")).toBeNull();
    expect(within(row).queryByText("×2")).toBeNull();
    expect(row.getAttribute("aria-label")).not.toContain("Working");
    expect(row.getAttribute("aria-label")).not.toContain("running");
    expect(
      [...view.getAllByRole("button")].some((button) =>
        button.classList.contains("coding-entry--message"),
      ),
    ).toBe(false);
    flush(() => fireEvent.click(row));
    expect(onOpenThread).toHaveBeenCalledWith("t-running");

    cleanup();
    const endedRoot = userMessage("t-ended", "Ended root", { chat: "g1", seq: "t-ended" });
    const ended = renderTimeline({
      group,
      messages: [endedRoot],
      threadSummaries: [threadSummary("t-ended", { replies: 1, status: "idle" })],
      codingThread: (thread) => (thread === "t-ended" ? { running: 0, bot: "b1" } : null),
    });
    await waitFor(() =>
      expect(ended.container.querySelector("button[data-thread-state]")).toBeTruthy(),
    );
    expect(
      [...ended.getAllByRole("button")].some((button) =>
        button.classList.contains("coding-entry--message"),
      ),
    ).toBe(false);
    cleanup();
    const endedOnly = renderTimeline({
      group,
      messages: [userMessage("t-ended-only", "Only ended", { chat: "g1", seq: "t-ended-only" })],
      codingThread: (thread) => (thread === "t-ended-only" ? { running: 0, bot: "b1" } : null),
    });
    await waitFor(() => expect(endedOnly.container.querySelector("article")).toBeTruthy());
    expect(endedOnly.container.querySelector("button[data-thread-state]")).toBeNull();
  });

  it("shows a desktop failed Group row from the bound Task state", async () => {
    stubMatchMedia({ width: 1200 });
    const root = userMessage("t-task-failed", "Task failed root", {
      chat: "g1",
      seq: "t-task-failed",
    });
    const view = renderTimeline({
      group,
      messages: [root],
      threadSummaries: [threadSummary("t-task-failed", { replies: 2, status: "idle" })],
      tasks: [
        {
          task: "tk1",
          group: "g1",
          root_message: "t-task-failed",
          thread: "t-task-failed",
          title: "Failed task",
          owner: "u1",
          assignee: "b1",
          tags: [],
          needs: [],
          state: "failed",
          active_run: null,
          claimed_by: null,
          created: "2026-01-01T09:00:00.000Z",
          changed_seq: "1",
        },
      ],
    });
    const row = await waitFor(() =>
      element<HTMLButtonElement>(view.container, "button[data-thread-state]"),
    );
    expect(row.dataset.threadState).toBe("failed");
    expect(row.textContent).toContain("Failed");
    expect(row.textContent).toContain("2 replies");
    expect(row.textContent).not.toContain("Latest reply");
    expect(within(row).getByText("Failed")).toBeTruthy();
    expect(within(row).getByText("2 replies")).toBeTruthy();
    expect(row.textContent.match(/Failed/g)).toHaveLength(1);
    expect(row.getAttribute("aria-label")).toContain("Failed");
    expect(row.getAttribute("aria-label")).not.toContain("Latest reply");
  });

  it("swaps a desktop waiting Group row's metadata for its prompt and arrow", async () => {
    stubMatchMedia({ width: 1200 });
    const root = userMessage("t-wait-d", "Waiting root", { chat: "g1", seq: "t-wait-d" });
    const questionMessage = botMessage("q-msg-d", "Ship it?", {
      chat: "g1",
      thread_id: "t-wait-d",
      seq: "q-seq-d",
      card: { kind: "question", question: "q1-d" },
    });
    const question: QuestionView = {
      question: "q1-d",
      answer: null,
      message: "q-msg-d",
      run: "r-wait-d",
      chat: "g1",
      bot: "b1",
      acting: "u1",
      step: 1,
      index: 0,
      call: "ask",
      input: { text: "Ship the desktop row?", options: ["Yes", "No"] },
      decision: null,
      expired: false,
      expires_at: null,
      closed: false,
      seq: "2",
    };
    const onOpenThread = vi.fn();
    const view = renderTimeline({
      group,
      questions: { "q1-d": question },
      messages: [root, questionMessage],
      onOpenThread,
      attentionEntries: [
        {
          kind: "question",
          question: { ...question, direct: true, can_answer: true, waiting_on: "u1" },
          conversation: group,
          conversationId: "g1",
          bot: "b1",
          botName: "Scout",
          detail: "Question for you",
          waitingOn: "u1",
        },
      ],
    });
    const row = await waitFor(() =>
      element<HTMLButtonElement>(
        view.container,
        'article[data-message="t-wait-d"] button[data-thread-state="waiting"]',
      ),
    );
    expect(row.textContent).toContain("Ship the desktop row?");
    expect(row.textContent).not.toContain("replies");
    expect(row.textContent).not.toContain("·");
    expect(within(row).getByText("Ship the desktop row?").textContent).toBe(
      "Ship the desktop row?",
    );
    expect(
      [...row.querySelectorAll("span[aria-hidden='true']")].some((span) =>
        span.getAttribute("class")?.includes("group-thread-root__dot--waiting"),
      ),
    ).toBe(true);
    expect(row.querySelector('use[href="/sprite.svg#i-arrow-right"]')).toBeTruthy();
    expect(row.querySelector('use[href="/sprite.svg#i-chevron-right"]')).toBeNull();
    expect(row.classList.contains("is-waiting")).toBe(false);
    expect(row.getAttribute("aria-label")).toContain("Ship the desktop row?");
    expect(row.getAttribute("aria-label")).toContain("Open Thread: Waiting root");
    flush(() => fireEvent.click(row));
    expect(onOpenThread).toHaveBeenCalledWith("t-wait-d");
  });

  it("prints zero-reply View Thread and summary-less Failed once on desktop", async () => {
    stubMatchMedia({ width: 1200 });
    const working = userMessage("t-work0-d", "Start investigating", {
      chat: "g1",
      seq: "t-work0-d",
    });
    const failed = userMessage("t-failed0-d", "Broken topic", {
      chat: "g1",
      seq: "t-failed0-d",
    });
    const view = renderTimeline({
      group,
      messages: [working, failed],
      threadSummaries: [
        threadSummary("t-work0-d", { replies: 0, status: "working", latest: false }),
      ],
      tasks: [
        {
          task: "tk0",
          group: "g1",
          root_message: "t-failed0-d",
          thread: "t-failed0-d",
          title: "Broken task",
          owner: "u1",
          assignee: "b1",
          tags: [],
          needs: [],
          state: "failed",
          active_run: null,
          claimed_by: null,
          created: "2026-01-01T09:00:02.000Z",
          changed_seq: "2",
        },
      ],
    });
    const workRow = await waitFor(() =>
      element<HTMLButtonElement>(
        view.container,
        'article[data-message="t-work0-d"] button[data-thread-state="running"]',
      ),
    );
    expect(within(workRow).queryByText("Working")).toBeNull();
    expect(within(workRow).queryByText(/×/)).toBeNull();
    expect(workRow.textContent).toContain("View Thread");
    expect(workRow.textContent).not.toContain("Draft");
    expect(workRow.textContent).not.toContain("replies");
    expect(workRow.textContent.match(/View Thread/g)).toHaveLength(1);
    expect(workRow.getAttribute("aria-label")?.match(/View Thread/g)).toHaveLength(1);
    expect(workRow.getAttribute("aria-label")).not.toContain("Working");
    const failedRow = element<HTMLButtonElement>(
      view.container,
      'article[data-message="t-failed0-d"] button[data-thread-state="failed"]',
    );
    expect(within(failedRow).getByText("Failed")).toBeTruthy();
    expect(failedRow.textContent).not.toContain("replies");
    expect(failedRow.textContent).not.toContain("·");
    expect(failedRow.textContent.match(/Failed/g)).toHaveLength(1);
    expect(failedRow.getAttribute("aria-label")?.match(/Failed/g)).toHaveLength(1);
  });

  it("labels a zero-reply failed desktop topic once without Draft", async () => {
    stubMatchMedia({ width: 1200 });
    const root = userMessage("t-fail0-d", "No reply yet", {
      chat: "g1",
      seq: "t-fail0-d",
    });
    const view = renderTimeline({
      group,
      messages: [root],
      threadSummaries: [
        threadSummary("t-fail0-d", { replies: 0, status: "failed", latest: false }),
      ],
    });
    const row = await waitFor(() =>
      element<HTMLButtonElement>(
        view.container,
        'article[data-message="t-fail0-d"] button[data-thread-state="failed"]',
      ),
    );
    expect(row.textContent).toContain("Failed");
    expect(row.textContent).not.toContain("Draft");
    expect(row.textContent.match(/Failed/g)).toHaveLength(1);
    expect(row.getAttribute("aria-label")?.match(/Failed/g)).toHaveLength(1);
    expect(row.getAttribute("aria-label")).not.toContain("Draft");
  });

  it("labels a zero-reply failed phone topic once in its accessible name", async () => {
    stubMatchMedia({ width: 390 });
    const root = userMessage("t-fail0-p", "No reply yet", {
      chat: "g1",
      seq: "t-fail0-p",
    });
    const view = renderTimeline({
      group,
      messages: [root],
      threadSummaries: [
        threadSummary("t-fail0-p", { replies: 0, status: "failed", latest: false }),
      ],
    });
    const row = await waitFor(() =>
      element<HTMLButtonElement>(
        view.container,
        'article[data-message="t-fail0-p"] button[data-thread-state="failed"]',
      ),
    );
    expect(row.textContent).toContain("Failed");
    expect(row.textContent.match(/Failed/g)).toHaveLength(1);
    expect(row.getAttribute("aria-label")?.match(/Failed/g)).toHaveLength(1);
    expect(row.getAttribute("aria-label")).not.toContain("Draft");
    expect(row.textContent).not.toContain("Draft");
  });

  it("keeps Failed and the reply count on a failed phone topic with replies", async () => {
    stubMatchMedia({ width: 390 });
    const root = userMessage("t-fail2-p", "Has replies", {
      chat: "g1",
      seq: "t-fail2-p",
    });
    const view = renderTimeline({
      group,
      messages: [root],
      threadSummaries: [threadSummary("t-fail2-p", { replies: 2, status: "failed" })],
    });
    const row = await waitFor(() =>
      element<HTMLButtonElement>(
        view.container,
        'article[data-message="t-fail2-p"] button[data-thread-state="failed"]',
      ),
    );
    expect(row.textContent).toContain("Failed");
    expect(row.textContent).toContain("2 replies");
    expect(row.getAttribute("aria-label")).toContain("Failed");
    expect(row.getAttribute("aria-label")).toContain("2 replies");
  });

  it("folds Point-and-Chat screen context in user bubbles, copies clean user text, and guards bubble menus", async () => {
    const clipboard = stubClipboard();
    const withBody = userMessage(
      "m-ctx-body",
      [
        "[Screen context: Chrome — Grading — Q15]",
        "URL: https://grading.test/q15",
        "Student wrote F = ma",
        "",
        "Check steps 2 and 3",
      ].join("\n"),
    );
    const contextOnly = userMessage(
      "m-ctx-only",
      ["[Screen context: Preview — Exam #12]", "Formula snippet"].join("\n"),
    );

    const view = renderTimeline({
      messages: [withBody, contextOnly],
    });

    // Folded by default: accessible toggle name is the visible summary label, details are hidden.
    const toggle = await view.findByRole("button", { name: "Chrome — Grading — Q15" });
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(view.queryByText("https://grading.test/q15")).toBeNull();
    expect(view.getByText("Check steps 2 and 3")).toBeTruthy();

    // Expanding reveals URL and text preview.
    flush(() => fireEvent.click(toggle));
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(await view.findByText("https://grading.test/q15")).toBeTruthy();
    expect(view.getByText("Student wrote F = ma")).toBeTruthy();

    // Context-only message renders its toggle without an empty body paragraph.
    const onlyToggle = view.getByRole("button", { name: "Preview — Exam #12" });
    expect(onlyToggle.closest("article")?.querySelector("p")).toBeNull();

    // Copy action copies only the clean user question when a body is present.
    const firstArticle = toggle.closest("article") as HTMLElement;
    const copyBtn = within(firstArticle).getByRole("button", { name: "Copy message" });
    flush(() => fireEvent.click(copyBtn));
    await waitFor(() => expect(clipboard.writeText).toHaveBeenCalledWith("Check steps 2 and 3"));

    // Right-clicking the screen-context toggle in a Group stream must not open the bubble menu.
    cleanup();
    const groupView = renderTimeline({
      group,
      messages: [
        userMessage(
          "m-group-ctx",
          ["[Screen context: Chrome — Exam #14]", "", "Check this step"].join("\n"),
          { chat: "g1", seq: "m-group-ctx" },
        ),
      ],
    });
    const groupToggle = await groupView.findByRole("button", { name: "Chrome — Exam #14" });
    fireEvent.contextMenu(groupToggle);
    expect(groupView.queryByRole("menu")).toBeNull();
  });

  it("escapes BiDi override and control characters in rendered screen-context metadata", async () => {
    const spoofed = userMessage(
      "m-ctx-bidi",
      [
        "[Screen context: Chrome — \u202efdp.exe]",
        "URL: https://example.test/\u202ealert",
        "Preview\u202e\u0007text",
        "",
        "Is this safe?",
      ].join("\n"),
    );

    const view = renderTimeline({ messages: [spoofed] });

    const toggle = await view.findByRole("button", {
      name: "Chrome — \\u{202e}fdp.exe",
    });
    expect(toggle.textContent).not.toContain("\u202e");

    flush(() => fireEvent.click(toggle));
    expect(await view.findByText("https://example.test/\\u{202e}alert")).toBeTruthy();
    expect(view.getByText("Preview\\u{202e}\\u{7}text")).toBeTruthy();
    expect(view.container.textContent).not.toContain("\u202e");
    expect(view.container.textContent).not.toContain("\u0007");
  });
});

describe("Group main-stream approval Thread attribution", () => {
  function groupApproval(overrides: Partial<Approval> = {}): Approval {
    return {
      approval: "a1",
      run: "r1",
      bot: "b1",
      chat: "g1",
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "shell: npm test",
      reason: "rule",
      rule: null,
      ...overrides,
    };
  }

  function threadSummary(id: string, preview: string): ThreadSummary {
    return {
      thread: {
        id,
        chat: "g1",
        author: { kind: "user", id: "u1" },
        preview,
        created: "2026-01-01T09:00:00.000Z",
        created_seq: id,
        reply_count: 1,
        participants: [{ kind: "user", id: "u1" }],
        last_activity: "2026-01-01T09:00:00.000Z",
        last_activity_seq: id,
      },
      status: "idle",
    };
  }

  it("names a bound Task on the Group stream card and opens that Thread focused", async () => {
    const onOpenThread = vi.fn();
    const card = groupApproval({ approval: "a-thread", thread: "t1" });
    const view = renderTimeline({
      group,
      messages: [],
      groupApprovals: [card],
      tasks: [threadTask("t1", "Ship launch")],
      threadSummaries: [threadSummary("t1", "Kickoff notes")],
      onOpenThread,
    });
    const link = await waitFor(() =>
      view.getByRole("button", { name: "Open source Thread: Ship launch" }),
    );
    expect(link.textContent).toBe("From Thread: Ship launch");
    expect(link.getAttribute("title")).toBeNull();
    flush(() => fireEvent.click(link));
    expect(onOpenThread).toHaveBeenCalledWith("t1", false, {
      id: "a-thread",
      kind: "approval",
    });
  });

  it("falls back to the Thread summary preview and then the fallback copy", async () => {
    const summaryView = renderTimeline({
      group,
      messages: [],
      groupApprovals: [groupApproval({ thread: "t1" })],
      threadSummaries: [threadSummary("t1", "**Kickoff** notes")],
      onOpenThread: vi.fn(),
    });
    expect(
      (
        await waitFor(() =>
          summaryView.getByRole("button", { name: "Open source Thread: Kickoff notes" }),
        )
      ).textContent,
    ).toBe("From Thread: Kickoff notes");
    summaryView.unmount();

    const fallback = renderTimeline({
      group,
      messages: [],
      groupApprovals: [groupApproval({ thread: "t-archived" })],
      onOpenThread: vi.fn(),
    });
    expect(
      (
        await waitFor(() =>
          fallback.getByRole("button", { name: "Open source Thread: From its Thread" }),
        )
      ).textContent,
    ).toBe("From its Thread");
  });

  it("updates the source row when the stack moves to a card from another Thread", async () => {
    const view = renderTimeline({
      group,
      messages: [],
      groupApprovals: [
        groupApproval({ approval: "a1", thread: "t1" }),
        groupApproval({ approval: "a2", thread: "t2", run: "r2", action: "act2" }),
      ],
      tasks: [threadTask("t1", "Ship launch")],
      threadSummaries: [threadSummary("t2", "Beta notes")],
      onOpenThread: vi.fn(),
    });
    expect(
      (await waitFor(() => view.getByRole("button", { name: "Open source Thread: Ship launch" })))
        .textContent,
    ).toBe("From Thread: Ship launch");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Next approval" })));
    expect(
      (await waitFor(() => view.getByRole("button", { name: "Open source Thread: Beta notes" })))
        .textContent,
    ).toBe("From Thread: Beta notes");
  });

  it("draws no source row in a one-to-one Chat or inside a Thread", () => {
    const single = renderTimeline({
      messages: [],
      approvals: [groupApproval({ chat: "h1", thread: "t1" })],
      onOpenThread: vi.fn(),
    });
    expect(single.container.querySelector('[data-approval="a1"]')).toBeTruthy();
    expect(single.queryByRole("button", { name: /^Open source Thread:/ })).toBeNull();
    single.unmount();

    const insideThread = renderTimeline({
      group,
      messages: [],
      thread: "t1",
      groupApprovals: [groupApproval({ thread: "t1" })],
      threadSummaries: [threadSummary("t1", "Kickoff notes")],
      onOpenThread: vi.fn(),
    });
    expect(insideThread.container.querySelector('[data-approval="a1"]')).toBeTruthy();
    expect(insideThread.queryByRole("button", { name: /^Open source Thread:/ })).toBeNull();
  });

  it("withholds Allow all across different or unresolved Threads, and keeps it for one Thread", async () => {
    const cross = renderTimeline({
      group,
      messages: [],
      groupApprovals: [
        groupApproval({ approval: "a1", thread: "t1" }),
        groupApproval({ approval: "a2", thread: "t2", run: "r2", action: "act2" }),
      ],
    });
    await waitFor(() => expect(cross.getByRole("button", { name: "Next approval" })).toBeTruthy());
    expect(cross.queryByRole("button", { name: "Allow all" })).toBeNull();
    cross.unmount();

    const unresolved = renderTimeline({
      group,
      messages: [],
      groupApprovals: [
        groupApproval({ approval: "a1", thread: "t1" }),
        groupApproval({ approval: "a2", run: "r-unmapped", action: "act2" }),
      ],
    });
    await waitFor(() =>
      expect(unresolved.getByRole("button", { name: "Next approval" })).toBeTruthy(),
    );
    expect(unresolved.queryByRole("button", { name: "Allow all" })).toBeNull();
    unresolved.unmount();

    const same = renderTimeline({
      group,
      messages: [],
      groupApprovals: [
        groupApproval({ approval: "a1", thread: "t1" }),
        groupApproval({ approval: "a2", thread: "t1", run: "r2", action: "act2" }),
      ],
    });
    await waitFor(() => expect(same.getByRole("button", { name: "Allow all" })).toBeTruthy());
    same.unmount();

    const insideThread = renderTimeline({
      group,
      messages: [],
      thread: "t1",
      groupApprovals: [
        groupApproval({ approval: "a1", thread: "t1" }),
        groupApproval({ approval: "a2", thread: "t1", run: "r2", action: "act2" }),
      ],
    });
    await waitFor(() =>
      expect(insideThread.getByRole("button", { name: "Allow all" })).toBeTruthy(),
    );
  });

  it("hides a background-only work row while the connection is uncertain", () => {
    const background = [
      { subagent: "s1", title: "Research", status: "running" as const, run: "sub1" },
    ];
    const visible = renderTimeline({ messages: [], background, connectionUncertain: false });
    expect(visible.container.textContent).toContain(t("chat.work.ongoing"));
    visible.unmount();

    const uncertain = renderTimeline({ messages: [], background, connectionUncertain: true });
    expect(uncertain.container.textContent).not.toContain(t("chat.work.ongoing"));
  });

  it("keeps Allow all for background approvals that share one Thread summary", async () => {
    const approvals = [
      groupApproval({ approval: "a1", run: "r-bg1" }),
      groupApproval({ approval: "a2", run: "r-bg2", action: "act2" }),
    ];
    const same = renderTimeline({
      group,
      messages: [],
      groupApprovals: approvals,
      threadSummaries: [
        {
          ...threadSummary("t1", "Kickoff notes"),
          background: [
            { subagent: "s1", title: "Research", status: "running", run: "r-bg1" },
            { subagent: "s2", title: "Tests", status: "running", run: "r-bg2" },
          ],
        },
      ],
    });
    await waitFor(() => expect(same.getByRole("button", { name: "Allow all" })).toBeTruthy());
    same.unmount();

    const unresolved = renderTimeline({
      group,
      messages: [],
      groupApprovals: approvals,
    });
    await waitFor(() =>
      expect(unresolved.getByRole("button", { name: "Next approval" })).toBeTruthy(),
    );
    expect(unresolved.queryByRole("button", { name: "Allow all" })).toBeNull();
    unresolved.unmount();

    const cross = renderTimeline({
      group,
      messages: [],
      groupApprovals: approvals,
      threadSummaries: [
        {
          ...threadSummary("t1", "Kickoff notes"),
          background: [{ subagent: "s1", title: "Research", status: "running", run: "r-bg1" }],
        },
        {
          ...threadSummary("t2", "Beta notes"),
          background: [{ subagent: "s2", title: "Tests", status: "running", run: "r-bg2" }],
        },
      ],
    });
    await waitFor(() => expect(cross.getByRole("button", { name: "Next approval" })).toBeTruthy());
    expect(cross.queryByRole("button", { name: "Allow all" })).toBeNull();
  });
});

describe("soft summons and human mentions in Message rows", () => {
  const summon = (overrides: Partial<SummonAttentionItem> = {}): SummonAttentionItem => ({
    summon: "s1",
    message: "m1",
    conversation: "h1",
    conversation_kind: "chat",
    thread: null,
    bot: "b1",
    run: "r1",
    kind: "decision",
    reason: "Pick a rollout",
    users: [],
    tasks: [],
    waiting_on: "u1",
    created_at: "2026-01-01T09:00:00.000Z",
    seq: "1",
    ...overrides,
  });

  it("renders a soft summon as a neutral bubble with one header and dismisses it", async () => {
    const calls: { name: string; args: unknown }[] = [];
    const commands = commandsOf({
      command: async (name, args) => {
        calls.push({ name, args });
        return { dismissed: "s1" };
      },
    });
    const onSummonDismissed = vi.fn();
    const onRefreshAttention = vi.fn();
    const view = renderTimeline({
      messages: [botMessage("m1", "Choose the rollout")],
      attentionSummons: [summon()],
      commands,
      onSummonDismissed,
      onRefreshAttention,
    });
    const article = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>('[data-wait-card="summon:s1"]');
      if (!found) throw new Error("no summon article");
      return found;
    });
    expect(article.querySelector("[data-summon-head]")).toBeTruthy();
    expect(article.querySelector("[data-summon-bar]")).toBeTruthy();
    expect(article.textContent).toContain("@you · Decision");
    const dismiss = view.getByRole("button", { name: "Mark as handled" });
    expect(dismiss.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-check");
    flush(() => fireEvent.click(dismiss));
    await waitFor(() => expect(calls).toHaveLength(1));
    expect(calls[0]).toEqual({ name: "summon_dismiss", args: { summon: "s1" } });
    expect(onSummonDismissed).toHaveBeenCalledWith("m1");
    expect(onRefreshAttention).toHaveBeenCalledTimes(1);
  });

  it("shows Handled after a dismissal only until a later user reply", async () => {
    const handled = renderTimeline({
      messages: [botMessage("m1", "Choose the rollout")],
      attentionSummons: [],
      handledSummons: { m1: true },
    });
    const mark = await waitFor(() => {
      const found = handled.container.querySelector<HTMLElement>("[data-summon-handled]");
      if (!found) throw new Error("no handled mark");
      return found;
    });
    expect(mark.textContent).toContain("Handled");
    expect(handled.container.querySelector("[data-summon-head]")).toBeNull();
    expect(handled.container.querySelector("[data-summon-bar]")).toBeNull();
    expect(handled.container.querySelector("[data-wait-card]")).toBeNull();
    expect(handled.container.querySelector('[class*="chat__bubble--summon"]')).toBeNull();
    expect(handled.queryByRole("button", { name: "Mark as handled" })).toBeNull();

    const replied = renderTimeline({
      messages: [botMessage("m1", "Choose the rollout"), userMessage("m2", "Ship it")],
      attentionSummons: [],
      handledSummons: { m1: true },
    });
    await waitFor(() =>
      expect(replied.container.querySelector('[data-message="m2"]')).toBeTruthy(),
    );
    expect(replied.container.querySelector("[data-summon-handled]")).toBeNull();
    expect(replied.container.querySelector("[data-summon-head]")).toBeNull();
    expect(replied.container.querySelector("[data-summon-bar]")).toBeNull();
    expect(replied.container.querySelector("[data-wait-card]")).toBeNull();
    expect(replied.container.querySelector('[class*="chat__bubble--summon"]')).toBeNull();
  });

  it("breaks a same-Bot short run at an active or handled soft summon", async () => {
    const messages = [
      botMessage("m1", "First short line", {
        chat: "g1",
        seq: "1",
        at: "2026-01-01T09:00:00.000Z",
      }),
      botMessage("m2", "Second short line", {
        chat: "g1",
        seq: "2",
        at: "2026-01-01T09:00:10.000Z",
      }),
    ];
    const continued = (container: HTMLElement, id: string) =>
      container
        .querySelector<HTMLElement>(`article[data-message="${id}"]`)
        ?.parentElement?.classList.contains("chat-row--continued") === true;
    const showsByline = (container: HTMLElement, id: string) => {
      const article = container.querySelector<HTMLElement>(`article[data-message="${id}"]`);
      return (
        article !== null &&
        within(article).queryByText("Scout", { selector: "span[aria-hidden='true']" }) !== null
      );
    };

    const active = renderTimeline({
      group,
      messages,
      attentionSummons: [
        summon({ message: "m2", conversation: "g1", conversation_kind: "group", thread: null }),
      ],
    });
    await waitFor(() =>
      expect(active.container.querySelectorAll("article[data-message]")).toHaveLength(2),
    );
    expect(continued(active.container, "m2")).toBe(false);
    expect(showsByline(active.container, "m2")).toBe(true);
    active.unmount();

    const handled = renderTimeline({
      group,
      messages,
      handledSummons: { m2: true },
    });
    await waitFor(() =>
      expect(handled.container.querySelectorAll("article[data-message]")).toHaveLength(2),
    );
    expect(continued(handled.container, "m2")).toBe(false);
    expect(showsByline(handled.container, "m2")).toBe(true);
  });

  it("rolls back a refused summon dismissal and keeps the error until the summon clears", async () => {
    const onSummonDismissed = vi.fn();
    const onRefreshAttention = vi.fn();
    const commands = commandsOf({
      command: async (name) => {
        if (name === "summon_dismiss") throw "refused";
        return { dismissed: "s1" };
      },
    });
    const view = renderTimeline({
      messages: [botMessage("m1", "Choose the rollout")],
      attentionSummons: [summon()],
      commands,
      onSummonDismissed,
      onRefreshAttention,
    });
    const dismiss = await waitFor(() => view.getByRole("button", { name: "Mark as handled" }));
    flush(() => fireEvent.click(dismiss));
    await waitFor(() =>
      expect(view.container.querySelector('[role="alert"]')?.textContent).toBe("refused"),
    );
    expect(view.container.querySelector("[data-wait-card='summon:s1']")).toBeTruthy();
    expect(view.container.querySelector("[data-summon-bar]")).toBeTruthy();
    expect(dismiss.hasAttribute("disabled")).toBe(false);
    expect(onSummonDismissed).not.toHaveBeenCalled();
    expect(onRefreshAttention).not.toHaveBeenCalled();
  });

  it("uses the phone Got it label for a soft summon on a narrow viewport", async () => {
    stubMatchMedia({ width: 390 });
    const view = renderTimeline({
      messages: [botMessage("m1", "Choose the rollout")],
      attentionSummons: [summon()],
      mobile: true,
    });
    const dismiss = await waitFor(() => view.getByRole("button", { name: "Got it" }));
    expect(dismiss.textContent).toBe("Got it");
    expect(dismiss.querySelector("use")).toBeNull();
  });

  it("renders a verified human mention as a neutral chip inside a Group message", async () => {
    const view = renderTimeline({
      group,
      messages: [userMessage("u1", "Hi @Ada, please review", { mentions: ["u1"] })],
    });
    const chip = await waitFor(() => {
      const found = view.container.querySelector('[data-mention-kind="user"]');
      if (!found) throw new Error("no human mention chip");
      return found;
    });
    expect(chip.textContent).toBe("@Ada");
  });
});

describe("One-to-one reading actions, long press, and the Sheet", () => {
  const summary = {
    run: "r1",
    action_count: 2,
    has_details: true,
  } as unknown as RunSummary;

  function voiceTimeline(
    overrides: Omit<Partial<TimelineOptions>, "messages"> & {
      messages: Message[];
      phone?: boolean;
    },
  ) {
    stubMatchMedia({ width: overrides.phone ? 390 : 1200 });
    const { phone: _phone, ...rest } = overrides;
    return renderTimeline({
      commands: commandsWith(true),
      ...rest,
    });
  }

  it("desktop keeps the action anchor beside the last block and out of the bubble row", async () => {
    const view = voiceTimeline({
      messages: [
        botMessage("m1", "The tower and its reflection stay on the right.", {
          chat: "h1",
          run: "r1",
          run_summary: summary,
        }),
      ],
      onQuoteSelection: vi.fn(),
      onOpenRun: vi.fn(),
    });
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="m1"]')).toBeTruthy(),
    );
    const bubbleEl = bubble(view.container, "m1");
    const article = bubbleEl.closest("article")!;
    const copy = within(article).getByRole("button", { name: "Copy message" });
    const footer = copy.parentElement!.parentElement!;
    const last = footer.parentElement!;
    expect(last.contains(footer)).toBe(true);
    expect(hasAncestorClass(footer, "chat__bubble-row")).toBe(false);
    expect(last.contains(bubbleEl)).toBe(true);
    expect(within(article).queryByRole("button", { name: "Read aloud" })).toBeNull();
    expect(within(article).queryByRole("button", { name: /View process/ })).toBeNull();

    const menu = within(article).getByRole("button", { name: "Message actions" });
    flush(() => fireEvent.click(menu));
    await waitFor(() => expect(allMenuItems().length).toBeGreaterThan(0));
    expect(allMenuLabels()).toEqual([
      "Read aloud",
      "Quote message",
      "Copy Markdown",
      "View process · 2 actions",
    ]);
    expect(screenRole("menuitem", "View process · 2 actions").getAttribute("aria-haspopup")).toBe(
      "dialog",
    );
    flush(() => fireEvent.click(screenRole("menuitem", "Read aloud")));
    await waitFor(() =>
      expect(
        view.container.querySelector("[data-speech-state]")?.getAttribute("data-speech-state"),
      ).toBe("loading"),
    );
  });

  it("narrow columns keep only the menu trigger and put Copy at the front of the menu", async () => {
    let resizeCallback: ResizeObserverCallback | undefined;
    const original = globalThis.ResizeObserver;
    class TestResizeObserver {
      constructor(callback: ResizeObserverCallback) {
        resizeCallback = callback;
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    }
    vi.stubGlobal("ResizeObserver", TestResizeObserver);
    try {
      const view = voiceTimeline({
        messages: [
          botMessage("m1", "A narrow split column keeps the reading measure.", {
            chat: "h1",
          }),
        ],
      });
      await waitFor(() =>
        expect(view.container.querySelector('article[data-message="m1"]')).toBeTruthy(),
      );
      await waitFor(() => expect(resizeCallback).toBeTruthy());
      const article = element<HTMLElement>(view.container, 'article[data-message="m1"]');
      flush(() =>
        resizeCallback?.(
          [
            {
              contentRect: { width: 520 } as DOMRectReadOnly,
              target: article.parentElement!.parentElement!,
            } as unknown as ResizeObserverEntry,
          ],
          {} as ResizeObserver,
        ),
      );
      await waitFor(() =>
        expect(view.container.querySelector("[data-narrow]")?.getAttribute("data-narrow")).toBe(
          "true",
        ),
      );
      expect(within(article).queryByRole("button", { name: "Copy message" })).toBeNull();
      const menu = within(article).getByRole("button", { name: "Message actions" });
      flush(() => fireEvent.click(menu));
      await waitFor(() => expect(allMenuItems().length).toBeGreaterThan(0));
      expect(allMenuLabels()[0]).toBe("Copy message");
    } finally {
      vi.unstubAllGlobals();
      if (original) vi.stubGlobal("ResizeObserver", original);
      else vi.unstubAllGlobals();
    }
  });

  it("phone resting state hides tools, ignores body taps, and exposes one native trigger per message", async () => {
    const onQuote = vi.fn();
    const onOpenRun = vi.fn();
    const view = voiceTimeline({
      phone: true,
      messages: [
        botMessage("m1", "The tower and its reflection stay on the right.", {
          chat: "h1",
          run: "r1",
          run_summary: summary,
        }),
        userMessage("u1", "Mine to keep", { chat: "h1" }),
      ],
      onQuoteSelection: onQuote,
      onOpenRun,
    });
    await waitFor(() =>
      expect(view.container.querySelectorAll("article[data-message]")).toHaveLength(2),
    );
    expect(view.container.querySelector("[data-speech-state]")).toBeNull();
    expect(view.container.querySelector("[data-state]")).toBeNull();
    expect(view.container.querySelector("[data-selection-bar]")).toBeNull();
    flush(() => fireEvent.click(bubble(view.container, "m1")));
    expect(view.container.querySelector("[data-quote-take]")).toBeNull();
    expect(document.getSelection()?.isCollapsed ?? true).toBe(true);

    const triggers = [
      ...view.container.querySelectorAll<HTMLElement>("button[aria-haspopup='menu']"),
    ].filter((button) => /message actions:/i.test(button.getAttribute("aria-label") ?? ""));
    expect(triggers).toHaveLength(2);
    for (const button of triggers) {
      expect(button.tagName).toBe("BUTTON");
      expect(button.getAttribute("aria-haspopup")).toBe("menu");
      expect(button.getAttribute("aria-expanded")).toBe("false");
      expect(button.getAttribute("aria-label")).toBeTruthy();
    }
    expect(triggers[0]?.getAttribute("aria-label")).toContain("Scout");
    expect(triggers[0]?.getAttribute("aria-label")).toContain("The tower and its reflection");
    expect(triggers[1]?.getAttribute("aria-label")).toContain("You");
    expect(triggers[1]?.getAttribute("aria-label")).toContain("Mine to keep");
    const article = element<HTMLElement>(view.container, 'article[data-message="m1"]');
    const paragraphEl = element<HTMLElement>(article, "p");
    expect(
      triggers[0]!.compareDocumentPosition(paragraphEl) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    flush(() => fireEvent.click(paragraphEl));
    expect(menuFor("m1")).toBeNull();

    // The accessible trigger opens the rich touch Sheet for the same message.
    flush(() => fireEvent.click(triggers[0]!));
    const sheet = await waitFor(() => {
      const found = menuFor("m1");
      if (!found) throw new Error("no Sheet from the trigger");
      return found;
    });
    expect(sheet.classList.contains("message-sheet--dm")).toBe(true);
    expect(triggers[0]?.getAttribute("aria-expanded")).toBe("true");
    const meta = sheet.querySelector("b");
    expect(meta?.textContent).toBe("Scout");
    expect(meta?.parentElement?.nextElementSibling?.textContent).toContain(
      "The tower and its reflection",
    );
    expect(allMenuLabels()).toEqual([
      "Copy",
      "Quote",
      "Read aloud",
      "Select text",
      "More actions",
      "Cancel",
    ]);
    await waitFor(() => expect(document.activeElement?.getAttribute("role")).toBe("menuitem"));
    expect(closeShortcutLayer()).toBe(true);
    await waitFor(() => expect(menuFor("m1")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(triggers[0]));

    // An own message's Sheet has Copy and Quote only, with no More page.
    flush(() => fireEvent.click(triggers[1]!));
    const ownSheet = await waitFor(() => {
      const found = menuFor("u1");
      if (!found) throw new Error("no own Sheet");
      return found;
    });
    expect(ownSheet.querySelector("b")?.textContent).toBe("You");
    expect(allMenuLabels()).toEqual(["Copy", "Quote", "Select text", "Cancel"]);
    expect(ownSheet.querySelector('[data-message-menu-submenu="more"]')).toBeNull();
    expect(closeShortcutLayer()).toBe(true);
    await waitFor(() => expect(menuFor("u1")).toBeNull());
  });

  it("opens the Sheet's secondary page, keeps Tab inside it, and steps Esc back before closing", async () => {
    const writeText = stubClipboard().writeText;
    const onOpenRun = vi.fn();
    const view = voiceTimeline({
      phone: true,
      messages: [
        botMessage("m1", "Intro paragraph.\n\n```ts\nconst x = 1;\n```\n\nTail paragraph.", {
          chat: "h1",
          run: "r1",
          run_summary: summary,
        }),
      ],
      onQuoteSelection: vi.fn(),
      onOpenRun,
    });
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="m1"]')).toBeTruthy(),
    );
    const article = element<HTMLElement>(view.container, 'article[data-message="m1"]');
    const trigger = within(article).getByRole("button", { name: /message actions:/i });
    flush(() => fireEvent.click(trigger));
    const panel = await waitFor(() => {
      const found = menuFor("m1");
      if (!found) throw new Error("no Sheet");
      return found;
    });
    await waitFor(() => expect(document.activeElement?.getAttribute("role")).toBe("menuitem"));

    // Tab moves inside the Sheet instead of closing it.
    const first = document.activeElement as HTMLElement;
    flush(() => fireEvent.keyDown(first, { key: "Tab" }));
    expect(menuFor("m1")).toBeTruthy();
    expect(document.activeElement).not.toBe(first);
    flush(() =>
      fireEvent.keyDown(document.activeElement as HTMLElement, { key: "Tab", shiftKey: true }),
    );
    expect(document.activeElement).toBe(first);
    expect(menuFor("m1")).toBeTruthy();

    const more = panel.querySelector<HTMLButtonElement>('[data-message-menu-submenu="more"]')!;
    flush(() => fireEvent.click(more));
    await waitFor(() =>
      expect(menuFor("m1")?.getAttribute("aria-label")).toBe("More message actions"),
    );
    expect(panel.querySelectorAll("[data-message-menu-action]")).toHaveLength(3);
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-message-menu-action")).toBe("copyCode"),
    );

    // Escape on the secondary page returns to the main page and focuses More.
    flush(() => fireEvent.keyDown(panel, { key: "Escape" }));
    await waitFor(() => expect(menuFor("m1")?.getAttribute("aria-label")).toBe("Message actions"));
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-message-menu-submenu")).toBe("more"),
    );
    expect(menuFor("m1")).toBeTruthy();

    // The back row also returns to the main page.
    const refreshedMore = panel.querySelector<HTMLButtonElement>(
      '[data-message-menu-submenu="more"]',
    )!;
    flush(() => fireEvent.click(refreshedMore));
    await waitFor(() =>
      expect(menuFor("m1")?.getAttribute("aria-label")).toBe("More message actions"),
    );
    const back = panel.querySelector<HTMLButtonElement>('[data-message-menu-back="true"]')!;
    flush(() => fireEvent.click(back));
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-message-menu-submenu")).toBe("more"),
    );
    expect(menuFor("m1")).toBeTruthy();

    // Process opens the Run details and receives the original message trigger.
    flush(() =>
      fireEvent.click(
        panel.querySelector<HTMLButtonElement>('[data-message-menu-submenu="more"]')!,
      ),
    );
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-message-menu-action")).toBe("copyCode"),
    );
    const process = panel.querySelector<HTMLButtonElement>('[data-message-menu-action="process"]')!;
    flush(() => fireEvent.click(process));
    await waitFor(() => expect(menuFor("m1")).toBeNull());
    expect(onOpenRun).toHaveBeenCalledWith("r1", trigger);

    // Copy code from the secondary page writes the block's raw code.
    flush(() => fireEvent.click(trigger));
    const reopened = await waitFor(() => {
      const found = menuFor("m1");
      if (!found) throw new Error("no reopened Sheet");
      return found;
    });
    flush(() =>
      fireEvent.click(
        reopened.querySelector<HTMLButtonElement>('[data-message-menu-submenu="more"]')!,
      ),
    );
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-message-menu-action")).toBe("copyCode"),
    );
    flush(() =>
      fireEvent.click(
        reopened.querySelector<HTMLButtonElement>('[data-message-menu-action="copyCode"]')!,
      ),
    );
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("const x = 1;"));
  });

  it("long press opens the Sheet at 450ms without drift, and blocks the near release click", async () => {
    const writeText = stubClipboard().writeText;
    const view = voiceTimeline({
      phone: true,
      messages: [
        botMessage("m1", "Press and hold this paragraph.", {
          chat: "h1",
          run: "r1",
          run_summary: summary,
        }),
      ],
      onQuoteSelection: vi.fn(),
    });
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="m1"] p')).toBeTruthy(),
    );
    vi.useFakeTimers();
    const target = element<HTMLElement>(view.container, 'article[data-message="m1"] p');
    const bubbleEl = bubble(view.container, "m1");

    pointTouch(target, "pointerdown", { clientX: 30, clientY: 30 });
    expect(bubbleEl.hasAttribute("data-hold-lock")).toBe(true);
    expect(bubbleEl.hasAttribute("data-holding")).toBe(false);

    vi.advanceTimersByTime(179);
    flush();
    expect(bubbleEl.hasAttribute("data-holding")).toBe(false);
    vi.advanceTimersByTime(1);
    flush();
    expect(bubbleEl.hasAttribute("data-holding")).toBe(true);

    vi.advanceTimersByTime(269);
    flush();
    expect(menuFor("m1")).toBeNull();
    vi.advanceTimersByTime(1);
    flush();
    expect(menuFor("m1")).toBeTruthy();
    expect(menuFor("m1")?.classList.contains("message-sheet--dm")).toBe(true);
    expect(bubbleEl.hasAttribute("data-hold-lock")).toBe(false);
    expect(bubbleEl.hasAttribute("data-holding")).toBe(false);

    // Releasing on the quick Copy button is blocked for this touch.
    pointTouch(target, "pointerup", { clientX: 30, clientY: 30 });
    const quickCopy = menuFor("m1")!.querySelector<HTMLButtonElement>(
      '[data-message-menu-action="copy"]',
    )!;
    const blocked = clickAt(quickCopy, 30, 30);
    expect(blocked.defaultPrevented).toBe(true);
    expect(writeText).not.toHaveBeenCalled();
    expect(menuFor("m1")).toBeTruthy();

    // A fresh pointerdown releases the guard and the next click acts normally.
    pointTouch(quickCopy, "pointerdown", { pointerType: "mouse", clientX: 100, clientY: 200 });
    pointTouch(quickCopy, "pointerup", { pointerType: "mouse", clientX: 100, clientY: 200 });
    clickAt(quickCopy, 100, 200);
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("Press and hold this paragraph."));
  });

  it("cancels on a fast tap, drift over 8px, a second touch, scroll, and blocks mouse holds", async () => {
    const view = voiceTimeline({
      phone: true,
      messages: [botMessage("m1", "Press carefully here.", { chat: "h1" })],
    });
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="m1"] p')).toBeTruthy(),
    );
    vi.useFakeTimers();
    const target = element<HTMLElement>(view.container, 'article[data-message="m1"] p');
    const bubbleEl = bubble(view.container, "m1");

    // Fast tap.
    pointTouch(target, "pointerdown");
    vi.advanceTimersByTime(100);
    pointTouch(target, "pointerup");
    flush();
    expect(menuFor("m1")).toBeNull();

    // Drift exactly 8px still opens; >8px cancels even if it moves back.
    pointTouch(target, "pointerdown", { clientX: 20, clientY: 20 });
    pointTouch(target, "pointermove", { clientX: 28, clientY: 20 });
    vi.advanceTimersByTime(450);
    flush();
    expect(menuFor("m1")).toBeTruthy();
    vi.useRealTimers();
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(menuFor("m1")).toBeNull();
    vi.useFakeTimers();

    pointTouch(target, "pointerdown", { clientX: 20, clientY: 20 });
    pointTouch(target, "pointermove", { clientX: 29, clientY: 20 });
    expect(bubbleEl.hasAttribute("data-hold-lock")).toBe(false);
    pointTouch(target, "pointermove", { clientX: 20, clientY: 20 });
    vi.advanceTimersByTime(500);
    flush();
    expect(menuFor("m1")).toBeNull();

    // Second touch, scroll, and mouse holds never open.
    pointTouch(target, "pointerdown", { pointerId: 1 });
    pointTouch(target, "pointerdown", { pointerId: 2, isPrimary: false });
    vi.advanceTimersByTime(500);
    flush();
    expect(menuFor("m1")).toBeNull();

    pointTouch(target, "pointerdown", { pointerId: 1 });
    flush(() => document.dispatchEvent(new Event("scroll")));
    vi.advanceTimersByTime(500);
    flush();
    expect(menuFor("m1")).toBeNull();

    pointTouch(target, "pointerdown", { pointerType: "mouse" });
    vi.advanceTimersByTime(500);
    flush();
    expect(menuFor("m1")).toBeNull();
  });

  it("yields body touches on content, a selection, or a focused input", async () => {
    const view = voiceTimeline({
      phone: true,
      messages: [
        botMessage(
          "m1",
          "Read [docs](https://example.com) and `code`.\n\n| A | B |\n| - | - |\n| 1 | 2 |\n\n```ts\nconst x = 1;\n```",
          { chat: "h1" },
        ),
      ],
    });
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="m1"]')).toBeTruthy(),
    );
    vi.useFakeTimers();
    const bubbleEl = bubble(view.container, "m1");
    const targets = [
      bubbleEl.querySelector("a")!,
      bubbleEl.querySelector("code")!,
      bubbleEl.querySelector("pre")!,
      bubbleEl.querySelector("td")!,
    ];
    for (const target of targets) {
      pointTouch(target, "pointerdown");
      expect(bubbleEl.hasAttribute("data-hold-lock")).toBe(false);
      vi.advanceTimersByTime(500);
      flush();
      expect(menuFor("m1")).toBeNull();
      pointTouch(target, "pointerup");
    }

    const paragraph = bubbleEl.querySelector("p")!;
    const range = document.createRange();
    range.setStart(paragraph.firstChild!, 0);
    range.setEnd(paragraph.firstChild!, 4);
    const selection = window.getSelection();
    selection?.removeAllRanges();
    selection?.addRange(range);
    pointTouch(paragraph, "pointerdown");
    expect(bubbleEl.hasAttribute("data-hold-lock")).toBe(false);
    vi.advanceTimersByTime(500);
    flush();
    expect(menuFor("m1")).toBeNull();
    selection?.removeAllRanges();

    const input = document.createElement("input");
    document.body.append(input);
    input.focus();
    pointTouch(paragraph, "pointerdown");
    expect(bubbleEl.hasAttribute("data-hold-lock")).toBe(false);
    vi.advanceTimersByTime(500);
    flush();
    expect(menuFor("m1")).toBeNull();
    input.blur();
    input.remove();
  });

  it("anchors a pure-File Bot's process entry on the last File block and leaves no-action rows empty", async () => {
    const files = {
      f1: fileOf({
        id: "f1",
        chat: "h1",
        name: "proposal.pdf",
        media_type: "application/pdf",
        author: { kind: "bot", id: "b1" },
      }),
    };
    const onOpenRun = vi.fn();
    const view = voiceTimeline({
      phone: false,
      messages: [
        botMessage("m1", "", {
          chat: "h1",
          file: "f1",
          files: ["f1"],
          run: "r1",
          run_summary: summary,
        }),
        botMessage("m2", "", { chat: "h1", file: "f1", files: ["f1"] }),
      ],
      files,
      onOpenRun,
    });
    await waitFor(() =>
      expect(view.container.querySelectorAll("article[data-message]")).toHaveLength(2),
    );
    const withSummary = element<HTMLElement>(view.container, 'article[data-message="m1"]');
    const last = element<HTMLElement>(withSummary, "[data-dm-last-block='files']");
    expect(last.querySelector("[data-file]")).toBeTruthy();
    const menu = within(last).getByRole("button", { name: "Message actions" });
    expect(withSummary.querySelector("[data-quote-source]")).toBeNull();
    expect(within(withSummary).queryByRole("button", { name: "Copy message" })).toBeNull();
    flush(() => fireEvent.click(menu));
    await waitFor(() => expect(allMenuLabels()).toContain("View process · 2 actions"));
    expect(allMenuLabels()).toEqual(["View process · 2 actions"]);
    flush(() => fireEvent.click(screenRole("menuitem", "View process · 2 actions")));
    expect(onOpenRun).toHaveBeenCalledWith("r1", menu);

    const withoutDetails = element<HTMLElement>(view.container, 'article[data-message="m2"]');
    expect(withoutDetails.querySelector("[data-dm-last-block]")).toBeNull();
    expect(within(withoutDetails).queryByRole("button", { name: "Message actions" })).toBeNull();
    expect(withoutDetails.querySelector("[data-file]")).toBeTruthy();
  });

  it("gives a touch pure-File Bot one real trigger labeled with its file and omits triggers on own files", async () => {
    const files = {
      f1: fileOf({
        id: "f1",
        chat: "h1",
        name: "proposal.pdf",
        media_type: "application/pdf",
        author: { kind: "bot", id: "b1" },
      }),
    };
    const onOpenRun = vi.fn();
    const view = voiceTimeline({
      phone: true,
      messages: [
        botMessage("m1", "", {
          chat: "h1",
          file: "f1",
          files: ["f1"],
          run: "r1",
          run_summary: summary,
        }),
        botMessage("m2", "", { chat: "h1", file: "f1", files: ["f1"] }),
        userMessage("u1", "", { chat: "h1", file: "f1", files: ["f1"] }),
      ],
      files,
      onOpenRun,
    });
    await waitFor(() =>
      expect(view.container.querySelectorAll("article[data-message]")).toHaveLength(3),
    );
    const triggers = [
      ...view.container.querySelectorAll<HTMLButtonElement>(
        'button[aria-label*="message actions:"]',
      ),
    ];
    expect(triggers).toHaveLength(1);
    expect(triggers[0]?.getAttribute("aria-label")).toContain("Scout");
    expect(triggers[0]?.getAttribute("aria-label")).toContain("proposal.pdf");
    flush(() => fireEvent.click(triggers[0]!));
    const sheet = await waitFor(() => {
      const found = menuFor("m1");
      if (!found) throw new Error("no Sheet from pure-file trigger");
      return found;
    });
    expect(sheet.querySelector("[data-message-menu-cancel]")).toBeTruthy();
    expect(sheet.textContent).toContain("proposal.pdf");
    expect(sheet.querySelectorAll("[data-message-menu-action]")).toHaveLength(0);
    expect(within(sheet).getByRole("menuitem", { name: "More actions" })).toBeTruthy();
    expect(closeShortcutLayer()).toBe(true);
  });

  it("folds a pure-document continuation into the first sheet without a fake trigger or gap class", async () => {
    const files = {
      d1: fileOf({
        id: "d1",
        chat: "h1",
        name: "report-one.pdf",
        media_type: "application/pdf",
        author: { kind: "bot", id: "b1" },
      }),
      d2: fileOf({
        id: "d2",
        chat: "h1",
        name: "report-two.pdf",
        media_type: "application/pdf",
        author: { kind: "bot", id: "b1" },
      }),
    };
    const at = "2026-01-02T09:42:00.000Z";
    const view = voiceTimeline({
      phone: true,
      messages: [
        botMessage("m1", "", {
          chat: "h1",
          at,
          seq: "10",
          run: "r1",
          acting: "u1",
          file: "d1",
          files: ["d1"],
        }),
        botMessage("m2", "", {
          chat: "h1",
          at,
          seq: "11",
          run: "r1",
          acting: "u1",
          file: "d2",
          files: ["d2"],
        }),
      ],
      files,
    });
    await waitFor(() => expect(view.container.querySelector("[data-doc-group]")).toBeTruthy());
    expect(view.container.querySelectorAll("[data-doc-group] [data-file]")).toHaveLength(2);
    const secondArticle = element<HTMLElement>(view.container, 'article[data-message="m2"]');
    const secondRow = secondArticle.parentElement!;
    expect(secondRow.classList.contains("chat-row--doc-continuation")).toBe(true);
    expect(view.container.querySelectorAll('button[aria-label*="message actions:"]')).toHaveLength(
      0,
    );
    expect(view.container.querySelector("[data-dm-last-block]")).toBeNull();
    expect(within(secondArticle).queryByRole("button", { name: "Message actions" })).toBeNull();
  });

  it("places the single desktop action entry on the last Card when text precedes a delivered Card", async () => {
    const card = {
      kind: "page",
      file: null,
      result: null,
      csp: null,
      input: { page: "pg1", version: 1 },
    } as unknown as Card;
    const onOpenRun = vi.fn();
    const view = voiceTimeline({
      phone: false,
      messages: [
        botMessage("m1", "Text before the Card.", {
          chat: "h1",
          card,
          run: "r1",
          run_summary: summary,
        }),
      ],
      onOpenRun,
    });
    await waitFor(() => expect(view.container.querySelector("[data-page]")).toBeTruthy());
    const article = element<HTMLElement>(view.container, 'article[data-message="m1"]');
    expect(within(article).getAllByRole("button", { name: "Message actions" })).toHaveLength(1);
    const cardBlock = element<HTMLElement>(article, "[data-dm-last-block='card']");
    const menu = within(cardBlock).getByRole("button", { name: "Message actions" });
    expect(article.querySelectorAll("[data-dm-last-block]")).toHaveLength(1);
    flush(() => fireEvent.click(menu));
    await waitFor(() => expect(allMenuLabels()).toContain("View process · 2 actions"));
    flush(() => fireEvent.click(screenRole("menuitem", "View process · 2 actions")));
    expect(onOpenRun).toHaveBeenCalledWith("r1", menu);
  });

  it("tabs to the pure-File anchor, opens it by keyboard/Enter activation, and returns focus on Escape", async () => {
    const files = {
      f1: fileOf({
        id: "f1",
        chat: "h1",
        name: "proposal.pdf",
        media_type: "application/pdf",
        author: { kind: "bot", id: "b1" },
      }),
    };
    const onOpenRun = vi.fn();
    const view = voiceTimeline({
      phone: false,
      messages: [
        botMessage("m1", "", {
          chat: "h1",
          file: "f1",
          files: ["f1"],
          run: "r1",
          run_summary: summary,
        }),
      ],
      files,
      onOpenRun,
    });
    await waitFor(() =>
      expect(view.container.querySelector("[data-dm-last-block='files']")).toBeTruthy(),
    );
    const article = element<HTMLElement>(view.container, 'article[data-message="m1"]');
    const menu = within(article).getByRole("button", { name: "Message actions" });
    // Tab lands on the only focusable message action; the bubble row is gone.
    menu.focus();
    expect(document.activeElement).toBe(menu);
    // Enter/Space activation on a native button fires click.
    flush(() => fireEvent.click(menu));
    await waitFor(() =>
      expect(menuFor("m1") ?? document.querySelector("[role='menu']")).toBeTruthy(),
    );
    const item = allMenuItems()[0]!;
    await waitFor(() => expect(document.activeElement).toBe(item));
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(document.querySelector("[role='menu']")).toBeNull();
    expect(document.activeElement).toBe(menu);
  });

  it("keeps a single action entry on the last Card and returns focus to its menu trigger", async () => {
    const card = {
      kind: "page",
      file: null,
      result: null,
      csp: null,
      input: { page: "pg1", version: 1 },
    } as unknown as Card;
    const view = voiceTimeline({
      phone: false,
      messages: [
        botMessage("m1", "Text before the Card.", {
          chat: "h1",
          card,
          run: "r1",
          run_summary: summary,
        }),
      ],
      onOpenRun: vi.fn(),
    });
    await waitFor(() => expect(view.container.querySelector("[data-page]")).toBeTruthy());
    const article = element<HTMLElement>(view.container, 'article[data-message="m1"]');
    const menu = within(article).getByRole("button", { name: "Message actions" });
    menu.focus();
    flush(() => fireEvent.click(menu));
    await waitFor(() => expect(document.querySelector("[role='menu']")).toBeTruthy());
    const item = allMenuItems()[0]!;
    await waitFor(() => expect(document.activeElement).toBe(item));
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(document.querySelector("[role='menu']")).toBeNull();
    expect(document.activeElement).toBe(menu);
  });

  it("keeps a claimed touch contextmenu from opening a desktop menu, then lets mouse and keys work", async () => {
    const view = voiceTimeline({
      phone: false,
      messages: [botMessage("m1", "Press this on a wide touch screen.", { chat: "h1" })],
    });
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="m1"] p')).toBeTruthy(),
    );
    const target = element<HTMLElement>(view.container, 'article[data-message="m1"] p');
    const bubbleEl = bubble(view.container, "m1");
    vi.useFakeTimers();
    try {
      pointTouch(target, "pointerdown", { clientX: 30, clientY: 30 });
      vi.advanceTimersByTime(450);
      flush();
      const sheet = menuFor("m1");
      expect(sheet?.querySelector("[data-message-menu-cancel]")).toBeTruthy();
      // Browser contextmenu while the finger is still down is claimed and
      // cannot open a second desktop menu.
      const during = new MouseEvent("contextmenu", {
        bubbles: true,
        cancelable: true,
        clientX: 30,
        clientY: 30,
      });
      flush(() => target.dispatchEvent(during));
      expect(during.defaultPrevented).toBe(true);
      expect(document.querySelectorAll("[data-message-menu]")).toHaveLength(1);

      pointTouch(target, "pointerup", { clientX: 30, clientY: 30 });
      const after = new MouseEvent("contextmenu", {
        bubbles: true,
        cancelable: true,
        clientX: 30,
        clientY: 30,
      });
      flush(() => target.dispatchEvent(after));
      expect(after.defaultPrevented).toBe(true);
      expect(document.querySelectorAll("[data-message-menu]")).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }

    expect(closeShortcutLayer()).toBe(true);
    await waitFor(() => expect(menuFor("m1")).toBeNull());

    // An independent mouse right-click away from the press point and keyboard
    // menu still work after the trailing touch guard expires elsewhere.
    const mouse = new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
      button: 2,
      clientX: 200,
      clientY: 200,
    });
    flush(() => bubbleEl.dispatchEvent(mouse));
    expect(mouse.defaultPrevented).toBe(true);
    await waitFor(() => expect(menuFor("m1")).toBeTruthy());
    expect(menuFor("m1")?.classList.contains("message-sheet--dm")).toBe(false);
    expect(closeShortcutLayer()).toBe(true);
    await waitFor(() => expect(menuFor("m1")).toBeNull());

    bubbleEl.focus();
    flush(() => fireEvent.keyDown(bubbleEl, { key: "F10", shiftKey: true }));
    await waitFor(() => expect(menuFor("m1")).toBeTruthy());
    expect(document.querySelectorAll("[data-message-menu]")).toHaveLength(1);
    expect(closeShortcutLayer()).toBe(true);
    await waitFor(() => expect(menuFor("m1")).toBeNull());
  });

  it("enters text selection from the Sheet with the pressed paragraph preselected", async () => {
    const view = voiceTimeline({
      phone: true,
      messages: [
        botMessage("m1", "First paragraph to copy.\n\nSecond paragraph stays.", { chat: "h1" }),
      ],
      onQuoteSelection: vi.fn(),
    });
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="m1"]')).toBeTruthy(),
    );
    const article = element<HTMLElement>(view.container, 'article[data-message="m1"]');
    const trigger = within(article).getByRole("button", { name: /message actions:/i });
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(menuFor("m1")).toBeTruthy());
    const select = menuFor("m1")!.querySelector<HTMLButtonElement>(
      '[data-message-menu-action="selectText"]',
    );
    expect(select).toBeTruthy();
    flush(() => fireEvent.click(select!));
    await waitFor(() => expect(menuFor("m1")).toBeNull());
    expect(article.getAttribute("data-selecting-text")).toBe("true");
    expect(window.getSelection()?.toString()).toContain("First paragraph to copy.");
    expect(window.getSelection()?.toString()).not.toContain("Second paragraph stays.");
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    expect(article.hasAttribute("data-selecting-text")).toBe(false);
    expect(window.getSelection()?.toString()).toBe("");
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });
});

describe("Group reading, byline actions, continuation, and touch Sheet", () => {
  const runSummary = {
    run: "r1",
    action_count: 2,
    has_details: true,
  } as unknown as RunSummary;

  function at(hour: number, minute: number, second = 0): string {
    return new Date(2026, 0, 1, hour, minute, second).toISOString();
  }

  function shortTurn(n: number, overrides: Partial<Message> = {}): Message {
    return botMessage(`g${n}`, `Line ${n}.`, {
      chat: group.id,
      thread_id: `g${n}`,
      seq: String(n),
      at: at(9, n - 1),
      ...overrides,
    });
  }

  it("continues same-author short turns, keeps independent actions, and moves process into More", async () => {
    const writeText = clipboard();
    const onReply = vi.fn();
    const onOpenRun = vi.fn();
    const messages = [
      shortTurn(1, { text: "First short line." }),
      shortTurn(2, { text: "Second short line." }),
      shortTurn(3, { run: "r1", run_summary: runSummary }),
      userMessage("g4", "Ada says hi.", { chat: "g1", thread_id: "g4", seq: "4", at: at(9, 3) }),
    ];
    const [summaries, setSummaries] = createSignal<ThreadSummary[]>([]);
    const view = renderTimeline({
      group,
      commands: commandsWith(true),
      onReply,
      onOpenRun,
      messages,
      threadSummaries: summaries,
    });
    await waitFor(() =>
      expect(view.container.querySelectorAll("article[data-message]")).toHaveLength(4),
    );
    const first = element<HTMLElement>(view.container, 'article[data-message="g1"]');
    const second = element<HTMLElement>(view.container, 'article[data-message="g2"]');
    const third = element<HTMLElement>(view.container, 'article[data-message="g3"]');
    const fourth = element<HTMLElement>(view.container, 'article[data-message="g4"]');

    // The first turn owns the byline; the continuation puts one ⋯ in the empty
    // avatar track and keeps its own content.
    expect(within(first).getByText("Scout", { selector: "span[aria-hidden='true']" })).toBeTruthy();
    expect(
      within(second).queryByText("Scout", { selector: "span[aria-hidden='true']" }),
    ).toBeNull();
    expect(second.parentElement?.classList.contains("chat-row--continued")).toBe(true);
    expect(second.textContent).toContain("Second short line.");
    const continued = within(second).getByRole("button", {
      name: /Scout, 09:01, message actions/,
    });
    expect(continued.getAttribute("aria-haspopup")).toBe("menu");
    flush(() => setSummaries(rootSummaries(messages)));
    expect(within(second).getByRole("button", { name: /Scout, 09:01, message actions/ })).toBe(
      continued,
    );
    expect(within(second).queryByRole("button", { name: "Reply to Scout" })).toBeNull();
    expect(view.queryByRole("button", { name: /Open Thread:/ })).toBeNull();

    // The continuation menu names its author and send time and exposes the
    // message's complete action set; Copy and Reply act on the continuation,
    // not on the first turn.
    flush(() => fireEvent.click(continued));
    await waitFor(() => expect(menuFor("g2")).toBeTruthy());
    expect(
      menuFor("g2")?.querySelector('[data-message-menu-context="true"]')?.textContent,
    ).toContain("Scout");
    expect(menuFor("g2")?.querySelector("time")?.textContent).toBe("09:01");
    expect(menuLabels()).toEqual([
      "Reply to Scout",
      "Track as Task",
      "Copy message",
      "Copy Markdown",
      "Read aloud",
    ]);
    flush(() => fireEvent.click(document.querySelector('[data-message-menu-action="copy"]')!));
    await waitFor(() => expect(writeText).toHaveBeenLastCalledWith("Second short line."));
    await waitFor(() => expect(menuFor("g2")).toBeNull());
    flush(() => fireEvent.click(continued));
    await waitFor(() => expect(menuFor("g2")).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector('[data-message-menu-action="reply"]')!));
    expect(onReply).toHaveBeenCalledWith(expect.objectContaining({ id: "g2" }));
    await waitFor(() => expect(menuFor("g2")).toBeNull());

    // A message with a process summary has reply, copy, read-aloud, and More;
    // View process is a More item, never a standalone byline text key.
    const byline = within(third).getByRole("button", { name: "Reply to Scout" })
      .parentElement as HTMLElement;
    expect(within(byline).getByRole("button", { name: "Reply to Scout" })).toBeTruthy();
    expect(within(byline).getByRole("button", { name: "Copy message" })).toBeTruthy();
    expect(within(byline).getByRole("button", { name: "Read aloud" })).toBeTruthy();
    expect(within(byline).queryByRole("button", { name: /View process/ })).toBeNull();
    const more = within(byline).getByRole("button", { name: "Message actions" });
    flush(() => fireEvent.click(more));
    await waitFor(() => expect(menuFor("g3")).toBeTruthy());
    expect(menuLabels()).toEqual(["Track as Task", "Copy Markdown", "View process · 2 actions"]);
    expect(third.getAttribute("data-hold")).toBe("true");
    flush(() => fireEvent.click(document.querySelector('[data-message-menu-action="process"]')!));
    expect(onOpenRun).toHaveBeenCalledTimes(1);
    expect(onOpenRun.mock.calls[0]?.[0]).toBe("r1");
    expect(onOpenRun.mock.calls[0]?.[1]).toBe(more);

    // A human turn keeps Reply, Track, and Copy direct and has no More key.
    const humanByline = within(fourth).getByRole("button", { name: "Reply to Ada" })
      .parentElement as HTMLElement;
    expect(within(humanByline).getByRole("button", { name: "Reply to Ada" })).toBeTruthy();
    expect(within(humanByline).getByRole("button", { name: "Track as Task" })).toBeTruthy();
    expect(within(humanByline).getByRole("button", { name: "Copy message" })).toBeTruthy();
    expect(within(humanByline).queryByRole("button", { name: "Message actions" })).toBeNull();
  });

  it("reopens a run on author, time, length, block Markdown and cards", async () => {
    const long = "好".repeat(121);
    const view = renderTimeline({
      group,
      messages: [
        botMessage("b1", "短句一", { chat: "g1", seq: "1", at: at(9, 0) }),
        botMessage("b2", "短句二", { chat: "g1", seq: "2", at: at(9, 1) }),
        botMessage("b3", "五分钟后。", { chat: "g1", seq: "3", at: at(9, 6) }),
        botMessage("b4", long, { chat: "g1", seq: "4", at: at(9, 7) }),
        botMessage("b5", "- 列表项", { chat: "g1", seq: "5", at: at(9, 8) }),
        userMessage("u1", "Ada 接话。", { chat: "g1", seq: "6", at: at(9, 9) }),
        userMessage("u2", "Ada 续句。", { chat: "g1", seq: "7", at: at(9, 10) }),
        userMessage("u3", "带卡。", {
          chat: "g1",
          seq: "8",
          at: at(9, 11),
          card: { kind: "view", title: "Card" } as unknown as Message["card"],
        }),
      ],
    });
    await waitFor(() =>
      expect(view.container.querySelectorAll("article[data-message]")).toHaveLength(8),
    );
    const continued = (id: string) => {
      const article = view.container.querySelector<HTMLElement>(`article[data-message="${id}"]`);
      return article?.parentElement?.classList.contains("chat-row--continued") === true;
    };
    expect(continued("b2")).toBe(true);
    expect(continued("b3")).toBe(false);
    expect(continued("b4")).toBe(false);
    expect(continued("b5")).toBe(false);
    expect(continued("u1")).toBe(false);
    expect(continued("u2")).toBe(true);
    expect(continued("u3")).toBe(false);
  });

  const boundaries: {
    fact: string;
    options?: Partial<TimelineOptions>;
    status?: ChatStatus;
    topic: boolean;
  }[] = [
    { fact: "running", status: "working", topic: true },
    { fact: "failed", status: "failed", topic: true },
    { fact: "waiting", options: { waitingThreadIds: new Set(["g2"]) }, topic: true },
    { fact: "draft", options: { threadDrafts: { g2: "Unsent reply" } }, topic: true },
    { fact: "open", options: { activeThread: "g2" }, topic: false },
    { fact: "bound Task", options: { tasks: [threadTask("g2", "Ship it")] }, topic: false },
    {
      fact: "live coding",
      options: { codingThread: (id) => (id === "g2" ? { running: 1, bot: bot.id } : null) },
      topic: true,
    },
    {
      fact: "unread reply ahead of the list refresh",
      options: {
        unreadThreads: {
          g2: {
            thread: "g2",
            root_preview: "Line 2.",
            reply_count: 1,
            read_seq: "2",
            latest_seq: "5",
            latest_at: at(9, 5),
            latest_author: { kind: "user", id: "u1" },
            latest_preview: "New reply",
            latest_file: false,
            latest_card: false,
            has_mention: false,
          },
        },
      },
      topic: true,
    },
  ];

  it.each(boundaries)(
    "opens both seams around a $fact root, not the next idle root",
    ({ options, status, topic }) => {
      const messages = [shortTurn(1), shortTurn(2), shortTurn(3), shortTurn(4)];
      const threadSummaries = rootSummaries(messages).map((summary) =>
        status && summary.thread.id === "g2" ? { ...summary, status } : summary,
      );
      const view = renderTimeline({ group, messages, threadSummaries, ...options });
      const second = within(element<HTMLElement>(view.container, 'article[data-message="g2"]'));
      const third = within(element<HTMLElement>(view.container, 'article[data-message="g3"]'));
      expect(second.getByRole("button", { name: "Reply to Scout" })).toBeTruthy();
      expect(Boolean(second.queryByRole("button", { name: /Open Thread: Line 2/ }))).toBe(topic);
      expect(third.getByRole("button", { name: "Reply to Scout" })).toBeTruthy();
      expect(view.getByRole("button", { name: /Scout, 09:03, message actions/ })).toBeTruthy();
    },
  );

  it("keeps a created Bot result independent even without readable process details", () => {
    const messages = [
      shortTurn(1),
      shortTurn(2, {
        run: "r1",
        run_summary: {
          ...runSummary,
          has_details: false,
          created_bots: [{ bot: "b2", instructions_failed: false }],
        },
      }),
      shortTurn(3),
    ];
    const view = renderTimeline({
      group,
      messages,
      bots: [bot, botOf({ id: "b2", name: "Researcher", chat: "h2" })],
      onCreatedBot: vi.fn(),
      onOpenRun: vi.fn(),
    });
    expect(view.getByRole("button", { name: /Researcher/ })).toBeTruthy();
    expect(view.getAllByRole("button", { name: "Reply to Scout" })).toHaveLength(3);
  });

  it("keeps a truncated Bot reply with its own prose and recovery action independent", () => {
    const raw = "I could not answer: the Provider cut the reply at its output limit";
    const view = renderTimeline({
      group,
      messages: [shortTurn(1), shortTurn(2, { run: "r1", text: "Kept prose" })],
      activities: [failedActivity("r1", raw, "truncated")],
    });
    const second = within(element<HTMLElement>(view.container, 'article[data-message="g2"]'));
    expect(second.getByText("Kept prose")).toBeTruthy();
    expect(second.getByRole("button", { name: t("chat.failure.continue") })).toBeTruthy();
    expect(second.getByRole("button", { name: "Reply to Scout" })).toBeTruthy();
  });

  it("only breaks after the compacted turn and ignores ended coding conversations", () => {
    const view = renderTimeline({
      group,
      messages: [shortTurn(1), shortTurn(2, { compacted: true }), shortTurn(3), shortTurn(4)],
      codingThread: (id) => (id === "g4" ? { running: 0, bot: bot.id } : null),
      codingAction: (message) =>
        message.id === "g4"
          ? { ariaLabel: "Open coding conversation", onSelect: () => {}, status: "ended" }
          : null,
    });
    expect(view.getByRole("button", { name: /Scout, 09:01, message actions/ })).toBeTruthy();
    const third = within(element<HTMLElement>(view.container, 'article[data-message="g3"]'));
    expect(third.getByRole("button", { name: "Reply to Scout" })).toBeTruthy();
    expect(view.getByRole("button", { name: /Scout, 09:03, message actions/ })).toBeTruthy();
  });

  it("closes a byline menu and returns focus to the same turn's continuation control when a run merges", async () => {
    const messages = [shortTurn(1), shortTurn(2)];
    const [summaries, setSummaries] = createSignal(rootSummaries(messages, "g2"));
    const view = renderTimeline({ group, messages, threadSummaries: summaries });
    const second = element<HTMLElement>(view.container, 'article[data-message="g2"]');
    expect(second.parentElement?.classList.contains("chat-row--continued")).toBe(false);
    const more = within(second).getByRole("button", { name: "Message actions" });
    more.focus();
    // Native Enter activation delivers a click with no pointer detail.
    flush(() => fireEvent.click(more, { detail: 0 }));
    const item = await within(document.body).findByRole("menuitem", { name: "Track as Task" });
    await waitFor(() => expect(document.activeElement).toBe(item));
    const focus = vi.spyOn(HTMLElement.prototype, "focus");
    try {
      flush(() => setSummaries(rootSummaries(messages)));
      await waitFor(() => expect(menuFor("g2")).toBeNull());
      expect(element(view.container, 'article[data-message="g2"]')).toBe(second);
      expect(second.parentElement?.classList.contains("chat-row--continued")).toBe(true);
      const continued = within(second).getByRole("button", {
        name: /Scout, 09:01, message actions/,
      });
      await waitFor(() => expect(document.activeElement).toBe(continued));
      expect(focus.mock.calls[focus.mock.contexts.lastIndexOf(continued)]?.[0]?.preventScroll).toBe(
        true,
      );
      flush(() => fireEvent.keyDown(continued, { key: "Escape" }));
      expect(document.activeElement).toBe(continued);
    } finally {
      focus.mockRestore();
    }
  });

  it("keeps a fine-pointer touch Sheet open and re-anchors it to the same turn when a run splits", async () => {
    const messages = [shortTurn(1), shortTurn(2)];
    const [summaries, setSummaries] = createSignal(rootSummaries(messages));
    const view = renderTimeline({ group, messages, threadSummaries: summaries });
    const second = element<HTMLElement>(view.container, 'article[data-message="g2"]');
    const oldTrigger = within(second).getByRole("button", {
      name: /Scout, 09:01, message actions/,
    });
    const paragraph = element<HTMLElement>(bubble(view.container, "g2"), "p");
    vi.useFakeTimers();
    pointTouch(paragraph, "pointerdown");
    vi.advanceTimersByTime(450);
    flush();
    vi.useRealTimers();
    const sheet = await waitFor(() => {
      const found = menuFor("g2");
      if (!found) throw new Error("no continuation Sheet");
      return found;
    });
    expect(sheet.classList.contains("message-sheet--dm")).toBe(true);
    await waitFor(() => expect(document.activeElement?.getAttribute("role")).toBe("menuitem"));
    const copy = within(sheet).getByRole("menuitem", { name: "Copy" });
    copy.focus();
    expect(document.activeElement).toBe(copy);
    const focus = vi.spyOn(HTMLElement.prototype, "focus");
    try {
      flush(() => setSummaries(rootSummaries(messages, "g2")));
      await waitFor(() =>
        expect(within(second).getByRole("button", { name: "Reply to Scout" })).toBeTruthy(),
      );
      await Promise.resolve();
      expect(oldTrigger.isConnected).toBe(false);
      expect(menuFor("g2")).toBe(sheet);
      expect(document.activeElement).toBe(copy);
      expect(focus).not.toHaveBeenCalled();
      const nextTrigger = within(second).getByRole("button", { name: "Message actions" });
      expect(closeShortcutLayer()).toBe(true);
      await waitFor(() => expect(menuFor("g2")).toBeNull());
      await waitFor(() => expect(document.activeElement).toBe(nextTrigger));
    } finally {
      focus.mockRestore();
    }
  });

  it("closes a keyboard-opened continuation menu and returns focus to the same turn when a reply arrives", async () => {
    const messages = [shortTurn(1), shortTurn(2)];
    const [summaries, setSummaries] = createSignal(rootSummaries(messages));
    const view = renderTimeline({ group, messages, threadSummaries: summaries });
    const second = element<HTMLElement>(view.container, 'article[data-message="g2"]');
    const trigger = within(second).getByRole("button", { name: /Scout, 09:01, message actions/ });
    trigger.focus();
    // Native Enter activation delivers a click with no pointer detail.
    flush(() => fireEvent.click(trigger, { detail: 0 }));
    const item = await within(document.body).findByRole("menuitem", { name: "Reply to Scout" });
    await waitFor(() => expect(document.activeElement).toBe(item));
    const focus = vi.spyOn(HTMLElement.prototype, "focus");
    try {
      flush(() => setSummaries(rootSummaries(messages, "g2")));
      await waitFor(() => expect(menuFor("g2")).toBeNull());
      expect(element(view.container, 'article[data-message="g2"]')).toBe(second);
      expect(
        within(second).getByText("Scout", { selector: "span[aria-hidden='true']" }),
      ).toBeTruthy();
      expect(trigger.isConnected).toBe(false);
      expect(
        within(second).getByRole("button", { name: /1 reply.*Open Thread: Line 2/ }),
      ).toBeTruthy();
      const reply = within(second).getByRole("button", { name: "Reply to Scout" });
      await waitFor(() => expect(document.activeElement).toBe(reply));
      expect(focus.mock.calls[focus.mock.contexts.lastIndexOf(reply)]?.[0]?.preventScroll).toBe(
        true,
      );
      flush(() => fireEvent.keyDown(reply, { key: "Escape" }));
      expect(document.activeElement).toBe(reply);
    } finally {
      focus.mockRestore();
    }
  });

  it("anchors two staggered splits after async page loads without a reader scroll", async () => {
    vi.useFakeTimers();
    const [messages, setMessages] = createSignal<Message[]>([]);
    const [replied, setReplied] = createSignal<string[]>([]);
    const view = renderTimeline({
      group,
      get messages() {
        return messages();
      },
      threadSummaries: () => rootSummaries(messages(), ...replied()),
    });
    const stream = element<HTMLElement>(view.container, "[data-chat-stream]");
    await Promise.resolve();
    flush(() => setMessages([shortTurn(3), shortTurn(4)]));
    await Promise.resolve();
    const third = element<HTMLElement>(stream, 'article[data-message="g3"]');
    flush(() => setMessages((page) => [shortTurn(1), shortTurn(2), ...page]));
    expect(within(third).getByRole("button", { name: "Reply to Scout" })).toBeTruthy();
    expect(view.getByRole("button", { name: /Scout, 09:01, message actions/ })).toBeTruthy();
    expect(view.getByRole("button", { name: /Scout, 09:03, message actions/ })).toBeTruthy();

    // jsdom has no layout. Model the visible bubbles before the next paint,
    // then let the rest of the history extend below the viewport.
    const layout = {
      scrollTop: 0,
      scrollHeight: 0,
      clientHeight: 420,
      tops: { g1: 40, g2: 84, g3: 180, g4: 224 },
    };
    installStreamLayout(stream, layout);
    for (const id of Object.keys(layout.tops)) {
      const article = element<HTMLElement>(stream, `article[data-message="${id}"]`);
      bubble(stream, id).getBoundingClientRect = article.getBoundingClientRect;
    }
    await Promise.resolve();
    layout.scrollHeight = 1200;
    const top = (id: string) => bubble(stream, id).getBoundingClientRect().top;
    const before = top("g2");
    flush(() => setReplied(["g2"]));
    // New byline + seam adds 52 above the bubble; the new topic adds
    // another 40 below it, moving the second page relative to the first.
    layout.tops.g2 += 52;
    layout.tops.g3 += 92;
    layout.tops.g4 += 92;
    vi.advanceTimersToNextFrame();
    vi.advanceTimersToNextFrame();
    expect(top("g2")).toBe(before);
    const next = top("g4");
    expect(next).toBe(264);

    // The second split must use the newly settled top, not the old 224.
    flush(() => setReplied(["g2", "g4"]));
    layout.tops.g4 += 52;
    vi.advanceTimersToNextFrame();
    vi.advanceTimersToNextFrame();
    expect(top("g4")).toBe(next);
    expect(view.getAllByRole("button", { name: /1 reply.*Open Thread:/ })).toHaveLength(2);
  });

  it("folds a reading column under 470px to Reply and More, with the remaining actions in the menu", async () => {
    let resizeCallback: ResizeObserverCallback | undefined;
    const original = globalThis.ResizeObserver;
    class TestResizeObserver {
      constructor(callback: ResizeObserverCallback) {
        resizeCallback = callback;
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    }
    vi.stubGlobal("ResizeObserver", TestResizeObserver);
    try {
      const view = renderTimeline({
        group,
        commands: commandsWith(true),
        onOpenRun: vi.fn(),
        messages: [
          botMessage("g1", "Narrow column Bot.", {
            chat: "g1",
            seq: "1",
            at: at(9, 0),
            run: "r1",
            run_summary: runSummary,
          }),
          userMessage("g2", "Narrow column human.", { chat: "g1", seq: "2", at: at(9, 1) }),
        ],
      });
      await waitFor(() =>
        expect(view.container.querySelectorAll("article[data-message]")).toHaveLength(2),
      );
      await waitFor(() => expect(resizeCallback).toBeTruthy());
      const stream = element<HTMLElement>(view.container, "[data-chat-stream]");
      flush(() =>
        resizeCallback?.(
          [
            {
              contentRect: { width: 460 } as DOMRectReadOnly,
              target: stream,
            } as unknown as ResizeObserverEntry,
          ],
          {} as ResizeObserver,
        ),
      );
      await waitFor(() =>
        expect(view.container.querySelector('[data-narrow="true"]')).toBeTruthy(),
      );
      const botByline = element<HTMLElement>(
        element<HTMLElement>(view.container, 'article[data-message="g1"]'),
        "[data-narrow]",
      );
      expect(
        within(botByline)
          .getAllByRole("button")
          .map((button) => button.getAttribute("aria-label")),
      ).toEqual(["Reply to Scout", "Message actions"]);
      const botMore = within(botByline).getByRole("button", { name: "Message actions" });
      flush(() => fireEvent.click(botMore));
      await waitFor(() => expect(menuFor("g1")).toBeTruthy());
      expect(menuLabels()).toEqual([
        "Track as Task",
        "Copy message",
        "Copy Markdown",
        "Read aloud",
        "View process · 2 actions",
      ]);
      expect(closeShortcutLayer()).toBe(true);
      await waitFor(() => expect(menuFor("g1")).toBeNull());

      const humanByline = element<HTMLElement>(
        element<HTMLElement>(view.container, 'article[data-message="g2"]'),
        "[data-narrow]",
      );
      expect(
        within(humanByline)
          .getAllByRole("button")
          .map((button) => button.getAttribute("aria-label")),
      ).toEqual(["Reply to Ada", "Message actions"]);
      const humanMore = within(humanByline).getByRole("button", { name: "Message actions" });
      flush(() => fireEvent.click(humanMore));
      await waitFor(() => expect(menuFor("g2")).toBeTruthy());
      expect(menuLabels()).toEqual(["Track as Task", "Copy message"]);
      expect(closeShortcutLayer()).toBe(true);
    } finally {
      if (original === undefined) Reflect.deleteProperty(globalThis, "ResizeObserver");
      else vi.stubGlobal("ResizeObserver", original);
    }
  });

  it("opens the same Group Sheet from a phone long press, with the Bot's full quick and More sets", async () => {
    stubMatchMedia({ width: 390 });
    const onOpenRun = vi.fn();
    const view = renderTimeline({
      group,
      commands: commandsWith(true),
      onOpenRun,
      messages: [
        botMessage("g1", "Press and hold this paragraph.", {
          chat: "g1",
          seq: "1",
          at: at(9, 22),
          run: "r1",
          run_summary: runSummary,
        }),
      ],
    });
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="g1"] p')).toBeTruthy(),
    );
    const article = element<HTMLElement>(view.container, 'article[data-message="g1"]');
    const bubbleEl = bubble(view.container, "g1");
    // Old phone group chrome is gone; the article keeps one 44px keyboard/AT
    // trigger named with author, time, and excerpt.
    expect(within(article).queryByRole("button", { name: "Reply to Scout" })).toBeNull();
    expect(within(article).getAllByRole("button", { name: /message actions:/i })).toHaveLength(1);
    const trigger = within(article).getByRole("button", {
      name: "Scout, 09:22, message actions: Press and hold this paragraph.",
    });
    expect(trigger.classList.contains("chat__message-trigger")).toBe(true);
    expect(trigger.getAttribute("aria-haspopup")).toBe("menu");

    const paragraph = element<HTMLElement>(article, "p");
    vi.useFakeTimers();
    // A fast tap does not open the old tap sheet.
    pointTouch(paragraph, "pointerdown");
    vi.advanceTimersByTime(100);
    pointTouch(paragraph, "pointerup");
    flush();
    expect(menuFor("g1")).toBeNull();
    // Drift exactly 8px still opens; 9px cancels even if the finger returns.
    pointTouch(paragraph, "pointerdown", { clientX: 20, clientY: 20 });
    pointTouch(paragraph, "pointermove", { clientX: 28, clientY: 20 });
    vi.advanceTimersByTime(450);
    flush();
    expect(menuFor("g1")).toBeTruthy();
    expect(bubbleEl.hasAttribute("data-holding")).toBe(false);
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(menuFor("g1")).toBeNull();
    expect(document.activeElement).toBe(trigger);

    pointTouch(paragraph, "pointerdown", { clientX: 20, clientY: 20 });
    pointTouch(paragraph, "pointermove", { clientX: 29, clientY: 20 });
    pointTouch(paragraph, "pointermove", { clientX: 20, clientY: 20 });
    vi.advanceTimersByTime(500);
    flush();
    expect(menuFor("g1")).toBeNull();
    vi.useRealTimers();

    // A full 450ms hold opens the rich Sheet; Esc steps back from More and
    // then closes to the trigger.
    vi.useFakeTimers();
    pointTouch(paragraph, "pointerdown");
    vi.advanceTimersByTime(449);
    flush();
    expect(menuFor("g1")).toBeNull();
    vi.advanceTimersByTime(1);
    flush();
    vi.useRealTimers();
    const sheet = await waitFor(() => {
      const found = menuFor("g1");
      if (!found) throw new Error("no Group Sheet");
      return found;
    });
    expect(sheet.classList.contains("message-sheet--dm")).toBe(true);
    expect(sheet.querySelector("b")?.textContent).toBe("Scout");
    expect(sheet.querySelector("time")?.textContent).toBe("09:22");
    expect(within(sheet).getByText("Press and hold this paragraph.")).toBeTruthy();
    expect(menuLabels()).toEqual(["Reply", "Copy", "Read aloud", "Select text"]);
    flush(() => fireEvent.click(sheet.querySelector('[data-message-menu-submenu="more"]')!));
    await waitFor(() =>
      expect(document.querySelector('[data-message-menu-action="process"]')).toBeTruthy(),
    );
    expect(menuLabels()).toEqual(["Track as Task", "Copy Markdown", "View process · 2 actions"]);
    // Esc steps back to the main page, then a second Esc closes to the trigger.
    flush(() => fireEvent.keyDown(sheet, { key: "Escape" }));
    await waitFor(() => expect(menuFor("g1")).toBeTruthy());
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-message-menu-submenu")).toBe("more"),
    );
    expect(document.querySelector('[data-message-menu-submenu="more"]')).toBeTruthy();
    expect(closeShortcutLayer()).toBe(true);
    flush();
    await waitFor(() => expect(menuFor("g1")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(trigger));
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(menuFor("g1")).toBeTruthy());
    flush(() =>
      fireEvent.click(menuFor("g1")!.querySelector('[data-message-menu-submenu="more"]')!),
    );
    await waitFor(() =>
      expect(document.querySelector('[data-message-menu-action="process"]')).toBeTruthy(),
    );
    flush(() => fireEvent.click(document.querySelector('[data-message-menu-action="process"]')!));
    expect(onOpenRun).toHaveBeenCalledTimes(1);
    expect(onOpenRun.mock.calls[0]?.[1]).toBe(trigger);
    await waitFor(() => expect(menuFor("g1")).toBeNull());
    expect(document.activeElement).toBe(trigger);
  });

  it("yields Group phone touches on links, images, code, tables, topic entries, selection, and input focus", async () => {
    const files = {
      f1: fileOf({ id: "f1", chat: "g1", name: "shot.png", media_type: "image/png" }),
    };
    const view = renderTimeline({
      group,
      files,
      threadSummaries: rootSummaries([shortTurn(1)], "g1"),
      messages: [
        botMessage(
          "g1",
          "Read [docs](https://example.com) and `code`.\n\n| A | B |\n| - | - |\n| 1 | 2 |\n\n```ts\nconst x = 1;\n```",
          { chat: "g1", seq: "1", at: at(9, 0), file: "f1", files: ["f1"] },
        ),
      ],
    });
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="g1"]')).toBeTruthy(),
    );
    const article = element<HTMLElement>(view.container, 'article[data-message="g1"]');
    const bubbleEl = bubble(view.container, "g1");
    vi.useFakeTimers();
    const targets = [
      element<HTMLElement>(bubbleEl, "a"),
      element<HTMLElement>(bubbleEl, "code"),
      element<HTMLElement>(bubbleEl, "pre"),
      element<HTMLElement>(bubbleEl, "td"),
      element<HTMLElement>(bubbleEl, "img").closest("button") as HTMLElement,
      element<HTMLElement>(article, "button[data-thread-state]"),
    ];
    for (const target of targets) {
      pointTouch(target, "pointerdown");
      expect(bubbleEl.hasAttribute("data-hold-lock")).toBe(false);
      vi.advanceTimersByTime(500);
      flush();
      expect(menuFor("g1")).toBeNull();
      pointTouch(target, "pointerup");
    }
    const paragraph = element<HTMLElement>(bubbleEl, "p");
    const range = document.createRange();
    range.setStart(paragraph.firstChild!, 0);
    range.setEnd(paragraph.firstChild!, 4);
    const selection = window.getSelection();
    selection?.removeAllRanges();
    selection?.addRange(range);
    pointTouch(paragraph, "pointerdown");
    expect(bubbleEl.hasAttribute("data-hold-lock")).toBe(false);
    vi.advanceTimersByTime(500);
    flush();
    expect(menuFor("g1")).toBeNull();
    selection?.removeAllRanges();

    const input = document.createElement("input");
    document.body.append(input);
    input.focus();
    pointTouch(paragraph, "pointerdown");
    expect(bubbleEl.hasAttribute("data-hold-lock")).toBe(false);
    vi.advanceTimersByTime(500);
    flush();
    expect(menuFor("g1")).toBeNull();
    input.blur();
    input.remove();
  });

  it("blocks the near release click after a Group hold and keeps member/self Sheet sets", async () => {
    stubMatchMedia({ width: 390 });
    const writeText = clipboard();
    const onPromoteTask = vi.fn();
    const view = renderTimeline({
      group,
      onPromoteTask,
      messages: [userMessage("g1", "My own short note.", { chat: "g1", seq: "1", at: at(9, 30) })],
    });
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="g1"] p')).toBeTruthy(),
    );
    const article = element<HTMLElement>(view.container, 'article[data-message="g1"]');
    expect(within(article).getByText("Ada", { selector: "span[aria-hidden='true']" })).toBeTruthy();
    const trigger = within(article).getByRole("button", {
      name: "You, 09:30, message actions: My own short note.",
    });
    const paragraph = element<HTMLElement>(article, "p");
    vi.useFakeTimers();
    pointTouch(paragraph, "pointerdown", { clientX: 30, clientY: 30 });
    vi.advanceTimersByTime(450);
    flush();
    const sheet = menuFor("g1");
    expect(sheet).toBeTruthy();
    expect(sheet?.querySelector("b")?.textContent).toBe("You");
    expect(menuLabels()).toEqual(["Reply", "Copy", "Select text"]);
    pointTouch(paragraph, "pointerup", { clientX: 30, clientY: 30 });
    const quickCopy = sheet!.querySelector<HTMLButtonElement>('[data-message-menu-action="copy"]')!;
    const blocked = clickAt(quickCopy, 30, 30);
    expect(blocked.defaultPrevented).toBe(true);
    expect(writeText).not.toHaveBeenCalled();
    expect(menuFor("g1")).toBeTruthy();
    pointTouch(quickCopy, "pointerdown", { pointerType: "mouse", clientX: 100, clientY: 200 });
    pointTouch(quickCopy, "pointerup", { pointerType: "mouse", clientX: 100, clientY: 200 });
    clickAt(quickCopy, 100, 200);
    vi.useRealTimers();
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("My own short note."));

    // Reopen and check the member/self secondary page only offers Track as Task.
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(menuFor("g1")).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector('[data-message-menu-submenu="more"]')!));
    await waitFor(() =>
      expect(document.querySelector('[data-message-menu-action="promote"]')).toBeTruthy(),
    );
    expect(menuLabels()).toEqual(["Track as Task"]);
    flush(() => fireEvent.click(document.querySelector('[data-message-menu-action="promote"]')!));
    expect(onPromoteTask).toHaveBeenCalledWith(expect.objectContaining({ id: "g1" }));
  });

  it("keeps wide touch on the desktop layout without continuation or rails, and opens the Sheet on long press", async () => {
    stubMatchMedia({
      width: 1024,
      queries: { "(max-width: 900px), (hover: none), (pointer: coarse)": true },
    });
    const view = renderTimeline({
      group,
      messages: [
        botMessage("g1", "First touch line.", { chat: "g1", seq: "1", at: at(9, 0) }),
        botMessage("g2", "Second touch line.", { chat: "g1", seq: "2", at: at(9, 1) }),
      ],
    });
    await waitFor(() =>
      expect(view.container.querySelectorAll("article[data-message]")).toHaveLength(2),
    );
    for (const id of ["g1", "g2"]) {
      const article = element<HTMLElement>(view.container, `article[data-message="${id}"]`);
      expect(
        within(article).getByText("Scout", { selector: "span[aria-hidden='true']" }),
      ).toBeTruthy();
      expect(within(article).getByText("09:0" + (id === "g1" ? "0" : "1"))).toBeTruthy();
      expect(within(article).queryByRole("button", { name: "Reply to Scout" })).toBeNull();
      expect(article.classList.contains("chat__turn--touch")).toBe(true);
      expect(article.parentElement?.classList.contains("chat-row--continued")).toBe(false);
      expect(within(article).getByRole("button", { name: /message actions:/ })).toBeTruthy();
    }
    const paragraph = element<HTMLElement>(view.container, 'article[data-message="g2"] p');
    vi.useFakeTimers();
    pointTouch(paragraph, "pointerdown");
    vi.advanceTimersByTime(450);
    flush();
    vi.useRealTimers();
    await waitFor(() => expect(menuFor("g2")).toBeTruthy());
    expect(menuFor("g2")?.classList.contains("message-sheet--dm")).toBe(true);
    expect(menuLabels()).toEqual(["Reply", "Copy", "Select text"]);
  });

  it("opens the Group Sheet from a finger on a fine-pointer desktop without adding a trigger", async () => {
    const view = renderTimeline({
      group,
      messages: [botMessage("g1", "Desktop touch line.", { chat: "g1", seq: "1", at: at(9, 0) })],
    });
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="g1"] p')).toBeTruthy(),
    );
    const article = element<HTMLElement>(view.container, 'article[data-message="g1"]');
    expect(within(article).queryByRole("button", { name: /message actions:/i })).toBeNull();
    const paragraph = element<HTMLElement>(article, "p");
    vi.useFakeTimers();
    pointTouch(paragraph, "pointerdown");
    vi.advanceTimersByTime(450);
    flush();
    vi.useRealTimers();
    await waitFor(() => expect(menuFor("g1")).toBeTruthy());
    expect(menuFor("g1")?.classList.contains("message-sheet--dm")).toBe(true);
    expect(menuLabels()).toEqual(["Reply", "Copy", "Select text"]);
    expect(closeShortcutLayer()).toBe(true);
    await waitFor(() => expect(menuFor("g1")).toBeNull());
  });

  it("enters Group text selection from the Sheet with the pressed paragraph preselected", async () => {
    stubMatchMedia({ width: 390 });
    const view = renderTimeline({
      group,
      messages: [
        botMessage("g1", "First paragraph to copy.\n\nSecond paragraph stays.", {
          chat: "g1",
          seq: "1",
          at: at(9, 40),
        }),
      ],
    });
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="g1"]')).toBeTruthy(),
    );
    const article = element<HTMLElement>(view.container, 'article[data-message="g1"]');
    const trigger = within(article).getByRole("button", { name: /message actions:/i });
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(menuFor("g1")).toBeTruthy());
    const select = menuFor("g1")!.querySelector<HTMLButtonElement>(
      '[data-message-menu-action="selectText"]',
    );
    expect(select).toBeTruthy();
    flush(() => fireEvent.click(select!));
    await waitFor(() => expect(menuFor("g1")).toBeNull());
    expect(article.getAttribute("data-selecting-text")).toBe("true");
    expect(window.getSelection()?.toString()).toContain("First paragraph to copy.");
    expect(window.getSelection()?.toString()).not.toContain("Second paragraph stays.");
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    expect(article.hasAttribute("data-selecting-text")).toBe(false);
    expect(window.getSelection()?.toString()).toBe("");
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });
});

function hasAncestorClass(element: Element, className: string): boolean {
  let current: Element | null = element;
  while (current !== null) {
    if (current.classList.contains(className)) return true;
    current = current.parentElement;
  }
  return false;
}

function allMenuItems(): HTMLButtonElement[] {
  return [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')];
}

function allMenuLabels(): string[] {
  return allMenuItems().map(
    (item) => item.getAttribute("aria-label") ?? item.textContent?.trim() ?? "",
  );
}

function screenRole(role: string, name: string): HTMLElement {
  const found = document.querySelector<HTMLElement>(`[role="${role}"][aria-label="${name}"]`);
  if (found) return found;
  const all = [...document.querySelectorAll<HTMLElement>(`[role="${role}"]`)];
  const match = all.find((node) => (node.textContent?.trim() ?? "") === name);
  if (!match) throw new Error(`no ${role} named ${name}`);
  return match;
}

describe("Group action feedback and recovery", () => {
  it.each([390, 1024])("keeps a rejected Sheet code copy retryable at %i px", async (width) => {
    stubMatchMedia({
      width,
      queries: { "(max-width: 900px), (hover: none), (pointer: coarse)": true },
    });
    const write = clipboard().mockRejectedValueOnce(new Error("denied"));
    const diff = "-old value\n+new value";
    const text = `Two blocks:\n\n\`\`\`ts\nconst x = 1;\n\`\`\`\n\n\`\`\`diff\n${diff}\n\`\`\``;
    let dm!: DmInteractionController;
    const dispose = createRoot((done) => {
      dm = createDmInteraction();
      return done;
    });
    try {
      const view = renderTimeline({
        group,
        messages: [botMessage("code", text, { chat: group.id })],
        messageInteraction: dm,
      });
      const trigger = await view.findByRole("button", { name: /message actions:/i });
      flush(() => fireEvent.click(trigger));
      const more = await within(document.body).findByRole("menuitem", { name: "More actions" });
      flush(() => fireEvent.click(more));
      const choices = within(document.body).getAllByRole("menuitem", { name: /Copy code/ });
      expect(choices.map((item) => item.textContent)).toEqual([
        "Copy code · 1 ts",
        "Copy code · 2 diff",
      ]);
      vi.useFakeTimers();
      flush(() => fireEvent.click(choices[1]!));
      await vi.advanceTimersByTimeAsync(2000);
      flush();
      vi.useRealTimers();
      expect(write.mock.calls).toEqual([[diff]]);
      const alert = view.getByRole("alert");
      expect(alert.textContent).toContain("Check clipboard access");
      expect(dm.copyFailure()?.messageId).toBe("code");
      expect(view.getAllByRole("status").filter((el) => el.textContent)).toHaveLength(0);
      const retry = within(alert).getByRole("button", { name: "Retry" });
      if (width === 390) flush(() => fireEvent.click(retry));
      else flush(() => dm.copyFailure()?.retry());
      await waitFor(() => expect(dm.receipt()).toBe("Code copied"));
      expect(write.mock.calls).toEqual([[diff], [diff]]);
      expect(dm.copyFailure()).toBeNull();
      expect(view.queryByRole("alert")).toBeNull();
      expect(
        view.getAllByRole("status").filter((el) => el.textContent === "Code copied"),
      ).toHaveLength(1);
    } finally {
      dispose();
    }
  });

  it("reveals a pure code block's own copy key on tap without opening a Sheet", async () => {
    stubMatchMedia({ width: 390 });
    const write = clipboard();
    const view = renderTimeline({
      group,
      messages: [botMessage("code", "```sh\nprintf test\n```", { chat: group.id })],
    });
    const block = await view.findByText("printf test", { selector: "code" });
    expect(clickAt(block).defaultPrevented).toBe(false);
    expect(document.activeElement).toBe(block.closest("pre"));
    expect(menuFor("code")).toBeNull();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Copy code" })));
    await waitFor(() => expect(write).toHaveBeenCalledWith("printf test"));
  });

  it.each(["More", "right-click"])(
    "shows Markdown feedback on just Copy after %s",
    async (path) => {
      const write = clipboard().mockRejectedValueOnce(new Error("denied"));
      const text = "**Keep this Markdown**";
      const view = renderTimeline({
        group,
        messages: [botMessage("copy", text, { chat: group.id })],
      });
      const copy = await view.findByRole("button", { name: "Copy message" });
      const more = view.getByRole("button", { name: "Message actions" });
      const stream = element<HTMLElement>(view.container, "[data-chat-stream]");
      stream.getBoundingClientRect = () => domRect(0, 700, 600);
      copy.getBoundingClientRect = () => domRect(200, 28, 28);
      more.getBoundingClientRect = copy.getBoundingClientRect;
      for (const state of ["failed", "copied"]) {
        if (path === "More") flush(() => fireEvent.click(more));
        else rightClick(bubble(view.container, "copy"));
        const choice = await within(document.body).findByRole("menuitem", {
          name: "Copy Markdown",
        });
        flush(() => fireEvent.click(choice));
        await waitFor(() => expect(copy.getAttribute("data-state")).toBe(state));
        expect(more.hasAttribute("data-state")).toBe(false);
        expect(more.querySelector('use[href*="#i-more"]')).toBeTruthy();
        expect(view.queryByRole("alert") !== null).toBe(state === "failed");
      }
      expect(write.mock.calls).toEqual([[text], [text]]);
    },
  );

  it("opens a sole process action from More and returns to the actual trigger", async () => {
    const onOpenRun = vi.fn();
    const view = renderTimeline({
      group: { ...group, archived: true },
      hideReply: true,
      onOpenRun,
      files: { file: fileOf({ id: "file", name: "notes.txt" }) },
      messages: [
        botMessage("only", "", {
          chat: group.id,
          file: "file",
          thread_id: "only",
          run: "r1",
          run_summary: { run: "r1", action_count: 2, has_details: true } as RunSummary,
        }),
      ],
    });
    const trigger = await view.findByRole("button", { name: "Message actions" });
    expect(view.queryByRole("button", { name: /View process/ })).toBeNull();
    flush(() => fireEvent.click(trigger));
    const process = await within(document.body).findByRole("menuitem", { name: /View process/ });
    expect(menuLabels()).toEqual(["View process · 2 actions"]);
    expect(process.getAttribute("aria-haspopup")).toBe("dialog");
    flush(() => fireEvent.click(process));
    expect(onOpenRun).toHaveBeenCalledWith("r1", trigger);
    expect(trigger.isConnected).toBe(true);
    trigger.focus({ preventScroll: true });
    expect(document.activeElement).toBe(trigger);
  });
});
