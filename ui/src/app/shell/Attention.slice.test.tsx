// Focused slice tests for the Space-wide waiting sheet (`BoardRequestsSheet`),
// the Primary Bot digest card (`DigestCard` + `createDigestRuntime`), and the
// shared attention counts across `Roster`, `BoardRequestsSheet`, and `DigestCard` —
// backed by `createFakeSpace()` with zero CSS class selectors.
import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createMemo, createSignal, createStore, flush, Show } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { type ChatState, emptyChatState } from "@/pages/chat";
import {
  createDigestRuntime,
  DIGEST_LAST_ACTIVE_KEY,
  type DigestRuntime,
} from "@/pages/chat/model/digest";
import DigestCard from "@/pages/chat/ui/chat/DigestCard";
import type {
  Account,
  Approval,
  AttentionEntry,
  BoardTaskOutcome,
  BoardView,
  Bot,
  Chat,
  Commands,
  Computer,
  ComputerUpdateNotice,
  Group,
  QuestionView,
} from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { projectAttentionGroups } from "@/shared/lib/domain";
import { forgetShortcutLayers } from "@/shared/lib/interaction";
import { stubMatchMedia } from "@/test/browserEnv";
import { createFakeSpace, type FakeSpace } from "@/test/fakeSpace";
import BoardRequestsSheet from "./BoardRequestsSheet";
import Roster from "./Roster";
import { type FlatRosterProps, rosterPorts } from "./Roster.testkit";

const LAST_ACTIVE_KEY = `${DIGEST_LAST_ACTIVE_KEY}:u1`;

const activeRuntimes: DigestRuntime[] = [];

beforeEach(() => {
  stubMatchMedia({ width: 1024, theme: "light" });
  localStorage.removeItem(LAST_ACTIVE_KEY);
});

afterEach(() => {
  for (const runtime of activeRuntimes.splice(0)) runtime.dispose();
  cleanup();
  forgetShortcutLayers();
  document.body.replaceChildren();
  localStorage.removeItem(LAST_ACTIVE_KEY);
  localStorage.clear();
  delete (window as { nehaDesktop?: unknown }).nehaDesktop;
  flush(() => setLocale("en-US"));
  vi.useRealTimers();
  vi.restoreAllMocks();
});

function desktopBridge() {
  const openSpaceFile = vi.fn().mockResolvedValue({ ok: true });
  (window as Window).nehaDesktop = {
    openSpaces: vi.fn(),
    getSpaceLabel: vi.fn().mockResolvedValue("This computer"),
    localComputerId: vi.fn().mockResolvedValue(null),
    hostedRoot: vi.fn().mockResolvedValue(null),
    openYourSpaces: vi.fn().mockResolvedValue({ ok: true }),
    onSpaceAttention: vi.fn(() => () => {}),
    openSpaceFile,
  } as unknown as NonNullable<Window["nehaDesktop"]>;
  return openSpaceFile;
}

function boardFixture(overrides: Partial<BoardView> = {}): BoardView {
  return {
    board: "board1",
    owner: "u1",
    name: "Launch Board",
    claimants: ["b2"],
    tags: ["launch"],
    created: "2026-01-01T00:00:00.000Z",
    standalone: true,
    members: [
      { member: { kind: "user", id: "u1" }, role: "manage" },
      { member: { kind: "bot", id: "b2" }, added_by: "u1", role: "post" },
    ],
    archived: false,
    ...overrides,
  };
}

function groupFixture(): Group {
  return {
    id: "g1",
    owner: "u1",
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [
      { member: { kind: "user", id: "u1" }, role: "manage" },
      { member: { kind: "bot", id: "b1" }, added_by: "u1", role: "post", subscription: "mentions" },
    ],
    status: "idle",
    active_runs: [],
  };
}

function question(id: string, chat: string, text = "Which environment?"): QuestionView {
  return {
    question: id,
    answer: null,
    message: `m-${id}`,
    run: `r-${id}`,
    chat,
    bot: "b1",
    acting: "u1",
    step: 1,
    index: 0,
    call: `call-${id}`,
    input: { text, options: ["Staging", "Production"] },
    decision: null,
    expired: false,
    expires_at: null,
    closed: false,
    seq: "1",
  };
}

function approval(): Approval {
  return {
    approval: "a1",
    run: "r1",
    bot: "b1",
    chat: "h1",
    action: "act1",
    step: 1,
    tool: "shell",
    summary: "printf hi > a.txt",
    reason: "rule",
    rule: null,
    decided: null,
  };
}

function boardApproval(overrides: Partial<Approval> = {}): Approval {
  return {
    ...approval(),
    approval: "a-board",
    run: "r-board",
    bot: "b2",
    chat: "board1",
    thread: "m1",
    action: "act-board",
    step: 1,
    tool: "write_file",
    summary: "write_file: notes.txt",
    reason: "rule",
    rule: "rule1",
    path_style: "posix",
    acting: "u1",
    decided: null,
    expires_at: null,
    seq: "1",
    ...overrides,
  };
}

function outcome(overrides: Partial<BoardTaskOutcome> = {}): BoardTaskOutcome {
  return {
    board: "board1",
    board_name: "Launch Board",
    task: "t1",
    thread: "th1",
    title: "Prepare launch",
    state: "completed",
    result_hint: "Done",
    files: [],
    pages: [],
    at: "2026-01-01T09:00:00.000Z",
    seq: "10",
    ...overrides,
  };
}

function questionEntry(
  q: QuestionView,
  conversation: AttentionEntry["conversation"],
  botName: string,
): AttentionEntry {
  return {
    kind: "question",
    question: q,
    conversation,
    conversationId: conversation?.id ?? q.chat,
    bot: q.bot,
    botName,
    detail: q.input.text,
    waitingOn: q.acting,
  };
}

function approvalEntry(
  card: Approval,
  conversation: AttentionEntry["conversation"],
  botName: string,
): AttentionEntry {
  return {
    kind: "approval",
    approval: card,
    conversation,
    conversationId: conversation?.id ?? card.chat,
    bot: card.bot,
    botName,
    detail: card.summary,
    waitingOn: card.acting ?? "u1",
  };
}

function controlEntry(options: {
  run: string;
  request?: string;
  text: string;
  chat: Chat;
  bot: Bot;
}): AttentionEntry {
  return {
    kind: "control_request",
    run: options.run,
    wait: {
      reason: "control_request",
      text: options.text,
      answer: null,
      ...(options.request === undefined ? {} : { request: options.request }),
    },
    conversation: options.chat,
    conversationId: options.chat.id,
    bot: options.bot.id,
    botName: options.bot.name,
    detail: options.text,
  };
}

function framesNamed(space: FakeSpace, name: string) {
  return space.frames.filter((frame) => frame.name === name);
}

function item(key: string): HTMLElement {
  const found = document.body.querySelector<HTMLElement>(`[data-attention-item="${key}"]`);
  if (!found) throw new Error(`no attention item ${key}`);
  return found;
}

function focusedItemKey(): string | null {
  return (
    document.activeElement?.closest("[data-attention-item]")?.getAttribute("data-attention-item") ??
    null
  );
}

function away() {
  localStorage.setItem(LAST_ACTIVE_KEY, String(Date.now() - 16 * 60_000));
}

interface AttentionHarnessOptions {
  setup?: (space: FakeSpace) => void;
  entries?: AttentionEntry[];
  boards?: BoardView[];
  groups?: Group[];
  bots?: Bot[];
  computers?: Computer[];
  openSheetInitially?: boolean;
  awayOnStart?: boolean;
}

// Mounts Roster + DigestCard + BoardRequestsSheet over one shared `createFakeSpace()`
// and `createDigestRuntime`, mirroring the shell's attention projection without `<App />`.
function mountAttentionSlice(options: AttentionHarnessOptions = {}) {
  const fake = createFakeSpace();
  const { space } = fake;
  options.setup?.(space);
  const commands = fake.createCommands() as unknown as Commands;
  void commands.subscribe({ onEvent: () => {} });

  const primaryBot: Bot = { ...space.bot, primary: true };
  const botsList = options.bots ?? [primaryBot, space.otherBot];
  const initialBoards = options.boards ?? space.boards;
  const initialGroups = options.groups ?? space.groups;
  const initialComputers = options.computers ?? space.computers;

  const [entries, setEntries] = createSignal<AttentionEntry[]>(options.entries ?? []);
  const [boards, setBoards] = createSignal<BoardView[]>(initialBoards);
  const [groups, setGroups] = createSignal<Group[]>(initialGroups);
  const [computerUpdates, setComputerUpdates] = createSignal<ComputerUpdateNotice[]>(
    space.computerUpdateNotices,
  );
  const [sheetOpen, setSheetOpen] = createSignal(options.openSheetInitially ?? false);
  const [chatState, setChatState] = createStore<ChatState>({
    ...emptyChatState(),
    bots: botsList,
    chats: [space.chat, space.otherChat],
    activeChat: space.chat,
    recentOutcomes: [...space.recentOutcomes],
    attentionLoaded: true,
  });

  const updateChat = (patch: Partial<ChatState>) => {
    setChatState((draft) => {
      Object.assign(draft, patch);
    });
  };

  const attentionGroups = createMemo(() =>
    projectAttentionGroups({
      entries: entries(),
      outcomes: chatState.recentOutcomes,
      boards: boards(),
      groups: groups(),
      account: space.account as Account,
    }),
  );

  const onChanged = vi.fn(() => {
    void commands.command("attention_list").then((res) => {
      setComputerUpdates(res.computer_updates ?? []);
      updateChat({ recentOutcomes: res.recent_outcomes ?? [] });
    });
  });

  const digestRuntime = createDigestRuntime({
    commands,
    chat: chatState,
    updateChat,
    accountId: () => space.account.id,
    waitingCount: () => attentionGroups().counts.waiting,
    activeConversation: () => chatState.activeChat,
    refreshAttention: onChanged,
  });
  activeRuntimes.push(digestRuntime);

  const digestView = createMemo(() => {
    const state = chatState.digest;
    if (state === null) return null;
    return {
      ...state,
      attention: attentionGroups(),
    };
  });

  const onOpenPage = vi.fn();
  const onOpenOutcome = vi.fn();
  const onOpenComputer = vi.fn();
  const onControlRequest = vi.fn();

  const closeSheet = () => {
    setSheetOpen(false);
    if (chatState.recentOutcomes.length > 0) {
      void digestRuntime.ack();
    }
  };

  const [rosterState] = createStore<FlatRosterProps>({
    account: space.account as Account,
    bots: botsList,
    users: space.users,
    chats: [space.chat, space.otherChat],
    groups: initialGroups,
    activeChat: space.chat,
    activeGroup: null,
    previews: {},
    statuses: {},
    progress: {},
    unread: {},
    get attention() {
      return entries();
    },
    get computerUpdates() {
      return computerUpdates();
    },
    get attentionGroups() {
      return attentionGroups();
    },
    workspaceFailed: false,
    readFailed: false,
    onRetryWorkspace: vi.fn(),
    libraryOpen: false,
    computers: initialComputers,
    models: space.models,
    providers: space.providers,
    canCreateBot: true,
    mobile: false,
    onDetails: vi.fn(),
    onDelete: vi.fn(),
    onCreateBot: async () => null,
    onChat: vi.fn(),
    onStart: vi.fn(),
    onNameBot: vi.fn(),
    onSearch: vi.fn(),
    searchOpen: false,
    newBotRequest: 0,
    onPlugins: vi.fn(),
    onSettings: vi.fn(),
    onSignOut: vi.fn(),
    onOpenAttention: () => setSheetOpen(true),
    notificationBusy: () => false,
    notificationMuted: () => false,
    onNotificationMute: async () => true,
  });

  const ports = rosterPorts(rosterState);

  if (options.awayOnStart) away();

  const view = render(() => (
    <div>
      <Roster {...ports} />
      <Show when={digestView()}>
        {(digest) => (
          <DigestCard
            digest={digest()}
            onToggle={() => digestRuntime.toggleCollapsed()}
            onDismiss={() => digestRuntime.dismiss()}
            onOpenSheet={() => setSheetOpen(true)}
            onOpenPage={onOpenPage}
          />
        )}
      </Show>
      <Show when={sheetOpen()}>
        <BoardRequestsSheet
          entries={entries()}
          outcomes={chatState.recentOutcomes}
          boards={boards()}
          groups={groups()}
          attentionGroups={attentionGroups()}
          users={space.users}
          bots={botsList}
          computers={initialComputers}
          computerUpdates={computerUpdates()}
          account={space.account as Account}
          commands={commands}
          vaultEntries={[]}
          onOpen={vi.fn()}
          onOpenOutcome={onOpenOutcome}
          onOpenPage={onOpenPage}
          onOpenComputer={onOpenComputer}
          onChanged={onChanged}
          onMarkSeen={() => void digestRuntime.ack()}
          onControlRequest={onControlRequest}
          onClose={closeSheet}
        />
      </Show>
    </div>
  ));

  digestRuntime.start();
  flush();

  return {
    fake,
    space,
    commands,
    view,
    chatState,
    updateChat,
    digestRuntime,
    entries,
    setEntries,
    boards,
    setBoards,
    groups,
    setGroups,
    computerUpdates,
    setComputerUpdates,
    sheetOpen,
    setSheetOpen,
    onChanged,
    onOpenPage,
    onOpenOutcome,
    onOpenComputer,
    onControlRequest,
  };
}

describe("BoardRequestsSheet slice behaviors", () => {
  it("covers Chat, Group, and Board requests and answers each in place", async () => {
    const board = boardFixture();
    const group = groupFixture();
    const qChat = question("q-chat", "h1");
    const qGroup = question("q-group", "g1");
    const qBoard = { ...question("q-board", "board1"), bot: "b2" };

    const { space, view } = mountAttentionSlice({
      setup: (s) => {
        s.boards = [board];
        s.groups = [group];
        s.questions = [qChat, qGroup, qBoard];
        s.recentOutcomes = [outcome({ task: "t1" })];
      },
      entries: [
        questionEntry(qBoard, null, "Quill"),
        questionEntry(qGroup, group, "Scout"),
        questionEntry(qChat, { id: "h1", owner: "u1", bot: "b1" } as Chat, "Scout"),
      ],
    });

    const inbox = view.container.querySelector<HTMLButtonElement>("[data-attention-inbox]");
    if (!inbox) throw new Error("missing attention inbox button");
    expect(inbox.getAttribute("aria-label")).toBe("Waiting on you");
    expect(inbox.textContent).toBe("");
    flush(() => fireEvent.click(inbox));

    const dialog = await waitFor(() =>
      screen.getByRole("dialog", { name: "Waiting and progress" }),
    );
    for (const key of ["q-chat", "q-group", "q-board"]) {
      expect(item(key)).toBeTruthy();
    }
    expect(dialog.querySelector('[data-completed-task="t1"]')).toBeTruthy();

    // Answer the Chat Question in place.
    const chatItem = item("q-chat");
    flush(() => fireEvent.click(within(chatItem).getByRole("button", { name: /Staging/ })));
    flush(() => fireEvent.click(within(chatItem).getByRole("button", { name: "Send" })));
    await waitFor(() => expect(framesNamed(space, "question_decide")).toHaveLength(1));
    await waitFor(() =>
      expect(document.body.querySelector('[data-settled-item="q-chat"]')).toBeTruthy(),
    );

    // Arrow keys move focus from the first row to the next and back.
    const first = item("q-board");
    const focusable = within(first).getByRole("button", { name: /Staging/ });
    focusable.focus();
    expect(document.activeElement).toBe(focusable);
    flush(() => fireEvent.keyDown(focusable, { key: "ArrowDown" }));
    expect(focusedItemKey()).toBe("q-group");
    flush(() => fireEvent.keyDown(document.activeElement as Element, { key: "ArrowUp" }));
    expect(focusedItemKey()).toBe("q-board");
    flush(() => fireEvent.keyDown(document.activeElement as Element, { key: "ArrowUp" }));
    expect(focusedItemKey()).toBe("q-board");

    // Answer the Board Question and Group Question too.
    for (const key of ["q-board", "q-group"]) {
      const row = item(key);
      flush(() => fireEvent.click(within(row).getByRole("button", { name: /Staging/ })));
      flush(() => fireEvent.click(within(row).getByRole("button", { name: "Send" })));
    }
    await waitFor(() => expect(framesNamed(space, "question_decide")).toHaveLength(3));

    // Settled rows clear, but unread completed outcome keeps the sheet open.
    await waitFor(
      () => expect(document.body.querySelectorAll("[data-settled-item]")).toHaveLength(0),
      { timeout: 3_000 },
    );
    expect(screen.getByRole("dialog", { name: "Waiting and progress" })).toBeTruthy();
    expect(document.body.querySelector('[data-completed-task="t1"]')).toBeTruthy();

    // Mark seen sends the newest outcome seq, then Close leaves.
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Mark seen" })));
    await waitFor(() => expect(framesNamed(space, "digest_ack")).toHaveLength(1));
    expect(framesNamed(space, "digest_ack")[0]?.args).toEqual({ up_to_seq: "10" });
    expect(space.digestAcks).toBe(1);
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Close" })));
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Waiting and progress" })).toBeNull(),
    );
  });

  it("approves a Chat Approval and retries a failed Board Task in place", async () => {
    const board = boardFixture();
    const card = approval();
    const failedOutcome = outcome({
      task: "t2",
      title: "Broken run",
      state: "failed",
      result_hint: "Network down",
    });

    const { space } = mountAttentionSlice({
      setup: (s) => {
        s.boards = [board];
        s.approvals = [card];
        s.recentOutcomes = [failedOutcome];
      },
      entries: [approvalEntry(card, { id: "h1", owner: "u1", bot: "b1" } as Chat, "Scout")],
      openSheetInitially: true,
    });

    const approvalRow = await waitFor(() => item("a1"));
    flush(() => fireEvent.click(within(approvalRow).getByRole("button", { name: "Allow once" })));
    await waitFor(() => expect(framesNamed(space, "approval_decide")).toHaveLength(1));
    expect(framesNamed(space, "approval_decide")[0]?.args).toEqual({
      approval: "a1",
      allow: true,
      lasting: false,
    });

    const failed = item("task:t2:10");
    flush(() => fireEvent.click(within(failed).getByRole("button", { name: "Retry" })));
    await waitFor(() => expect(framesNamed(space, "task_reopen")).toHaveLength(1));
    expect(framesNamed(space, "task_reopen")[0]?.args).toEqual({ task: "t2" });
  });

  it("offers Always allow on a solo Board approval from the sheet and sends a lasting answer", async () => {
    const board = boardFixture();
    const card = boardApproval();
    const { space } = mountAttentionSlice({
      setup: (s) => {
        s.boards = [board];
        s.approvals = [card];
      },
      entries: [approvalEntry(card, null, "Quill")],
      openSheetInitially: true,
    });

    const row = await waitFor(() => item("a-board"));
    flush(() => fireEvent.click(within(row).getByRole("button", { name: "Always allow" })));
    await waitFor(() =>
      expect(space.decisions).toContainEqual({
        approval: "a-board",
        allow: true,
        lasting: true,
      }),
    );
  });

  it("keeps a shared Board approval one-time from the sheet", async () => {
    const sharedBoard = boardFixture({
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "user", id: "u2" }, role: "read" },
        { member: { kind: "bot", id: "b2" }, added_by: "u1", role: "post" },
      ],
    });
    const card = boardApproval({ approval: "a-shared" });
    const { space } = mountAttentionSlice({
      setup: (s) => {
        s.boards = [sharedBoard];
        s.approvals = [card];
      },
      entries: [approvalEntry(card, null, "Quill")],
      openSheetInitially: true,
    });

    const row = await waitFor(() => item("a-shared"));
    expect(within(row).queryByRole("button", { name: "Always allow" })).toBeNull();
    flush(() => fireEvent.click(within(row).getByRole("button", { name: "Allow once" })));
    await waitFor(() =>
      expect(space.decisions).toContainEqual({
        approval: "a-shared",
        allow: true,
        lasting: false,
      }),
    );
  });

  it("lets the machine owner allow all their Bots from a shared Board sheet", async () => {
    const sharedBoard = boardFixture({
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "user", id: "u2" }, role: "read" },
        { member: { kind: "bot", id: "b2" }, added_by: "u1", role: "post" },
      ],
    });
    const card = boardApproval({
      approval: "a-first",
      reason: "first_use_local",
      tool: "shell",
      summary: "printf hi",
      computer: "p1",
      lasting_scope: { local_computer: { computer: "p1" } },
    });
    const { space } = mountAttentionSlice({
      setup: (s) => {
        s.boards = [sharedBoard];
        s.approvals = [card];
      },
      entries: [approvalEntry(card, null, "Quill")],
      openSheetInitially: true,
    });

    const row = await waitFor(() => item("a-first"));
    const allowAll = await waitFor(() =>
      within(row).getByRole("button", { name: "Allow all Bots on Workstation" }),
    );
    flush(() => fireEvent.click(allowAll));
    await waitFor(() =>
      expect(space.decisions).toContainEqual({
        approval: "a-first",
        allow: true,
        lasting: true,
      }),
    );
  });

  it("settles Not now in place without leaving the Chat", async () => {
    const fake = createFakeSpace();
    const otherBot = { ...fake.space.otherBot, computer: "p5" };
    const otherChat = { id: "h2", owner: "u1", bot: "b2" } as unknown as Chat;

    const { space, onControlRequest } = mountAttentionSlice({
      setup: (s) => {
        s.otherBot.computer = "p5";
      },
      bots: [{ ...fake.space.bot, primary: true }, otherBot],
      entries: [
        controlEntry({
          run: "r2",
          request: "q2",
          text: "Sign in to the bank.",
          chat: otherChat,
          bot: otherBot,
        }),
      ],
      openSheetInitially: true,
    });

    const row = await waitFor(() => item("q2"));
    flush(() => fireEvent.click(within(row).getByRole("button", { name: "Not now" })));
    await waitFor(() =>
      expect(space.takeovers).toEqual([{ run: "r2", request: "q2", take_control: false }]),
    );
    await waitFor(() =>
      expect(document.body.querySelector('[data-settled-item="q2"]')).toBeTruthy(),
    );
    expect(screen.getByRole("dialog", { name: "Waiting and progress" })).toBeTruthy();
    expect(onControlRequest).not.toHaveBeenCalled();
  });

  it("settles Local assistance in the sheet without opening the Bot's Chat", async () => {
    const fake = createFakeSpace();
    const otherBot = { ...fake.space.otherBot, computer: fake.space.computer.id };
    const otherChat = { id: "h2", owner: "u1", bot: "b2" } as unknown as Chat;

    const { space, onControlRequest } = mountAttentionSlice({
      setup: (s) => {
        s.otherBot.computer = s.computer.id;
        s.controlRequestReply = {
          status: "declined",
          run_status: "running",
          waiting: null,
        };
      },
      bots: [{ ...fake.space.bot, primary: true }, otherBot],
      entries: [
        controlEntry({
          run: "r2",
          request: "q2",
          text: "Sign in to Notes, then tell me.",
          chat: otherChat,
          bot: otherBot,
        }),
      ],
      openSheetInitially: true,
    });

    const row = await waitFor(() => item("q2"));
    await waitFor(() => expect(row.textContent).toContain("Needs your help"));
    expect(row.textContent).not.toContain("Use a remote client");
    flush(() =>
      fireEvent.click(within(row).getByRole("button", { name: "I've handled it, continue" })),
    );
    await waitFor(() =>
      expect(space.takeovers).toEqual([
        { run: "r2", request: "q2", take_control: true, handled: true },
      ]),
    );
    await waitFor(() =>
      expect(document.body.querySelector('[data-settled-item="q2"]')).toBeTruthy(),
    );
    expect(onControlRequest).not.toHaveBeenCalled();
  });

  it("refuses a takeover wait without a request identity instead of inventing one", async () => {
    const fake = createFakeSpace();
    const { space, onChanged } = mountAttentionSlice({
      entries: [
        controlEntry({
          run: "r3",
          text: "Stale wait",
          chat: fake.space.chat,
          bot: fake.space.bot,
        }),
      ],
      openSheetInitially: true,
    });

    const row = await waitFor(() => item("r3"));
    flush(() => fireEvent.click(within(row).getByRole("button", { name: "Not now" })));
    await waitFor(() => expect(onChanged).toHaveBeenCalled());
    expect(space.takeovers).toEqual([]);
    expect(screen.getByRole("alert").textContent).toContain("This request changed");
  });

  it("focuses the inline action first and walks into recently finished rows", async () => {
    const board = boardFixture();
    const card = boardApproval();
    const scroll = vi.fn();
    const original = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = scroll as unknown as typeof Element.prototype.scrollIntoView;
    try {
      mountAttentionSlice({
        setup: (s) => {
          s.boards = [board];
          s.approvals = [card];
          s.recentOutcomes = [outcome({ task: "t1" })];
        },
        entries: [approvalEntry(card, null, "Quill")],
        openSheetInitially: true,
      });

      await waitFor(() => expect(item("a-board")).toBeTruthy());
      await waitFor(() => expect(document.activeElement?.textContent?.trim()).toBe("Allow once"));

      flush(() =>
        fireEvent.keyDown(document.activeElement as HTMLElement, {
          key: "ArrowDown",
          altKey: true,
        }),
      );
      expect(focusedItemKey()).toBe("a-board");

      flush(() =>
        fireEvent.keyDown(document.activeElement as HTMLElement, {
          key: "ArrowDown",
          ctrlKey: true,
        }),
      );
      expect(focusedItemKey()).toBe("a-board");

      flush(() => fireEvent.keyDown(document.activeElement as HTMLElement, { key: "ArrowDown" }));
      expect(focusedItemKey()).toBe("completed:t1:10");
      expect(scroll).toHaveBeenCalledWith({ block: "nearest" });
    } finally {
      if (original) Element.prototype.scrollIntoView = original;
      else Reflect.deleteProperty(Element.prototype, "scrollIntoView");
    }
  });

  it("keeps the compact attention entry silent when a Computer only has an update available", () => {
    const { view } = mountAttentionSlice({
      setup: (s) => {
        s.computerUpdateNotices = [
          {
            computer_id: s.computer.id,
            name: "Workstation",
            status: "update_available",
            target_version: "2099.12.99",
          },
        ];
      },
    });
    expect(view.container.querySelector("[data-attention-inbox]")).toBeNull();
  });

  it("names retryable work without requests and shows only real group copy", async () => {
    const board = boardFixture();
    const { view } = mountAttentionSlice({
      setup: (s) => {
        s.boards = [board];
        s.recentOutcomes = [
          outcome({ task: "t-fail", title: "Retry me", state: "failed", result_hint: "Lost link" }),
        ];
      },
    });
    const inbox = view.container.querySelector<HTMLButtonElement>("[data-attention-inbox]");
    if (!inbox) throw new Error("missing attention inbox button");
    expect(inbox.getAttribute("aria-label")).toBe("Can retry");
    expect(inbox.textContent).toBe("");

    flush(() => fireEvent.click(inbox));
    const dialog = await waitFor(() =>
      screen.getByRole("dialog", { name: "Waiting and progress" }),
    );
    expect(dialog.textContent).toContain("Retry me");
    expect(within(dialog).queryByRole("heading", { name: /Waiting on you/ })).toBeNull();
  });

  it("keeps completed deliverables after the last question is answered and sends no chat message", async () => {
    const board = boardFixture();
    const qWait = question("q-wait", "h1");
    const { space } = mountAttentionSlice({
      setup: (s) => {
        s.boards = [board];
        s.questions = [qWait];
        s.recentOutcomes = [
          outcome({
            task: "t-kept",
            title: "Finished deck",
            files: [{ id: "f1", name: "deck.pdf" }],
          }),
        ];
      },
      entries: [questionEntry(qWait, { id: "h1", owner: "u1", bot: "b1" } as Chat, "Scout")],
      openSheetInitially: true,
    });

    const row = await waitFor(() => item("q-wait"));
    const messagesBefore = framesNamed(space, "message_send").length;
    flush(() => fireEvent.click(within(row).getByRole("button", { name: /Staging/ })));
    flush(() => fireEvent.click(within(row).getByRole("button", { name: "Send" })));
    await waitFor(() => expect(framesNamed(space, "question_decide")).toHaveLength(1));
    expect(framesNamed(space, "message_send")).toHaveLength(messagesBefore);
    await waitFor(() =>
      expect(document.body.querySelector('[data-settled-item="q-wait"]')).toBeTruthy(),
    );
    expect(document.body.querySelector('[data-completed-task="t-kept"]')).toBeTruthy();
    expect(screen.getByRole("dialog", { name: "Waiting and progress" })).toBeTruthy();
  });

  it("recomputes retry eligibility when authority is revoked while the sheet is open", async () => {
    const board = boardFixture();
    const { setBoards } = mountAttentionSlice({
      setup: (s) => {
        s.boards = [board];
        s.recentOutcomes = [
          outcome({
            task: "t-fail",
            title: "Transcribe",
            state: "failed",
            result_hint: "Lost link",
          }),
        ];
      },
      openSheetInitially: true,
    });

    await waitFor(() =>
      expect(document.body.querySelector('[data-retry-task="t-fail"]')).toBeTruthy(),
    );

    flush(() =>
      setBoards([
        boardFixture({
          owner: "u2",
          members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
        }),
      ]),
    );

    const dialog = screen.getByRole("dialog", { name: "Waiting and progress" });
    await waitFor(() => {
      expect(dialog.querySelector('[data-retry-task="t-fail"]')).toBeNull();
      const progress = within(dialog)
        .getByRole("heading", { name: /Progress/ })
        .closest("section");
      expect(progress?.textContent).toContain("Transcribe");
    });
    expect(within(dialog).queryByRole("heading", { name: /Can retry/ })).toBeNull();
    expect(within(dialog).queryByRole("heading", { name: /Completed/ })).toBeNull();
  });
});

describe("Primary Bot digest card and shared counts slice behaviors", () => {
  it("names a required Computer update on the Primary Bot digest card", async () => {
    const { view } = mountAttentionSlice({
      setup: (s) => {
        s.computerUpdateNotices = [
          {
            computer_id: s.computer.id,
            name: "Workstation",
            status: "update_required",
            target_version: "2099.12.99",
          },
        ];
        s.recentOutcomes = [
          outcome({ task: "t-done-1", title: "Done one", seq: "10" }),
          outcome({ task: "t-done-2", title: "Done two", seq: "11" }),
        ];
        s.digestSnapshot = {
          summary: "Two updates.",
          summary_source: "model",
          fingerprint: "fp-computer-update",
        };
      },
      awayOnStart: true,
    });

    const card = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>(
        '[data-digest-fingerprint="fp-computer-update"]',
      );
      if (!found) throw new Error("digest card not rendered");
      return found;
    });
    expect(card.textContent).toContain("1 computer needs an update");
    expect(card.textContent).not.toContain("2099.12.99");
    const row = card.querySelector<HTMLButtonElement>('[data-digest-group="computers"]');
    if (!row) throw new Error("no digest computer update row");
    flush(() => fireEvent.click(row));
    await waitFor(() =>
      expect(screen.getByRole("dialog", { name: "Waiting and progress" })).toBeTruthy(),
    );
  });

  it("opens one card on return with a backlog and stays quiet on a normal visit", async () => {
    const { space, view } = mountAttentionSlice({
      setup: (s) => {
        s.recentOutcomes = [outcome({ task: "t1" }), outcome({ task: "t2", title: "Second" })];
        s.digestSnapshot = {
          summary: "Two tasks finished while you were away.",
          summary_source: "model",
          fingerprint: "fp-1",
        };
      },
      awayOnStart: true,
    });

    await waitFor(() => expect(view.container.querySelector("[data-digest-card]")).toBeTruthy());
    const cards = view.container.querySelectorAll("[data-digest-card]");
    expect(cards).toHaveLength(1);
    const card = cards[0] as HTMLElement;
    expect(card.textContent).toContain("Two tasks finished while you were away.");
    expect(card.textContent).toContain("2 completed");
    expect(framesNamed(space, "digest_snapshot")).toHaveLength(1);
    expect(framesNamed(space, "digest_snapshot")[0]?.args).toEqual({ locale: "en-US" });
    expect(view.container.querySelector("[data-attention-inbox]")).toBeNull();

    // Folding keeps the same card and the same backlog.
    const fold = within(card).getByRole("button", { name: t("digest.collapse") });
    const bodyId = fold.getAttribute("aria-controls") ?? "";
    flush(() => fireEvent.click(fold));
    const body = document.getElementById(bodyId);
    expect(body).toBeTruthy();
    expect(body?.hidden).toBe(true);
    expect(card.querySelector("header")?.textContent).toContain("2 completed");
    expect(framesNamed(space, "digest_ack")).toHaveLength(0);

    // Dismissing removes the card and marks the backlog seen.
    flush(() => fireEvent.click(within(card).getByRole("button", { name: t("digest.dismiss") })));
    await waitFor(() => expect(view.container.querySelector("[data-digest-card]")).toBeNull());
    expect(framesNamed(space, "digest_ack")).toHaveLength(1);
    expect(framesNamed(space, "digest_ack")[0]?.args).toEqual({ up_to_seq: "10" });
  });

  it("stays silent in real time at one item and on an ordinary visit", async () => {
    const { space, view, digestRuntime } = mountAttentionSlice({
      setup: (s) => {
        s.recentOutcomes = [outcome({ task: "t1" })];
      },
    });

    expect(view.container.querySelector("[data-attention-inbox]")).toBeNull();
    expect(view.container.querySelector("[data-digest-card]")).toBeNull();
    expect(framesNamed(space, "digest_snapshot")).toHaveLength(0);

    digestRuntime.noteUserMessage("summarize this file");
    digestRuntime.noteUserMessage("Fix HTTP status 500");
    await Promise.resolve();
    expect(framesNamed(space, "digest_snapshot")).toHaveLength(0);

    digestRuntime.noteUserMessage("show me progress");
    await waitFor(() => expect(framesNamed(space, "digest_snapshot")).toHaveLength(1));
    expect(view.container.querySelector("[data-digest-card]")).toBeNull();
  });

  it("opens on a progress question and refreshes the same card in place", async () => {
    const { space, view, digestRuntime, updateChat } = mountAttentionSlice({
      setup: (s) => {
        s.recentOutcomes = [outcome({ task: "t1" }), outcome({ task: "t2", title: "Second" })];
        s.digestSnapshot = {
          summary: "Two tasks finished.",
          summary_source: "model",
          fingerprint: "fp-1",
        };
      },
    });

    digestRuntime.noteUserMessage("show me progress");
    await waitFor(() =>
      expect(view.container.querySelector('[data-digest-fingerprint="fp-1"]')).toBeTruthy(),
    );
    expect(view.container.querySelectorAll("[data-digest-card]")).toHaveLength(1);

    const three = [
      outcome({ task: "t1" }),
      outcome({ task: "t2", title: "Second" }),
      outcome({ task: "t3", title: "Third" }),
    ];
    space.recentOutcomes = three;
    space.digestSnapshot = {
      summary: "Three tasks finished.",
      summary_source: "model",
      fingerprint: "fp-2",
    };
    flush(() => updateChat({ recentOutcomes: three }));
    await digestRuntime.refresh("refresh");
    await waitFor(() =>
      expect(view.container.querySelector('[data-digest-fingerprint="fp-2"]')).toBeTruthy(),
    );
    const cards = view.container.querySelectorAll("[data-digest-card]");
    expect(cards).toHaveLength(1);
    expect(cards[0]?.textContent).toContain("Three tasks finished.");
    expect(view.container.querySelector('[data-digest-fingerprint="fp-1"]')).toBeNull();
  });

  it("opens a digest File through the desktop bridge without leaving the page", async () => {
    const openSpaceFile = desktopBridge();
    const { view } = mountAttentionSlice({
      setup: (s) => {
        s.recentOutcomes = [
          outcome({
            task: "t1",
            files: [{ id: "f1", name: "report.txt" }],
          }),
          outcome({ task: "t2", title: "Second" }),
        ];
        s.digestSnapshot = {
          summary: "Two tasks finished.",
          summary_source: "model",
          fingerprint: "fp-1",
        };
      },
      awayOnStart: true,
    });

    const card = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>("[data-digest-card]");
      if (!found) throw new Error("digest card missing");
      return found;
    });
    const entry = card.querySelector<HTMLButtonElement>('[data-digest-file="f1"]');
    if (!entry) throw new Error("desktop file entry missing");
    expect(entry.tagName).toBe("BUTTON");

    flush(() => fireEvent.click(entry));
    await waitFor(() => expect(openSpaceFile).toHaveBeenCalledWith("f1", "report.txt"));
    await waitFor(() => expect(entry.disabled).toBe(false));

    openSpaceFile.mockResolvedValueOnce({ ok: false, error: "The file could not be opened." });
    flush(() => fireEvent.click(entry));
    await waitFor(() => expect(card.textContent).toContain("The file could not be opened."));
  });

  it("refreshes the one card when the composition changes at the same backlog count", async () => {
    const { space, view, digestRuntime, updateChat } = mountAttentionSlice({
      setup: (s) => {
        s.recentOutcomes = [
          outcome({ task: "t1", seq: "10" }),
          outcome({ task: "t2", seq: "20", title: "Second" }),
        ];
        s.digestSnapshot = {
          summary: "Two tasks finished.",
          summary_source: "model",
          fingerprint: "fp-1",
        };
      },
      awayOnStart: true,
    });

    await waitFor(() =>
      expect(view.container.querySelector('[data-digest-fingerprint="fp-1"]')).toBeTruthy(),
    );
    expect(framesNamed(space, "digest_snapshot")).toHaveLength(1);

    const swapped = [
      outcome({ task: "t2", seq: "20", title: "Second" }),
      outcome({ task: "t3", seq: "30", title: "Third" }),
    ];
    space.recentOutcomes = swapped;
    space.digestSnapshot = {
      summary: "Two tasks remain.",
      summary_source: "model",
      fingerprint: "fp-2",
    };
    flush(() => updateChat({ recentOutcomes: swapped }));
    await digestRuntime.refresh("refresh");
    await waitFor(() =>
      expect(view.container.querySelector('[data-digest-fingerprint="fp-2"]')).toBeTruthy(),
    );
    expect(framesNamed(space, "digest_snapshot")).toHaveLength(2);
  });

  it("uses the Chinese digest copy and sends the Chinese locale", async () => {
    flush(() => setLocale("zh-CN"));
    const { space, view } = mountAttentionSlice({
      setup: (s) => {
        s.recentOutcomes = [outcome({ task: "t1" }), outcome({ task: "t2", title: "Second" })];
        s.digestSnapshot = {
          summary: "两项任务已完成。",
          summary_source: "model",
          fingerprint: "fp-zh",
        };
      },
      awayOnStart: true,
    });

    const card = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>("[data-digest-card]");
      if (!found) throw new Error("digest card missing");
      return found;
    });
    expect(card.textContent).toContain("2 项已完成");
    expect(view.container.querySelector("[data-attention-inbox]")).toBeNull();
    expect(framesNamed(space, "digest_snapshot")[0]?.args).toEqual({ locale: "zh-CN" });
  });

  it("names waiting requests and their batch on the card when something waits", async () => {
    const fake = createFakeSpace();
    const { view } = mountAttentionSlice({
      setup: (s) => {
        s.recentOutcomes = [outcome({ task: "t1" })];
        s.digestSnapshot = {
          waiting: 1,
          unread_outcomes: 1,
          backlog: 2,
          summary: "One request waits and one task finished.",
          summary_source: "model",
          fingerprint: "fp-wait",
        };
      },
      entries: [
        controlEntry({
          run: "r1",
          request: "q1",
          text: "Sign in to the bank.",
          chat: fake.space.chat,
          bot: fake.space.bot,
        }),
      ],
      awayOnStart: true,
    });

    const card = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>(
        '[data-digest-fingerprint="fp-wait"]',
      );
      if (!found) throw new Error("digest card missing");
      return found;
    });
    expect(card.textContent).toContain("1 waiting for you");
    expect(view.container.querySelector("[data-attention-inbox]")?.getAttribute("aria-label")).toBe(
      "Waiting on you",
    );
    const open = card.querySelector<HTMLButtonElement>("[data-digest-open]");
    if (!open) throw new Error("missing digest open button");
    flush(() => fireEvent.click(open));
    await waitFor(() =>
      expect(screen.getByRole("dialog", { name: "Waiting and progress" })).toBeTruthy(),
    );
  });

  it("shows one set of real counts in the roster, sheet, and digest", async () => {
    flush(() => setLocale("zh-CN"));
    const board = boardFixture();
    const qWait = question("q-wait", "h1");
    const appCard = approval();
    const { space, view } = mountAttentionSlice({
      setup: (s) => {
        s.boards = [board];
        s.questions = [qWait];
        s.approvals = [appCard];
        s.recentOutcomes = [
          outcome({
            task: "t-done-1",
            title: "Three files",
            seq: "10",
            files: [
              { id: "f1", name: "one.pdf" },
              { id: "f2", name: "two.pdf" },
              { id: "f3", name: "three.pdf" },
            ],
            pages: [{ id: "pg1", title: "Plan" }],
          }),
          outcome({ task: "t-done-2", title: "Second", seq: "11" }),
          outcome({
            task: "t-fail",
            title: "Transcribe",
            seq: "12",
            state: "failed",
            result_hint: "连接中断",
          }),
        ];
        s.digestSnapshot = {
          summary: "两项等你回应，一项可重试，两项已完成。",
          summary_source: "model",
          fingerprint: "fp-w1",
        };
      },
      entries: [
        questionEntry(qWait, { id: "h1", owner: "u1", bot: "b1" } as Chat, "Scout"),
        approvalEntry(appCard, { id: "h1", owner: "u1", bot: "b1" } as Chat, "Scout"),
      ],
      awayOnStart: true,
    });

    const card = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>('[data-digest-fingerprint="fp-w1"]');
      if (!found) throw new Error("digest card missing");
      return found;
    });

    const inbox = view.container.querySelector<HTMLButtonElement>("[data-attention-inbox]");
    if (!inbox) throw new Error("missing attention inbox button");
    expect(inbox.getAttribute("aria-label")).toBe("等你回应");
    expect(inbox.textContent).toBe("");

    expect(card.textContent).toContain("2 件等你回应");
    expect(card.textContent).toContain("1 项可重试");
    expect(card.textContent).toContain("2 项已完成");
    expect(card.textContent).toContain("three.pdf");
    expect(
      [...card.querySelectorAll("[data-digest-group]")].map((node) =>
        node.getAttribute("data-digest-group"),
      ),
    ).toEqual(["waiting", "retryable", "done"]);

    flush(() => fireEvent.click(within(card).getByRole("button", { name: t("digest.collapse") })));
    expect(card.querySelector("header")?.textContent).toContain("2 件等你回应");
    expect(card.querySelector("header")?.textContent).not.toContain("5");

    flush(() => fireEvent.click(inbox));
    const sheet = await waitFor(() => screen.getByRole("dialog"));
    expect(within(sheet).getByRole("heading", { name: /等你回应/ }).textContent).toContain("2");
    expect(within(sheet).getByRole("heading", { name: /可重试/ }).textContent).toContain("1");
    expect(within(sheet).getByRole("heading", { name: /已完成/ }).textContent).toContain("2");
    expect(sheet.querySelectorAll("[data-completed-task]")).toHaveLength(2);
    expect(sheet.querySelector('[data-completed-task="t-done-1"]')?.textContent).toContain(
      "one.pdf",
    );
    expect(sheet.querySelector("[data-mark-seen]")).toBeNull();
    expect(framesNamed(space, "digest_snapshot")).toHaveLength(1);
  });

  it("never presents a failed Task's Files as completed deliverables", async () => {
    const board = boardFixture();
    const { view } = mountAttentionSlice({
      setup: (s) => {
        s.boards = [board];
        s.recentOutcomes = [
          outcome({ task: "t-done", title: "Finished", seq: "10" }),
          outcome({
            task: "t-fail",
            title: "Failed",
            state: "failed",
            seq: "11",
            files: [{ id: "failed-file", name: "not-delivered.pdf" }],
          }),
        ];
        s.digestSnapshot = {
          summary: "One finished and one failed.",
          summary_source: "model",
          fingerprint: "fp-failed-files",
        };
      },
      awayOnStart: true,
    });

    const card = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>(
        '[data-digest-fingerprint="fp-failed-files"]',
      );
      if (!found) throw new Error("digest card missing");
      return found;
    });
    expect(card.textContent).toContain("1 completed");
    expect(card.textContent).toContain("1 to retry");
    expect(card.textContent).not.toContain("not-delivered.pdf");
    expect(card.querySelector('[data-digest-file="failed-file"]')).toBeNull();
    expect(card.querySelector("[data-digest-file]")).toBeNull();
  });

  it("marks only the shown batch on close and leaves a later unread result", async () => {
    const board = boardFixture();
    const { space } = mountAttentionSlice({
      setup: (s) => {
        s.boards = [board];
        s.recentOutcomes = [
          outcome({ task: "t-fail", title: "Failed", state: "failed", seq: "9" }),
          outcome({ task: "t-done", title: "Shown", seq: "10" }),
        ];
      },
      openSheetInitially: true,
    });

    const dialog = await waitFor(() =>
      screen.getByRole("dialog", { name: "Waiting and progress" }),
    );
    expect(dialog.querySelector("[data-mark-seen]")).toBeNull();

    // A newer result arrives after the sheet opened.
    space.recentOutcomes = [
      outcome({ task: "t-fail", title: "Failed", state: "failed", seq: "9" }),
      outcome({ task: "t-done", title: "Shown", seq: "10" }),
      outcome({ task: "t-later", title: "Later", seq: "11" }),
    ];
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(framesNamed(space, "digest_ack")).toHaveLength(1));
    expect(framesNamed(space, "digest_ack")[0]?.args).toEqual({ up_to_seq: "10" });
    expect(space.recentOutcomes.map((row) => row.seq)).toEqual(["11"]);
  });

  it("uses the singular progress label for one read-only failure", async () => {
    const { view } = mountAttentionSlice({
      setup: (s) => {
        s.boards = [boardFixture({ archived: true })];
        s.recentOutcomes = [
          outcome({ task: "t-done", title: "Done", seq: "10" }),
          outcome({
            task: "t-progress-1",
            title: "Stuck",
            state: "failed",
            seq: "11",
            result_hint: "Lost link",
          }),
        ];
        s.digestSnapshot = {
          summary: "One progress update.",
          summary_source: "model",
          fingerprint: "fp-progress-1",
        };
      },
      awayOnStart: true,
    });

    const card = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>(
        '[data-digest-fingerprint="fp-progress-1"]',
      );
      if (!found) throw new Error("digest card missing");
      return found;
    });
    expect(card.querySelector('[data-digest-group="progress"]')?.textContent).toContain(
      "1 progress update",
    );
    expect(view.container.querySelector("[data-attention-inbox]")).toBeNull();
  });

  it("uses the plural progress label and keeps both Chinese forms correct", async () => {
    const { view } = mountAttentionSlice({
      setup: (s) => {
        s.boards = [boardFixture({ archived: true })];
        s.recentOutcomes = [
          outcome({ task: "t-done", title: "Done", seq: "10" }),
          outcome({ task: "t-progress-1", title: "Stuck one", state: "failed", seq: "11" }),
          outcome({ task: "t-progress-2", title: "Stuck two", state: "failed", seq: "12" }),
        ];
        s.digestSnapshot = {
          summary: "Two progress updates.",
          summary_source: "model",
          fingerprint: "fp-progress-2",
        };
      },
      awayOnStart: true,
    });

    const card = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>(
        '[data-digest-fingerprint="fp-progress-2"]',
      );
      if (!found) throw new Error("digest card missing");
      return found;
    });
    expect(card.querySelector('[data-digest-group="progress"]')?.textContent).toContain(
      "2 progress updates",
    );
    expect(view.container.querySelector("[data-attention-inbox]")).toBeNull();
    expect(t("attention.count.progress.one", { count: 1 }, "zh-CN")).toBe("1 项进展");
    expect(t("attention.count.progress.other", { count: 2 }, "zh-CN")).toBe("2 项进展");
  });
});
