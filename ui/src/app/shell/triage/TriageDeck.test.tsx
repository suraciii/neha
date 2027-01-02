import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import type { JSX } from "@solidjs/web";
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
  ComputerUpdateNotice,
  Message,
  NotificationScope,
  OutgoingDraft,
  QuestionView,
  SummonAttentionItem,
  TaskRequestAttentionItem,
  VaultEntry,
  VaultRequest,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { attentionId } from "@/shared/lib/domain";
import { messageFor } from "@/shared/lib/errors";
import {
  closeShortcutLayer,
  forgetShortcutLayers,
  openShortcutLayer,
  registerModalLayer,
} from "@/shared/lib/interaction";
import { stubMatchMedia } from "@/test/browserEnv";
import { VAULT_LOGIN_SCHEMA } from "@/test/fakeSpace/vault";
import { QuestionCard } from "@/widgets/answer-cards";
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

function credentialEntry(overrides: Partial<VaultRequest> = {}): AttentionEntry {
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
    ...overrides,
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

function controlEntry(overrides: { request?: string | null } = {}): AttentionEntry {
  const request = overrides.request === undefined ? "req-1" : overrides.request;
  return {
    kind: "control_request",
    run: "r1",
    wait: {
      reason: "control_request",
      text: "Sign in to the bank.",
      answer: null,
      request,
    },
    conversation: { id: "h1", bot: "b1" } as AttentionEntry["conversation"],
    bot: "b1",
    botName: "Scout",
    detail: "Sign in to the bank.",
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
    focusAttentionId?: string | null;
    summons?: SummonAttentionItem[];
    taskRequests?: TaskRequestAttentionItem[];
    outcomes?: BoardTaskOutcome[];
    boards?: never[];
    groups?: never[];
    bots?: Bot[];
    computers?: never[];
    computerUpdates?: ComputerUpdateNotice[];
    attentionItems?: AttentionItem[];
    targetSection?: "waiting" | "retryable" | "progress" | "computers" | null;
    onTargetConsumed?: () => void;
    offline?: boolean;
    notificationMuted?: (scope: NotificationScope) => boolean;
    notificationMuteState?: (scope: NotificationScope) => "muted" | "unmuted" | "unknown";
    notificationMuteCurrent?: (scope: NotificationScope) => boolean;
    waitingRequests?: number;
    waitingRequestsAuthoritative?: boolean;
    waitingRequestsGeneration?: number;
    waitingRequestsReconciled?: boolean;
    vaultEntries?: VaultEntry[];
    onWaitingHandled?: (key: string) => void;
    suspended?: boolean;
    onTriageState?: (state: { remaining: number; currentHandled: boolean }) => void;
    commands?: Commands;
    onChanged?: () => void;
    onMarkSeen?: () => void;
    onClose?: () => void;
    onOpenFullConversation?: (target: unknown) => void;
    onOpenOutcome?: (outcome: BoardTaskOutcome) => void;
    background?: () => JSX.Element;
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
  const view = render(() => (
    <>
      {props.background?.()}
      <BoardRequestsSheet
        entries={entries}
        focusAttentionId={props.focusAttentionId}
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
        groups={props.groups ?? [{ id: "g1", name: "Launch", members: [] } as never]}
        chats={
          [
            { id: "h1", bot: "b1" },
            { id: "h2", bot: "b1" },
          ] as never
        }
        users={[{ id: "u1", display_name: "Ada" } as never]}
        bots={props.bots ?? [BOT, BUILDER]}
        computers={props.computers ?? []}
        computerUpdates={props.computerUpdates}
        offline={props.offline === true}
        notificationMuted={props.notificationMuted}
        notificationMuteState={props.notificationMuteState}
        notificationMuteCurrent={props.notificationMuteCurrent}
        waitingRequests={props.waitingRequests}
        waitingRequestsAuthoritative={props.waitingRequestsAuthoritative}
        waitingRequestsGeneration={props.waitingRequestsGeneration}
        waitingRequestsReconciled={props.waitingRequestsReconciled}
        onWaitingHandled={props.onWaitingHandled}
        vaultEntries={props.vaultEntries}
        suspended={props.suspended}
        onTriageState={props.onTriageState}
        account={account}
        commands={props.commands ?? makeCommands().commands}
        summons={props.summons ?? []}
        taskRequests={props.taskRequests ?? []}
        targetSection={props.targetSection}
        onTargetConsumed={props.onTargetConsumed}
        onOpen={onOpen}
        onOpenOutcome={onOpenOutcome}
        onOpenFullConversation={props.onOpenFullConversation}
        onChanged={onChanged}
        onMarkSeen={onMarkSeen}
        onClose={onClose}
      />
    </>
  ));
  return { onChanged, onMarkSeen, onClose, onOpen, onOpenOutcome, view };
}

function deckDialog(): HTMLElement {
  return screen.getByRole("dialog", { name: t("triage.title") });
}

function rawAttentionItems(
  entries: AttentionEntry[],
  kinds: Record<string, "chat" | "group" | "board"> = {},
): AttentionItem[] {
  return entries.map(
    (entry, index) =>
      ({
        id: attentionId(entry),
        kind: entry.kind,
        conversation:
          entry.kind === "question"
            ? entry.question.chat
            : (entry.conversationId ?? entry.conversation?.id ?? ""),
        conversation_kind:
          kinds[
            entry.kind === "question"
              ? entry.question.chat
              : (entry.conversationId ?? entry.conversation?.id ?? "")
          ] ?? "chat",
        bot: entry.bot ?? "b1",
        run: "r1",
        created_at: new Date(Date.UTC(2026, 0, 1, 9, index, 0)).toISOString(),
        waiting_on: "u1",
        summary: entry.detail,
      }) as AttentionItem,
  );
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
  it("lands on the focused attention card and falls back to the first when it is absent", async () => {
    const first = renderDeck({
      entries: [approvalEntry(), questionEntry("q1")],
      focusAttentionId: "q1",
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    expect(document.querySelector('[data-triage-card="a1"]')).toBeNull();
    expect(
      [...document.querySelectorAll<HTMLElement>("[data-triage-queue-item]")][0]?.getAttribute(
        "data-triage-queue-item",
      ),
    ).toBe("q1");
    expect(
      document
        .querySelector('[data-triage-queue-item="q1"]')
        ?.classList.contains("triage__qitem--active"),
    ).toBe(true);
    first.view.unmount();
    document.body.replaceChildren();
    forgetShortcutLayers();

    renderDeck({
      entries: [approvalEntry(), questionEntry("q1")],
      focusAttentionId: "gone",
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="a1"]')).toBeTruthy());
  });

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
      expect(document.querySelector('[data-triage-card="task:t-fail"]')).toBeTruthy(),
    );
    let dialog = deckDialog();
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
    await waitFor(
      () => expect(document.querySelector('[data-triage-card="task:t-block"]')).toBeTruthy(),
      { timeout: 2_000 },
    );
    dialog = deckDialog();
    expect(within(dialog).getAllByText(t("boards.task.blocked")).length).toBeGreaterThan(0);
    const ack = within(dialog).getByRole<HTMLButtonElement>("button", { name: t("triage.ack") });
    flush(() => fireEvent.click(ack));
    await waitFor(() =>
      expect(world.calls.find((call) => call.name === "summon_dismiss")?.args).toEqual({
        summon: "t-block",
      }),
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

  it("opens a digest retryable target on the finish card instead of the waiting card", async () => {
    const world = makeCommands();
    const consumed = vi.fn();
    renderDeck({
      entries: [questionEntry("q1", "h1")],
      outcomes: [
        outcome({
          task: "t-retry",
          title: "Deploy failed",
          state: "failed",
          seq: "11",
        }),
      ],
      targetSection: "retryable",
      onTargetConsumed: consumed,
      commands: world.commands,
    });
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-outcome-group")).toBe("retryable"),
    );
    expect(document.querySelector('[data-triage-card="q1"]')).toBeNull();
    expect(document.activeElement?.getAttribute("data-failed-outcome")).toBe("t-retry");
    expect(consumed).toHaveBeenCalledTimes(1);
    expect(
      world.calls.some((call) =>
        ["task_reopen", "approval_decide", "question_decide", "summon_dismiss"].includes(call.name),
      ),
    ).toBe(false);
  });

  it("uses a neutral target heading and no cleared receipt while waits remain", async () => {
    const cases = [
      ["retryable", "Failed tasks", "失败的任务"],
      ["progress", "Failed tasks", "失败的任务"],
      ["computers", "Computers", "电脑"],
    ] as const;
    for (const [target, english, chinese] of cases) {
      for (const locale of ["en-US", "zh-CN"] as const) {
        flush(() => setLocale(locale));
        renderDeck({
          entries: [questionEntry("q1", "h1")],
          outcomes:
            target === "computers"
              ? []
              : [
                  outcome({
                    task: target === "retryable" ? "t-retry" : "t-progress",
                    title: "Deploy failed",
                    state: "failed",
                    seq: "11",
                    board: target === "progress" ? "bd-missing" : "bd1",
                    board_name: target === "progress" ? "Archive Board" : "Launch Board",
                  }),
                ],
          computerUpdates:
            target === "computers"
              ? [
                  {
                    computer_id: "p1",
                    name: "Workstation",
                    status: "update_required",
                    target_version: "2099.12.99",
                    target_build_id: "build-1",
                    missing_capabilities: ["computer_mcp"],
                  } as ComputerUpdateNotice,
                ]
              : [],
          targetSection: target,
        });
        await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
        const finish = document.querySelector<HTMLElement>("[data-triage-finish]");
        if (!finish) throw new Error("missing finish card");
        expect(finish.getAttribute("data-triage-finish-state")).toBe("preview");
        expect(within(finish).getByRole("heading", { level: 2 }).textContent).toBe(
          locale === "en-US" ? english : chinese,
        );
        expect(finish.querySelector("[data-triage-finish-mark]")).toBeNull();
        expect(finish.textContent).not.toContain(
          locale === "en-US" ? t("triage.finish.allDone") : "全部处理完了",
        );
        expect(finish.textContent).not.toContain(
          locale === "en-US" ? "items cleared" : "项待处理已全部清空",
        );
        cleanup();
        document.body.replaceChildren();
        forgetShortcutLayers();
      }
    }
  });

  it("focuses the progress and computer update sections named by the digest", async () => {
    renderDeck({
      entries: [questionEntry("q1", "h1")],
      outcomes: [
        outcome({
          task: "t-read",
          title: "Read only failure",
          state: "failed",
          seq: "12",
          board: "bd-missing",
          board_name: "Other Board",
        }),
      ],
      targetSection: "progress",
    });
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-outcome-group")).toBe("progress"),
    );
    expect(document.activeElement?.getAttribute("data-failed-outcome")).toBe("t-read");
    cleanup();
    document.body.replaceChildren();
    forgetShortcutLayers();

    renderDeck({
      entries: [questionEntry("q1", "h1")],
      computerUpdates: [
        {
          computer_id: "p1",
          name: "Workstation",
          status: "update_required",
          target_version: "2099.12.99",
          target_build_id: "build-1",
          missing_capabilities: ["computer_mcp"],
        } as ComputerUpdateNotice,
      ],
      targetSection: "computers",
    });
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-triage-section")).toBe("computers"),
    );
  });

  it("drops a stale preview heading and returns focus when the target group disappears", async () => {
    const world = makeCommands();
    const [updates, setUpdates] = createSignal<ComputerUpdateNotice[]>([
      {
        computer_id: "p1",
        name: "Workstation",
        status: "update_required",
        target_version: "2099.12.99",
        target_build_id: "build-1",
        missing_capabilities: ["computer_mcp"],
      } as ComputerUpdateNotice,
    ]);
    render(() => (
      <BoardRequestsSheet
        entries={[questionEntry("q1", "h1")]}
        outcomes={[
          outcome({
            task: "t-fail",
            title: "Deploy failed",
            state: "failed",
            seq: "11",
          }),
        ]}
        boards={[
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
        ]}
        chats={[{ id: "h1", bot: "b1" } as never]}
        users={[{ id: "u1", display_name: "Ada" } as never]}
        bots={[BOT, BUILDER]}
        computers={[]}
        computerUpdates={updates()}
        account={account}
        commands={world.commands}
        targetSection="computers"
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-triage-section")).toBe("computers"),
    );
    expect(document.querySelector("[data-triage-finish-title]")?.textContent).toBe("Computers");

    // The computers group disappears while the reader is still in the preview.
    flush(() => setUpdates([]));
    await waitFor(() =>
      expect(document.querySelector("[data-triage-finish-title]")?.textContent).toBe(
        "Failed tasks",
      ),
    );
    await waitFor(() =>
      expect(document.activeElement?.hasAttribute("data-triage-finish-title")).toBe(true),
    );
    expect(document.activeElement).not.toBe(document.body);
  });

  it("keeps a non-blocking computer update as an uncleared preview", async () => {
    renderDeck({
      computerUpdates: [
        {
          computer_id: "p1",
          name: "Workstation",
          status: "update_available",
          target_version: "2099.12.99",
          target_build_id: "build-1",
          missing_capabilities: ["computer_mcp"],
        } as ComputerUpdateNotice,
      ],
    });
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    const finish = document.querySelector<HTMLElement>("[data-triage-finish]");
    expect(finish?.getAttribute("data-triage-finish-state")).toBe("preview");
    expect(finish?.querySelector("[data-triage-finish-mark]")).toBeNull();
    expect(document.querySelector("[data-triage-finish-title]")?.textContent).toBe("Computers");
    expect(finish?.textContent).not.toContain("All done");
  });

  it("keeps the finish preview neutral when the authoritative count has unhydrated waits", async () => {
    // Two local unmuted entries plus one unhydrated request: the visible
    // queue cannot explain the explicit count, so the finish preview stays
    // neutral even though no mute or unconfirmed scope is involved.
    renderDeck({
      entries: [questionEntry("q1", "h1"), questionEntry("q2", "h1")],
      waitingRequests: 3,
      notificationMuteCurrent: () => true,
      targetSection: "retryable",
    });
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    const finish = document.querySelector<HTMLElement>("[data-triage-finish]");
    expect(finish?.getAttribute("data-triage-finish-state")).toBe("preview");
    expect(finish?.querySelector("[data-triage-finish-title]")?.textContent).toBe(
      "Waiting and progress",
    );
    expect(finish?.querySelector("[data-triage-finish-mark]")).toBeNull();
    cleanup();
    document.body.replaceChildren();
    forgetShortcutLayers();

    // With no local entries the explicit count alone blocks clearing until it
    // reaches zero; a true zero shows the cleared receipt.
    renderDeck({
      entries: [],
      waitingRequests: 3,
      notificationMuteCurrent: () => true,
      targetSection: "retryable",
    });
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    const unhydrated = document.querySelector<HTMLElement>("[data-triage-finish]");
    expect(unhydrated?.getAttribute("data-triage-finish-state")).toBe("preview");
    expect(unhydrated?.querySelector("[data-triage-finish-title]")?.textContent).toBe(
      "Waiting and progress",
    );
    expect(unhydrated?.querySelector("[data-triage-finish-mark]")).toBeNull();
    cleanup();
    document.body.replaceChildren();
    forgetShortcutLayers();

    renderDeck({
      entries: [],
      waitingRequests: 0,
      notificationMuteCurrent: () => true,
      targetSection: "retryable",
    });
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    const cleared = document.querySelector<HTMLElement>("[data-triage-finish]");
    expect(cleared?.getAttribute("data-triage-finish-state")).toBe("cleared");
    expect(cleared?.querySelector("[data-triage-finish-title]")?.textContent).toBe(
      t("triage.finish.allDone"),
    );
    expect(cleared?.querySelector("[data-triage-finish-mark]")).toBeTruthy();
  });

  it("keeps a waiting target on the waiting card and leaves history readers alone", async () => {
    renderDeck({
      entries: [questionEntry("q1", "h1")],
      outcomes: [outcome({ task: "t-retry", title: "Deploy failed", state: "failed", seq: "11" })],
      targetSection: "waiting",
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-triage-card")).toBe("q1"),
    );
    expect(document.querySelector("[data-triage-finish]")).toBeNull();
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
  it("keeps a card's soft-reply draft across background refreshes", async () => {
    const [summons, setSummons] = createSignal([
      summonItem({ conversation: "h2", conversation_kind: "chat", thread: null }),
    ]);
    const world = makeCommands();
    render(() => (
      <BoardRequestsSheet
        entries={[]}
        outcomes={[]}
        boards={[]}
        groups={[]}
        chats={[{ id: "h2", bot: "b1" } as never]}
        account={account}
        commands={world.commands}
        summons={summons()}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="summon:s1"]')).toBeTruthy(),
    );
    const input = screen.getByRole<HTMLTextAreaElement>("textbox");
    flush(() => fireEvent.input(input, { target: { value: "Keep my draft" } }));
    flush(() =>
      setSummons([
        summonItem({
          conversation: "h2",
          conversation_kind: "chat",
          thread: null,
          reason: "Need a decision, refreshed",
        }),
      ]),
    );
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="summon:s1"]')?.textContent).toContain(
        "refreshed",
      ),
    );
    expect(screen.getByRole<HTMLTextAreaElement>("textbox")).toBe(input);
    expect(input.value).toBe("Keep my draft");
  });

  it("keeps an open credential dialog and typed secret across background refreshes", async () => {
    const [entries, setEntries] = createSignal([credentialEntry()]);
    const world = makeCommands();
    render(() => (
      <BoardRequestsSheet
        entries={entries()}
        outcomes={[]}
        boards={[]}
        chats={[{ id: "h1", bot: "b1" } as never]}
        account={account}
        commands={world.commands}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(document.querySelector('[data-triage-card="v1"]')).toBeTruthy());
    flush(() =>
      fireEvent.click(
        within(deckDialog()).getByRole("button", {
          name: t("chat.credential.openFor", { label: "Site login" }),
        }),
      ),
    );
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Site login" }));
    const secret = dialog.querySelector<HTMLInputElement>('input[name="vault_value"]')!;
    flush(() => fireEvent.input(secret, { target: { value: "s3cret" } }));
    flush(() => setEntries([credentialEntry()]));
    await new Promise((resolve) => setTimeout(resolve, 30));
    expect(screen.getByRole("dialog", { name: "Site login" })).toBe(dialog);
    expect(secret.value).toBe("s3cret");
  });

  it("disables hard-wait controls offline without a fake spinner", async () => {
    const world = makeCommands();
    renderDeck({ entries: [approvalEntry()], commands: world.commands, offline: true });
    await waitFor(() => expect(document.querySelector('[data-triage-card="a1"]')).toBeTruthy());
    expect(
      within(deckDialog()).getByRole<HTMLButtonElement>("button", {
        name: t("chat.approval.allowOnce"),
      }).disabled,
    ).toBe(true);
    expect(
      within(deckDialog()).getByRole<HTMLButtonElement>("button", { name: t("chat.approval.deny") })
        .disabled,
    ).toBe(true);
    cleanup();
    document.body.replaceChildren();
    forgetShortcutLayers();
    const qWorld = makeCommands();
    renderDeck({ entries: [questionEntry("q1", "h2")], commands: qWorld.commands, offline: true });
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    const staging = within(deckDialog()).getByRole<HTMLButtonElement>("button", {
      name: /Staging/,
    });
    flush(() => fireEvent.click(staging));
    expect(qWorld.calls.some((call) => call.name === "question_decide")).toBe(false);
    expect(staging.getAttribute("aria-pressed")).toBeNull();
    cleanup();
    document.body.replaceChildren();
    forgetShortcutLayers();
    const cWorld = makeCommands();
    renderDeck({ entries: [credentialEntry()], commands: cWorld.commands, offline: true });
    await waitFor(() => expect(document.querySelector('[data-triage-card="v1"]')).toBeTruthy());
    expect(
      within(deckDialog()).getByRole<HTMLButtonElement>("button", {
        name: t("chat.credential.openFor", { label: "Site login" }),
      }).disabled,
    ).toBe(true);
    expect(
      within(deckDialog()).getByRole<HTMLButtonElement>("button", {
        name: t("chat.credential.decline"),
      }).disabled,
    ).toBe(true);
    cleanup();
    document.body.replaceChildren();
    forgetShortcutLayers();
    const oWorld = makeCommands();
    renderDeck({
      entries: [approvalEntry({ outgoing_draft: outgoingDraft() })],
      commands: oWorld.commands,
      offline: true,
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="a1"]')).toBeTruthy());
    expect(
      within(deckDialog()).getByRole<HTMLButtonElement>("button", { name: t("outgoingDraft.send") })
        .disabled,
    ).toBe(true);
    expect(
      within(deckDialog()).getByRole<HTMLButtonElement>("button", {
        name: t("outgoingDraft.discard"),
      }).disabled,
    ).toBe(true);
  });

  it("re-registers its shortcut layer after Escape leaves a text input", async () => {
    const onClose = vi.fn();
    renderDeck({ summons: [summonItem()], onClose });
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="summon:s1"]')).toBeTruthy(),
    );
    const input = screen.getByRole<HTMLTextAreaElement>("textbox");
    input.focus();
    flush();
    expect(document.activeElement).toBe(input);
    expect(closeShortcutLayer()).toBe(true);
    expect(document.activeElement).not.toBe(input);
    expect(onClose).not.toHaveBeenCalled();
    expect(closeShortcutLayer()).toBe(true);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("shows a stale control_request error instead of marking it Done", async () => {
    const world = makeCommands();
    const computer = {
      id: "c1",
      name: "Desk",
      owner: "u1",
      kind: "hosted",
      screen: true,
    } as never;
    const onChanged = vi.fn();
    renderDeck({
      entries: [controlEntry({ request: null })],
      commands: world.commands,
      bots: [{ ...BOT, computer: "c1" } as never],
      computers: [computer],
      onChanged,
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="r1"]')).toBeTruthy());
    const take = within(deckDialog()).getByRole<HTMLButtonElement>("button", {
      name: t("chat.controlRequest.take"),
    });
    await waitFor(() => expect(take.disabled).toBe(false));
    flush(() => fireEvent.click(take));
    await waitFor(() =>
      expect(within(deckDialog()).getByRole("alert").textContent).toContain(
        t("chat.controlRequest.stale"),
      ),
    );
    expect(document.querySelector("[data-triage-finish]")).toBeNull();
    expect(world.calls.some((call) => call.name === "control_decide")).toBe(false);
    expect(onChanged).toHaveBeenCalled();
  });

  it("only accepts review summons bound to tasks and shows a blocked summon's Task notice", async () => {
    const world = makeCommands();
    renderDeck({
      summons: [summonItem({ kind: "review", reason: "Check the PR", tasks: [] })],
      commands: world.commands,
    });
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="summon:s1"]')).toBeTruthy(),
    );
    expect(within(deckDialog()).queryByRole("button", { name: t("triage.accept") })).toBeNull();
    flush(() =>
      fireEvent.click(within(deckDialog()).getByRole("button", { name: t("triage.ack") })),
    );
    await waitFor(() =>
      expect(world.calls.find((call) => call.name === "summon_dismiss")?.args).toEqual({
        summon: "s1",
      }),
    );
    cleanup();
    document.body.replaceChildren();
    forgetShortcutLayers();
    const bound = makeCommands();
    renderDeck({
      summons: [summonItem({ kind: "review", reason: "Check the PR", tasks: ["t1"] })],
      commands: bound.commands,
    });
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="summon:s1"]')).toBeTruthy(),
    );
    expect(within(deckDialog()).getByRole("button", { name: t("triage.accept") })).toBeTruthy();
    expect(within(deckDialog()).getByRole("button", { name: t("triage.ack") })).toBeTruthy();
    flush(() =>
      fireEvent.click(within(deckDialog()).getByRole("button", { name: t("triage.accept") })),
    );
    await waitFor(() =>
      expect(bound.calls.find((call) => call.name === "task_complete")?.args).toEqual({
        task: "t1",
      }),
    );
    cleanup();
    document.body.replaceChildren();
    forgetShortcutLayers();
    renderDeck({
      summons: [summonItem({ kind: null, reason: "Blocked on review", tasks: ["t2"] })],
      commands: makeCommands().commands,
    });
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="summon:s1"]')).toBeTruthy(),
    );
    expect(within(deckDialog()).getAllByText(t("boards.task.blocked")).length).toBeGreaterThan(0);
    expect(within(deckDialog()).getByRole("button", { name: t("triage.ack") })).toBeTruthy();
  });

  it("renders browser download links and refreshes authority when retrying an outcome fails", async () => {
    const world = makeCommands({
      task_reopen: () => {
        throw new ProtocolError("forbidden", "not allowed");
      },
    });
    const onChanged = vi.fn();
    renderDeck({
      outcomes: [
        outcome({
          files: [{ id: "f1", name: "report.pdf" } as never],
          pages: [{ id: "p1", title: "Report page" } as never],
        }),
        outcome({
          task: "t-fail",
          state: "failed",
          title: "Broken task",
          seq: "11",
          files: [{ id: "f2", name: "failed.pdf" } as never],
        }),
      ],
      commands: world.commands,
      onChanged,
    });
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    const link = document.querySelector<HTMLAnchorElement>('[data-outcome-file="f1"]');
    expect(link?.getAttribute("href")).toContain("f1");
    expect(link?.getAttribute("download")).toBe("report.pdf");
    const retry = document.querySelector<HTMLButtonElement>('[data-retry-task="t-fail"]');
    expect(retry).toBeTruthy();
    flush(() => fireEvent.click(retry!));
    await waitFor(() =>
      expect(
        within(deckDialog()).getByRole("alert").textContent?.trim().length ?? 0,
      ).toBeGreaterThan(0),
    );
    expect(onChanged).toHaveBeenCalled();
  });

  it("keeps refused summon dismissals in place with an alert and restored buttons", async () => {
    const refuse = makeCommands({
      summon_dismiss: () => {
        throw "summon refused";
      },
    });
    const summonProps = renderDeck({
      summons: [summonItem()],
      commands: refuse.commands,
    });
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="summon:s1"]')).toBeTruthy(),
    );
    let dialog = deckDialog();
    let ack = within(dialog).getByRole<HTMLButtonElement>("button", { name: t("triage.ack") });
    flush(() => fireEvent.click(ack));
    await waitFor(() => expect(within(dialog).getByRole("alert")).toBeTruthy());
    expect(document.querySelector('[data-triage-card="summon:s1"]')).toBeTruthy();
    expect(within(dialog).getByRole("alert").textContent).toBe("summon refused");
    expect(ack.disabled).toBe(false);
    expect(refuse.calls.filter((call) => call.name === "summon_dismiss")).toHaveLength(1);
    expect(summonProps.onChanged).not.toHaveBeenCalled();

    cleanup();
    document.body.replaceChildren();
    forgetShortcutLayers();
    const refuseTask = makeCommands({
      summon_dismiss: () => {
        throw "task refused";
      },
    });
    const taskProps = renderDeck({
      taskRequests: [taskItem({ task: "t-block", kind: "blocked", state: "blocked" })],
      commands: refuseTask.commands,
    });
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="task:t-block"]')).toBeTruthy(),
    );
    dialog = deckDialog();
    ack = within(dialog).getByRole<HTMLButtonElement>("button", { name: t("triage.ack") });
    flush(() => fireEvent.click(ack));
    await waitFor(() => expect(within(dialog).getByRole("alert")).toBeTruthy());
    expect(document.querySelector('[data-triage-card="task:t-block"]')).toBeTruthy();
    expect(within(dialog).getByRole("alert").textContent).toBe("task refused");
    expect(ack.disabled).toBe(false);
    expect(refuseTask.calls.find((call) => call.name === "summon_dismiss")?.args).toEqual({
      summon: "t-block",
    });
    expect(taskProps.onChanged).not.toHaveBeenCalled();
  });

  it("filters muted summons and Task requests straight to the finish state", async () => {
    const world = makeCommands();
    renderDeck({
      summons: [summonItem({ bot: "b1" })],
      taskRequests: [taskItem({ task: "t-muted", board: "bd1", bot: "b2" })],
      notificationMuted: (scope) =>
        (scope.kind === "bot" && scope.bot === "b1") ||
        (scope.kind === "board" && scope.board === "bd1"),
      commands: world.commands,
    });
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    expect(document.querySelector("[data-triage-card]")).toBeNull();
    expect(world.calls.some((call) => call.name === "summon_dismiss")).toBe(false);
  });

  it("opens and saves outcome files through the desktop bridge", async () => {
    const openSpaceFile = vi.fn(async () => ({ ok: true }));
    const saveSpaceFileAs = vi.fn(async () => ({ ok: true }));
    const descriptor = Object.getOwnPropertyDescriptor(window, "nehaDesktop");
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: {
        openSpaces: vi.fn(),
        onSpaceAttention: () => () => {},
        openSpaceFile,
        saveSpaceFileAs,
      },
    });
    try {
      renderDeck({
        outcomes: [outcome({ files: [{ id: "f1", name: "report.pdf" } as never] })],
      });
      await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
      flush(() =>
        fireEvent.click(
          screen.getByRole("button", { name: t("file.openNamed", { name: "report.pdf" }) }),
        ),
      );
      await waitFor(() => expect(openSpaceFile).toHaveBeenCalledWith("f1", "report.pdf"));
      const save = screen.getByRole<HTMLButtonElement>("button", {
        name: t("file.saveAsNamed", { name: "report.pdf" }),
      });
      await waitFor(() => expect(save.disabled).toBe(false));
      flush(() => fireEvent.click(save));
      await waitFor(() => expect(saveSpaceFileAs).toHaveBeenCalledWith("f1", "report.pdf"));
    } finally {
      if (descriptor === undefined) {
        delete (window as unknown as { nehaDesktop?: unknown }).nehaDesktop;
      } else {
        Object.defineProperty(window, "nehaDesktop", descriptor);
      }
    }
  });

  it("approves a routine approval with Enter", async () => {
    const world = makeCommands();
    renderDeck({
      entries: [
        approvalEntry({
          tool: "read_file",
          summary: "Read notes.txt",
          arguments: { path: "notes.txt" } as never,
        }),
      ],
      commands: world.commands,
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="a1"]')).toBeTruthy());
    flush(() => fireEvent.keyDown(document.body, { key: "Enter" }));
    await waitFor(() =>
      expect(world.calls.find((call) => call.name === "approval_decide")?.args).toEqual(
        expect.objectContaining({ approval: "a1", allow: true, lasting: false }),
      ),
    );
  });

  it("keeps the failed action notice when a non-last card leaves the queue", async () => {
    const failure = new ProtocolError("network", "offline");
    const world = makeCommands({
      question_decide: () => {
        throw failure;
      },
    });
    const [entries, setEntries] = createSignal([
      questionEntry("q1", "h1"),
      questionEntry("q2", "h2"),
    ]);
    render(() => (
      <BoardRequestsSheet
        entries={entries()}
        outcomes={[]}
        boards={[]}
        chats={
          [
            { id: "h1", bot: "b1" },
            { id: "h2", bot: "b1" },
          ] as never
        }
        account={account}
        commands={world.commands}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: /Staging/ })));
    await waitFor(() =>
      expect(world.calls.some((call) => call.name === "question_decide")).toBe(true),
    );
    flush(() => setEntries([questionEntry("q2", "h2")]));
    await waitFor(() =>
      expect(screen.queryAllByText(messageFor(failure)).length).toBeGreaterThan(0),
    );
    expect(screen.queryByText(t("triage.status.elsewhere"))).toBeNull();
    expect(document.querySelector('[data-triage-card="q2"]')).toBeTruthy();
  });

  it("keeps a temporarily unconfirmed current card out of handled counts and restores it in place", async () => {
    const [suspended, setSuspended] = createSignal(false);
    const [entries, setEntries] = createSignal([
      questionEntry("q1", "h1"),
      questionEntry("q2", "h2"),
    ]);
    const [muteState, setMuteState] = createSignal<"unmuted" | "unknown">("unmuted");
    const reports: Array<{ remaining: number; currentHandled: boolean }> = [];
    const world = makeCommands();
    render(() => (
      <BoardRequestsSheet
        entries={entries()}
        outcomes={[]}
        boards={[]}
        chats={
          [
            { id: "h1", bot: "b1" },
            { id: "h2", bot: "b1" },
          ] as never
        }
        account={account}
        commands={world.commands}
        notificationMuteState={() => muteState()}
        notificationMuteCurrent={() => true}
        waitingRequests={2}
        suspended={suspended()}
        onTriageState={(state) => reports.push(state)}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    expect(deckDialog().textContent).toContain("1 / 2");

    // A reconnect invalidates the mute table: both items are temporarily
    // withheld, not handled. The suspended return bar stays neutral.
    flush(() => setSuspended(true));
    flush(() => setMuteState("unknown"));
    await waitFor(() =>
      expect(reports[reports.length - 1]).toEqual({ remaining: 2, currentHandled: false }),
    );
    flush(() => setSuspended(false));
    await waitFor(() =>
      expect(
        document.querySelector("[data-triage-finish]")?.getAttribute("data-triage-finish-state"),
      ).toBe("preview"),
    );
    expect(document.querySelector("[data-triage-finish-title]")?.textContent).toBe(
      t("attention.sheet.title"),
    );
    expect(document.querySelector("[data-triage-finish-mark]")).toBeNull();
    expect(screen.queryByText(t("triage.status.elsewhere"))).toBeNull();
    expect(deckDialog().textContent).not.toContain("+1");

    // The table confirms: the selected q1 returns in place, with no flash.
    flush(() => setMuteState("unmuted"));
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    expect(deckDialog().textContent).toContain("1 / 2");
    expect(screen.queryByText(t("triage.status.elsewhere"))).toBeNull();
    expect(deckDialog().textContent).not.toContain("+1");

    // Positive control: a real removal while suspended still deducts q1.
    flush(() => setSuspended(true));
    flush(() => setEntries([questionEntry("q2", "h2")]));
    await waitFor(() =>
      expect(reports[reports.length - 1]).toEqual({ remaining: 1, currentHandled: true }),
    );
    flush(() => setSuspended(false));
    await waitFor(() => expect(document.querySelector('[data-triage-card="q2"]')).toBeTruthy());
  });

  it("keeps an unconfirmed open card neutral without announcing handled elsewhere", async () => {
    const [entries, setEntries] = createSignal([questionEntry("q1", "h1")]);
    const [muteState, setMuteState] = createSignal<"unmuted" | "unknown">("unmuted");
    const world = makeCommands();
    render(() => (
      <BoardRequestsSheet
        entries={entries()}
        outcomes={[]}
        boards={[]}
        chats={[{ id: "h1", bot: "b1" }] as never}
        account={account}
        commands={world.commands}
        notificationMuteState={() => muteState()}
        notificationMuteCurrent={() => true}
        waitingRequests={1}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    expect(deckDialog().textContent).toContain("1 / 1");

    flush(() => setMuteState("unknown"));
    await waitFor(() =>
      expect(
        document.querySelector("[data-triage-finish]")?.getAttribute("data-triage-finish-state"),
      ).toBe("preview"),
    );
    expect(document.querySelector("[data-triage-finish-title]")?.textContent).toBe(
      t("attention.sheet.title"),
    );
    expect(screen.queryByText(t("triage.status.elsewhere"))).toBeNull();
    expect(deckDialog().textContent).not.toContain("+1");

    flush(() => setMuteState("unmuted"));
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    expect(deckDialog().textContent).toContain("1 / 1");
    expect(screen.queryByText(t("triage.status.elsewhere"))).toBeNull();
    expect(deckDialog().textContent).not.toContain("+1");

    // Positive control: a real removal still reports handled elsewhere.
    flush(() => setEntries([]));
    await waitFor(() => expect(screen.getByText(t("triage.status.elsewhere"))).toBeTruthy());
  });

  it("keeps a suspended hidden-then-removed card silent without reporting handled", async () => {
    const [suspended, setSuspended] = createSignal(false);
    const [entries, setEntries] = createSignal([
      questionEntry("q1", "h2"),
      questionEntry("q2", "h2"),
    ]);
    const [muteState, setMuteState] = createSignal<"unmuted" | "unknown">("unmuted");
    const [waiting, setWaiting] = createSignal(2);
    const reports: Array<{ remaining: number; currentHandled: boolean }> = [];
    render(() => (
      <BoardRequestsSheet
        entries={entries()}
        attentionItems={rawAttentionItems(entries(), { h2: "chat" })}
        outcomes={[]}
        boards={[]}
        groups={[]}
        chats={[{ id: "h2", bot: "b1" } as never]}
        account={account}
        commands={makeCommands().commands}
        notificationMuteState={() => muteState()}
        notificationMuteCurrent={() => true}
        waitingRequests={waiting()}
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
    flush(() => setMuteState("unknown"));
    flush(() => setWaiting(0));
    await waitFor(() =>
      expect(
        document.querySelector("[data-triage-finish]")?.getAttribute("data-triage-finish-state"),
      ).toBe("preview"),
    );
    await new Promise((resolve) => setTimeout(resolve, 0));
    flush();
    await waitFor(() =>
      expect(reports[reports.length - 1]).toEqual({ remaining: 2, currentHandled: false }),
    );
    // The hidden suspended card leaves the projection while the table is
    // unconfirmed: it was never visible, so it is not reported as handled.
    flush(() => {
      setEntries([questionEntry("q2", "h2")]);
      setWaiting(1);
    });
    await waitFor(() =>
      expect(reports[reports.length - 1]).toEqual({ remaining: 1, currentHandled: false }),
    );
    expect(document.body.textContent).not.toContain(t("triage.status.elsewhere"));
    expect(document.body.textContent).not.toContain("Handled on another device");
    flush(() => setMuteState("unmuted"));
    flush(() => setSuspended(false));
    await waitFor(() => expect(document.querySelector('[data-triage-card="q2"]')).toBeTruthy());
    expect(deckDialog().textContent).toContain("1 / 1");
  });

  it("does not show a removed current card as handled elsewhere while suspended", async () => {
    const [suspended, setSuspended] = createSignal(false);
    const [entries, setEntries] = createSignal([
      questionEntry("q1", "h1"),
      questionEntry("q2", "h2"),
    ]);
    render(() => (
      <BoardRequestsSheet
        entries={entries()}
        outcomes={[]}
        boards={[]}
        chats={
          [
            { id: "h1", bot: "b1" },
            { id: "h2", bot: "b1" },
          ] as never
        }
        account={account}
        commands={makeCommands().commands}
        suspended={suspended()}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    flush(() => setSuspended(true));
    flush(() => setEntries([questionEntry("q2", "h2")]));
    flush(() => setSuspended(false));
    await waitFor(() => expect(document.querySelector('[data-triage-card="q2"]')).toBeTruthy());
    expect(screen.queryByText(t("triage.status.elsewhere"))).toBeNull();
  });
  it("offers Always allow on a solo Board approval and hides it on a shared Board", async () => {
    const approval = approvalEntry({
      chat: "bd1",
      tool: "read_file",
      summary: "Read notes.txt",
      arguments: { path: "notes.txt" } as never,
      path_style: "posix",
      lasting_scope: { files: { path: "/tmp/work" } } as never,
      lasting_scope_display: { files: { path: "/tmp/work" } } as never,
    });
    const boardEntry = {
      ...approval,
      conversation: null,
      conversationId: "bd1",
    } as AttentionEntry;
    const attentionItems = [
      {
        id: "a1",
        kind: "approval",
        conversation: "bd1",
        conversation_kind: "board",
        bot: "b1",
        run: "r1",
        created_at: "2026-01-01T09:00:00.000Z",
        waiting_on: "u1",
        summary: "Read notes.txt",
      },
    ] as AttentionItem[];
    renderDeck({ entries: [boardEntry], attentionItems });
    await waitFor(() => expect(document.querySelector('[data-triage-card="a1"]')).toBeTruthy());
    expect(
      within(deckDialog()).getByRole("button", { name: t("chat.approval.alwaysAllow") }),
    ).toBeTruthy();
    cleanup();
    document.body.replaceChildren();
    forgetShortcutLayers();
    renderDeck({
      entries: [boardEntry],
      attentionItems,
      boards: [
        {
          board: "bd1",
          owner: "u1",
          name: "Shared Board",
          claimants: ["b2"],
          tags: [],
          created: "2026-01-01T00:00:00.000Z",
          standalone: true,
          members: [
            { member: { kind: "user", id: "u1" }, role: "manage" },
            { member: { kind: "user", id: "u2" }, role: "manage" },
          ],
          archived: false,
        } as never,
      ],
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="a1"]')).toBeTruthy());
    expect(
      within(deckDialog()).queryByRole("button", { name: t("chat.approval.alwaysAllow") }),
    ).toBeNull();
  });

  it("keeps a credential draft and retries after a protocol error", async () => {
    let attempts = 0;
    const handled: string[] = [];
    const world = makeCommands({
      vault_submit: () => {
        attempts += 1;
        if (attempts === 1) throw new ProtocolError("conflict", "stale request");
        return { request: "v1", run: "r1", user: "u1", status: "saved" };
      },
    });
    renderDeck({
      entries: [credentialEntry()],
      commands: world.commands,
      onWaitingHandled: (key) => handled.push(key),
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="v1"]')).toBeTruthy());
    flush(() =>
      fireEvent.click(
        within(deckDialog()).getByRole("button", {
          name: t("chat.credential.openFor", { label: "Site login" }),
        }),
      ),
    );
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Site login" }));
    const secret = dialog.querySelector<HTMLInputElement>('input[name="vault_value"]')!;
    flush(() => fireEvent.input(secret, { target: { value: "s3cret" } }));
    flush(() =>
      fireEvent.click(
        within(dialog).getByRole("button", { name: t("chat.credential.saveAndProvide") }),
      ),
    );
    await waitFor(() => expect(within(dialog).getByRole("alert")).toBeTruthy());
    expect(secret.value).toBe("s3cret");
    expect(handled).toEqual([]);
    expect(document.body.textContent).not.toContain(t("chat.credential.invalidated"));
    flush(() =>
      fireEvent.click(
        within(dialog).getByRole("button", { name: t("chat.credential.saveAndProvide") }),
      ),
    );
    await waitFor(() =>
      expect(world.calls.filter((call) => call.name === "vault_submit")).toHaveLength(2),
    );
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy(), {
      timeout: 2_000,
    });
    expect(secret.value).toBe("");
    expect(handled).toEqual(["v1"]);
    expect(document.body.textContent).not.toContain(t("chat.credential.invalidated"));
  });
  it("keeps #root inert while a PageViewer opens and closes inside the deck", async () => {
    const root = document.createElement("div");
    root.id = "root";
    document.body.appendChild(root);
    const props = renderDeck({
      outcomes: [outcome({ pages: [{ id: "pg1", title: "Launch Report" } as never] })],
    });
    try {
      await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
      expect(root.inert).toBe(true);
      flush(() =>
        fireEvent.click(document.querySelector<HTMLButtonElement>('[data-outcome-page="pg1"]')!),
      );
      await waitFor(() => expect(document.querySelector('[data-page-viewer="pg1"]')).toBeTruthy());
      flush(() => closeShortcutLayer());
      await waitFor(() => expect(document.querySelector('[data-page-viewer="pg1"]')).toBeNull());
      expect(root.inert).toBe(true);
      expect(document.querySelector("[data-triage-finish]")).toBeTruthy();
      props.view.unmount();
      expect(root.inert).toBe(false);
    } finally {
      root.remove();
    }
  });

  it("declines a control request with Not now without claiming the screen", async () => {
    const world = makeCommands({
      control_decide: () => ({ run: "r1", request: "req-1", status: "declined" }),
    });
    const computer = {
      id: "c1",
      name: "Desk",
      owner: "u1",
      kind: "hosted",
      screen: true,
    } as never;
    renderDeck({
      entries: [controlEntry()],
      commands: world.commands,
      bots: [{ ...BOT, computer: "c1" } as never],
      computers: [computer],
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="req-1"]')).toBeTruthy());
    const notNow = within(deckDialog()).getByRole<HTMLButtonElement>("button", {
      name: t("chat.controlRequest.notNow"),
    });
    await waitFor(() => expect(notNow.disabled).toBe(false));
    flush(() => fireEvent.click(notNow));
    await waitFor(() =>
      expect(world.calls.find((call) => call.name === "control_decide")?.args).toEqual({
        run: "r1",
        request: "req-1",
        take_control: false,
      }),
    );
  });

  it("moves to a visible card when the current group is muted and restores it unless the reader chose another", async () => {
    const [muted, setMuted] = createSignal(false);
    const [entries] = createSignal([
      questionEntry("g-current", "g1"),
      questionEntry("z-live", "h2"),
      questionEntry("zz-live", "h2"),
    ]);
    const [waiting, setWaiting] = createSignal(3);
    const world = makeCommands();
    render(() => (
      <BoardRequestsSheet
        entries={entries()}
        attentionItems={rawAttentionItems(entries(), { g1: "group", h2: "chat" })}
        outcomes={[outcome({ task: "t1", title: "Done one", seq: "10" })]}
        boards={[]}
        groups={[{ id: "g1", name: "Launch", members: [] } as never]}
        chats={[{ id: "h2", bot: "b1" } as never]}
        account={account}
        commands={world.commands}
        notificationMuteState={(scope) =>
          scope.kind === "group" && scope.group === "g1"
            ? muted()
              ? "muted"
              : "unmuted"
            : "unmuted"
        }
        notificationMuteCurrent={() => true}
        waitingRequests={waiting()}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="g-current"]')).toBeTruthy(),
    );
    expect(deckDialog().textContent).toContain("1 / 3");

    // Confirming the current group's mute keeps the deck on the remaining
    // visible card instead of stranding it on the finish preview.
    flush(() => setMuted(true));
    flush(() => setWaiting(2));
    await waitFor(() => expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy());
    expect(document.querySelector('[data-triage-card="g-current"]')).toBeNull();
    expect(document.querySelector("[data-triage-finish]")).toBeNull();
    expect(deckDialog().textContent).toContain("1 / 2");
    expect(document.querySelector('[data-triage-queue-item="z-live"]')).toBeTruthy();
    expect(document.querySelector('[data-triage-queue-item="g-current"]')).toBeNull();

    // J alone is an explicit selection: it cancels the old restore so an
    // unmute keeps the chosen card instead of pulling back to g-current.
    flush(() => fireEvent.keyDown(document.body, { key: "j" }));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="zz-live"]')).toBeTruthy(),
    );
    flush(() => setMuted(false));
    flush(() => setWaiting(3));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="zz-live"]')).toBeTruthy(),
    );
    expect(document.querySelector('[data-triage-card="g-current"]')).toBeNull();
    expect(deckDialog().textContent).toContain("3 / 3");
  });

  it("reports remaining without confirmed mutes while suspended and hides zero denominators", async () => {
    const [suspended, setSuspended] = createSignal(false);
    const [entries, setEntries] = createSignal([
      questionEntry("q-live", "h2"),
      questionEntry("q-muted", "g1"),
    ]);
    const [waiting, setWaiting] = createSignal(1);
    const reports: Array<{ remaining: number; currentHandled: boolean }> = [];
    const world = makeCommands();
    render(() => (
      <BoardRequestsSheet
        entries={entries()}
        attentionItems={rawAttentionItems(entries(), { g1: "group", h2: "chat" })}
        outcomes={[]}
        boards={[]}
        groups={[{ id: "g1", name: "Launch", members: [] } as never]}
        chats={[{ id: "h2", bot: "b1" } as never]}
        account={account}
        commands={world.commands}
        notificationMuteState={(scope) =>
          scope.kind === "group" && scope.group === "g1" ? "muted" : "unmuted"
        }
        notificationMuteCurrent={() => true}
        waitingRequests={waiting()}
        suspended={suspended()}
        onTriageState={(state) => reports.push(state)}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(document.querySelector('[data-triage-card="q-live"]')).toBeTruthy());
    expect(deckDialog().textContent).toContain("1 / 1");
    flush(() => setSuspended(true));
    await waitFor(() =>
      expect(reports[reports.length - 1]).toEqual({ remaining: 1, currentHandled: false }),
    );

    // Truly removing the suspended live card clears the remaining count and
    // the return bar no longer points at a phantom next card.
    flush(() => setEntries([questionEntry("q-muted", "g1")]));
    flush(() => setWaiting(0));
    await waitFor(() =>
      expect(reports[reports.length - 1]).toEqual({ remaining: 0, currentHandled: true }),
    );
    expect(document.body.textContent).not.toContain(t("triage.status.elsewhere"));
    flush(() => setSuspended(false));
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    expect(document.querySelector('[data-triage-card="q-live"]')).toBeNull();
    expect(deckDialog().textContent).not.toContain("0 / 0");
  });

  it("reports zero remaining when the last suspended card is confirmed muted", async () => {
    const [suspended, setSuspended] = createSignal(false);
    const [muted, setMuted] = createSignal(false);
    const reports: Array<{ remaining: number; currentHandled: boolean }> = [];
    const world = makeCommands();
    render(() => (
      <BoardRequestsSheet
        entries={[questionEntry("q1", "h2")]}
        attentionItems={rawAttentionItems([questionEntry("q1", "h2")], { h2: "chat" })}
        outcomes={[]}
        boards={[]}
        groups={[]}
        chats={[{ id: "h2", bot: "b1" } as never]}
        account={account}
        commands={world.commands}
        notificationMuteState={(scope) =>
          scope.kind === "bot" && scope.bot === "b1" ? (muted() ? "muted" : "unmuted") : "unmuted"
        }
        notificationMuteCurrent={() => true}
        waitingRequests={muted() ? 0 : 1}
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
    await waitFor(() =>
      expect(reports[reports.length - 1]).toEqual({ remaining: 1, currentHandled: false }),
    );
    flush(() => setMuted(true));
    await waitFor(() =>
      expect(reports[reports.length - 1]).toEqual({ remaining: 0, currentHandled: false }),
    );
    flush(() => setSuspended(false));
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    expect(deckDialog().textContent).not.toContain("0 / 0");
  });

  it("uses a visible-only directory score on phones and never renders 0 / 0", async () => {
    stubMatchMedia({ width: 390, theme: "light" });
    const world = makeCommands();
    renderDeck({
      entries: [questionEntry("q-live", "h2"), questionEntry("q-muted", "g1")],
      attentionItems: rawAttentionItems(
        [questionEntry("q-live", "h2"), questionEntry("q-muted", "g1")],
        { g1: "group", h2: "chat" },
      ),
      outcomes: [outcome({ task: "t1", title: "Done one", seq: "10" })],
      notificationMuteState: (scope) =>
        scope.kind === "group" && scope.group === "g1" ? "muted" : "unmuted",
      notificationMuteCurrent: () => true,
      waitingRequests: 1,
      commands: world.commands,
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="q-live"]')).toBeTruthy());
    const progress = within(deckDialog()).getByRole("button", { name: "Queue 1 / 1" });
    expect(within(deckDialog()).queryByRole("button", { name: /0 \/ 0/ })).toBeNull();
    flush(() => fireEvent.click(progress));
    await waitFor(() => expect(document.body.textContent).not.toContain("0 / 0"));
    expect(
      screen.getByRole("button", { name: t("triage.directory.wrapUp", { count: 1 }) }),
    ).toBeTruthy();
    cleanup();
    document.body.replaceChildren();
    forgetShortcutLayers();

    // Only a confirmed-muted card plus a completed result: the neutral heading
    // replaces the old clickable 0 / 0 progress button.
    renderDeck({
      entries: [questionEntry("q-muted", "g1")],
      attentionItems: rawAttentionItems([questionEntry("q-muted", "g1")], { g1: "group" }),
      outcomes: [outcome({ task: "t1", title: "Done one", seq: "10" })],
      notificationMuteState: (scope) =>
        scope.kind === "group" && scope.group === "g1" ? "muted" : "unmuted",
      notificationMuteCurrent: () => true,
      waitingRequests: 0,
      commands: world.commands,
    });
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    expect(document.body.textContent).not.toContain("0 / 0");
    expect(screen.queryByRole("button", { name: /Queue/ })).toBeNull();
    expect(screen.getAllByText(t("triage.title")).length).toBeGreaterThan(0);
    cleanup();
    document.body.replaceChildren();
    forgetShortcutLayers();

    // An unconfirmed card keeps the neutral preview and still has no 0 / 0.
    renderDeck({
      entries: [questionEntry("q-unknown", "h2")],
      attentionItems: rawAttentionItems([questionEntry("q-unknown", "h2")], { h2: "chat" }),
      outcomes: [outcome({ task: "t1", title: "Done one", seq: "10" })],
      notificationMuteState: () => "unknown",
      notificationMuteCurrent: () => true,
      waitingRequests: 1,
      commands: world.commands,
    });
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    expect(document.querySelector("[data-triage-finish-title]")?.textContent).toBe(
      t("attention.sheet.title"),
    );
    expect(document.body.textContent).not.toContain("0 / 0");
  });

  it("returns focus to the finish heading and restored card when a focused waiting card is withheld", async () => {
    const [mute, setMute] = createSignal<"unmuted" | "unknown">("unmuted");
    const world = makeCommands();
    render(() => (
      <BoardRequestsSheet
        entries={[questionEntry("q1", "h2")]}
        attentionItems={rawAttentionItems([questionEntry("q1", "h2")], { h2: "chat" })}
        outcomes={[]}
        boards={[]}
        groups={[]}
        chats={[{ id: "h2", bot: "b1" } as never]}
        account={account}
        commands={world.commands}
        notificationMuteState={() => mute()}
        notificationMuteCurrent={() => true}
        waitingRequests={1}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    const card = document.querySelector<HTMLElement>('[data-triage-card="q1"]');
    const option = within(card as HTMLElement).getByRole<HTMLButtonElement>("button", {
      name: /Staging/,
    });
    flush(() => option.focus());
    expect(document.activeElement).toBe(option);

    flush(() => setMute("unknown"));
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    await waitFor(() =>
      expect(document.activeElement?.hasAttribute("data-triage-finish-title")).toBe(true),
    );
    expect(document.activeElement).not.toBe(document.body);

    flush(() => setMute("unmuted"));
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-triage-card")).toBe("q1"),
    );

    // A later focus choice in the same panel is not stolen by the card update.
    const close = within(deckDialog()).getByRole<HTMLButtonElement>("button", {
      name: t("common.close"),
    });
    flush(() => close.focus());
    flush(() => setMute("unknown"));
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    expect(document.activeElement).toBe(close);
  });

  it("returns focus to the finish heading after the last focused card is answered", async () => {
    const world = makeCommands();
    renderDeck({ entries: [questionEntry("q1", "h2")], commands: world.commands });
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    const card = document.querySelector<HTMLElement>('[data-triage-card="q1"]');
    const option = within(card as HTMLElement).getByRole<HTMLButtonElement>("button", {
      name: /Staging/,
    });
    flush(() => option.focus());
    expect(document.activeElement).toBe(option);
    flush(() => fireEvent.click(option));
    await waitFor(() => expect(document.querySelector("[data-triage-card]")).toBeNull(), {
      timeout: 2000,
    });
    await waitFor(() =>
      expect(document.activeElement?.hasAttribute("data-triage-finish-title")).toBe(true),
    );
    expect(document.activeElement).not.toBe(document.body);
  });

  it("hands the triage tail's Task Status Cards their read-time hydration", async () => {
    const taskId = "0190a5b0-0000-7000-8000-000000000071";
    const threadId = "0190a5b0-0000-7000-8000-000000000072";
    const hydrated: Message = {
      ...botMessage("h2", "m-task-card"),
      text: "",
      card: {
        kind: "task_ref",
        input: {
          task: taskId,
          group: "g1",
          thread: threadId,
          title: "Snapshot title",
          state: "ready",
        },
      },
      task_status: {
        hidden: false,
        items: [
          {
            kind: "task",
            task: taskId,
            group: "g1",
            thread: threadId,
            title: "Hydrated title",
            group_name: "Launch",
            group_bot_count: 1,
            state: "completed",
            activity: "idle",
          },
        ],
      },
    };
    const world = makeCommands({
      chat_read: () => ({ messages: [hydrated], has_more: false }),
    });
    renderDeck({ entries: [questionEntry("q1", "h2")], commands: world.commands });
    await waitFor(() => expect(screen.getByText("Hydrated title")).toBeTruthy());
    expect(screen.queryByText("Snapshot title")).toBeNull();
  });
  it("keeps a note draft and the reader's card when an explicit takeover precedes an unmute", async () => {
    const [muted, setMuted] = createSignal(false);
    const [suspended, setSuspended] = createSignal(false);
    const [entries] = createSignal([
      questionEntry("g-current", "g1"),
      questionEntry("z-live", "h2"),
      questionEntry("zz-live", "h2"),
    ]);
    const [waiting, setWaiting] = createSignal(3);
    const world = makeCommands();
    const full = vi.fn(() => setSuspended(true));
    render(() => (
      <BoardRequestsSheet
        entries={entries()}
        attentionItems={rawAttentionItems(entries(), { g1: "group", h2: "chat" })}
        outcomes={[]}
        boards={[]}
        groups={[{ id: "g1", name: "Launch", members: [] } as never]}
        chats={[{ id: "h2", bot: "b1" } as never]}
        account={account}
        commands={world.commands}
        notificationMuteState={(scope) =>
          scope.kind === "group" && scope.group === "g1"
            ? muted()
              ? "muted"
              : "unmuted"
            : "unmuted"
        }
        notificationMuteCurrent={() => true}
        waitingRequests={waiting()}
        suspended={suspended()}
        onOpen={vi.fn()}
        onOpenFullConversation={full}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="g-current"]')).toBeTruthy(),
    );
    flush(() => setMuted(true));
    flush(() => setWaiting(2));
    await waitFor(() => expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy());

    // Editing a note after the automatic landing cancels the old restore
    // intent: unmuting keeps z-live, its textarea and the typed words.
    const note = within(
      document.querySelector<HTMLElement>('[data-triage-card="z-live"]')!,
    ).getByRole<HTMLButtonElement>("button", { name: t("chat.question.addNote") });
    flush(() => fireEvent.click(note));
    const textarea = document.querySelector<HTMLTextAreaElement>(
      '[data-triage-card="z-live"] textarea[name="question_answer"]',
    )!;
    flush(() => textarea.focus());
    flush(() => fireEvent.input(textarea, { target: { value: "Keep this draft 42" } }));
    expect(document.activeElement).toBe(textarea);
    flush(() => setMuted(false));
    flush(() => setWaiting(3));
    await waitFor(() => expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy());
    expect(document.querySelector('[data-triage-card="g-current"]')).toBeNull();
    const kept = document.querySelector<HTMLTextAreaElement>(
      '[data-triage-card="z-live"] textarea[name="question_answer"]',
    )!;
    expect(kept.value).toBe("Keep this draft 42");
    expect(document.activeElement).toBe(kept);

    // Leaving and returning to the card through J/K keeps the unsubmitted
    // draft too.
    flush(() => fireEvent.keyDown(document.body, { key: "j" }));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="zz-live"]')).toBeTruthy(),
    );
    flush(() => fireEvent.keyDown(document.body, { key: "k" }));
    await waitFor(() => expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy());
    expect(
      document.querySelector<HTMLTextAreaElement>(
        '[data-triage-card="z-live"] textarea[name="question_answer"]',
      )?.value,
    ).toBe("Keep this draft 42");

    // An explicit same-key selection (directory/sidebar) also cancels restore.
    const queueItem = (key: string) =>
      document.querySelector<HTMLButtonElement>(`[data-triage-queue-item="${key}"]`)!;
    flush(() => fireEvent.click(queueItem("g-current")));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="g-current"]')).toBeTruthy(),
    );
    flush(() => setMuted(true));
    flush(() => setWaiting(2));
    await waitFor(() => expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy());
    flush(() => fireEvent.click(queueItem("z-live")));
    flush(() => setMuted(false));
    flush(() => setWaiting(3));
    await waitFor(() => expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy());
    expect(document.querySelector('[data-triage-card="g-current"]')).toBeNull();

    // Opening the full conversation from the automatic landing cancels it as
    // well, including when the deck is suspended and resumed.
    flush(() => fireEvent.click(queueItem("g-current")));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="g-current"]')).toBeTruthy(),
    );
    flush(() => setMuted(true));
    flush(() => setWaiting(2));
    await waitFor(() => expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy());
    flush(() => fireEvent.keyDown(document.body, { key: "o" }));
    expect(full).toHaveBeenCalledTimes(1);
    flush(() => setMuted(false));
    flush(() => setWaiting(3));
    flush(() => setSuspended(false));
    await waitFor(() => expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy());
    expect(document.querySelector('[data-triage-card="g-current"]')).toBeNull();

    // J/K selection then editing keeps the chosen card on unmute.
    flush(() => fireEvent.click(queueItem("g-current")));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="g-current"]')).toBeTruthy(),
    );
    flush(() => setMuted(true));
    flush(() => setWaiting(2));
    await waitFor(() => expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy());
    flush(() => fireEvent.keyDown(document.body, { key: "j" }));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="zz-live"]')).toBeTruthy(),
    );
    const zzNote = within(
      document.querySelector<HTMLElement>('[data-triage-card="zz-live"]')!,
    ).getByRole<HTMLButtonElement>("button", { name: t("chat.question.addNote") });
    flush(() => fireEvent.click(zzNote));
    const zzText = document.querySelector<HTMLTextAreaElement>(
      '[data-triage-card="zz-live"] textarea[name="question_answer"]',
    )!;
    flush(() => fireEvent.input(zzText, { target: { value: "After J" } }));
    flush(() => setMuted(false));
    flush(() => setWaiting(3));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="zz-live"]')).toBeTruthy(),
    );
    expect(
      document.querySelector<HTMLTextAreaElement>(
        '[data-triage-card="zz-live"] textarea[name="question_answer"]',
      )?.value,
    ).toBe("After J");

    // Positive control: with no takeover at all the unmute still restores the
    // original card in place.
    flush(() => fireEvent.click(queueItem("g-current")));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="g-current"]')).toBeTruthy(),
    );
    flush(() => setMuted(true));
    flush(() => setWaiting(2));
    await waitFor(() => expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy());
    flush(() => setMuted(false));
    flush(() => setWaiting(3));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="g-current"]')).toBeTruthy(),
    );
  });

  it("advances from the answered card to its visible neighbour instead of the queue head", async () => {
    const world = makeCommands();
    renderDeck({
      entries: [questionEntry("a", "h1"), questionEntry("z", "h1"), questionEntry("zz", "h1")],
      commands: world.commands,
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="a"]')).toBeTruthy());
    flush(() => fireEvent.keyDown(document.body, { key: "j" }));
    await waitFor(() => expect(document.querySelector('[data-triage-card="z"]')).toBeTruthy());
    expect(deckDialog().textContent).toContain("2 / 3");
    flush(() =>
      fireEvent.click(
        within(document.querySelector<HTMLElement>('[data-triage-card="z"]')!).getByRole("button", {
          name: /Staging/,
        }),
      ),
    );
    await waitFor(() =>
      expect(world.calls.filter((call) => call.name === "question_decide")).toEqual([
        expect.objectContaining({
          args: expect.objectContaining({
            question: "z",
            decision: { kind: "answered", text: "Staging", option: 0 },
          }),
        }),
      ]),
    );
    await waitFor(() => expect(document.querySelector('[data-triage-card="zz"]')).toBeTruthy(), {
      timeout: 2000,
    });
    expect(deckDialog().textContent).toContain("3 / 3");
    expect(document.body.textContent).not.toContain(t("triage.status.elsewhere"));
    cleanup();
    document.body.replaceChildren();
    forgetShortcutLayers();

    // The last card advances to its previous neighbour, not the queue head.
    const lastWorld = makeCommands();
    renderDeck({
      entries: [questionEntry("a", "h1"), questionEntry("z", "h1"), questionEntry("zz", "h1")],
      commands: lastWorld.commands,
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="a"]')).toBeTruthy());
    flush(() => fireEvent.keyDown(document.body, { key: "j" }));
    flush(() => fireEvent.keyDown(document.body, { key: "j" }));
    await waitFor(() => expect(document.querySelector('[data-triage-card="zz"]')).toBeTruthy());
    expect(deckDialog().textContent).toContain("3 / 3");
    flush(() =>
      fireEvent.click(
        within(document.querySelector<HTMLElement>('[data-triage-card="zz"]')!).getByRole(
          "button",
          { name: /Staging/ },
        ),
      ),
    );
    await waitFor(() => expect(document.querySelector('[data-triage-card="z"]')).toBeTruthy(), {
      timeout: 2000,
    });
    expect(document.body.textContent).not.toContain(t("triage.status.elsewhere"));
    cleanup();
    document.body.replaceChildren();
    forgetShortcutLayers();

    // A hidden first card is skipped and a removed next card is skipped too.
    const [entries, setEntries] = createSignal([
      questionEntry("a-hidden", "g1"),
      questionEntry("z", "h2"),
      questionEntry("zz", "h2"),
      questionEntry("zzz", "h2"),
    ]);
    const [waiting, setWaiting] = createSignal(3);
    const hiddenWorld = makeCommands();
    render(() => (
      <BoardRequestsSheet
        entries={entries()}
        attentionItems={rawAttentionItems(entries(), { g1: "group", h2: "chat" })}
        outcomes={[]}
        boards={[]}
        groups={[{ id: "g1", name: "Launch", members: [] } as never]}
        chats={[{ id: "h2", bot: "b1" } as never]}
        account={account}
        commands={hiddenWorld.commands}
        notificationMuteState={(scope) =>
          scope.kind === "group" && scope.group === "g1" ? "muted" : "unmuted"
        }
        notificationMuteCurrent={() => true}
        waitingRequests={waiting()}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(document.querySelector('[data-triage-card="z"]')).toBeTruthy());
    flush(() => fireEvent.keyDown(document.body, { key: "j" }));
    await waitFor(() => expect(document.querySelector('[data-triage-card="zz"]')).toBeTruthy());
    flush(() =>
      fireEvent.click(
        within(document.querySelector<HTMLElement>('[data-triage-card="zz"]')!).getByRole(
          "button",
          { name: /Staging/ },
        ),
      ),
    );
    // With the next neighbour still visible, the receipt advances to it.
    await waitFor(() => expect(document.querySelector('[data-triage-card="zzz"]')).toBeTruthy(), {
      timeout: 2000,
    });
    expect(document.body.textContent).not.toContain(t("triage.status.elsewhere"));
    cleanup();
    document.body.replaceChildren();
    forgetShortcutLayers();

    // Removing the next neighbour while the receipt is animating falls back
    // to the previous visible card, z.
    const [entries2, setEntries2] = createSignal([
      questionEntry("a-hidden", "g1"),
      questionEntry("z", "h2"),
      questionEntry("zz", "h2"),
      questionEntry("zzz", "h2"),
    ]);
    const [waiting2, setWaiting2] = createSignal(3);
    const hiddenWorld2 = makeCommands();
    render(() => (
      <BoardRequestsSheet
        entries={entries2()}
        attentionItems={rawAttentionItems(entries2(), { g1: "group", h2: "chat" })}
        outcomes={[]}
        boards={[]}
        groups={[{ id: "g1", name: "Launch", members: [] } as never]}
        chats={[{ id: "h2", bot: "b1" } as never]}
        account={account}
        commands={hiddenWorld2.commands}
        notificationMuteState={(scope) =>
          scope.kind === "group" && scope.group === "g1" ? "muted" : "unmuted"
        }
        notificationMuteCurrent={() => true}
        waitingRequests={waiting2()}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(document.querySelector('[data-triage-card="z"]')).toBeTruthy());
    flush(() => fireEvent.keyDown(document.body, { key: "j" }));
    await waitFor(() => expect(document.querySelector('[data-triage-card="zz"]')).toBeTruthy());
    flush(() =>
      fireEvent.click(
        within(document.querySelector<HTMLElement>('[data-triage-card="zz"]')!).getByRole(
          "button",
          { name: /Staging/ },
        ),
      ),
    );
    flush(() => {
      setEntries2((current) =>
        current.filter(
          (entry) => (entry as { question?: { question?: string } }).question?.question !== "zzz",
        ),
      );
      setWaiting2(2);
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="z"]')).toBeTruthy(), {
      timeout: 2000,
    });
    expect(document.body.textContent).not.toContain(t("triage.status.elsewhere"));
  });

  it("keeps the remaining count trusted across an unconfirmed generation and true removal", async () => {
    const [entries, setEntries] = createSignal([
      questionEntry("g-muted", "g1"),
      questionEntry("z-live", "h2"),
    ]);
    const [muteState, setMuteState] = createSignal<"muted" | "unknown">("muted");
    const [waiting, setWaiting] = createSignal(1);
    const [suspended, setSuspended] = createSignal(false);
    const reports: Array<{ remaining: number; currentHandled: boolean }> = [];
    const world = makeCommands();
    render(() => (
      <BoardRequestsSheet
        entries={entries()}
        attentionItems={rawAttentionItems(entries(), { g1: "group", h2: "chat" })}
        outcomes={[outcome({ task: "t1", title: "Done one", seq: "10" })]}
        boards={[]}
        groups={[{ id: "g1", name: "Launch", members: [] } as never]}
        chats={[{ id: "h2", bot: "b1" } as never]}
        account={account}
        commands={world.commands}
        notificationMuteState={(scope) =>
          scope.kind === "group" && scope.group === "g1" ? muteState() : "unmuted"
        }
        notificationMuteCurrent={() => muteState() === "muted"}
        waitingRequests={waiting()}
        suspended={suspended()}
        onTriageState={(state) => reports.push(state)}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy());
    flush(() => setSuspended(true));
    await waitFor(() =>
      expect(reports[reports.length - 1]).toEqual({ remaining: 1, currentHandled: false }),
    );
    // The new generation turns the old confirmed mute unknown; the pre-muted
    // group question must not be counted back into the return bar.
    flush(() => setMuteState("unknown"));
    await waitFor(() =>
      expect(reports[reports.length - 1]).toEqual({ remaining: 1, currentHandled: false }),
    );
    // A real removal still deducts.
    flush(() => {
      setEntries([questionEntry("g-muted", "g1")]);
      setWaiting(0);
    });
    await waitFor(() =>
      expect(reports[reports.length - 1]).toEqual({ remaining: 0, currentHandled: true }),
    );
    flush(() => setSuspended(false));
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    expect(deckDialog().textContent).not.toContain("0 / 0");
    cleanup();
    document.body.replaceChildren();
    forgetShortcutLayers();

    // Two unmuted cards turning unknown keep their trusted count of two; the
    // service truly unmuting them with an explicit count of two also reports
    // two.
    const [two, setTwo] = createSignal([questionEntry("q1", "h2"), questionEntry("q2", "h2")]);
    const [twoState, setTwoState] = createSignal<"unmuted" | "unknown">("unmuted");
    const [twoWaiting, setTwoWaiting] = createSignal(2);
    const [twoSuspended, setTwoSuspended] = createSignal(true);
    const twoReports: Array<{ remaining: number; currentHandled: boolean }> = [];
    render(() => (
      <BoardRequestsSheet
        entries={two()}
        attentionItems={rawAttentionItems(two(), { h2: "chat" })}
        outcomes={[]}
        boards={[]}
        groups={[]}
        chats={[{ id: "h2", bot: "b1" } as never]}
        account={account}
        commands={world.commands}
        notificationMuteState={() => twoState()}
        notificationMuteCurrent={() => true}
        waitingRequests={twoWaiting()}
        suspended={twoSuspended()}
        onTriageState={(state) => twoReports.push(state)}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() =>
      expect(twoReports[twoReports.length - 1]).toEqual({ remaining: 2, currentHandled: false }),
    );
    flush(() => setTwoState("unknown"));
    await waitFor(() =>
      expect(twoReports[twoReports.length - 1]).toEqual({ remaining: 2, currentHandled: false }),
    );
    // The next projection still reports an explicit count of two while the
    // table is unconfirmed; the explicit total keeps two.
    flush(() => {
      setTwo([questionEntry("g1", "g1"), questionEntry("g2", "g1")]);
      setTwoWaiting(2);
      setTwoState("unknown");
    });
    await waitFor(() =>
      expect(twoReports[twoReports.length - 1]).toEqual({ remaining: 2, currentHandled: false }),
    );
  });

  it("restores focus to the surviving card when a deck dialog closes after its opener was replaced", async () => {
    const [muted, setMuted] = createSignal(false);
    const [suspended, setSuspended] = createSignal(false);
    const [entries] = createSignal([questionEntry("q1", "g1"), questionEntry("q2", "h2")]);
    const [waiting, setWaiting] = createSignal(2);
    const world = makeCommands();
    render(() => (
      <BoardRequestsSheet
        entries={entries()}
        attentionItems={rawAttentionItems(entries(), { g1: "group", h2: "chat" })}
        outcomes={[]}
        boards={[]}
        groups={[{ id: "g1", name: "Launch", members: [] } as never]}
        chats={[{ id: "h2", bot: "b1" } as never]}
        account={account}
        commands={world.commands}
        notificationMuteState={(scope) =>
          scope.kind === "group" && scope.group === "g1"
            ? muted()
              ? "muted"
              : "unmuted"
            : "unmuted"
        }
        notificationMuteCurrent={() => true}
        waitingRequests={waiting()}
        suspended={suspended()}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    const q1 = document.querySelector<HTMLElement>('[data-triage-card="q1"]')!;
    q1.setAttribute("tabindex", "-1");
    flush(() => q1.focus());
    expect(document.activeElement).toBe(q1);
    flush(() => fireEvent.keyDown(q1, { key: "?" }));
    await waitFor(() =>
      expect(screen.getByRole("dialog", { name: t("triage.keys.title") })).toBeTruthy(),
    );
    // The muted card is replaced while the help dialog covers the deck.
    flush(() => setMuted(true));
    flush(() => setWaiting(1));
    await waitFor(() => expect(document.querySelector('[data-triage-card="q2"]')).toBeTruthy());
    expect(document.querySelector('[data-triage-card="q1"]')).toBeNull();
    flush(() => closeShortcutLayer());
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: t("triage.keys.title") })).toBeNull(),
    );
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-triage-card")).toBe("q2"),
    );
    expect(document.activeElement).not.toBe(document.body);

    // While the deck is suspended, closing the help dialog must not steal
    // focus back into the hidden deck.
    const q2 = document.querySelector<HTMLElement>('[data-triage-card="q2"]')!;
    q2.setAttribute("tabindex", "-1");
    flush(() => q2.focus());
    flush(() => fireEvent.keyDown(q2, { key: "?" }));
    await waitFor(() =>
      expect(screen.getByRole("dialog", { name: t("triage.keys.title") })).toBeTruthy(),
    );
    flush(() => setSuspended(true));
    flush(() => closeShortcutLayer());
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: t("triage.keys.title") })).toBeNull(),
    );
    expect(document.activeElement).not.toBe(q2);
    expect(document.activeElement?.closest("[data-triage-deck]")).toBeNull();
  });

  it("skips a hidden neighbour when moving the current card to the end", async () => {
    const entries = [
      questionEntry("z-live", "h2"),
      questionEntry("g-hidden", "g1"),
      questionEntry("zz-live", "h2"),
    ];
    renderDeck({
      entries,
      attentionItems: rawAttentionItems(entries, { g1: "group", h2: "chat" }),
      notificationMuteState: (scope) =>
        scope.kind === "group" && scope.group === "g1" ? "muted" : "unmuted",
      notificationMuteCurrent: () => true,
      waitingRequests: 2,
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy());
    flush(() => fireEvent.keyDown(document.body, { key: "s" }));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-moved="z-live"]')).toBeTruthy(),
    );
    expect(document.querySelector('[data-triage-card="zz-live"]')).toBeTruthy();
    expect(document.querySelector("[data-triage-finish]")).toBeNull();
    // Undo restores the original card and clears the receipt.
    const undo = screen.getByRole<HTMLButtonElement>("button", { name: t("triage.undo") });
    flush(() => fireEvent.click(undo));
    await waitFor(() => expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy());
    expect(document.querySelector("[data-triage-moved]")).toBeNull();
  });

  for (const preset of ["note", "option", "empty"] as const) {
    it(`keeps a keyboard letter takeover on the private card when the old group card tries to restore (${preset} preset)`, async () => {
      const [muted, setMuted] = createSignal(false);
      const [waiting, setWaiting] = createSignal(3);
      const entries = [
        questionEntry("g-current", "g1"),
        questionEntry("z-live", "h2"),
        questionEntry("zz-live", "h2"),
      ];
      const world = makeCommands();
      render(() => (
        <BoardRequestsSheet
          entries={entries}
          attentionItems={rawAttentionItems(entries, { g1: "group", h2: "chat" })}
          outcomes={[]}
          boards={[]}
          groups={[{ id: "g1", name: "Launch", members: [] } as never]}
          chats={[{ id: "h2", bot: "b1" } as never]}
          account={account}
          commands={world.commands}
          notificationMuteState={(scope) =>
            scope.kind === "group" && scope.group === "g1"
              ? muted()
                ? "muted"
                : "unmuted"
              : "unmuted"
          }
          notificationMuteCurrent={() => true}
          waitingRequests={waiting()}
          onOpen={vi.fn()}
          onOpenOutcome={vi.fn()}
          onChanged={vi.fn()}
          onClose={vi.fn()}
        />
      ));
      await waitFor(() =>
        expect(document.querySelector('[data-triage-card="g-current"]')).toBeTruthy(),
      );
      if (preset === "note") {
        const noteToggle = new RegExp(
          `${t("chat.question.addNote")}|${t("chat.question.writeAnswer")}`,
        );
        flush(() =>
          fireEvent.click(
            within(
              document.querySelector<HTMLElement>('[data-triage-card="g-current"]')!,
            ).getByRole("button", { name: noteToggle }),
          ),
        );
        const note = document.querySelector<HTMLTextAreaElement>(
          '[data-triage-card="g-current"] textarea[name="question_answer"]',
        )!;
        flush(() => fireEvent.input(note, { target: { value: "Not ready to send" } }));
      } else if (preset === "option") {
        flush(() =>
          fireEvent.click(
            within(
              document.querySelector<HTMLElement>('[data-triage-card="g-current"]')!,
            ).getByRole("button", { name: /Staging/ }),
          ),
        );
        expect(
          within(document.querySelector<HTMLElement>('[data-triage-card="g-current"]')!)
            .getByRole("button", { name: /Staging/ })
            .getAttribute("aria-pressed"),
        ).toBe("true");
      }
      expect(world.calls.filter((call) => call.name === "question_decide")).toHaveLength(0);

      flush(() => {
        setMuted(true);
        setWaiting(2);
      });
      await waitFor(() =>
        expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy(),
      );
      flush(() => fireEvent.keyDown(document.body, { key: "b" }));
      expect(
        within(document.querySelector<HTMLElement>('[data-triage-card="z-live"]')!)
          .getByRole("button", { name: /Production/ })
          .getAttribute("aria-pressed"),
      ).toBe("true");
      expect(world.calls.filter((call) => call.name === "question_decide")).toHaveLength(0);

      flush(() => {
        setMuted(false);
        setWaiting(3);
      });
      await waitFor(() =>
        expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy(),
      );
      expect(document.querySelector('[data-triage-card="g-current"]')).toBeNull();
      expect(
        within(document.querySelector<HTMLElement>('[data-triage-card="z-live"]')!)
          .getByRole("button", { name: /Production/ })
          .getAttribute("aria-pressed"),
      ).toBe("true");

      flush(() => fireEvent.keyDown(document.body, { key: "Enter", ctrlKey: true }));
      await waitFor(() =>
        expect(world.calls.filter((call) => call.name === "question_decide")).toHaveLength(1),
      );
      expect(world.calls.filter((call) => call.name === "question_decide")[0]?.args).toEqual({
        question: "z-live",
        decision: { kind: "answered", text: "Production", option: 1 },
      });
    });
  }

  it("does not submit a restored group draft from the shortcut until the reader takes it over", async () => {
    const [muted, setMuted] = createSignal(false);
    const [waiting, setWaiting] = createSignal(2);
    const entries = [questionEntry("g-current", "g1"), questionEntry("z-live", "h2")];
    const world = makeCommands();
    render(() => (
      <BoardRequestsSheet
        entries={entries}
        attentionItems={rawAttentionItems(entries, { g1: "group", h2: "chat" })}
        outcomes={[]}
        boards={[]}
        groups={[{ id: "g1", name: "Launch", members: [] } as never]}
        chats={[{ id: "h2", bot: "b1" } as never]}
        account={account}
        commands={world.commands}
        notificationMuteState={(scope) =>
          scope.kind === "group" && scope.group === "g1"
            ? muted()
              ? "muted"
              : "unmuted"
            : "unmuted"
        }
        notificationMuteCurrent={() => true}
        waitingRequests={waiting()}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="g-current"]')).toBeTruthy(),
    );
    const noteToggle = new RegExp(
      `${t("chat.question.addNote")}|${t("chat.question.writeAnswer")}`,
    );
    flush(() =>
      fireEvent.click(
        within(document.querySelector<HTMLElement>('[data-triage-card="g-current"]')!).getByRole(
          "button",
          { name: noteToggle },
        ),
      ),
    );
    const note = document.querySelector<HTMLTextAreaElement>(
      '[data-triage-card="g-current"] textarea[name="question_answer"]',
    )!;
    flush(() => fireEvent.input(note, { target: { value: "Old group note" } }));

    flush(() => {
      setMuted(true);
      setWaiting(1);
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy());
    flush(() => {
      setMuted(false);
      setWaiting(2);
    });
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="g-current"]')).toBeTruthy(),
    );
    const restored = document.querySelector<HTMLTextAreaElement>(
      '[data-triage-card="g-current"] textarea[name="question_answer"]',
    )!;
    expect(restored.value).toBe("Old group note");
    expect(
      within(document.querySelector<HTMLElement>('[data-triage-card="g-current"]')!).getByText(
        t("chat.question.restoreHint.choice"),
      ),
    ).toBeTruthy();
    flush(() => fireEvent.keyDown(document.body, { key: "Enter", ctrlKey: true }));
    expect(world.calls.filter((call) => call.name === "question_decide")).toHaveLength(0);
    flush(() => restored.focus());
    expect(
      within(document.querySelector<HTMLElement>('[data-triage-card="g-current"]')!).queryByText(
        t("chat.question.restoreHint.choice"),
      ),
    ).toBeNull();
    flush(() => fireEvent.keyDown(document.body, { key: "Enter", ctrlKey: true }));
    await waitFor(() =>
      expect(world.calls.filter((call) => call.name === "question_decide")).toHaveLength(1),
    );
    expect(world.calls.find((call) => call.name === "question_decide")?.args).toEqual({
      question: "g-current",
      decision: { kind: "answered", text: "Old group note" },
    });
  });

  it("keeps a pure J/K selection across unmute without any edit", async () => {
    const [muted, setMuted] = createSignal(false);
    const [waiting, setWaiting] = createSignal(3);
    const entries = [
      questionEntry("g-current", "g1"),
      questionEntry("z-live", "h2"),
      questionEntry("zz-live", "h2"),
    ];
    render(() => (
      <BoardRequestsSheet
        entries={entries}
        attentionItems={rawAttentionItems(entries, { g1: "group", h2: "chat" })}
        outcomes={[]}
        boards={[]}
        groups={[{ id: "g1", name: "Launch", members: [] } as never]}
        chats={[{ id: "h2", bot: "b1" } as never]}
        account={account}
        commands={makeCommands().commands}
        notificationMuteState={(scope) =>
          scope.kind === "group" && scope.group === "g1"
            ? muted()
              ? "muted"
              : "unmuted"
            : "unmuted"
        }
        notificationMuteCurrent={() => true}
        waitingRequests={waiting()}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="g-current"]')).toBeTruthy(),
    );
    flush(() => {
      setMuted(true);
      setWaiting(2);
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy());
    flush(() => fireEvent.keyDown(document.body, { key: "j" }));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="zz-live"]')).toBeTruthy(),
    );
    flush(() => {
      setMuted(false);
      setWaiting(3);
    });
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="zz-live"]')).toBeTruthy(),
    );
    expect(document.querySelector('[data-triage-card="g-current"]')).toBeNull();
  });

  it("blocks question shortcuts and submission while help or the phone directory covers the deck", async () => {
    const entries = [questionEntry("g-current", "g1"), questionEntry("z-live", "h2")];
    const world = makeCommands();
    renderDeck({
      entries,
      commands: world.commands,
      attentionItems: rawAttentionItems(entries, { g1: "group", h2: "chat" }),
      waitingRequests: 2,
    });
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="g-current"]')).toBeTruthy(),
    );
    const noteToggle = new RegExp(
      `${t("chat.question.addNote")}|${t("chat.question.writeAnswer")}`,
    );
    flush(() =>
      fireEvent.click(
        within(document.querySelector<HTMLElement>('[data-triage-card="g-current"]')!).getByRole(
          "button",
          { name: noteToggle },
        ),
      ),
    );
    const note = document.querySelector<HTMLTextAreaElement>(
      '[data-triage-card="g-current"] textarea[name="question_answer"]',
    )!;
    flush(() => fireEvent.input(note, { target: { value: "Draft under help" } }));
    const article = document.querySelector<HTMLElement>('[data-triage-card="g-current"]')!;
    article.setAttribute("tabindex", "-1");
    flush(() => article.focus());
    flush(() => fireEvent.keyDown(article, { key: "?" }));
    await waitFor(() =>
      expect(screen.getByRole("dialog", { name: t("triage.keys.title") })).toBeTruthy(),
    );
    flush(() => fireEvent.keyDown(document.body, { key: "b" }));
    flush(() => fireEvent.keyDown(document.body, { key: "Enter", ctrlKey: true }));
    expect(world.calls.filter((call) => call.name === "question_decide")).toHaveLength(0);
    expect(
      within(document.querySelector<HTMLElement>('[data-triage-card="g-current"]')!)
        .getByRole("button", { name: /Production/ })
        .getAttribute("aria-pressed"),
    ).toBe("false");
    expect(
      document.querySelector<HTMLTextAreaElement>(
        '[data-triage-card="g-current"] textarea[name="question_answer"]',
      )?.value,
    ).toBe("Draft under help");
    expect(screen.getByRole("dialog", { name: t("triage.keys.title") })).toBeTruthy();

    flush(() => closeShortcutLayer());
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: t("triage.keys.title") })).toBeNull(),
    );
    flush(() => fireEvent.keyDown(document.body, { key: "b" }));
    flush(() => fireEvent.keyDown(document.body, { key: "Enter", ctrlKey: true }));
    await waitFor(() =>
      expect(world.calls.filter((call) => call.name === "question_decide")).toHaveLength(1),
    );
    expect(world.calls.find((call) => call.name === "question_decide")?.args).toEqual({
      question: "g-current",
      decision: { kind: "answered", text: "Production\nDraft under help", option: 1 },
    });

    cleanup();
    document.body.replaceChildren();
    forgetShortcutLayers();
    stubMatchMedia({ width: 390, theme: "light" });
    const mobileWorld = makeCommands();
    renderDeck({
      entries,
      commands: mobileWorld.commands,
      attentionItems: rawAttentionItems(entries, { g1: "group", h2: "chat" }),
      waitingRequests: 2,
    });
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="g-current"]')).toBeTruthy(),
    );
    flush(() => fireEvent.click(screen.getByRole("button", { name: /Queue 1 \/ 2/ })));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-queue-item="z-live"]')).toBeTruthy(),
    );
    flush(() => fireEvent.keyDown(document.body, { key: "b" }));
    flush(() => fireEvent.keyDown(document.body, { key: "Enter", ctrlKey: true }));
    expect(mobileWorld.calls.filter((call) => call.name === "question_decide")).toHaveLength(0);
    expect(
      within(document.querySelector<HTMLElement>('[data-triage-card="g-current"]')!)
        .getByRole("button", { name: /Production/ })
        .getAttribute("aria-pressed"),
    ).toBe("false");
    flush(() => closeShortcutLayer());
    await waitFor(() =>
      expect(document.querySelector('[data-triage-queue-item="z-live"]')).toBeNull(),
    );
    flush(() => fireEvent.keyDown(document.body, { key: "b" }));
    flush(() => fireEvent.keyDown(document.body, { key: "Enter", ctrlKey: true }));
    await waitFor(() =>
      expect(mobileWorld.calls.filter((call) => call.name === "question_decide")).toHaveLength(1),
    );
    expect(mobileWorld.calls.find((call) => call.name === "question_decide")?.args).toEqual({
      question: "g-current",
      decision: { kind: "answered", text: "Production", option: 1 },
    });
  });

  it("applies a manual selection made during the receipt when its target survives or falls back when hidden or removed", async () => {
    const settle = async (world: ReturnType<typeof makeCommands>) => {
      await waitFor(() =>
        expect(world.calls.filter((call) => call.name === "question_decide")).toHaveLength(1),
      );
      await waitFor(() => expect(screen.getByText(t("triage.answered"))).toBeTruthy());
    };
    const answerZ = (container: HTMLElement) =>
      flush(() =>
        fireEvent.click(
          within(container.querySelector<HTMLElement>('[data-triage-card="z"]')!).getByRole(
            "button",
            { name: /Staging/ },
          ),
        ),
      );

    // Sidebar target survives the receipt: the explicit choice wins over the
    // neighbour advance.
    {
      const entries = [
        questionEntry("g", "h2"),
        questionEntry("z", "h2"),
        questionEntry("zz", "h2"),
        questionEntry("zzz", "h2"),
      ];
      const world = makeCommands();
      renderDeck({ entries, commands: world.commands, waitingRequests: 4 });
      await waitFor(() => expect(document.querySelector('[data-triage-card="g"]')).toBeTruthy());
      flush(() => fireEvent.keyDown(document.body, { key: "j" }));
      await waitFor(() => expect(document.querySelector('[data-triage-card="z"]')).toBeTruthy());
      answerZ(document.body);
      await settle(world);
      flush(() =>
        fireEvent.click(document.querySelector<HTMLButtonElement>('[data-triage-queue-item="g"]')!),
      );
      await waitFor(() => expect(document.querySelector('[data-triage-card="g"]')).toBeTruthy(), {
        timeout: 2000,
      });
      cleanup();
      document.body.replaceChildren();
      forgetShortcutLayers();
    }

    // K during the receipt records the previous card.
    {
      const entries = [
        questionEntry("g", "h2"),
        questionEntry("z", "h2"),
        questionEntry("zz", "h2"),
      ];
      const world = makeCommands();
      renderDeck({ entries, commands: world.commands, waitingRequests: 3 });
      await waitFor(() => expect(document.querySelector('[data-triage-card="g"]')).toBeTruthy());
      flush(() => fireEvent.keyDown(document.body, { key: "j" }));
      await waitFor(() => expect(document.querySelector('[data-triage-card="z"]')).toBeTruthy());
      answerZ(document.body);
      await settle(world);
      flush(() => fireEvent.keyDown(document.body, { key: "k" }));
      await waitFor(() => expect(document.querySelector('[data-triage-card="g"]')).toBeTruthy(), {
        timeout: 2000,
      });
      cleanup();
      document.body.replaceChildren();
      forgetShortcutLayers();
    }

    // A target that becomes hidden during the receipt falls back to the
    // answered card's visible neighbour.
    {
      const [muted, setMuted] = createSignal(false);
      const [entries] = createSignal([
        questionEntry("g", "g1"),
        questionEntry("z", "h2"),
        questionEntry("zz", "h2"),
      ]);
      const world = makeCommands();
      render(() => (
        <BoardRequestsSheet
          entries={entries()}
          attentionItems={rawAttentionItems(entries(), { g1: "group", h2: "chat" })}
          outcomes={[]}
          boards={[]}
          groups={[{ id: "g1", name: "Launch", members: [] } as never]}
          chats={[{ id: "h2", bot: "b1" } as never]}
          account={account}
          commands={world.commands}
          notificationMuteState={(scope) =>
            scope.kind === "group" && scope.group === "g1"
              ? muted()
                ? "muted"
                : "unmuted"
              : "unmuted"
          }
          notificationMuteCurrent={() => true}
          waitingRequests={3}
          onOpen={vi.fn()}
          onOpenOutcome={vi.fn()}
          onChanged={vi.fn()}
          onClose={vi.fn()}
        />
      ));
      await waitFor(() => expect(document.querySelector('[data-triage-card="g"]')).toBeTruthy());
      flush(() => fireEvent.keyDown(document.body, { key: "j" }));
      await waitFor(() => expect(document.querySelector('[data-triage-card="z"]')).toBeTruthy());
      answerZ(document.body);
      await settle(world);
      flush(() =>
        fireEvent.click(document.querySelector<HTMLButtonElement>('[data-triage-queue-item="g"]')!),
      );
      flush(() => setMuted(true));
      await waitFor(() => expect(document.querySelector('[data-triage-card="zz"]')).toBeTruthy(), {
        timeout: 2000,
      });
      cleanup();
      document.body.replaceChildren();
      forgetShortcutLayers();
    }

    // A target removed during the receipt also falls back.
    {
      const [entries, setEntries] = createSignal([
        questionEntry("g", "h2"),
        questionEntry("z", "h2"),
        questionEntry("zz", "h2"),
      ]);
      const world = makeCommands();
      render(() => (
        <BoardRequestsSheet
          entries={entries()}
          attentionItems={rawAttentionItems(entries())}
          outcomes={[]}
          boards={[]}
          groups={[]}
          chats={[{ id: "h2", bot: "b1" } as never]}
          account={account}
          commands={world.commands}
          waitingRequests={3}
          onOpen={vi.fn()}
          onOpenOutcome={vi.fn()}
          onChanged={vi.fn()}
          onClose={vi.fn()}
        />
      ));
      await waitFor(() => expect(document.querySelector('[data-triage-card="g"]')).toBeTruthy());
      flush(() => fireEvent.keyDown(document.body, { key: "j" }));
      await waitFor(() => expect(document.querySelector('[data-triage-card="z"]')).toBeTruthy());
      answerZ(document.body);
      await settle(world);
      flush(() =>
        fireEvent.click(document.querySelector<HTMLButtonElement>('[data-triage-queue-item="g"]')!),
      );
      flush(() =>
        setEntries((current) =>
          current.filter((entry) => entry.kind === "question" && entry.question.question !== "g"),
        ),
      );
      await waitFor(() => expect(document.querySelector('[data-triage-card="zz"]')).toBeTruthy(), {
        timeout: 2000,
      });
      cleanup();
      document.body.replaceChildren();
      forgetShortcutLayers();
    }
  });

  it("uses a current-generation explicit total over an older trusted count and does not cap it by the local order", async () => {
    const entries = [questionEntry("q1", "h2"), questionEntry("q2", "h2")];
    const [muteState, setMuteState] = createSignal<"unmuted" | "unknown">("unmuted");
    const [waiting, setWaiting] = createSignal(2);
    const reports: Array<{ remaining: number; currentHandled: boolean }> = [];
    render(() => (
      <BoardRequestsSheet
        entries={entries}
        attentionItems={rawAttentionItems(entries)}
        outcomes={[]}
        boards={[]}
        groups={[]}
        chats={[{ id: "h2", bot: "b1" } as never]}
        account={account}
        commands={makeCommands().commands}
        notificationMuteState={() => muteState()}
        notificationMuteCurrent={() => true}
        waitingRequests={waiting()}
        waitingRequestsAuthoritative={true}
        suspended={true}
        onTriageState={(state) => reports.push(state)}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() =>
      expect(reports[reports.length - 1]).toEqual({ remaining: 2, currentHandled: false }),
    );
    flush(() => {
      setMuteState("unknown");
      setWaiting(1);
    });
    await waitFor(() =>
      expect(reports[reports.length - 1]).toEqual({ remaining: 1, currentHandled: false }),
    );
    flush(() => setWaiting(4));
    await waitFor(() =>
      expect(reports[reports.length - 1]).toEqual({ remaining: 4, currentHandled: false }),
    );
  });

  it("keeps the old-space fallback trusted unknown count when waitingRequests is zero", async () => {
    const entries = [questionEntry("q1", "h2"), questionEntry("q2", "h2")];
    const [muteState, setMuteState] = createSignal<"unmuted" | "unknown">("unmuted");
    const [waiting, setWaiting] = createSignal(2);
    const reports: Array<{ remaining: number; currentHandled: boolean }> = [];
    render(() => (
      <BoardRequestsSheet
        entries={entries}
        attentionItems={rawAttentionItems(entries)}
        outcomes={[]}
        boards={[]}
        groups={[]}
        chats={[{ id: "h2", bot: "b1" } as never]}
        account={account}
        commands={makeCommands().commands}
        notificationMuteState={() => muteState()}
        notificationMuteCurrent={() => true}
        waitingRequests={waiting()}
        suspended={true}
        onTriageState={(state) => reports.push(state)}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() =>
      expect(reports[reports.length - 1]).toEqual({ remaining: 2, currentHandled: false }),
    );
    flush(() => {
      setMuteState("unknown");
      setWaiting(0);
    });
    await waitFor(() =>
      expect(reports[reports.length - 1]).toEqual({ remaining: 2, currentHandled: false }),
    );
  });

  it("does not count a visible card back after it was confirmed muted and then turns unknown", async () => {
    const entries = [questionEntry("q1", "h2")];
    const [muteState, setMuteState] = createSignal<"unmuted" | "muted" | "unknown">("unmuted");
    const [waiting, setWaiting] = createSignal(1);
    const reports: Array<{ remaining: number; currentHandled: boolean }> = [];
    render(() => (
      <BoardRequestsSheet
        entries={entries}
        attentionItems={rawAttentionItems(entries)}
        outcomes={[]}
        boards={[]}
        groups={[]}
        chats={[{ id: "h2", bot: "b1" } as never]}
        account={account}
        commands={makeCommands().commands}
        notificationMuteState={() => muteState()}
        notificationMuteCurrent={() => true}
        waitingRequests={waiting()}
        suspended={true}
        onTriageState={(state) => reports.push(state)}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() =>
      expect(reports[reports.length - 1]).toEqual({ remaining: 1, currentHandled: false }),
    );
    flush(() => {
      setMuteState("muted");
      setWaiting(0);
    });
    await waitFor(() =>
      expect(reports[reports.length - 1]).toEqual({ remaining: 0, currentHandled: false }),
    );
    flush(() => setMuteState("unknown"));
    await waitFor(() =>
      expect(reports[reports.length - 1]).toEqual({ remaining: 0, currentHandled: false }),
    );
  });

  it("keeps a soft-reply draft and the card when the reader types after an automatic landing", async () => {
    const [muted, setMuted] = createSignal(false);
    const [waiting, setWaiting] = createSignal(2);
    const entries = [questionEntry("g-current", "g1")];
    const summons = [
      summonItem({
        summon: "s1",
        message: "m-s1",
        conversation: "h2",
        conversation_kind: "chat",
        reason: "Need a reply",
      }),
    ];
    render(() => (
      <BoardRequestsSheet
        entries={entries}
        summons={summons}
        attentionItems={rawAttentionItems(entries, { g1: "group" })}
        outcomes={[]}
        boards={[]}
        groups={[{ id: "g1", name: "Launch", members: [] } as never]}
        chats={[{ id: "h2", bot: "b1" } as never]}
        account={account}
        commands={makeCommands().commands}
        notificationMuteState={(scope) =>
          scope.kind === "group" && scope.group === "g1"
            ? muted()
              ? "muted"
              : "unmuted"
            : "unmuted"
        }
        notificationMuteCurrent={() => true}
        waitingRequests={waiting()}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="g-current"]')).toBeTruthy(),
    );
    flush(() => {
      setMuted(true);
      setWaiting(1);
    });
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="summon:s1"]')).toBeTruthy(),
    );
    const reply = document.querySelector<HTMLTextAreaElement>(
      '[data-triage-card="summon:s1"] textarea[name="triage_reply"]',
    )!;
    flush(() => fireEvent.input(reply, { target: { value: "Draft reply" } }));
    flush(() => {
      setMuted(false);
      setWaiting(2);
    });
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="summon:s1"]')).toBeTruthy(),
    );
    expect(document.querySelector('[data-triage-card="g-current"]')).toBeNull();
    expect(
      document.querySelector<HTMLTextAreaElement>(
        '[data-triage-card="summon:s1"] textarea[name="triage_reply"]',
      )?.value,
    ).toBe("Draft reply");

    // Leaving and returning explicitly still restores the per-card draft.
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('[data-triage-queue-item="g-current"]')!,
      ),
    );
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="g-current"]')).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('[data-triage-queue-item="summon:s1"]')!,
      ),
    );
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="summon:s1"]')).toBeTruthy(),
    );
    expect(
      document.querySelector<HTMLTextAreaElement>(
        '[data-triage-card="summon:s1"] textarea[name="triage_reply"]',
      )?.value,
    ).toBe("Draft reply");
  });

  it("does not restore focus into the deck when another shortcut layer covers it as help closes", async () => {
    const entries = [questionEntry("q1", "g1"), questionEntry("q2", "h2")];
    renderDeck({ entries, waitingRequests: 2 });
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    const q1 = document.querySelector<HTMLElement>('[data-triage-card="q1"]')!;
    q1.setAttribute("tabindex", "-1");
    flush(() => q1.focus());
    flush(() => fireEvent.keyDown(q1, { key: "?" }));
    await waitFor(() =>
      expect(screen.getByRole("dialog", { name: t("triage.keys.title") })).toBeTruthy(),
    );
    let releaseSecond = () => {};
    flush(() => {
      releaseSecond = openShortcutLayer({ id: "second", close: () => {} });
    });
    const help = screen.getByRole("dialog", { name: t("triage.keys.title") });
    flush(() => fireEvent.click(within(help).getByRole("button", { name: t("common.close") })));
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: t("triage.keys.title") })).toBeNull(),
    );
    expect(document.activeElement).not.toBe(q1);
    expect(document.activeElement?.closest("[data-triage-deck]")).toBeNull();
    flush(() => releaseSecond());
  });

  for (const sameKey of [false, true]) {
    it(`keeps a background chat question out of deck shortcuts and hands outer ARTICLE keys to the deck card (${sameKey ? "same key" : "different key"})`, async () => {
      const entries = [questionEntry("g-current", "g1"), questionEntry("z-live", "h2")];
      const world = makeCommands();
      const backgroundDecide = vi.fn();
      const bgEntry = questionEntry(sameKey ? "g-current" : "z-live", sameKey ? "g1" : "h2");
      const bgQuestion = (bgEntry as Extract<AttentionEntry, { kind: "question" }>).question;
      renderDeck({
        entries,
        commands: world.commands,
        attentionItems: rawAttentionItems(entries, { g1: "group", h2: "chat" }),
        waitingRequests: 2,
        background: () => (
          <div data-background-question>
            <QuestionCard
              question={bgQuestion}
              text="Private text not sent"
              viewer="u1"
              actingName="Ada"
              pending={false}
              initialDraft={{ text: "Private text not sent" }}
              onDecide={backgroundDecide}
            />
          </div>
        ),
      });
      await waitFor(() =>
        expect(document.querySelector('[data-triage-card="g-current"]')).toBeTruthy(),
      );
      const article = document.querySelector<HTMLElement>('[data-triage-card="g-current"]')!;
      const background = document.querySelector<HTMLElement>(
        "[data-background-question] [data-question]",
      )!;
      article.setAttribute("tabindex", "-1");
      flush(() => article.focus());
      flush(() => fireEvent.keyDown(article, { key: "?" }));
      const help = await waitFor(() =>
        screen.getByRole("dialog", { name: t("triage.keys.title") }),
      );
      const close = within(help).getByRole<HTMLButtonElement>("button", {
        name: t("common.close"),
      });
      flush(() => close.focus());
      flush(() => fireEvent.keyDown(close, { key: "b" }));
      flush(() => fireEvent.keyDown(close, { key: "Enter", ctrlKey: true }));
      expect(world.calls.filter((call) => call.name === "question_decide")).toHaveLength(0);
      expect(backgroundDecide).not.toHaveBeenCalled();
      expect(
        within(article)
          .getByRole("button", { name: /Production/ })
          .getAttribute("aria-pressed"),
      ).toBe("false");
      expect(
        background.querySelector<HTMLTextAreaElement>('textarea[name="question_answer"]')?.value,
      ).toBe("Private text not sent");
      flush(() => closeShortcutLayer());
      await waitFor(() =>
        expect(screen.queryByRole("dialog", { name: t("triage.keys.title") })).toBeNull(),
      );
      flush(() => article.focus());
      flush(() => fireEvent.keyDown(article, { key: "b" }));
      expect(
        within(article)
          .getByRole("button", { name: /Production/ })
          .getAttribute("aria-pressed"),
      ).toBe("true");
      expect(backgroundDecide).not.toHaveBeenCalled();
      flush(() => fireEvent.keyDown(article, { key: "Enter", ctrlKey: true }));
      await waitFor(() =>
        expect(world.calls.filter((call) => call.name === "question_decide")).toHaveLength(1),
      );
      expect(world.calls.find((call) => call.name === "question_decide")?.args).toEqual({
        question: "g-current",
        decision: { kind: "answered", text: "Production", option: 1 },
      });
      expect(backgroundDecide).not.toHaveBeenCalled();

      // An external modal blocks the deck and the background card alike.
      let releaseModal = () => {};
      flush(() => {
        releaseModal = registerModalLayer();
      });
      flush(() => fireEvent.keyDown(article, { key: "Enter", ctrlKey: true }));
      expect(world.calls.filter((call) => call.name === "question_decide")).toHaveLength(1);
      expect(backgroundDecide).not.toHaveBeenCalled();
      flush(() => releaseModal());

      // A second shortcut layer covering triage blocks its card too.
      let releaseSecond = () => {};
      flush(() => {
        releaseSecond = openShortcutLayer({ id: "second", close: () => {} });
      });
      flush(() => fireEvent.keyDown(article, { key: "Enter", ctrlKey: true }));
      expect(world.calls.filter((call) => call.name === "question_decide")).toHaveLength(1);
      flush(() => releaseSecond());
    });
  }

  it("keeps a suspended deck card out of global shortcuts", async () => {
    const entries = [questionEntry("q1", "h2")];
    const world = makeCommands();
    renderDeck({ entries, commands: world.commands, waitingRequests: 1, suspended: true });
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    flush(() => fireEvent.keyDown(document.body, { key: "b" }));
    flush(() => fireEvent.keyDown(document.body, { key: "Enter", ctrlKey: true }));
    expect(world.calls.filter((call) => call.name === "question_decide")).toHaveLength(0);
  });

  it("keeps every approval edit across a temporary hide and restore before approving", async () => {
    const [muted, setMuted] = createSignal(false);
    const [waiting, setWaiting] = createSignal(2);
    const [muteState, setMuteState] = createSignal<"unmuted" | "unknown">("unmuted");
    const entries = [
      questionEntry("g-current", "g1"),
      approvalEntry({ outgoing_draft: outgoingDraft() }),
    ];
    const world = makeCommands();
    render(() => (
      <BoardRequestsSheet
        entries={entries}
        attentionItems={rawAttentionItems(entries, { g1: "group", h2: "chat" })}
        outcomes={[]}
        boards={[]}
        groups={[{ id: "g1", name: "Launch", members: [] } as never]}
        chats={[{ id: "h1", bot: "b1" } as never, { id: "h2", bot: "b1" } as never]}
        account={account}
        commands={world.commands}
        notificationMuteState={(scope) =>
          scope.kind === "group" && scope.group === "g1"
            ? muted()
              ? "muted"
              : "unmuted"
            : muteState()
        }
        notificationMuteCurrent={() => true}
        waitingRequests={waiting()}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="g-current"]')).toBeTruthy(),
    );
    flush(() => {
      setMuted(true);
      setWaiting(1);
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="a1"]')).toBeTruthy());
    const to = () => document.querySelector<HTMLInputElement>('[name="outgoing_draft_to"]')!;
    const subject = () =>
      document.querySelector<HTMLInputElement>('[name="outgoing_draft_subject"]')!;
    const body = () => document.querySelector<HTMLTextAreaElement>('[name="outgoing_draft_body"]')!;
    flush(() => {
      fireEvent.input(to(), { target: { value: "new@example.com" } });
      fireEvent.input(subject(), { target: { value: "Weekly updateZ" } });
      fireEvent.input(body(), { target: { value: "Hello from the deck.Z" } });
    });
    for (const value of [
      "new@example.com.",
      "new@example.com.n",
      "new@example.com.ne",
      "new@example.com.net",
    ]) {
      flush(() => fireEvent.input(to(), { target: { value } }));
    }
    expect(to().value).toBe("new@example.com.net");

    flush(() => setMuteState("unknown"));
    await waitFor(() => expect(document.querySelector('[data-triage-card="a1"]')).toBeNull());
    flush(() => setMuteState("unmuted"));
    await waitFor(() => expect(document.querySelector('[data-triage-card="a1"]')).toBeTruthy());
    expect(to().value).toBe("new@example.com.net");
    expect(subject().value).toBe("Weekly updateZ");
    expect(body().value).toBe("Hello from the deck.Z");
    flush(() =>
      fireEvent.click(within(deckDialog()).getByRole("button", { name: t("outgoingDraft.send") })),
    );
    await waitFor(() =>
      expect(world.calls.filter((call) => call.name === "approval_decide")).toHaveLength(1),
    );
    expect(world.calls.find((call) => call.name === "approval_decide")?.args).toEqual({
      approval: "a1",
      allow: true,
      lasting: false,
      outgoing_draft: {
        to: "new@example.com.net",
        subject: "Weekly updateZ",
        body: "Hello from the deck.Z",
      },
    });
  });

  it("shows and approves the original draft when the approval capability turns read-only", async () => {
    const [revision, setRevision] = createSignal(0);
    const [editable, setEditable] = createSignal(true);
    const world = makeCommands();
    const commands = {
      ...world.commands,
      connectionRevision: () => revision(),
      supportsOutgoingDraftEdits: () => editable(),
    } as Commands;
    renderDeck({
      entries: [approvalEntry({ outgoing_draft: outgoingDraft() })],
      commands,
    });
    await waitFor(() => expect(document.querySelector('[name="outgoing_draft_to"]')).toBeTruthy());
    flush(() => {
      fireEvent.input(document.querySelector<HTMLInputElement>('[name="outgoing_draft_to"]')!, {
        target: { value: "new@example.com" },
      });
      fireEvent.input(
        document.querySelector<HTMLInputElement>('[name="outgoing_draft_subject"]')!,
        { target: { value: "New subject" } },
      );
    });
    flush(() => {
      setEditable(false);
      setRevision((value) => value + 1);
    });
    expect(document.querySelector<HTMLInputElement>('[name="outgoing_draft_to"]')?.value).toBe(
      "ada@example.com",
    );
    expect(document.querySelector<HTMLInputElement>('[name="outgoing_draft_subject"]')?.value).toBe(
      "Weekly update",
    );
    flush(() =>
      fireEvent.click(within(deckDialog()).getByRole("button", { name: t("outgoingDraft.send") })),
    );
    await waitFor(() =>
      expect(world.calls.find((call) => call.name === "approval_decide")?.args).toEqual({
        approval: "a1",
        allow: true,
        lasting: false,
      }),
    );
  });

  it("deducts local successes from the explicit total while keeping unhydrated counts and new lists", async () => {
    const [entries, setEntries] = createSignal([
      questionEntry("q1", "h2"),
      questionEntry("q2", "h2"),
    ]);
    const [waiting, setWaiting] = createSignal(2);
    const [generation, setGeneration] = createSignal(1);
    const reports: Array<{ remaining: number; currentHandled: boolean }> = [];
    const handled: string[] = [];
    const world = makeCommands();
    render(() => (
      <BoardRequestsSheet
        entries={entries()}
        attentionItems={rawAttentionItems(entries())}
        outcomes={[]}
        boards={[]}
        groups={[]}
        chats={[{ id: "h2", bot: "b1" } as never]}
        account={account}
        commands={world.commands}
        notificationMuteCurrent={() => true}
        waitingRequests={waiting()}
        waitingRequestsAuthoritative={true}
        waitingRequestsGeneration={generation()}
        onWaitingHandled={(key) => handled.push(key)}
        onTriageState={(state) => reports.push(state)}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() =>
      expect(reports[reports.length - 1]).toEqual({ remaining: 2, currentHandled: false }),
    );
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    flush(() =>
      fireEvent.click(
        within(document.querySelector<HTMLElement>('[data-triage-card="q1"]')!).getByRole(
          "button",
          { name: /Staging/ },
        ),
      ),
    );
    await waitFor(() =>
      expect(world.calls.filter((call) => call.name === "question_decide")).toHaveLength(1),
    );
    await waitFor(() => expect(handled).toEqual(["q1"]));
    // Component host still passes the old explicit total: the local success is
    // deducted even before the host reconciles.
    await waitFor(() =>
      expect(reports[reports.length - 1]).toEqual({ remaining: 1, currentHandled: false }),
    );
    // A newer explicit total with different members takes over without double
    // deducting the old local success.
    flush(() => {
      setEntries([questionEntry("q2", "h2"), questionEntry("q3", "h2")]);
      setWaiting(2);
      setGeneration(2);
    });
    await waitFor(() =>
      expect(reports[reports.length - 1]).toEqual({ remaining: 2, currentHandled: false }),
    );

    cleanup();
    document.body.replaceChildren();
    forgetShortcutLayers();
    // One hydrated card against an explicit total of four keeps the
    // unhydrated three; clearing the local list with an explicit two keeps two.
    const [oneEntries, setOneEntries] = createSignal([questionEntry("z", "h2")]);
    const [oneWaiting, setOneWaiting] = createSignal(4);
    const [oneGeneration, setOneGeneration] = createSignal(1);
    const oneReports: Array<{ remaining: number; currentHandled: boolean }> = [];
    render(() => (
      <BoardRequestsSheet
        entries={oneEntries()}
        attentionItems={rawAttentionItems(oneEntries())}
        outcomes={[]}
        boards={[]}
        groups={[]}
        chats={[{ id: "h2", bot: "b1" } as never]}
        account={account}
        commands={world.commands}
        notificationMuteCurrent={() => true}
        waitingRequests={oneWaiting()}
        waitingRequestsAuthoritative={true}
        waitingRequestsGeneration={oneGeneration()}
        onTriageState={(state) => oneReports.push(state)}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() =>
      expect(oneReports[oneReports.length - 1]).toEqual({
        remaining: 4,
        currentHandled: false,
      }),
    );
    flush(() => {
      setOneEntries([questionEntry("z", "h2")]);
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="z"]')).toBeTruthy());
    flush(() =>
      fireEvent.click(
        within(document.querySelector<HTMLElement>('[data-triage-card="z"]')!).getByRole("button", {
          name: /Staging/,
        }),
      ),
    );
    await waitFor(() => expect(oneReports[oneReports.length - 1]?.remaining).toBe(3));
    flush(() => {
      setOneEntries([]);
      setOneWaiting(2);
      setOneGeneration(2);
    });
    await waitFor(() =>
      expect(oneReports[oneReports.length - 1]).toEqual({
        remaining: 2,
        currentHandled: false,
      }),
    );
  });

  it("keeps an open credential dialog, focus, and typed draft across a temporary unknown hide, then scrubs on confirmed loss", async () => {
    const [entries] = createSignal([credentialEntry()]);
    const [muteState, setMuteState] = createSignal<"unmuted" | "unknown" | "muted">("unmuted");
    const world = makeCommands();
    render(() => (
      <BoardRequestsSheet
        entries={entries()}
        outcomes={[]}
        boards={[]}
        chats={[{ id: "h1", bot: "b1" } as never]}
        account={account}
        commands={world.commands}
        notificationMuteState={() => muteState()}
        notificationMuteCurrent={() => true}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(document.querySelector('[data-triage-card="v1"]')).toBeTruthy());
    flush(() =>
      fireEvent.click(
        within(deckDialog()).getByRole("button", {
          name: t("chat.credential.openFor", { label: "Site login" }),
        }),
      ),
    );
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Site login" }));
    const secret = dialog.querySelector<HTMLInputElement>('input[name="vault_value"]')!;
    flush(() => secret.focus());
    flush(() => fireEvent.input(secret, { target: { value: "123456789" } }));
    expect(secret.value).toBe("123456789");

    flush(() => setMuteState("unknown"));
    await waitFor(() => expect(document.querySelector('[data-triage-card="v1"]')).toBeNull());
    expect(screen.getByRole("dialog", { name: "Site login" })).toBe(dialog);
    expect(secret.value).toBe("123456789");
    expect(document.activeElement).toBe(secret);
    expect(
      within(dialog).getByRole<HTMLButtonElement>("button", {
        name: t("chat.credential.saveAndProvide"),
      }).disabled,
    ).toBe(true);
    expect(document.body.textContent).toContain(t("chat.credential.paused"));
    expect(world.calls.filter((call) => call.name === "vault_submit")).toHaveLength(0);

    flush(() => setMuteState("unmuted"));
    await waitFor(() => expect(document.querySelector('[data-triage-card="v1"]')).toBeTruthy());
    expect(screen.getByRole("dialog", { name: "Site login" })).toBe(dialog);
    expect(secret.value).toBe("123456789");
    expect(document.activeElement).toBe(secret);
    expect(
      within(dialog).getByRole<HTMLButtonElement>("button", {
        name: t("chat.credential.saveAndProvide"),
      }).disabled,
    ).toBe(false);

    flush(() => setMuteState("muted"));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Site login" })).toBeNull());
    expect(document.body.textContent).not.toContain("123456789");
    expect(document.body.textContent).toContain(t("chat.credential.invalidated"));
    expect(world.calls.filter((call) => call.name === "vault_submit")).toHaveLength(0);
  });

  it("AD4 scrubs live credential inputs and structured values on confirmed loss and reopens empty", async () => {
    const request = credentialEntry({
      template: "login",
      schema: VAULT_LOGIN_SCHEMA,
      defaults: { url: "https://example.test", username: "ada" },
    });
    const [entries, setEntries] = createSignal([request]);
    const [muteState, setMuteState] = createSignal<"unmuted" | "unknown" | "muted">("unmuted");
    const world = makeCommands();
    const handled: string[] = [];
    render(() => (
      <BoardRequestsSheet
        entries={entries()}
        outcomes={[]}
        boards={[]}
        chats={[{ id: "h1", bot: "b1" } as never]}
        account={account}
        commands={world.commands}
        notificationMuteState={() => muteState()}
        notificationMuteCurrent={() => true}
        onWaitingHandled={(key) => handled.push(key)}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(document.querySelector('[data-triage-card="v1"]')).toBeTruthy());
    const open = () =>
      flush(() =>
        fireEvent.click(
          within(deckDialog()).getByRole("button", {
            name: t("chat.credential.openFor", { label: "Site login" }),
          }),
        ),
      );
    open();
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Site login" }));
    const controls = [...dialog.querySelectorAll<HTMLInputElement>("input")];
    const password = dialog.querySelector<HTMLInputElement>('input[type="password"]')!;
    const url = dialog.querySelector<HTMLInputElement>('input[name="credential-v1-url"]')!;
    flush(() => fireEvent.input(url, { target: { value: "https://secret.example" } }));
    flush(() => fireEvent.input(password, { target: { value: "S3cret-pass" } }));
    expect(password.value).toBe("S3cret-pass");

    flush(() => setMuteState("muted"));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Site login" })).toBeNull());
    for (const control of controls) {
      if (control.type === "checkbox" || control.type === "radio")
        expect(control.checked).toBe(false);
      else expect(control.value).toBe("");
    }
    expect(document.body.textContent).not.toContain("S3cret-pass");
    expect(document.body.textContent).not.toContain("secret.example");
    expect(document.body.textContent).toContain(t("chat.credential.invalidated"));
    expect(handled).toEqual([]);
    expect(world.calls.filter((call) => call.name === "vault_submit")).toHaveLength(0);

    flush(() => setMuteState("unmuted"));
    await waitFor(() => expect(document.querySelector('[data-triage-card="v1"]')).toBeTruthy());
    open();
    const reopened = await waitFor(() => screen.getByRole("dialog", { name: "Site login" }));
    expect(reopened.querySelector<HTMLInputElement>('input[type="password"]')?.value).toBe("");
    expect(document.body.textContent).not.toContain("S3cret-pass");
    flush(() => setEntries([request]));
  });

  it("AD9 event-first credential success shows one receipt and never an invalidation notice", async () => {
    let resolveSave!: (value: unknown) => void;
    const world = makeCommands({
      vault_submit: () =>
        new Promise((resolve) => {
          resolveSave = resolve;
        }),
    });
    const [entries, setEntries] = createSignal([credentialEntry()]);
    const handled: string[] = [];
    const onChanged = vi.fn();
    render(() => (
      <BoardRequestsSheet
        entries={entries()}
        outcomes={[]}
        boards={[]}
        chats={[{ id: "h1", bot: "b1" } as never]}
        account={account}
        commands={world.commands}
        waitingRequests={1}
        waitingRequestsAuthoritative={true}
        waitingRequestsGeneration={1}
        onWaitingHandled={(key) => handled.push(key)}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={onChanged}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(document.querySelector('[data-triage-card="v1"]')).toBeTruthy());
    flush(() =>
      fireEvent.click(
        within(deckDialog()).getByRole("button", {
          name: t("chat.credential.openFor", { label: "Site login" }),
        }),
      ),
    );
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Site login" }));
    const secret = dialog.querySelector<HTMLInputElement>('input[name="vault_value"]')!;
    flush(() => fireEvent.input(secret, { target: { value: "s3cret" } }));
    flush(() =>
      fireEvent.click(
        within(dialog).getByRole("button", { name: t("chat.credential.saveAndProvide") }),
      ),
    );
    await waitFor(() =>
      expect(world.calls.filter((call) => call.name === "vault_submit")).toHaveLength(1),
    );
    // The record event lands before the command's answer: the dialog closes
    // and scrubs immediately, without claiming the request was invalidated.
    flush(() => setEntries([]));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Site login" })).toBeNull());
    expect(secret.value).toBe("");
    expect(document.body.textContent).not.toContain(t("chat.credential.invalidated"));
    expect(document.body.textContent).not.toContain("s3cret");
    resolveSave({ request: "v1", entry: "e1", run: "r1", user: "u1" });
    await waitFor(() => expect(document.body.textContent).toContain(t("triage.submitted")));
    expect(document.body.textContent).not.toContain(t("chat.credential.invalidated"));
    expect(handled).toEqual(["v1"]);
    expect(onChanged).toHaveBeenCalled();
  });

  it("AD9 result-first credential save and decline show their own receipt without invalidation", async () => {
    for (const kind of ["saved", "declined"] as const) {
      const world = makeCommands(
        kind === "saved"
          ? {
              vault_submit: () => ({
                request: "v1",
                entry: "e1",
                run: "r1",
                user: "u1",
              }),
            }
          : {
              vault_decline: () => ({ request: "v1", run: "r1", user: "u1" }),
            },
      );
      const handled: string[] = [];
      const view = render(() => (
        <BoardRequestsSheet
          entries={[credentialEntry()]}
          outcomes={[]}
          boards={[]}
          chats={[{ id: "h1", bot: "b1" } as never]}
          account={account}
          commands={world.commands}
          onWaitingHandled={(key) => handled.push(key)}
          onOpen={vi.fn()}
          onOpenOutcome={vi.fn()}
          onChanged={vi.fn()}
          onClose={vi.fn()}
        />
      ));
      await waitFor(() => expect(document.querySelector('[data-triage-card="v1"]')).toBeTruthy());
      flush(() =>
        fireEvent.click(
          within(deckDialog()).getByRole("button", {
            name: t("chat.credential.openFor", { label: "Site login" }),
          }),
        ),
      );
      const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Site login" }));
      const secret = dialog.querySelector<HTMLInputElement>('input[name="vault_value"]')!;
      flush(() => fireEvent.input(secret, { target: { value: "s3cret" } }));
      flush(() =>
        fireEvent.click(
          within(dialog).getByRole("button", {
            name:
              kind === "saved" ? t("chat.credential.saveAndProvide") : t("chat.credential.decline"),
          }),
        ),
      );
      await waitFor(() => expect(screen.queryByRole("dialog", { name: "Site login" })).toBeNull());
      const label = kind === "saved" ? t("triage.submitted") : t("triage.denied");
      await waitFor(() => expect(document.body.textContent).toContain(label));
      expect(document.body.textContent).not.toContain(t("chat.credential.invalidated"));
      expect(document.body.textContent).not.toContain("s3cret");
      expect(secret.value).toBe("");
      expect(handled).toEqual(["v1"]);
      view.unmount();
      document.body.replaceChildren();
      forgetShortcutLayers();
    }
  });

  it("AD9 granted credential success shows Submitted without invalidation", async () => {
    const world = makeCommands({
      vault_submit_scoped: (args) => ({
        request: args.request,
        entry: args.grant?.entry ?? "e1",
        run: "r1",
        user: "u1",
        granted: true,
      }),
    });
    const savedEntry = {
      entry: "e1",
      kind: "secret",
      name: "site-api-key",
      label: "Saved login",
      hint: "",
      bots: "all",
      readable: true,
      last_used: null,
      owner: "u1",
      template: null,
      schema: null,
      values: {},
      variables: [],
    } as unknown as VaultEntry;
    const handled: string[] = [];
    renderDeck({
      entries: [credentialEntry({ name: "site-api-key" })],
      vaultEntries: [savedEntry],
      commands: world.commands,
      onWaitingHandled: (key) => handled.push(key),
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="v1"]')).toBeTruthy());
    flush(() =>
      fireEvent.click(
        within(deckDialog()).getByRole("button", {
          name: t("chat.credential.openFor", { label: "Site login" }),
        }),
      ),
    );
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Site login" }));
    flush(() =>
      fireEvent.click(
        within(dialog).getByRole("button", { name: t("chat.credential.grant.once.action") }),
      ),
    );
    await waitFor(() =>
      expect(world.calls.filter((call) => call.name === "vault_submit_scoped")).toHaveLength(1),
    );
    expect(world.calls.find((call) => call.name === "vault_submit_scoped")?.args).toEqual({
      request: "v1",
      grant: { entry: "e1", persistent: false },
      ephemeral: false,
    });
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Site login" })).toBeNull());
    await waitFor(() => expect(document.body.textContent).toContain(t("triage.submitted")));
    expect(document.body.textContent).not.toContain(t("chat.credential.invalidated"));
    expect(handled).toEqual(["v1"]);
  });

  it("AD9 an expired credential command clears safely, reports invalidation, and never counts as handled", async () => {
    for (const kind of ["save", "decline", "grant"] as const) {
      const world = makeCommands(
        kind === "save"
          ? {
              vault_submit: () => ({
                request: "v1",
                run: "r1",
                user: "u1",
                status: "expired",
              }),
            }
          : kind === "decline"
            ? {
                vault_decline: () => ({
                  request: "v1",
                  run: "r1",
                  user: "u1",
                  status: "expired",
                }),
              }
            : {
                vault_submit_scoped: () => ({
                  request: "v1",
                  run: "r1",
                  user: "u1",
                  status: "expired",
                }),
              },
      );
      const savedEntry = {
        entry: "e1",
        kind: "secret",
        name: "site-api-key",
        label: "Saved login",
        hint: "",
        bots: "all",
        readable: true,
        last_used: null,
        owner: "u1",
        template: null,
        schema: null,
        values: {},
        variables: [],
      } as unknown as VaultEntry;
      const handled: string[] = [];
      const onChanged = vi.fn();
      const view = render(() => (
        <BoardRequestsSheet
          entries={[credentialEntry({ name: "site-api-key" })]}
          outcomes={[]}
          boards={[]}
          chats={[{ id: "h1", bot: "b1" } as never]}
          account={account}
          commands={world.commands}
          vaultEntries={kind === "grant" ? [savedEntry] : undefined}
          waitingRequests={1}
          waitingRequestsAuthoritative={true}
          waitingRequestsGeneration={1}
          onWaitingHandled={(key) => handled.push(key)}
          onOpen={vi.fn()}
          onOpenOutcome={vi.fn()}
          onChanged={onChanged}
          onClose={vi.fn()}
        />
      ));
      await waitFor(() => expect(document.querySelector('[data-triage-card="v1"]')).toBeTruthy());
      flush(() =>
        fireEvent.click(
          within(deckDialog()).getByRole("button", {
            name: t("chat.credential.openFor", { label: "Site login" }),
          }),
        ),
      );
      const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Site login" }));
      const secret = dialog.querySelector<HTMLInputElement>('input[name="vault_value"]');
      if (secret) flush(() => fireEvent.input(secret, { target: { value: "s3cret" } }));
      const action =
        kind === "save"
          ? within(dialog).getByRole("button", { name: t("chat.credential.saveAndProvide") })
          : kind === "decline"
            ? within(dialog).getByRole("button", { name: t("chat.credential.decline") })
            : within(dialog).getByRole("button", { name: t("chat.credential.grant.once.action") });
      flush(() => fireEvent.click(action));
      await waitFor(() => expect(screen.queryByRole("dialog", { name: "Site login" })).toBeNull());
      await waitFor(() =>
        expect(document.body.textContent).toContain(t("chat.credential.invalidated")),
      );
      expect(document.body.textContent).not.toContain(t("triage.submitted"));
      expect(document.body.textContent).not.toContain(t("triage.denied"));
      expect(document.body.textContent).not.toContain("s3cret");
      if (secret) expect(secret.value).toBe("");
      expect(handled).toEqual([]);
      expect(onChanged).toHaveBeenCalled();
      const finish = document.querySelector<HTMLElement>("[data-triage-finish]");
      expect(finish?.getAttribute("data-triage-finish-state")).toBe("preview");
      expect(document.querySelector("[data-triage-finish-mark]")).toBeNull();
      view.unmount();
      document.body.replaceChildren();
      forgetShortcutLayers();
    }
  });

  it("AD9 a latest authorization projection change closes and scrubs the credential dialog", async () => {
    const [entries, setEntries] = createSignal([credentialEntry()]);
    const world = makeCommands();
    const handled: string[] = [];
    render(() => (
      <BoardRequestsSheet
        entries={entries()}
        outcomes={[]}
        boards={[]}
        chats={[{ id: "h1", bot: "b1" } as never]}
        account={account}
        commands={world.commands}
        onWaitingHandled={(key) => handled.push(key)}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(document.querySelector('[data-triage-card="v1"]')).toBeTruthy());
    flush(() =>
      fireEvent.click(
        within(deckDialog()).getByRole("button", {
          name: t("chat.credential.openFor", { label: "Site login" }),
        }),
      ),
    );
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Site login" }));
    const secret = dialog.querySelector<HTMLInputElement>('input[name="vault_value"]')!;
    flush(() => fireEvent.input(secret, { target: { value: "s3cret" } }));
    flush(() => setEntries([{ ...credentialEntry(), waitingOn: "u2" }]));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Site login" })).toBeNull());
    expect(secret.value).toBe("");
    expect(document.body.textContent).toContain(t("chat.credential.invalidated"));
    expect(document.body.textContent).not.toContain("s3cret");
    expect(handled).toEqual([]);
    expect(world.calls.filter((call) => call.name === "vault_submit")).toHaveLength(0);
  });

  for (const terminal of ["grant", "expired", "loss", "close"] as const) {
    it(`AE5 scrubs a detached field subtree after switching fill mode (${terminal})`, async () => {
      const request = credentialEntry({
        template: "login",
        schema: VAULT_LOGIN_SCHEMA,
        defaults: {},
        name: "login-request",
        label: "Site login",
      });
      const saved = {
        entry: "e2",
        kind: "secret",
        name: "saved-login",
        label: "Saved login",
        hint: "",
        template: "login",
        schema: VAULT_LOGIN_SCHEMA,
        bots: { chosen: ["b1"] },
        readable: true,
        last_used: null,
        owner: "u1",
        values: { username: "ada" },
        variables: [],
      } as VaultEntry;
      const [entries, setEntries] = createSignal([request]);
      const world = makeCommands(
        terminal === "expired" ? { vault_submit_scoped: () => ({ status: "expired" }) } : {},
      );
      const handled: string[] = [];
      render(() => (
        <BoardRequestsSheet
          entries={entries()}
          vaultEntries={[saved]}
          outcomes={[]}
          boards={[]}
          chats={[{ id: "h1", bot: "b1" } as never]}
          account={account}
          commands={world.commands}
          onWaitingHandled={(key) => handled.push(key)}
          onOpen={vi.fn()}
          onOpenOutcome={vi.fn()}
          onChanged={vi.fn()}
          onClose={vi.fn()}
        />
      ));
      await waitFor(() => expect(document.querySelector('[data-triage-card="v1"]')).toBeTruthy());
      flush(() =>
        fireEvent.click(
          within(deckDialog()).getByRole("button", {
            name: t("chat.credential.openFor", { label: "Site login" }),
          }),
        ),
      );
      const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Site login" }));
      const password = dialog.querySelector<HTMLInputElement>('input[type="password"]')!;
      const url = dialog.querySelector<HTMLInputElement>('input[name="credential-v1-url"]')!;
      flush(() => fireEvent.input(password, { target: { value: "S3cret-pass" } }));
      flush(() => fireEvent.input(url, { target: { value: "https://secret.example" } }));
      expect(password.value).toBe("S3cret-pass");
      expect(url.value).toBe("https://secret.example");
      flush(() =>
        fireEvent.click(
          within(dialog).getByRole("button", { name: t("chat.credential.tab.existing") }),
        ),
      );
      expect(password.isConnected).toBe(false);
      expect(url.isConnected).toBe(false);
      expect(password.value).toBe("");
      expect(url.value).toBe("");
      expect(document.body.textContent).not.toContain("S3cret-pass");
      expect(document.body.textContent).not.toContain("secret.example");
      if (terminal === "grant") {
        flush(() =>
          fireEvent.click(
            within(dialog).getByRole("button", { name: t("chat.credential.grant.once.action") }),
          ),
        );
        await waitFor(() =>
          expect(screen.queryByRole("dialog", { name: "Site login" })).toBeNull(),
        );
        expect(password.value).toBe("");
        expect(url.value).toBe("");
      } else if (terminal === "expired") {
        flush(() =>
          fireEvent.click(
            within(dialog).getByRole("button", { name: t("chat.credential.grant.once.action") }),
          ),
        );
        await waitFor(() =>
          expect(screen.queryByRole("dialog", { name: "Site login" })).toBeNull(),
        );
        expect(document.body.textContent).toContain(t("chat.credential.invalidated"));
        expect(password.value).toBe("");
        expect(url.value).toBe("");
        expect(handled).toEqual([]);
      } else if (terminal === "loss") {
        flush(() => setEntries([]));
        await waitFor(() =>
          expect(screen.queryByRole("dialog", { name: "Site login" })).toBeNull(),
        );
        expect(document.body.textContent).toContain(t("chat.credential.invalidated"));
        expect(password.value).toBe("");
        expect(url.value).toBe("");
        expect(handled).toEqual([]);
      } else {
        flush(() =>
          fireEvent.click(
            within(dialog).getByRole("button", { name: t("chat.credential.decline") }),
          ),
        );
        await waitFor(() =>
          expect(screen.queryByRole("dialog", { name: "Site login" })).toBeNull(),
        );
        expect(password.value).toBe("");
        expect(url.value).toBe("");
      }
    });
  }

  it("AE10 removing an open credential externally keeps the specific clear notice", async () => {
    const [entries, setEntries] = createSignal([credentialEntry()]);
    const world = makeCommands();
    const handled: string[] = [];
    render(() => (
      <BoardRequestsSheet
        entries={entries()}
        outcomes={[]}
        boards={[]}
        chats={[{ id: "h1", bot: "b1" } as never]}
        account={account}
        commands={world.commands}
        onWaitingHandled={(key) => handled.push(key)}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(document.querySelector('[data-triage-card="v1"]')).toBeTruthy());
    flush(() =>
      fireEvent.click(
        within(deckDialog()).getByRole("button", {
          name: t("chat.credential.openFor", { label: "Site login" }),
        }),
      ),
    );
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Site login" }));
    const secret = dialog.querySelector<HTMLInputElement>('input[name="vault_value"]')!;
    flush(() => fireEvent.input(secret, { target: { value: "s3cret" } }));
    flush(() => setEntries([]));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Site login" })).toBeNull());
    expect(secret.value).toBe("");
    expect(document.body.textContent).toContain(t("chat.credential.invalidated"));
    expect(document.body.textContent).not.toContain(t("triage.status.elsewhere"));
    expect(handled).toEqual([]);
  });

  it("keeps the phone directory open when the settling card itself is chosen during the receipt", async () => {
    stubMatchMedia({ width: 390, theme: "light" });
    const entries = [questionEntry("g", "h2"), questionEntry("z", "h2"), questionEntry("zz", "h2")];
    const world = makeCommands();
    renderDeck({ entries, commands: world.commands, waitingRequests: 3 });
    await waitFor(() => expect(document.querySelector('[data-triage-card="g"]')).toBeTruthy());
    flush(() => fireEvent.keyDown(document.body, { key: "j" }));
    await waitFor(() => expect(document.querySelector('[data-triage-card="z"]')).toBeTruthy());
    flush(() =>
      fireEvent.click(
        within(document.querySelector<HTMLElement>('[data-triage-card="z"]')!).getByRole("button", {
          name: /Staging/,
        }),
      ),
    );
    await waitFor(() =>
      expect(world.calls.filter((call) => call.name === "question_decide")).toHaveLength(1),
    );
    // Record a valid manual target during the receipt, then reopen the
    // directory and click the settling card itself.
    flush(() => fireEvent.click(screen.getByRole("button", { name: /Queue/ })));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-queue-item="g"]')).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(document.querySelector<HTMLButtonElement>('[data-triage-queue-item="g"]')!),
    );
    await waitFor(() => expect(document.querySelector('[data-triage-queue-item="g"]')).toBeNull());
    flush(() => fireEvent.click(screen.getByRole("button", { name: /Queue/ })));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-queue-item="z"]')).toBeTruthy(),
    );
    expect(screen.getAllByRole("dialog")).toHaveLength(2);
    flush(() =>
      fireEvent.click(document.querySelector<HTMLButtonElement>('[data-triage-queue-item="z"]')!),
    );
    expect(screen.getAllByRole("dialog")).toHaveLength(2);
    expect(document.querySelector('[data-triage-queue-item="z"]')).toBeTruthy();
    expect(world.calls.filter((call) => call.name === "question_decide")).toHaveLength(1);
    await waitFor(() => expect(document.querySelector('[data-triage-card="g"]')).toBeTruthy());
    expect(world.calls.filter((call) => call.name === "question_decide")).toHaveLength(1);
  });

  it("keeps the original card across unmute when j/k has no neighbour to move to", async () => {
    const [muted, setMuted] = createSignal(false);
    const [waiting, setWaiting] = createSignal(2);
    const entries = [questionEntry("g-current", "g1"), questionEntry("z-live", "h2")];
    const world = makeCommands();
    render(() => (
      <BoardRequestsSheet
        entries={entries}
        attentionItems={rawAttentionItems(entries, { g1: "group", h2: "chat" })}
        outcomes={[]}
        boards={[]}
        groups={[{ id: "g1", name: "Launch", members: [] } as never]}
        chats={[{ id: "h2", bot: "b1" } as never]}
        account={account}
        commands={world.commands}
        notificationMuteState={(scope) =>
          scope.kind === "group" && scope.group === "g1"
            ? muted()
              ? "muted"
              : "unmuted"
            : "unmuted"
        }
        notificationMuteCurrent={() => true}
        waitingRequests={waiting()}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="g-current"]')).toBeTruthy(),
    );
    flush(() => {
      setMuted(true);
      setWaiting(1);
    });
    await waitFor(() => expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy());
    flush(() => fireEvent.keyDown(document.body, { key: "j" }));
    flush(() => fireEvent.keyDown(document.body, { key: "k" }));
    expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy();
    flush(() => {
      setMuted(false);
      setWaiting(2);
    });
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="g-current"]')).toBeTruthy(),
    );
    expect(deckDialog().textContent).toContain("1 / 2");
  });

  it("drops a real Task-key draft when a Task request leaves the queue and returns", async () => {
    const [requests, setRequests] = createSignal([
      taskItem({
        task: "t-draft",
        thread: "th-draft",
        kind: "blocked",
        state: "blocked",
        reason: "First",
        seq: "1",
      }),
    ]);
    const world = makeCommands();
    render(() => (
      <BoardRequestsSheet
        entries={[]}
        summons={[]}
        taskRequests={requests()}
        outcomes={[]}
        boards={[]}
        groups={[]}
        chats={[]}
        account={account}
        commands={world.commands}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="task:t-draft"]')).toBeTruthy(),
    );
    const reply = document.querySelector<HTMLTextAreaElement>(
      '[data-triage-card="task:t-draft"] textarea[name="triage_reply"]',
    )!;
    flush(() => fireEvent.input(reply, { target: { value: "Old task reply" } }));
    flush(() => setRequests([]));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="task:t-draft"]')).toBeNull(),
    );
    flush(() =>
      setRequests([
        taskItem({
          task: "t-draft",
          thread: "th-draft",
          kind: "blocked",
          state: "blocked",
          reason: "Second",
          seq: "2",
        }),
      ]),
    );
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="task:t-draft"]')).toBeTruthy(),
    );
    expect(
      document.querySelector<HTMLTextAreaElement>(
        '[data-triage-card="task:t-draft"] textarea[name="triage_reply"]',
      )?.value,
    ).toBe("");
  });

  it("AE4 directly swapping a Task round clears the old draft and shows the new round", async () => {
    const [requests, setRequests] = createSignal([
      taskItem({
        task: "t-round",
        thread: "th-round",
        kind: "blocked",
        state: "blocked",
        reason: "First blocked reason",
        title: "First round",
        seq: "10",
        created_at: "2026-01-01T09:00:00.000Z",
      }),
    ]);
    const world = makeCommands();
    render(() => (
      <BoardRequestsSheet
        entries={[]}
        summons={[]}
        taskRequests={requests()}
        outcomes={[]}
        boards={[]}
        groups={[]}
        chats={[]}
        account={account}
        commands={world.commands}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="task:t-round"]')).toBeTruthy(),
    );
    const reply = () =>
      document.querySelector<HTMLTextAreaElement>(
        '[data-triage-card="task:t-round"] textarea[name="triage_reply"]',
      )!;
    flush(() => fireEvent.input(reply(), { target: { value: "1234567890123" } }));
    expect(reply().value).toBe("1234567890123");
    // No empty-list gap: the same Task key immediately reports a new round.
    flush(() =>
      setRequests([
        taskItem({
          task: "t-round",
          thread: "th-round",
          kind: "blocked",
          state: "blocked",
          reason: "Second blocked reason",
          title: "Second round",
          seq: "11",
          created_at: "2026-01-01T09:05:00.000Z",
        }),
      ]),
    );
    await waitFor(() => expect(deckDialog().textContent).toContain("Second blocked reason"));
    expect(deckDialog().textContent).not.toContain("First blocked reason");
    expect(
      document.querySelector<HTMLTextAreaElement>(
        '[data-triage-card="task:t-round"] textarea[name="triage_reply"]',
      )?.value,
    ).toBe("");
  });

  for (const timing of ["in-flight", "during-receipt", "after-receipt"] as const) {
    it(`AE4 a new Task round stays reachable when it arrives ${timing}`, async () => {
      const [requests, setRequests] = createSignal([
        taskItem({
          task: "t-reach",
          thread: "th-reach",
          kind: "blocked",
          state: "blocked",
          reason: "Old round reason",
          title: "Old round",
          seq: "20",
          created_at: "2026-01-01T09:00:00.000Z",
        }),
      ]);
      const releaseWrite: Array<() => void> = [];
      const world = makeCommands(
        timing === "in-flight"
          ? {
              summon_dismiss: (args: { summon: string }) =>
                new Promise((resolve) => {
                  releaseWrite.push(() => resolve({ dismissed: args.summon }));
                }),
            }
          : {},
      );
      render(() => (
        <BoardRequestsSheet
          entries={[]}
          summons={[]}
          taskRequests={requests()}
          outcomes={[]}
          boards={[]}
          groups={[]}
          chats={[]}
          account={account}
          commands={world.commands}
          waitingRequests={1}
          waitingRequestsAuthoritative={true}
          waitingRequestsGeneration={1}
          onOpen={vi.fn()}
          onOpenOutcome={vi.fn()}
          onChanged={vi.fn()}
          onClose={vi.fn()}
        />
      ));
      await waitFor(() =>
        expect(document.querySelector('[data-triage-card="task:t-reach"]')).toBeTruthy(),
      );
      const reply = () =>
        document.querySelector<HTMLTextAreaElement>(
          '[data-triage-card="task:t-reach"] textarea[name="triage_reply"]',
        )!;
      flush(() => fireEvent.input(reply(), { target: { value: "1234567890123" } }));
      flush(() =>
        fireEvent.click(within(deckDialog()).getByRole("button", { name: t("triage.ack") })),
      );
      await waitFor(() =>
        expect(world.calls.filter((call) => call.name === "summon_dismiss")).toHaveLength(1),
      );
      if (timing === "in-flight") {
        expect(releaseWrite).toHaveLength(1);
      } else if (timing === "during-receipt") {
        await new Promise((resolve) => setTimeout(resolve, 30));
      } else {
        await new Promise((resolve) => setTimeout(resolve, 790));
      }
      flush(() =>
        setRequests([
          taskItem({
            task: "t-reach",
            thread: "th-reach",
            kind: "blocked",
            state: "blocked",
            reason: "New round reason",
            title: "New round",
            seq: "21",
            created_at: "2026-01-01T09:05:00.000Z",
          }),
        ]),
      );
      await waitFor(() => expect(deckDialog().textContent).toContain("New round reason"), {
        timeout: 2_000,
      });
      expect(deckDialog().textContent).not.toContain("Old round reason");
      expect(
        document.querySelector<HTMLTextAreaElement>(
          '[data-triage-card="task:t-reach"] textarea[name="triage_reply"]',
        )?.value,
      ).toBe("");
      releaseWrite[0]?.();
      await new Promise((resolve) => setTimeout(resolve, 700));
      expect(document.querySelector('[data-triage-card="task:t-reach"]')).toBeTruthy();
      expect(deckDialog().textContent).toContain("New round reason");
      expect(
        document.querySelector<HTMLTextAreaElement>(
          '[data-triage-card="task:t-reach"] textarea[name="triage_reply"]',
        )?.value,
      ).toBe("");
      expect(document.querySelector("[data-triage-finish-mark]")).toBeNull();
    });
  }

  it("drops a task-key draft when the task leaves the queue and returns", async () => {
    const [summons, setSummons] = createSignal([
      summonItem({ summon: "s1", conversation: "h2", conversation_kind: "chat", reason: "First" }),
    ]);
    const world = makeCommands();
    render(() => (
      <BoardRequestsSheet
        entries={[]}
        summons={summons()}
        outcomes={[]}
        boards={[]}
        groups={[]}
        chats={[{ id: "h2", bot: "b1" } as never]}
        account={account}
        commands={world.commands}
        onOpen={vi.fn()}
        onOpenOutcome={vi.fn()}
        onChanged={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="summon:s1"]')).toBeTruthy(),
    );
    const reply = document.querySelector<HTMLTextAreaElement>(
      '[data-triage-card="summon:s1"] textarea[name="triage_reply"]',
    )!;
    flush(() => fireEvent.input(reply, { target: { value: "Old task reply" } }));
    flush(() => setSummons([]));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="summon:s1"]')).toBeNull(),
    );
    flush(() =>
      setSummons([
        summonItem({
          summon: "s1",
          conversation: "h2",
          conversation_kind: "chat",
          reason: "Second",
        }),
      ]),
    );
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="summon:s1"]')).toBeTruthy(),
    );
    expect(
      document.querySelector<HTMLTextAreaElement>(
        '[data-triage-card="summon:s1"] textarea[name="triage_reply"]',
      )?.value,
    ).toBe("");
  });
});
