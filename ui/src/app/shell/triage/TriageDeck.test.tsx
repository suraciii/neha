import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  Approval,
  AttentionEntry,
  AttentionItem,
  BoardTaskOutcome,
  Bot,
  Commands,
  Message,
  OutgoingDraft,
  QuestionView,
  SummonAttentionItem,
  TaskRequestAttentionItem,
  VaultRequest,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { attentionId } from "@/shared/lib/domain";
import { closeShortcutLayer, forgetShortcutLayers } from "@/shared/lib/interaction";
import { stubMatchMedia } from "@/test/browserEnv";
import BoardRequestsSheet from "../BoardRequestsSheet";

const account: Account = {
  id: "u1",
  display_name: "Ada",
  is_admin: true,
  role: "owner",
};

const BOT: Bot = {
  id: "b1",
  name: "Scout",
  owner: "u1",
  picture: null,
} as unknown as Bot;

const BUILDER: Bot = {
  id: "b2",
  name: "Builder",
  owner: "u1",
  picture: null,
} as unknown as Bot;

function approvalEntry(overrides: Partial<Approval> = {}): AttentionEntry {
  const approval: Approval = {
    approval: "a1",
    run: "r1",
    bot: "b1",
    chat: "h1",
    action: "act1",
    step: 1,
    tool: "shell",
    summary: "Run a command",
    reason: "rule",
    rule: null,
    ...overrides,
  } as Approval;
  return {
    kind: "approval",
    approval,
    conversation: { id: approval.chat, bot: approval.bot } as AttentionEntry["conversation"],
    bot: approval.bot,
    botName: "Scout",
    detail: approval.summary,
    waitingOn: "u1",
  } as AttentionEntry;
}

function questionEntry(id = "q1", chat = "h2"): AttentionEntry {
  const question: QuestionView = {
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
    input: { text: "Which environment?", options: ["Staging", "Production"] },
    decision: null,
    expired: false,
    expires_at: null,
    closed: false,
    seq: "1",
  } as QuestionView;
  return {
    kind: "question",
    question,
    conversation: { id: chat, bot: "b1" } as AttentionEntry["conversation"],
    bot: "b1",
    botName: "Scout",
    detail: "Which environment?",
    waitingOn: "u1",
  } as AttentionEntry;
}

function credentialEntry(): AttentionEntry {
  const request: VaultRequest = {
    request: "v1",
    run: "r1",
    chat: "h1",
    bot: "b1",
    kind: "secret",
    name: "site-api-key",
    label: "Site login",
    purpose: "Sign in to the site.",
    saved: false,
    declined: false,
  };
  return {
    kind: "credential",
    request,
    conversation: { id: "h1", bot: "b1" } as AttentionEntry["conversation"],
    bot: "b1",
    botName: "Scout",
    detail: "Site login",
    waitingOn: "u1",
  } as AttentionEntry;
}

function outgoingDraft(): OutgoingDraft {
  return {
    source: "email",
    kind: "email",
    values: {
      to: "ada@example.com",
      subject: "Weekly update",
      body: "Hello from the deck.",
    },
    binding: { flags: { to: "--to", subject: "--subject", body: "--body" } },
  };
}

function summonItem(overrides: Partial<SummonAttentionItem> = {}): SummonAttentionItem {
  return {
    summon: "s1",
    message: "m-s1",
    conversation: "g1",
    conversation_kind: "group",
    thread: "th1",
    bot: "b1",
    run: "r1",
    kind: "decision",
    reason: "Need a decision",
    waiting_on: "u1",
    created_at: "2026-01-01T09:05:00.000Z",
    seq: "2",
    ...overrides,
  };
}

function taskItem(overrides: Partial<TaskRequestAttentionItem> = {}): TaskRequestAttentionItem {
  return {
    task: "t1",
    board: "bd1",
    conversation_kind: "board",
    board_name: "Launch Board",
    thread: "th-t1",
    title: "Deploy failed",
    kind: "failed",
    state: "in_progress",
    bot: "b2",
    waiting_on: "u1",
    created_at: "2026-01-01T09:00:00.000Z",
    seq: "3",
    ...overrides,
  };
}

function outcome(overrides: Partial<BoardTaskOutcome> = {}): BoardTaskOutcome {
  return {
    board: "bd1",
    board_name: "Launch Board",
    task: "t-done",
    thread: "th-done",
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

function botMessage(chat: string, id = "m-1"): Message {
  return {
    id,
    chat,
    author: { kind: "bot", id: "b1" },
    acting: null,
    text: "I need your input.",
    file: null,
    files: [],
    card: null,
    at: "2026-01-01T09:00:00.000Z",
    seq: "1",
    run: null,
    runs: [],
    mentions: [],
    all_bots: false,
  } as Message;
}

function makeCommands(
  overrides: Record<string, (args: any) => unknown> = {},
  options: { draftEdits?: boolean } = {},
) {
  const calls: Array<{ name: string; args: any }> = [];
  const command = vi.fn(async (name: string, args?: any) => {
    calls.push({ name, args });
    if (overrides[name] !== undefined) return overrides[name](args);
    switch (name) {
      case "chat_read":
      case "conversation_read":
        return { messages: [botMessage(args.chat ?? args.conversation)], has_more: false };
      case "file_list":
      case "computer_list":
        return [];
      case "approval_decide":
        return { approval: args.approval, run: "r1", user: "u1", status: "allowed" };
      case "question_decide":
        return {
          question: args.question,
          run: "r1",
          user: "u1",
          decision: args.decision,
          status: "answered",
        };
      case "vault_decline":
        return { request: args.request, run: "r1", user: "u1", status: "expired" };
      case "message_send":
        return { message: "m-sent", sender: "u1", targets: [] };
      case "summon_dismiss":
        return { dismissed: args.summon };
      case "task_complete":
        return { task: args.task, state: "completed" };
      case "task_reopen":
        return { task: args.task, state: "ready" };
      default:
        return {};
    }
  });
  const commands = {
    command,
    connectionRevision: () => 1,
    supportsOutgoingDraftEdits: () => options.draftEdits !== false,
    supportsVoiceInput: () => false,
  } as unknown as Commands;
  return { commands, calls, command };
}

function renderDeck(
  props: {
    entries?: AttentionEntry[];
    summons?: SummonAttentionItem[];
    taskRequests?: TaskRequestAttentionItem[];
    outcomes?: BoardTaskOutcome[];
    boards?: never[];
    bots?: Bot[];
    attentionItems?: AttentionItem[];
    commands?: Commands;
    onChanged?: () => void;
    onMarkSeen?: () => void;
    onClose?: () => void;
    onOpenFullConversation?: (target: unknown) => void;
    onOpenOutcome?: (outcome: BoardTaskOutcome) => void;
  } = {},
) {
  const onChanged = props.onChanged ?? vi.fn();
  const onMarkSeen = props.onMarkSeen ?? vi.fn();
  const onClose = props.onClose ?? vi.fn();
  const onOpen = vi.fn();
  const onOpenOutcome = props.onOpenOutcome ?? vi.fn();
  const entries = props.entries ?? [];
  const attentionItems =
    props.attentionItems ??
    entries.map(
      (entry, index) =>
        ({
          id: attentionId(entry),
          kind: entry.kind,
          conversation:
            entry.conversationId ??
            entry.conversation?.id ??
            (entry.kind === "approval"
              ? "conversation" in entry.approval
                ? entry.approval.conversation
                : entry.approval.chat
              : entry.kind === "question"
                ? entry.question.chat
                : entry.kind === "credential"
                  ? entry.request.chat
                  : ""),
          conversation_kind: "chat",
          bot: entry.bot ?? "b1",
          run: "r1",
          created_at: new Date(Date.UTC(2026, 0, 1, 9, index, 0)).toISOString(),
          waiting_on: "u1",
          summary: entry.detail,
        }) as AttentionItem,
    );
  render(() => (
    <BoardRequestsSheet
      entries={entries}
      outcomes={props.outcomes ?? []}
      boards={
        props.boards ?? [
          {
            board: "bd1",
            owner: "u1",
            name: "Launch Board",
            claimants: ["b2"],
            tags: [],
            created: "2026-01-01T00:00:00.000Z",
            standalone: true,
            members: [
              { member: { kind: "user", id: "u1" }, role: "manage" },
              { member: { kind: "bot", id: "b2" }, added_by: "u1", role: "post" },
            ],
            archived: false,
          } as never,
        ]
      }
      attentionItems={attentionItems}
      groups={[{ id: "g1", name: "Launch", members: [] } as never]}
      chats={
        [
          { id: "h1", bot: "b1" },
          { id: "h2", bot: "b1" },
        ] as never
      }
      users={[{ id: "u1", display_name: "Ada" } as never]}
      bots={props.bots ?? [BOT, BUILDER]}
      computers={[]}
      account={account}
      commands={props.commands ?? makeCommands().commands}
      summons={props.summons ?? []}
      taskRequests={props.taskRequests ?? []}
      onOpen={onOpen}
      onOpenOutcome={onOpenOutcome}
      onOpenFullConversation={props.onOpenFullConversation}
      onChanged={onChanged}
      onMarkSeen={onMarkSeen}
      onClose={onClose}
    />
  ));
  return { onChanged, onMarkSeen, onClose, onOpen, onOpenOutcome };
}

function deckDialog(): HTMLElement {
  return screen.getByRole("dialog", { name: t("triage.title") });
}

function pointer(
  target: Element,
  type: "pointerdown" | "pointermove" | "pointerup",
  x: number,
  y: number,
) {
  const event = new Event(type, { bubbles: true, cancelable: true });
  for (const [name, value] of Object.entries({
    pointerId: 1,
    pointerType: "touch",
    isPrimary: true,
    clientX: x,
    clientY: y,
    button: 0,
  })) {
    Object.defineProperty(event, name, { value });
  }
  target.dispatchEvent(event);
  flush();
}

beforeEach(() => {
  stubMatchMedia({ width: 1024, theme: "light" });
});

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
  document.body.replaceChildren();
  flush(() => setLocale("en-US"));
  vi.restoreAllMocks();
});

describe("the triage deck", () => {
  it("keeps a hard approval free of a reply composer and advances after a decision", async () => {
    const world = makeCommands();
    const props = renderDeck({
      entries: [approvalEntry(), questionEntry()],
      commands: world.commands,
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="a1"]')).toBeTruthy());
    const dialog = deckDialog();
    expect(within(dialog).queryByRole("textbox")).toBeNull();
    expect(within(dialog).getAllByText("Run a command").length).toBeGreaterThan(0);
    const allow = within(dialog).getByRole<HTMLButtonElement>("button", {
      name: t("chat.approval.allowOnce"),
    });
    flush(() => fireEvent.click(allow));
    await waitFor(() =>
      expect(world.calls.some((call) => call.name === "approval_decide")).toBe(true),
    );
    expect(world.calls.find((call) => call.name === "approval_decide")?.args).toEqual({
      approval: "a1",
      allow: true,
      lasting: false,
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy(), {
      timeout: 2_000,
    });
    expect(props.onChanged).toHaveBeenCalled();
    expect(world.calls.some((call) => call.name === "message_send")).toBe(false);
  });

  it("answers a direct choice Question in one tap without a reply composer", async () => {
    const world = makeCommands();
    renderDeck({ entries: [questionEntry()], commands: world.commands });
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    const dialog = deckDialog();
    expect(within(dialog).queryByRole("textbox")).toBeNull();
    const choice = within(dialog).getByRole<HTMLButtonElement>("button", { name: /Staging/ });
    flush(() => fireEvent.click(choice));
    await waitFor(() =>
      expect(world.calls.some((call) => call.name === "question_decide")).toBe(true),
    );
    expect(world.calls.find((call) => call.name === "question_decide")?.args).toEqual({
      question: "q1",
      decision: { kind: "answered", text: "Staging", option: 0 },
    });
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy(), {
      timeout: 2_000,
    });
    expect(document.body.textContent).toContain(t("triage.finish.allDone"));
  });

  it("keeps a failed soft reply draft and offers inline retry", async () => {
    let attempts = 0;
    const world = makeCommands({
      message_send: () => {
        attempts += 1;
        if (attempts === 1) throw new ProtocolError("network", "offline");
        return { message: "m-sent", sender: "u1", targets: [] };
      },
    });
    renderDeck({ summons: [summonItem()], commands: world.commands });
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="summon:s1"]')).toBeTruthy(),
    );
    const dialog = deckDialog();
    const input = within(dialog).getByRole<HTMLTextAreaElement>("textbox");
    expect(input.getAttribute("placeholder")).toBe(t("triage.reply.summon"));
    flush(() => fireEvent.input(input, { target: { value: "Please retry" } }));
    const send = within(dialog).getByRole<HTMLButtonElement>("button", {
      name: t("triage.reply.send"),
    });
    flush(() => fireEvent.click(send));
    await waitFor(() => expect(within(dialog).getByText(t("triage.reply.failed"))).toBeTruthy());
    expect(input.value).toBe("Please retry");
    expect(input.disabled).toBe(false);
    const retry = within(dialog).getByRole<HTMLButtonElement>("button", {
      name: t("triage.retry"),
    });
    flush(() => fireEvent.click(retry));
    await waitFor(() =>
      expect(world.calls.filter((call) => call.name === "message_send")).toHaveLength(2),
    );
    const sends = world.calls.filter((call) => call.name === "message_send");
    expect(sends[1]?.args).toEqual(
      expect.objectContaining({ chat: "g1", text: "Please retry", reply_to: "th1" }),
    );
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy(), {
      timeout: 2_000,
    });
  });

  it("acknowledges a blocked Task and continues a failed Task from its notice", async () => {
    const world = makeCommands();
    const props = renderDeck({
      taskRequests: [
        taskItem({
          task: "t-block",
          thread: "th-block",
          kind: "blocked",
          state: "blocked",
          reason: "Waiting for a reply",
        }),
        taskItem({
          task: "t-fail",
          thread: "th-fail",
          kind: "failed",
          state: "in_progress",
          reason: "Deploy failed",
        }),
      ],
      commands: world.commands,
    });
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="task:t-block"]')).toBeTruthy(),
    );
    let dialog = deckDialog();
    expect(within(dialog).getAllByText(t("boards.task.blocked")).length).toBeGreaterThan(0);
    const ack = within(dialog).getByRole<HTMLButtonElement>("button", { name: t("triage.ack") });
    flush(() => fireEvent.click(ack));
    await waitFor(() =>
      expect(world.calls.find((call) => call.name === "summon_dismiss")?.args).toEqual({
        summon: "t-block",
      }),
    );
    await waitFor(
      () => expect(document.querySelector('[data-triage-card="task:t-fail"]')).toBeTruthy(),
      { timeout: 2_000 },
    );
    dialog = deckDialog();
    expect(within(dialog).getAllByText(t("boards.task.failed")).length).toBeGreaterThan(0);
    const continueButton = within(dialog).getByRole<HTMLButtonElement>("button", {
      name: t("chat.activity.continue"),
    });
    flush(() => fireEvent.click(continueButton));
    await waitFor(() =>
      expect(world.calls.find((call) => call.name === "message_send")?.args).toEqual(
        expect.objectContaining({
          chat: "bd1",
          text: `@Builder ${t("chat.activity.continuePrompt")}`,
          mentions: ["b2"],
          reply_to: "th-fail",
        }),
      ),
    );
    expect(props.onChanged).toHaveBeenCalled();
  });

  it("declines a Credential inline without opening the dialog and keeps failures visible", async () => {
    let fail = true;
    const world = makeCommands({
      vault_decline: () => {
        if (fail) throw new ProtocolError("conflict", "entry changed");
        return { request: "v1", run: "r1", user: "u1", status: "expired" };
      },
    });
    renderDeck({ entries: [credentialEntry()], commands: world.commands });
    await waitFor(() => expect(document.querySelector('[data-triage-card="v1"]')).toBeTruthy());
    const dialog = deckDialog();
    const decline = within(dialog).getByRole<HTMLButtonElement>("button", {
      name: t("chat.credential.decline"),
    });
    flush(() => fireEvent.click(decline));
    await waitFor(() => expect(within(dialog).getByRole("alert")).toBeTruthy());
    expect(document.body.querySelectorAll('[role="dialog"]')).toHaveLength(1);
    fail = false;
    flush(() => fireEvent.click(decline));
    await waitFor(() =>
      expect(world.calls.filter((call) => call.name === "vault_decline")).toHaveLength(2),
    );
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy(), {
      timeout: 2_000,
    });
  });

  it("passes edited outgoing draft values only when the Space supports edits", async () => {
    const world = makeCommands();
    renderDeck({
      entries: [approvalEntry({ outgoing_draft: outgoingDraft() })],
      commands: world.commands,
    });
    await waitFor(() =>
      expect(document.querySelector('[name="outgoing_draft_subject"]')).toBeTruthy(),
    );
    expect(deckDialog().querySelector("[data-triage-reply]")).toBeNull();
    const subject = document.querySelector<HTMLInputElement>('[name="outgoing_draft_subject"]')!;
    expect(subject.readOnly).toBe(false);
    flush(() => {
      fireEvent.input(subject, { target: { value: "Edited update" } });
    });
    flush(() =>
      fireEvent.click(within(deckDialog()).getByRole("button", { name: t("outgoingDraft.send") })),
    );
    await waitFor(() =>
      expect(world.calls.find((call) => call.name === "approval_decide")?.args).toEqual({
        approval: "a1",
        allow: true,
        lasting: false,
        outgoing_draft: {
          to: "ada@example.com",
          subject: "Edited update",
          body: "Hello from the deck.",
        },
      }),
    );

    cleanup();
    document.body.replaceChildren();
    forgetShortcutLayers();
    const older = makeCommands({}, { draftEdits: false });
    renderDeck({
      entries: [approvalEntry({ approval: "a2", outgoing_draft: outgoingDraft() })],
      commands: older.commands,
    });
    await waitFor(() =>
      expect(document.querySelector('[name="outgoing_draft_subject"]')).toBeTruthy(),
    );
    const frozen = document.querySelector<HTMLInputElement>('[name="outgoing_draft_subject"]')!;
    expect(frozen.readOnly).toBe(true);
    flush(() =>
      fireEvent.click(within(deckDialog()).getByRole("button", { name: t("outgoingDraft.send") })),
    );
    await waitFor(() =>
      expect(older.calls.find((call) => call.name === "approval_decide")?.args).toEqual({
        approval: "a2",
        allow: true,
        lasting: false,
      }),
    );
  });

  it("moves the current card to the end with a reversible receipt", async () => {
    const world = makeCommands();
    renderDeck({
      entries: [approvalEntry(), questionEntry()],
      commands: world.commands,
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="a1"]')).toBeTruthy());
    const dialog = deckDialog();
    const later = within(dialog).getByRole<HTMLButtonElement>("button", {
      name: new RegExp(t("triage.later")),
    });
    flush(() => fireEvent.click(later));
    await waitFor(() => expect(document.querySelector('[data-triage-moved="a1"]')).toBeTruthy());
    expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy();
    expect(document.body.textContent).toContain(t("triage.moved"));
    const undo = screen.getByRole<HTMLButtonElement>("button", { name: t("triage.undo") });
    flush(() => fireEvent.click(undo));
    await waitFor(() => expect(document.querySelector('[data-triage-card="a1"]')).toBeTruthy());
    expect(document.querySelector("[data-triage-moved]")).toBeNull();
  });

  it("swipes up to move a phone card and down on the receipt to restore it", async () => {
    stubMatchMedia({ width: 390, theme: "light" });
    const world = makeCommands();
    renderDeck({
      entries: [approvalEntry(), questionEntry()],
      commands: world.commands,
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="a1"]')).toBeTruthy());
    const card = document.querySelector<HTMLElement>('[data-triage-card="a1"]')!;
    pointer(card, "pointerdown", 100, 320);
    pointer(card, "pointermove", 100, 180);
    pointer(card, "pointerup", 100, 180);
    await waitFor(() => expect(document.querySelector('[data-triage-moved="a1"]')).toBeTruthy());
    expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy();
    const receipt = document.querySelector<HTMLElement>("[data-triage-moved]")!;
    pointer(receipt, "pointerdown", 100, 180);
    pointer(receipt, "pointermove", 100, 280);
    pointer(receipt, "pointerup", 100, 280);
    await waitFor(() => expect(document.querySelector('[data-triage-card="a1"]')).toBeTruthy());
    expect(document.querySelector("[data-triage-moved]")).toBeNull();
  });

  it("switches a swiped card immediately when reduced motion is requested", async () => {
    stubMatchMedia({
      width: 390,
      theme: "light",
      queries: { "(prefers-reduced-motion: reduce)": true },
    });
    renderDeck({ entries: [approvalEntry(), questionEntry()] });
    await waitFor(() => expect(document.querySelector('[data-triage-card="a1"]')).toBeTruthy());
    const card = document.querySelector<HTMLElement>('[data-triage-card="a1"]')!;
    pointer(card, "pointerdown", 100, 320);
    pointer(card, "pointermove", 100, 180);
    pointer(card, "pointerup", 100, 180);
    expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy();
    expect(document.querySelector('[data-triage-moved="a1"]')).toBeTruthy();
  });

  it("shows done and failed outcomes on the finish card and only acknowledges when nothing failed", async () => {
    const world = makeCommands();
    const done = renderDeck({ outcomes: [outcome()], commands: world.commands });
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    const ack = screen.getByRole<HTMLButtonElement>("button", {
      name: t("triage.finish.ack"),
    });
    flush(() => fireEvent.click(ack));
    expect(done.onMarkSeen).toHaveBeenCalledTimes(1);
    expect(done.onClose).toHaveBeenCalledTimes(1);
    cleanup();
    document.body.replaceChildren();
    forgetShortcutLayers();

    const world2 = makeCommands();
    const failed = renderDeck({
      outcomes: [
        outcome(),
        outcome({ task: "t-failed", title: "Failed deploy", state: "failed", seq: "11" }),
      ],
      commands: world2.commands,
    });
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    expect(document.querySelector('[data-completed-task="t-done"]')).toBeTruthy();
    expect(document.querySelector('[data-failed-outcome="t-failed"]')).toBeTruthy();
    const retry = screen.getByRole<HTMLButtonElement>("button", { name: t("task.retry") });
    flush(() => fireEvent.click(retry));
    await waitFor(() =>
      expect(world2.calls.find((call) => call.name === "task_reopen")?.args).toEqual({
        task: "t-failed",
      }),
    );
    const back = screen.getByRole<HTMLButtonElement>("button", {
      name: t("triage.finish.backToChat"),
    });
    expect(back).toBeTruthy();
    expect(screen.queryByRole("button", { name: t("triage.finish.ack") })).toBeNull();
    expect(failed.onMarkSeen).not.toHaveBeenCalled();
  });

  it("localizes failure sentences in a failed outcome title and result hint", async () => {
    flush(() => setLocale("zh-CN"));
    const title = "I could not answer: the Provider cut the reply at its output limit";
    const hint = "The Model returned an empty reply.";
    renderDeck({
      outcomes: [
        outcome({
          task: "t-fail-localized",
          state: "failed",
          title,
          result_hint: hint,
        }),
      ],
    });
    await waitFor(() => expect(document.body.textContent).toContain(t("chat.failure.truncated")));
    expect(document.body.textContent).toContain(t("chat.failure.empty_reply"));
    expect(document.body.textContent).not.toContain("Provider cut");
    expect(document.body.textContent).not.toContain(hint);
  });

  it("routes desktop keys: J/K switch, S moves to the end, R focuses the reply, Enter approves only routine cards", async () => {
    const world = makeCommands();
    renderDeck({
      entries: [approvalEntry(), questionEntry()],
      summons: [summonItem()],
      commands: world.commands,
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="a1"]')).toBeTruthy());
    flush(() => fireEvent.keyDown(document.body, { key: "j" }));
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    flush(() => fireEvent.keyDown(document.body, { key: "k" }));
    await waitFor(() => expect(document.querySelector('[data-triage-card="a1"]')).toBeTruthy());
    flush(() => fireEvent.keyDown(document.body, { key: "s" }));
    await waitFor(() => expect(document.querySelector('[data-triage-moved="a1"]')).toBeTruthy());
    // Now on the next card; J/K move through the round and R focuses a reply.
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    flush(() => fireEvent.keyDown(document.body, { key: "j" }));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="summon:s1"]')).toBeTruthy(),
    );
    flush(() => fireEvent.keyDown(document.body, { key: "r" }));
    await waitFor(() => expect(document.activeElement?.tagName).toBe("TEXTAREA"));
    flush(() => {
      closeShortcutLayer();
    });
    expect(document.activeElement?.tagName).not.toBe("TEXTAREA");
    // A high-risk approval never blind-approves on Enter.
    cleanup();
    document.body.replaceChildren();
    forgetShortcutLayers();
    const highRisk = makeCommands();
    renderDeck({
      entries: [approvalEntry({ cautions: ["not_undoable"], summary: "Delete files" })],
      commands: highRisk.commands,
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="a1"]')).toBeTruthy());
    flush(() => fireEvent.keyDown(document.body, { key: "Enter" }));
    expect(highRisk.calls.some((call) => call.name === "approval_decide")).toBe(false);
  });

  it("reports a live deduction while suspended and resumes on the next card", async () => {
    const [suspended, setSuspended] = createSignal(false);
    const [entries, setEntries] = createSignal([
      questionEntry("q1", "h1"),
      questionEntry("q2", "h2"),
    ]);
    const reports: Array<{ remaining: number; currentHandled: boolean }> = [];
    const world = makeCommands();
    render(() => (
      <BoardRequestsSheet
        entries={entries()}
        outcomes={[]}
        boards={[]}
        groups={[]}
        account={account}
        commands={world.commands}
        suspended={suspended()}
        onTriageState={(state) => reports.push(state)}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    flush(() => setSuspended(true));
    expect(screen.queryByRole("dialog", { name: t("triage.title") })).toBeNull();
    // The original conversation answers q1; the suspended deck deducts it live.
    flush(() => setEntries([questionEntry("q2", "h2")]));
    await waitFor(() =>
      expect(reports[reports.length - 1]).toEqual({ remaining: 1, currentHandled: true }),
    );
    flush(() => setSuspended(false));
    await waitFor(() =>
      expect(screen.getByRole("dialog", { name: t("triage.title") })).toBeTruthy(),
    );
    await waitFor(() => expect(document.querySelector('[data-triage-card="q2"]')).toBeTruthy());
  });

  it("opens the other Spaces entry from the finish card when the desktop bridge reports waits", async () => {
    const openSpaces = vi.fn();
    let listener: ((attention: { waiting: number; label?: string }) => void) | null = null;
    const descriptor = Object.getOwnPropertyDescriptor(window, "nehaDesktop");
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: {
        openSpaces,
        onSpaceAttention: (callback: (attention: { waiting: number }) => void) => {
          listener = callback;
          return () => {
            listener = null;
          };
        },
      },
    });
    try {
      renderDeck({ entries: [], outcomes: [] });
      await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
      expect(document.querySelector("[data-triage-finish]")?.textContent).not.toContain(
        t("triage.finish.otherSpaces", { count: 3 }),
      );
      flush(() => listener?.({ waiting: 3 }));
      const other = await waitFor(() => {
        const found = screen
          .getAllByRole<HTMLButtonElement>("button")
          .find((button) =>
            button.textContent?.includes(t("triage.finish.otherSpaces", { count: 3 })),
          );
        if (!found) throw new Error("no other Spaces button");
        return found;
      });
      flush(() => fireEvent.click(other));
      expect(openSpaces).toHaveBeenCalledTimes(1);
      expect(openSpaces.mock.calls[0]?.[0]).toEqual({ x: 0, y: 0, width: 0, height: 0 });
      expect(openSpaces.mock.calls[0]?.[1]).toBe("en-US");
    } finally {
      if (descriptor === undefined) {
        delete (window as unknown as { nehaDesktop?: unknown }).nehaDesktop;
      } else {
        Object.defineProperty(window, "nehaDesktop", descriptor);
      }
    }
  });
});
