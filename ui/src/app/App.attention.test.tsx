// Cross-surface `<App />` coordination for the morning triage deck: quiet zero
// state, the authoritative roster badge, digest entry, full-conversation
// suspension with the return bar, Take control handoff, finish-card outcomes,
// Computer updates, and Page previews that keep the deck state.
import { fireEvent, screen, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ScreenCallbacks } from "@/pages/chat/model/screen";
import type {
  BoardTaskOutcome,
  BoardView,
  Chat,
  NotificationScope,
  PageView,
  QuestionView,
  RecordEvent,
  TaskRequestAttentionItem,
  TaskView,
  VaultRequest,
} from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { CURSOR_KEY } from "@/shared/lib/browser";
import { closeShortcutLayer, modalStackDepth } from "@/shared/lib/interaction";
import {
  appCard,
  appHtml,
  FakeCommands,
  fileOf,
  pageOf,
  serveFiles,
  space,
} from "@/test/fakeSpace";
import { structuredRequest } from "@/test/fakeSpace/vault";
import { goBack, groupOf } from "@/test/threadNavigation";
import {
  desktop,
  drain,
  element,
  mobile,
  openChat,
  renderApp,
  rosterRow,
  useView,
  type View,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

const screens = vi.hoisted(() => ({
  opened: [] as string[],
  claims: [] as string[],
}));

vi.mock("@/pages/chat/model/screen", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/pages/chat/model/screen")>()),
  openScreen: (_target: HTMLElement, bot: string, callbacks: ScreenCallbacks) => {
    screens.opened.push(bot);
    queueMicrotask(() => callbacks.onState("live", null));
    return {
      claim: () => screens.claims.push(bot),
      release: () => {},
      send: () => {},
      close: () => {},
    };
  },
}));

useView();

const LAST_ACTIVE_KEY = "neha.attention.lastActive.v1:u1";

beforeEach(() => {
  localStorage.removeItem(LAST_ACTIVE_KEY);
  localStorage.removeItem(CURSOR_KEY);
});

afterEach(() => {
  localStorage.removeItem(LAST_ACTIVE_KEY);
  localStorage.removeItem(CURSOR_KEY);
  screens.opened.length = 0;
  screens.claims.length = 0;
});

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

function pushMainQuestion(id: string, chat = "h1", text = "Live question"): QuestionView {
  const known = question(id, chat, text);
  space.questions.push(known);
  space.messages.push({
    id: `m-${id}`,
    chat,
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    text,
    at: "2026-01-01T00:00:00.000Z",
    seq: "99",
    run: known.run,
    file: null,
    card: { kind: "question", input: known.input, question: known.question },
  } as never);
  space.runs[known.run] = { status: "waiting" };
  space.statuses[chat] = "waiting";
  space.activeRuns[chat] = known.run;
  return known;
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

function taskFixture(task: string, overrides: Partial<TaskView> = {}): TaskView {
  return {
    task,
    group: "board1",
    root_message: "m1",
    thread: "th1",
    owner: "u1",
    assignee: null,
    tags: [],
    needs: [],
    state: "completed",
    active_run: null,
    claimed_by: null,
    created: "2026-01-01T09:00:00.000Z",
    changed_seq: "10",
    ...overrides,
  };
}

function taskRequestRound(
  seq: string,
  created_at: string,
  reason: string,
  title: string,
): TaskRequestAttentionItem {
  return {
    task: "t1",
    board: "board1",
    conversation_kind: "board",
    board_name: "Launch Board",
    thread: "th1",
    title,
    kind: "blocked",
    state: "blocked",
    reason,
    bot: "b2",
    waiting_on: "u1",
    created_at,
    seq,
  } as TaskRequestAttentionItem;
}

function pageFixture(): PageView {
  return pageOf({ id: "pg1", chat: "board1", title: "Launch Report", owner: "u1" });
}

function inbox(view: View): HTMLElement {
  const found = view.container.querySelector<HTMLElement>("[data-attention-inbox]");
  if (!found) throw new Error("no inbox button");
  return found;
}

function deckDialog(): HTMLElement {
  return screen.getByRole("dialog", { name: "Needs you" });
}

function queryDeckDialog(): HTMLElement | null {
  return screen.queryByRole("dialog", { name: "Needs you" });
}

function returnBar(view: View): HTMLElement | null {
  return view.baseElement.querySelector<HTMLElement>("[data-triage-return]");
}

function framesNamed(name: string) {
  return space.frames.filter((frame) => frame.name === name);
}

function away() {
  localStorage.setItem(LAST_ACTIVE_KEY, String(Date.now() - 16 * 60_000));
}

async function muteLaunchGroup(view: View): Promise<void> {
  flush(() => fireEvent.click(rosterRow(view, "Launch")));
  await waitFor(() =>
    expect(
      within(view.container).getByRole("button", { name: "Open members of Launch" }),
    ).toBeTruthy(),
  );
  const moreButtons = within(view.container).getAllByRole<HTMLButtonElement>("button", {
    name: "More actions for Launch",
  });
  for (const button of moreButtons) {
    flush(() => fireEvent.click(button));
    if (document.querySelector('[data-group-action="mute"]')) break;
  }
  const control = await waitFor(() =>
    element<HTMLButtonElement>(view, '[data-group-action="mute"]'),
  );
  flush(() => fireEvent.click(control));
  flush(() => fireEvent.click(rosterRow(view, "Scout")));
  await waitFor(() => expect(view.container.querySelector("textarea")).toBeTruthy());
}

function muteEvent(seq: string, scope: NotificationScope, muted: boolean): RecordEvent {
  return {
    seq,
    kind: "neha.notification.muted",
    version: 1,
    at: "2026-01-01T00:00:00.000Z",
    author: { kind: "user", id: "u1" },
    acting: "u1",
    data: { user: "u1", scope, muted },
  } as unknown as RecordEvent;
}

function emitMute(scope: NotificationScope, muted: boolean): void {
  space.seq += 1;
  space.handlers?.onEvent?.(muteEvent(String(space.seq), scope, muted));
}

function summonDismissedEvent(seq: string, summon = "s-other"): RecordEvent {
  return {
    seq,
    kind: "neha.summon.dismissed",
    version: 1,
    at: "2026-01-01T00:00:00.000Z",
    author: { kind: "user", id: "u1" },
    acting: "u1",
    data: { user: "u1", summon, chat: "h1" },
  } as unknown as RecordEvent;
}

function emitSummonDismissed(summon = "s-other"): void {
  space.seq += 1;
  space.handlers?.onEvent?.(summonDismissedEvent(String(space.seq), summon));
}

function submitProgressAsk(view: View, text = "show me progress"): void {
  const textarea = element<HTMLTextAreaElement>(view, "textarea");
  flush(() => fireEvent.input(textarea, { target: { value: text } }));
  const form = textarea.closest("form");
  if (!form) throw new Error("missing composer form");
  flush(() => fireEvent.submit(form));
}

function snapshotReads(): number {
  return space.asked.filter((name) => name === "digest_snapshot").length;
}

function seedImageMessage(): void {
  space.files = [
    fileOf({
      id: "img1",
      chat: "h1",
      name: "sample.png",
      media_type: "image/png",
      size: 1200,
    }),
  ];
  space.messages.push({
    id: "m-img",
    chat: "h1",
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    text: "",
    at: "2026-01-01T00:00:00.000Z",
    seq: "2",
    run: null,
    file: "img1",
    files: ["img1"],
  });
}

async function openImageLightbox(view: View): Promise<void> {
  const trigger = await waitFor(() =>
    within(view.container).getByRole<HTMLButtonElement>("button", {
      name: "View image sample.png",
    }),
  );
  flush(() => fireEvent.click(trigger));
  await waitFor(() => expect(screen.getByRole("dialog", { name: "sample.png" })).toBeTruthy());
}

async function closeImageLightbox(): Promise<void> {
  flush(() => fireEvent.keyDown(document, { key: "Escape" }));
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "sample.png" })).toBeNull());
}

function seedPageCard(): void {
  const page = pageOf({ id: "pg1", chat: "h1", title: "Launch Report", owner: "u1" });
  space.pages = [page];
  space.showPageCard({ page: page.id, version: page.current_version }, page);
}

async function openPageViewer(view: View): Promise<void> {
  const trigger = await waitFor(() =>
    within(view.container).getByRole<HTMLButtonElement>("button", { name: /Launch Report/ }),
  );
  flush(() => fireEvent.click(trigger));
  await waitFor(() => expect(element(view, "[data-page-viewer]")).toBeTruthy());
}

async function closePageViewer(view: View): Promise<void> {
  const viewer = element<HTMLElement>(view, "[data-page-viewer]");
  flush(() => fireEvent.click(within(viewer).getByRole("button", { name: "Back" })));
  await waitFor(() => expect(view.baseElement.querySelector("[data-page-viewer]")).toBeNull());
}

async function openInlineScreen(view: View): Promise<void> {
  const toggle = await waitFor(() =>
    within(view.container).getByRole<HTMLButtonElement>("button", { name: "Screen" }),
  );
  flush(() => fireEvent.click(toggle));
  await waitFor(() =>
    expect(within(view.container).getByLabelText("The Bot's screen")).toBeTruthy(),
  );
}

async function openFullScreen(view: View): Promise<void> {
  await openInlineScreen(view);
  const expand = await waitFor(() =>
    within(view.container).getByRole<HTMLButtonElement>("button", { name: "Full screen" }),
  );
  flush(() => fireEvent.click(expand));
  await waitFor(() =>
    expect(within(view.container).getByRole("dialog", { name: "The Bot's screen" })).toBeTruthy(),
  );
}

async function closeFullScreen(view: View): Promise<void> {
  const collapse = within(view.container).getByRole<HTMLButtonElement>("button", {
    name: "Exit full screen",
  });
  flush(() => fireEvent.click(collapse));
  await waitFor(() =>
    expect(within(view.container).queryByRole("dialog", { name: "The Bot's screen" })).toBeNull(),
  );
}

async function openCoveredAway(options: {
  setup?: () => void;
  open: (view: View) => Promise<void>;
  phone?: boolean;
}): Promise<{ view: View }> {
  options.setup?.();
  space.boards = [boardFixture()];
  space.questions = [
    question("q1", "h1", "First question"),
    question("q2", "h1", "Second question"),
  ];
  const releaseSnapshot = space.holdCommand("digest_snapshot");
  away();
  let view: View;
  if (options.phone === true) {
    mobile();
    view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(view.container.querySelector("textarea")).toBeTruthy());
    await waitFor(() => expect(space.handlers).not.toBeNull());
    await drain();
    await drain();
  } else {
    view = await openChat();
  }
  view.container.id = "root";
  await options.open(view);
  expect(modalStackDepth()).toBe(1);
  flush(() => releaseSnapshot());
  await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
  expect(modalStackDepth()).toBe(1);
  return { view };
}

async function dropToLastWait(): Promise<void> {
  space.questions = [space.questions[0]!];
  const attentionReads = () => space.asked.filter((name) => name === "attention_list").length;
  const readsBefore = attentionReads();
  space.handlers?.onSnapshot?.([], "2", true);
  await waitFor(() => expect(attentionReads()).toBeGreaterThan(readsBefore));
  await drain();
  await drain();
}

async function openNewBotFromMenu(view: View): Promise<void> {
  flush(() => fireEvent.click(within(view.container).getByRole("button", { name: "New" })));
  const item = await waitFor(() => screen.getByRole("menuitem", { name: "New Bot" }));
  flush(() => fireEvent.click(item));
  await waitFor(() => expect(screen.getByRole("dialog", { name: "New Bot" })).toBeTruthy());
}

// Watches mutation records, not the live DOM, so a card inserted and removed
// within one batch is still observed as an insertion.
function cardInserted(records: MutationRecord[]): boolean {
  for (const record of records) {
    for (const node of Array.from(record.addedNodes)) {
      if (!(node instanceof Element)) continue;
      if (node.matches("[data-digest-card]") || node.querySelector("[data-digest-card]") !== null) {
        return true;
      }
    }
  }
  return false;
}

// A pending Vault request in the main Chat, so the compact credential card
// and its inert-sibling form modal can be opened over the stream.
function credentialWait(): void {
  space.messages.push({
    id: "m1",
    chat: "h1",
    author: { kind: "user", id: "u1" },
    acting: null,
    text: "read the site",
    at: "2026-01-01T00:00:00.000Z",
    seq: "1",
    run: "r1",
    file: null,
  });
  space.statuses.h1 = "waiting";
  space.activeRuns.h1 = "r1";
  space.runs.r1 = { status: "waiting" };
  space.vaultRequests.push(
    structuredRequest({
      request: "v1",
      run: "r1",
      chat: "h1",
      bot: "b1",
      label: "Bastion SSH key",
    }),
  );
}

function siteLoginWait(): void {
  space.messages.push({
    id: "m-login",
    chat: "h1",
    author: { kind: "user", id: "u1" },
    acting: null,
    text: "sign in to the site",
    at: "2026-01-01T00:00:00.000Z",
    seq: "1",
    run: "r1",
    file: null,
  } as never);
  space.statuses.h1 = "waiting";
  space.activeRuns.h1 = "r1";
  space.runs.r1 = { status: "waiting" };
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
  space.vaultRequests.push(request);
}

function openSiteLoginFromDeck(view: View): Promise<HTMLElement> {
  return (async () => {
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="v1"]')).toBeTruthy());
    flush(() =>
      fireEvent.click(
        within(deckDialog()).getByRole("button", {
          name: t("chat.credential.openFor", { label: "Site login" }),
        }),
      ),
    );
    return await waitFor(() => screen.getByRole("dialog", { name: "Site login" }));
  })();
}

function openCredentialForm(view: View): HTMLElement {
  const trigger = within(element(view, '[data-wait-card="v1"]')).getByRole("button", {
    name: "Open Bastion SSH key",
  });
  flush(() => fireEvent.click(trigger));
  return screen.getByRole("dialog", { name: "Bastion SSH key" });
}

describe("App triage coordination", () => {
  it("stays silent at zero and answers Cmd/Ctrl+J with a quiet status hint", async () => {
    const view = await openChat();
    await waitFor(() => expect(space.asked).toContain("attention_list"));
    expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull();
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
    flush(() => fireEvent.keyDown(document.body, { key: "j", metaKey: true }));
    await waitFor(() =>
      expect(document.querySelector("[data-triage-hint]")?.textContent).toBe(
        "Nothing is waiting for you right now",
      ),
    );
    expect(queryDeckDialog()).toBeNull();
  });

  it("shows the authoritative waiting count", async () => {
    space.waitingRequestsOverride = 7;
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    expect(inbox(view).getAttribute("aria-label")).toBe("Needs you: 7 waiting");
    expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("7");
    expect(inbox(view).querySelector("[data-attention-dot]")).toBeNull();
  });

  it("truncates the roster count above 99", async () => {
    space.waitingRequestsOverride = 120;
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    expect(inbox(view).getAttribute("aria-label")).toBe("Needs you: 120 waiting");
    expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("99+");
  });

  it("shows only a quiet dot for a blocking Computer update with zero waiting requests", async () => {
    space.waitingRequestsOverride = 0;
    space.computerUpdateNotices = [
      {
        computer_id: space.computer.id,
        name: "Workstation",
        status: "update_required",
        target_version: "2099.12.99",
        target_build_id: "build-secret-1",
        missing_capabilities: ["computer_mcp"],
        update_capability: { kind: "manual_only", reason: "legacy_daemon" },
      },
    ];
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    expect(inbox(view).getAttribute("aria-label")).toBe("Computer needs an update");
    expect(inbox(view).querySelector("[data-attention-count]")).toBeNull();
    expect(inbox(view).querySelector("[data-attention-dot]")).toBeTruthy();
  });

  it("opens the deck from the digest waiting row and acknowledges only from the finish card", async () => {
    space.boards = [boardFixture()];
    space.questions = [question("q1", "h1")];
    space.recentOutcomes = [outcome()];
    space.digestSnapshot = {
      summary: "One task finished while you were away.",
      summary_source: "model",
      fingerprint: "fp-start",
    };
    away();
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    const waiting = element<HTMLButtonElement>(view, "[data-digest-waiting]");
    expect(waiting.textContent).toContain("1 waiting for you");
    expect(waiting.textContent).toContain("View");
    flush(() => fireEvent.click(waiting));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: /Staging/ })));
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy(), {
      timeout: 2_000,
    });
    expect(document.querySelector('[data-completed-task="t1"]')).toBeTruthy();
    const ack = screen.getByRole<HTMLButtonElement>("button", {
      name: "Mark all as read and finish",
    });
    flush(() => fireEvent.click(ack));
    await waitFor(() => expect(framesNamed("digest_ack")).toHaveLength(1));
    expect(framesNamed("digest_ack")[0]?.args).toEqual({ up_to_seq: "10" });
    await waitFor(() => expect(queryDeckDialog()).toBeNull());
    await waitFor(() => expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull());
  });

  it("opens each mixed digest row at its own group without acting", async () => {
    space.boards = [boardFixture()];
    space.questions = [question("q1", "h1")];
    space.recentOutcomes = [
      outcome({ task: "t-fail", title: "Deploy failed", state: "failed", seq: "11" }),
    ];
    away();
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    const waiting = element<HTMLButtonElement>(view, "[data-digest-waiting]");
    const retryable = element<HTMLButtonElement>(view, '[data-digest-group="retryable"]');
    expect(waiting.textContent).toContain("1 waiting for you");
    expect(retryable.textContent).toContain("1 to retry");

    flush(() => fireEvent.click(retryable));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-outcome-group")).toBe("retryable"),
    );
    expect(document.querySelector('[data-triage-card="q1"]')).toBeNull();
    expect(document.querySelector('[data-failed-outcome="t-fail"]')).toBeTruthy();
    expect(space.asked).not.toContain("task_reopen");
    expect(framesNamed("digest_ack")).toHaveLength(0);
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(queryDeckDialog()).toBeNull());

    // A normal entry after closing the targeted deck does not inherit the
    // previous target: it opens on the waiting card, not the failed section.
    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    expect(document.querySelector("[data-triage-finish]")).toBeNull();
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(queryDeckDialog()).toBeNull());

    flush(() => fireEvent.click(waiting));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-triage-card")).toBe("q1"),
    );
    expect(document.querySelector("[data-triage-finish]")).toBeNull();
    expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy();
    expect(framesNamed("digest_ack")).toHaveLength(0);
  });

  it("keeps a muted Group's wait out of previews and the deck when group_list fails", async () => {
    space.boards = [boardFixture()];
    const view = await openChat();
    const attentionReads = () => space.asked.filter((name) => name === "attention_list").length;
    const groupReads = () => space.asked.filter((name) => name === "group_list").length;
    const initialAttention = attentionReads();
    const initialGroups = groupReads();

    // The Group list is cold while the attention list still names the muted
    // Group question and the unmuted Chat question.
    space.groups = [groupOf("g1", "Launch")];
    space.questions = [
      question("q-muted", "g1", "Muted question"),
      question("q-live", "h1", "Live question"),
      question("q-z-live", "h1", "Second live question"),
    ];
    space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
    space.refuse.group_list = new Error("group_list unavailable");
    space.recentOutcomes = [outcome()];
    space.handlers?.onSnapshot?.([], "2", true);
    await waitFor(() => expect(attentionReads()).toBeGreaterThan(initialAttention));
    await drain();
    const textarea = element<HTMLTextAreaElement>(view, "textarea");
    flush(() => fireEvent.input(textarea, { target: { value: "show me progress" } }));
    const form = textarea.closest("form");
    if (!form) throw new Error("missing composer form");
    flush(() => fireEvent.submit(form));
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    const waiting = element<HTMLButtonElement>(view, "[data-digest-waiting]");
    expect(waiting.textContent).toContain("2 waiting for you");
    expect(waiting.textContent).toContain("Live question");
    expect(waiting.textContent).toContain("Second live question");
    expect(waiting.textContent).not.toContain("Muted question");

    // The folded accessible name carries the same authoritative count.
    flush(() =>
      fireEvent.click(
        within(element(view, "[data-digest-card]")).getByRole("button", {
          name: "Collapse digest · Latest updates",
        }),
      ),
    );
    expect(
      within(element(view, "[data-digest-card]")).getByRole("button", {
        name: "Expand digest · Latest updates · 2 waiting for you",
      }),
    ).toBeTruthy();
    flush(() =>
      fireEvent.click(
        within(element(view, "[data-digest-card]")).getByRole("button", {
          name: "Expand digest · Latest updates · 2 waiting for you",
        }),
      ),
    );

    // Recovering the Group list leaves the same body and accessible name.
    delete space.refuse.group_list;
    space.handlers?.onSnapshot?.([], "3", true);
    await waitFor(() => expect(groupReads()).toBeGreaterThan(initialGroups));
    await drain();
    expect(waiting.textContent).toContain("2 waiting for you");
    expect(waiting.textContent).toContain("Live question");
    expect(waiting.textContent).toContain("Second live question");
    expect(waiting.textContent).not.toContain("Muted question");
    expect(
      within(element(view, "[data-digest-card]")).getByRole("button", {
        name: "Collapse digest · Latest updates",
      }),
    ).toBeTruthy();

    // The waiting sheet reads the same raw item metadata and mute rule.
    flush(() => fireEvent.click(waiting));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="q-live"]')).toBeTruthy());
    expect(document.querySelector('[data-triage-card="q-muted"]')).toBeNull();
  });

  it("withholds previews and deck content while the mute table is delayed", async () => {
    space.boards = [boardFixture()];
    space.groups = [groupOf("g1", "Launch")];
    space.questions = [
      question("q-muted", "g1", "Muted question"),
      question("q-live", "h1", "Live question"),
    ];
    space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
    space.recentOutcomes = [outcome()];
    const releaseMutes = space.holdCommand("notification_list");
    away();
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
    // Throughout the delay the card keeps the trusted count and entry but no
    // preview can be confirmed unmuted.
    expect(waiting().textContent).toContain("1 waiting for you");
    expect(waiting().textContent).not.toContain("Muted question");
    expect(waiting().textContent).not.toContain("Live question");
    flush(() =>
      fireEvent.click(
        within(element(view, "[data-digest-card]")).getByRole("button", {
          name: "Collapse digest · While you were away",
        }),
      ),
    );
    expect(
      within(element(view, "[data-digest-card]")).getByRole("button", {
        name: "Expand digest · While you were away · 1 waiting for you",
      }),
    ).toBeTruthy();
    flush(() =>
      fireEvent.click(
        within(element(view, "[data-digest-card]")).getByRole("button", {
          name: "Expand digest · While you were away · 1 waiting for you",
        }),
      ),
    );

    // The deck must not fill in either unconfirmed scope, and it must not
    // claim the round is cleared while a trusted wait still exists.
    flush(() => fireEvent.click(waiting()));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    expect(document.querySelector('[data-triage-card="q-muted"]')).toBeNull();
    expect(document.querySelector('[data-triage-card="q-live"]')).toBeNull();
    expect(
      document.querySelector("[data-triage-finish]")?.getAttribute("data-triage-finish-state"),
    ).toBe("preview");
    expect(document.querySelector("[data-triage-finish-title]")?.textContent).toBe(
      "Waiting and progress",
    );
    expect(document.querySelector("[data-triage-finish]")?.textContent).not.toContain("All done");
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(queryDeckDialog()).toBeNull());

    // Releasing the table confirms the Group mute; only the live Chat preview
    // and deck card appear, and the folded name keeps the same trusted count.
    flush(() => releaseMutes());
    await waitFor(() => expect(waiting().textContent).toContain("Live question"));
    expect(waiting().textContent).toContain("1 waiting for you");
    expect(waiting().textContent).not.toContain("Muted question");
    flush(() => fireEvent.click(waiting()));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="q-live"]')).toBeTruthy());
    expect(document.querySelector('[data-triage-card="q-muted"]')).toBeNull();
  });

  it("keeps previews and deck content withheld after a mute read failure and recovers on reconnect", async () => {
    space.boards = [boardFixture()];
    space.groups = [groupOf("g1", "Launch")];
    space.questions = [
      question("q-muted", "g1", "Muted question"),
      question("q-live", "h1", "Live question"),
    ];
    space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
    space.recentOutcomes = [outcome()];
    space.refuse.notification_list = new Error("notification_list unavailable");
    away();
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
    expect(waiting().textContent).toContain("1 waiting for you");
    expect(waiting().textContent).not.toContain("Muted question");
    expect(waiting().textContent).not.toContain("Live question");
    flush(() =>
      fireEvent.click(
        within(element(view, "[data-digest-card]")).getByRole("button", {
          name: "Collapse digest · While you were away",
        }),
      ),
    );
    expect(
      within(element(view, "[data-digest-card]")).getByRole("button", {
        name: "Expand digest · While you were away · 1 waiting for you",
      }),
    ).toBeTruthy();
    flush(() =>
      fireEvent.click(
        within(element(view, "[data-digest-card]")).getByRole("button", {
          name: "Expand digest · While you were away · 1 waiting for you",
        }),
      ),
    );
    flush(() => fireEvent.click(waiting()));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    expect(document.querySelector('[data-triage-card="q-muted"]')).toBeNull();
    expect(document.querySelector('[data-triage-card="q-live"]')).toBeNull();
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(queryDeckDialog()).toBeNull());

    // A reconnect snapshot reloads the mute table and confirms the scope.
    delete space.refuse.notification_list;
    space.handlers?.onSnapshot?.([], "2", true);
    await waitFor(() => expect(waiting().textContent).toContain("Live question"));
    expect(waiting().textContent).toContain("1 waiting for you");
    expect(waiting().textContent).not.toContain("Muted question");
  });

  it("hides three historical unmute layers until the table and restores the opened deck in place", async () => {
    localStorage.setItem(CURSOR_KEY, "146");
    space.boards = [boardFixture()];
    space.groups = [groupOf("g1", "Launch")];
    space.questions = [
      question("a-muted", "g1", "Muted question"),
      question("z-live", "h1", "Live question"),
    ];
    space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
    space.recentOutcomes = [outcome({ task: "t1", title: "Done one", seq: "10" })];
    space.deferSubscribeSnapshot = true;
    const releaseOld = space.holdCommand("notification_list");
    away();
    const view = await openChat();
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    const releaseNew = space.holdCommand("notification_list");

    space.handlers?.onSnapshot?.(
      [
        muteEvent("148", { kind: "space" }, false),
        muteEvent("149", { kind: "bot", bot: "b1" }, false),
        muteEvent("150", { kind: "group", group: "g1" }, false),
      ],
      "150",
      true,
    );
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    releaseOld();
    await drain();
    await drain();

    const card = () => element<HTMLElement>(view, "[data-digest-card]");
    const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
    await waitFor(() => expect(waiting().textContent).toContain("1 waiting for you"));
    expect(waiting().textContent).not.toContain("Muted question");
    expect(waiting().textContent).not.toContain("Group question");
    flush(() =>
      fireEvent.click(
        within(card()).getByRole("button", { name: "Collapse digest · While you were away" }),
      ),
    );
    expect(
      within(card()).getByRole("button", {
        name: "Expand digest · While you were away · 1 waiting for you",
      }),
    ).toBeTruthy();
    flush(() =>
      fireEvent.click(
        within(card()).getByRole("button", {
          name: "Expand digest · While you were away · 1 waiting for you",
        }),
      ),
    );
    expect(
      element(view, "[data-attention-inbox]").querySelector("[data-attention-count]")?.textContent,
    ).toBe("1");

    // Open the deck while the new table is still held: neutral, no question.
    flush(() => fireEvent.click(waiting()));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() =>
      expect(
        document.querySelector("[data-triage-finish]")?.getAttribute("data-triage-finish-state"),
      ).toBe("preview"),
    );
    expect(document.querySelector("[data-triage-finish-title]")?.textContent).toBe(
      "Waiting and progress",
    );
    expect(document.querySelector("[data-triage-card]")).toBeNull();

    // The same open deck updates in place when the table confirms.
    releaseNew();
    await waitFor(() => expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy());
    expect(document.querySelector('[data-triage-card="a-muted"]')).toBeNull();
    expect(deckDialog().textContent).toContain("1 / 1");
    await waitFor(() => expect(waiting().textContent).toContain("Live question"));
    expect(waiting().textContent).toContain("1 waiting for you");
    expect(waiting().textContent).not.toContain("Muted question");
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(queryDeckDialog()).toBeNull());

    // Re-entering shows the same live request at 1 / 1.
    flush(() => fireEvent.click(waiting()));
    await waitFor(() => expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy());
    expect(document.querySelector('[data-triage-card="a-muted"]')).toBeNull();
    expect(deckDialog().textContent).toContain("1 / 1");
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(queryDeckDialog()).toBeNull());
  });

  it("keeps three historical unmute layers hidden when the new mute table fails", async () => {
    localStorage.setItem(CURSOR_KEY, "146");
    space.boards = [boardFixture()];
    space.groups = [groupOf("g1", "Launch")];
    space.questions = [
      question("a-muted", "g1", "Muted question"),
      question("z-live", "h1", "Live question"),
    ];
    space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
    space.recentOutcomes = [outcome({ task: "t1", title: "Done one", seq: "10" })];
    space.deferSubscribeSnapshot = true;
    const releaseOld = space.holdCommand("notification_list");
    away();
    const view = await openChat();
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    const releaseNew = space.holdCommand("notification_list");
    space.refuse.notification_list = new Error("notification_list unavailable");
    space.handlers?.onSnapshot?.(
      [
        muteEvent("148", { kind: "space" }, false),
        muteEvent("149", { kind: "bot", bot: "b1" }, false),
        muteEvent("150", { kind: "group", group: "g1" }, false),
      ],
      "150",
      true,
    );
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    releaseOld();
    await drain();
    await drain();
    releaseNew();
    await drain();
    await drain();
    await drain();

    const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
    await waitFor(() => expect(waiting().textContent).toContain("1 waiting for you"));
    expect(waiting().textContent).not.toContain("Muted question");
    expect(
      element(view, "[data-attention-inbox]").querySelector("[data-attention-count]")?.textContent,
    ).toBe("1");
    flush(() => fireEvent.click(waiting()));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() =>
      expect(
        document.querySelector("[data-triage-finish]")?.getAttribute("data-triage-finish-state"),
      ).toBe("preview"),
    );
    expect(document.querySelector('[data-triage-card="a-muted"]')).toBeNull();
    expect(document.querySelector('[data-triage-card="z-live"]')).toBeNull();
  });

  it("keeps a reverse historical Space mute from dropping the card after the table confirms", async () => {
    localStorage.setItem(CURSOR_KEY, "146");
    space.boards = [boardFixture()];
    space.groups = [groupOf("g1", "Launch")];
    space.questions = [question("g-only", "g1", "Group question")];
    space.recentOutcomes = [outcome({ task: "t1", title: "Done one", seq: "10" })];
    space.deferSubscribeSnapshot = true;
    const releaseOld = space.holdCommand("notification_list");
    away();
    const view = await openChat();
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    const releaseNew = space.holdCommand("notification_list");
    space.handlers?.onSnapshot?.([muteEvent("150", { kind: "space" }, true)], "150", true);
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    releaseOld();
    await drain();
    await drain();

    const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
    await waitFor(() => expect(waiting().textContent).toContain("1 waiting for you"));
    expect(waiting().textContent).not.toContain("Group question");
    flush(() => fireEvent.click(waiting()));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() =>
      expect(
        document.querySelector("[data-triage-finish]")?.getAttribute("data-triage-finish-state"),
      ).toBe("preview"),
    );
    expect(document.querySelector("[data-triage-card]")).toBeNull();

    // The new table says Space is unmuted: the same trigger and the same open
    // deck restore the question and its preview.
    releaseNew();
    await waitFor(() => expect(document.querySelector('[data-triage-card="g-only"]')).toBeTruthy());
    await waitFor(() => expect(waiting().textContent).toContain("Group question"));
    expect(waiting().textContent).toContain("1 waiting for you");
    expect(deckDialog().textContent).toContain("1 / 1");
  });

  it("keeps a two-page historical unmute from winning over the new table", async () => {
    localStorage.setItem(CURSOR_KEY, "146");
    space.boards = [boardFixture()];
    space.groups = [groupOf("g1", "Launch")];
    space.questions = [
      question("a-muted", "g1", "Muted question"),
      question("z-live", "h1", "Live question"),
    ];
    space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
    space.recentOutcomes = [outcome({ task: "t1", title: "Done one", seq: "10" })];
    space.deferSubscribeSnapshot = true;
    const releaseOld = space.holdCommand("notification_list");
    away();
    const view = await openChat();
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    const releaseFirst = space.holdCommand("notification_list");
    const releaseSecond = space.holdCommand("notification_list");
    space.handlers?.onSnapshot?.(
      [muteEvent("149", { kind: "group", group: "g9" }, true)],
      "149",
      true,
    );
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(1));
    space.handlers?.onSnapshot?.(
      [muteEvent("150", { kind: "group", group: "g1" }, false)],
      "150",
      true,
    );
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    releaseOld();
    await drain();
    releaseFirst();
    await drain();
    releaseSecond();
    await drain();
    await drain();

    const card = () => element<HTMLElement>(view, "[data-digest-card]");
    const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
    await waitFor(() => expect(waiting().textContent).toContain("Live question"));
    expect(waiting().textContent).toContain("1 waiting for you");
    expect(waiting().textContent).not.toContain("Muted question");
    flush(() =>
      fireEvent.click(
        within(card()).getByRole("button", { name: "Collapse digest · While you were away" }),
      ),
    );
    expect(
      within(card()).getByRole("button", {
        name: "Expand digest · While you were away · 1 waiting for you",
      }),
    ).toBeTruthy();
    flush(() =>
      fireEvent.click(
        within(card()).getByRole("button", {
          name: "Expand digest · While you were away · 1 waiting for you",
        }),
      ),
    );
    expect(
      element(view, "[data-attention-inbox]").querySelector("[data-attention-count]")?.textContent,
    ).toBe("1");
    for (let pass = 0; pass < 2; pass += 1) {
      flush(() =>
        fireEvent.click(pass === 0 ? waiting() : element(view, "[data-attention-inbox]")),
      );
      await waitFor(() => expect(deckDialog()).toBeTruthy());
      await waitFor(() =>
        expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy(),
      );
      expect(document.querySelector('[data-triage-card="a-muted"]')).toBeNull();
      expect(deckDialog().textContent).toContain("1 / 1");
      flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
      await waitFor(() => expect(queryDeckDialog()).toBeNull());
    }
  });

  for (const resumed of [true, false]) {
    it(`invalidates the old unmute proof across a ${resumed ? "resumed" : "gap"} reconnect`, async () => {
      space.boards = [boardFixture()];
      space.groups = [groupOf("g1", "Launch")];
      space.questions = [question("z-live", "h1", "Live question")];
      space.recentOutcomes = [outcome()];
      away();
      const view = await openChat();
      view.container.id = "root";
      const card = () => element<HTMLElement>(view, "[data-digest-card]");
      const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
      await waitFor(() => expect(waiting().textContent).toContain("Live question"));
      expect(waiting().textContent).toContain("1 waiting for you");
      await drain();

      // While disconnected another device mutes the Group and adds its
      // question; the next mute-table read is held open across reconnect.
      space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
      space.questions = [
        question("a-muted", "g1", "Muted question"),
        question("z-live", "h1", "Live question"),
      ];
      const releaseMutes = space.holdCommand("notification_list");
      const attentionReads = () => space.asked.filter((name) => name === "attention_list").length;
      const readsBefore = attentionReads();
      space.handlers?.onSnapshot?.([], "22", resumed);
      await waitFor(() => expect(attentionReads()).toBeGreaterThan(readsBefore));
      await drain();
      await drain();

      const assertWithheld = async () => {
        expect(waiting().textContent).toContain("1 waiting for you");
        expect(waiting().textContent).not.toContain("Muted question");
        expect(waiting().textContent).not.toContain("Live question");
        expect(
          within(card()).queryByRole("button", { name: /Muted question|Live question/ }),
        ).toBeNull();
        // The folded accessible name keeps the trusted count without either
        // unconfirmed preview.
        flush(() =>
          fireEvent.click(
            within(card()).getByRole("button", {
              name: "Collapse digest · While you were away",
            }),
          ),
        );
        expect(
          within(card()).getByRole("button", {
            name: "Expand digest · While you were away · 1 waiting for you",
          }),
        ).toBeTruthy();
        flush(() =>
          fireEvent.click(
            within(card()).getByRole("button", {
              name: "Expand digest · While you were away · 1 waiting for you",
            }),
          ),
        );
        // The open deck withholds both unconfirmed scopes, does not claim the
        // round cleared, and the same holds after closing and reopening it.
        for (let pass = 0; pass < 2; pass += 1) {
          flush(() => fireEvent.click(waiting()));
          await waitFor(() => expect(deckDialog()).toBeTruthy());
          await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
          expect(document.querySelector('[data-triage-card="a-muted"]')).toBeNull();
          expect(document.querySelector('[data-triage-card="z-live"]')).toBeNull();
          expect(
            document
              .querySelector("[data-triage-finish]")
              ?.getAttribute("data-triage-finish-state"),
          ).toBe("preview");
          expect(document.querySelector("[data-triage-finish-title]")?.textContent).toBe(
            "Waiting and progress",
          );
          expect(document.querySelector("[data-triage-finish]")?.textContent).not.toContain(
            "All done",
          );
          flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
          await waitFor(() => expect(queryDeckDialog()).toBeNull());
        }
      };

      await assertWithheld();
      flush(() => releaseMutes());
      await waitFor(() => expect(waiting().textContent).toContain("Live question"));
      expect(waiting().textContent).toContain("1 waiting for you");
      expect(waiting().textContent).not.toContain("Muted question");
      flush(() => fireEvent.click(waiting()));
      await waitFor(() => expect(deckDialog()).toBeTruthy());
      await waitFor(() =>
        expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy(),
      );
      expect(document.querySelector('[data-triage-card="a-muted"]')).toBeNull();
      flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
      await waitFor(() => expect(queryDeckDialog()).toBeNull());

      // A failed reload keeps the new generation unconfirmed: the body,
      // accessible name, and deck stay withheld until a later success.
      space.refuse.notification_list = new Error("notification_list unavailable");
      const listReads = () => space.asked.filter((name) => name === "notification_list").length;
      const listsBefore = listReads();
      const attentionBeforeFail = attentionReads();
      space.handlers?.onSnapshot?.([], "23", resumed);
      await waitFor(() => expect(listReads()).toBeGreaterThan(listsBefore));
      await waitFor(() => expect(attentionReads()).toBeGreaterThan(attentionBeforeFail));
      await drain();
      await drain();
      await assertWithheld();
      expect(waiting().textContent).not.toContain("Live question");
      expect(waiting().textContent).not.toContain("Muted question");

      delete space.refuse.notification_list;
      space.handlers?.onSnapshot?.([], "24", resumed);
      await waitFor(() => expect(waiting().textContent).toContain("Live question"));
      expect(waiting().textContent).not.toContain("Muted question");
    });
  }

  it("does not count unconfirmed muted waits when a modern Space omits the zero count", async () => {
    space.boards = [boardFixture()];
    space.groups = [groupOf("g1", "Launch")];
    space.questions = [
      question("q-muted-1", "g1", "Muted question one"),
      question("q-muted-2", "g1", "Muted question two"),
    ];
    space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
    space.refuse.notification_list = new Error("notification_list unavailable");
    away();
    const seenCard: boolean[] = [];
    const observer = new MutationObserver((records) => {
      if (cardInserted(records)) seenCard.push(true);
    });
    observer.observe(document.body, { childList: true, subtree: true });
    try {
      const view = await openChat();
      await waitFor(() => expect(space.asked).toContain("attention_list"));
      await drain();
      await drain();
      // The modern Space omits zero waiting_requests and empty lists, so the
      // failed mute read leaves both muted questions unconfirmed. They must
      // not fill the threshold, paint a card, or report a definite count.
      expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
      expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull();
      expect(seenCard).toEqual([]);

      // The table confirms the Group mute: still zero, still no card.
      delete space.refuse.notification_list;
      const listReads = space.asked.filter((name) => name === "notification_list").length;
      space.handlers?.onSnapshot?.([], "2", true);
      await waitFor(() =>
        expect(space.asked.filter((name) => name === "notification_list").length).toBeGreaterThan(
          listReads,
        ),
      );
      await drain();
      await drain();
      expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
      expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull();
      expect(seenCard).toEqual([]);
    } finally {
      observer.disconnect();
    }
  });

  it("does not qualify a batch behind the credential form and clears it when it falls to one", async () => {
    space.boards = [boardFixture()];
    credentialWait();
    space.recentOutcomes = [outcome()];
    const releaseSnapshot = space.holdCommand("digest_snapshot");
    away();
    const view = await openChat();
    view.container.id = "root";
    await waitFor(() => expect(element(view, '[data-wait-card="v1"]')).toBeTruthy());
    const dialog = openCredentialForm(view);
    expect(dialog.getAttribute("aria-modal")).toBe("true");
    await waitFor(() => expect(view.container.inert).toBe(true));
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();

    flush(() => releaseSnapshot());
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    expect(modalStackDepth()).toBe(1);

    // Drop the completed outcome while the form still covers the card: the
    // unshown batch falls below the first threshold and clears behind it.
    space.recentOutcomes = [];
    const attentionReads = () => space.asked.filter((name) => name === "attention_list").length;
    const readsBefore = attentionReads();
    space.handlers?.onSnapshot?.([], "2", true);
    await waitFor(() => expect(attentionReads()).toBeGreaterThan(readsBefore));
    await drain();
    await drain();
    await waitFor(() => expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull());

    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Bastion SSH key" })).toBeNull(),
    );
    await waitFor(() => expect(view.container.inert).toBe(false));
    await drain();
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
    expect(modalStackDepth()).toBe(0);
  });

  it("keeps the credential batch after the form closes and keeps its last wait", async () => {
    space.boards = [boardFixture()];
    credentialWait();
    space.recentOutcomes = [outcome()];
    const releaseSnapshot = space.holdCommand("digest_snapshot");
    away();
    const view = await openChat();
    view.container.id = "root";
    await waitFor(() => expect(element(view, '[data-wait-card="v1"]')).toBeTruthy());
    openCredentialForm(view);
    flush(() => releaseSnapshot());
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    expect(modalStackDepth()).toBe(1);

    // Close the form while the batch is still above the first threshold: the
    // uncovered card reports its batch shown.
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Bastion SSH key" })).toBeNull(),
    );
    await drain();
    flush();
    expect(modalStackDepth()).toBe(0);

    space.recentOutcomes = [];
    const attentionReads = () => space.asked.filter((name) => name === "attention_list").length;
    const readsBefore = attentionReads();
    space.handlers?.onSnapshot?.([], "2", true);
    await waitFor(() => expect(attentionReads()).toBeGreaterThan(readsBefore));
    await drain();
    await drain();
    await waitFor(() =>
      expect(element(view, "[data-digest-waiting]").textContent).toContain("1 waiting for you"),
    );
    expect(element(view, "[data-digest-waiting]").textContent).toContain("Credential needed");
  });

  it("does not qualify a batch behind the New Bot dialog and clears it when it falls to one", async () => {
    space.boards = [boardFixture()];
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    const releaseSnapshot = space.holdCommand("digest_snapshot");
    away();
    const view = await openChat();
    view.container.id = "root";
    flush(() => fireEvent.keyDown(document, { key: "n", metaKey: true, altKey: true }));
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "New Bot" }));
    expect(dialog.getAttribute("aria-modal")).toBe("true");
    expect(view.container.inert === true).toBe(false);
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();

    flush(() => releaseSnapshot());
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    expect(modalStackDepth()).toBe(1);

    space.questions = [space.questions[0]!];
    const attentionReads = () => space.asked.filter((name) => name === "attention_list").length;
    const readsBefore = attentionReads();
    space.handlers?.onSnapshot?.([], "2", true);
    await waitFor(() => expect(attentionReads()).toBeGreaterThan(readsBefore));
    await drain();
    await drain();
    await waitFor(() => expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull());

    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "New Bot" })).toBeNull());
    await drain();
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
    expect(modalStackDepth()).toBe(0);
  });

  it("keeps the New Bot batch after the dialog closes and keeps its last wait", async () => {
    space.boards = [boardFixture()];
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    const releaseSnapshot = space.holdCommand("digest_snapshot");
    away();
    const view = await openChat();
    view.container.id = "root";
    await openNewBotFromMenu(view);
    flush(() => releaseSnapshot());
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "New Bot" })).toBeNull());
    await drain();
    flush();
    expect(modalStackDepth()).toBe(0);

    space.questions = [space.questions[0]!];
    const attentionReads = () => space.asked.filter((name) => name === "attention_list").length;
    const readsBefore = attentionReads();
    space.handlers?.onSnapshot?.([], "2", true);
    await waitFor(() => expect(attentionReads()).toBeGreaterThan(readsBefore));
    await drain();
    await drain();
    await waitFor(() =>
      expect(element(view, "[data-digest-waiting]").textContent).toContain("1 waiting for you"),
    );
    expect(element(view, "[data-digest-waiting]").textContent).toContain("First question");
  });

  it("keeps a batch covered until the last stacked modal layer exits", async () => {
    space.boards = [boardFixture()];
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    const releaseSnapshot = space.holdCommand("digest_snapshot");
    away();
    const view = await openChat();
    view.container.id = "root";
    flush(() => fireEvent.keyDown(document, { key: "n", metaKey: true, altKey: true }));
    await waitFor(() => expect(screen.getByRole("dialog", { name: "New Bot" })).toBeTruthy());
    const nameInput = document.querySelector<HTMLInputElement>('[name="bot_name"]');
    if (!nameInput) throw new Error("no New Bot name field");
    flush(() => fireEvent.input(nameInput, { target: { value: "Draft" } }));
    flush(() =>
      fireEvent.click(
        within(screen.getByRole("dialog", { name: "New Bot" })).getByRole("button", {
          name: "Close New Bot",
        }),
      ),
    );
    const discard = await waitFor(() =>
      screen.getByRole("alertdialog", { name: "Discard new Bot?" }),
    );
    expect(modalStackDepth()).toBe(2);

    flush(() => releaseSnapshot());
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    expect(modalStackDepth()).toBe(2);

    // Close only the top layer: the New Bot form still covers the stream.
    const stay = within(discard).getAllByRole("button", { name: "Keep editing" }).at(-1);
    if (!stay) throw new Error("no Keep editing control in the discard confirmation");
    flush(() => fireEvent.click(stay));
    await waitFor(() =>
      expect(screen.queryByRole("alertdialog", { name: "Discard new Bot?" })).toBeNull(),
    );
    expect(modalStackDepth()).toBe(1);
    expect(screen.getByRole("dialog", { name: "New Bot" })).toBeTruthy();

    // Drop to one while the remaining layer still covers it; the top layer
    // exit must not have qualified the batch.
    space.questions = [space.questions[0]!];
    const attentionReads = () => space.asked.filter((name) => name === "attention_list").length;
    const readsBefore = attentionReads();
    space.handlers?.onSnapshot?.([], "2", true);
    await waitFor(() => expect(attentionReads()).toBeGreaterThan(readsBefore));
    await drain();
    await drain();
    await waitFor(() => expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull());

    const input = document.querySelector<HTMLInputElement>('[name="bot_name"]');
    if (!input) throw new Error("no New Bot name field");
    flush(() => fireEvent.input(input, { target: { value: "" } }));
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "New Bot" })).toBeNull());
    expect(modalStackDepth()).toBe(0);
    await drain();
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
  });

  it("does not qualify a batch that mounted behind the inbox and clears it when a wait is handled there", async () => {
    space.boards = [boardFixture()];
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    const releaseSnapshot = space.holdCommand("digest_snapshot");
    away();
    const view = await openChat();
    view.container.id = "root";
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();

    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    expect(view.container.inert).toBe(true);

    // The snapshot lands while the deck covers an inert root: the card may
    // mount behind it, but it is not reported shown.
    flush(() => releaseSnapshot());
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    expect(view.container.inert).toBe(true);
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: /Staging/ })));
    await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
    await waitFor(() => expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull());

    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(queryDeckDialog()).toBeNull());
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
  });

  it("confirms a still-valid batch after the inbox uncovers it", async () => {
    space.boards = [boardFixture()];
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    const releaseSnapshot = space.holdCommand("digest_snapshot");
    away();
    const view = await openChat();
    view.container.id = "root";
    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    flush(() => releaseSnapshot());
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(queryDeckDialog()).toBeNull());
    await waitFor(() => expect(view.container.inert).toBe(false));
    expect(element(view, "[data-digest-waiting]").textContent).toContain("2 waiting for you");

    // The uncovered batch was reported shown; when it falls to one actionable
    // wait it stays as the last item instead of first-opening or disappearing.
    space.questions = [space.questions[0]!];
    space.handlers?.onSnapshot?.([], "2", true);
    await waitFor(() =>
      expect(element(view, "[data-digest-waiting]").textContent).toContain("1 waiting for you"),
    );
    expect(element(view, "[data-digest-card]")).toBeTruthy();
  });

  it("does not insert a digest card when the first threshold is not met", async () => {
    space.boards = [boardFixture()];
    space.groups = [groupOf("g1", "Launch")];
    space.questions = [
      question("q-muted", "g1", "Muted question"),
      question("q-live", "h1", "Live question"),
    ];
    space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
    const releaseAttention = space.holdCommand("attention_list");
    away();
    const view = await openChat();
    await drain();
    // The cold-start away trigger waits for the first projection instead of
    // reading a snapshot with no members.
    expect(space.digestCalls).toBe(0);
    const seenCard: boolean[] = [];
    const observer = new MutationObserver((records) => {
      if (cardInserted(records)) seenCard.push(true);
    });
    observer.observe(document.body, { childList: true, subtree: true });
    try {
      flush(() => releaseAttention());
      await waitFor(() => expect(space.asked).toContain("attention_list"));
      await drain();
      await drain();
      // attention_list reports one unmuted wait with no outcomes (backlog 1):
      // the parked trigger is judged below threshold and never reads/mounts.
      expect(space.digestCalls).toBe(0);
      expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
      expect(seenCard).toEqual([]);
    } finally {
      observer.disconnect();
    }
  });

  it("keeps a shown batch when folded but does not qualify a replacement batch", async () => {
    space.boards = [boardFixture()];
    space.questions = [question("q1", "h1", "Which environment?")];
    space.recentOutcomes = [
      outcome({ task: "t-fail", title: "Deploy failed", state: "failed", seq: "11" }),
    ];
    away();
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    const card = () => element<HTMLElement>(view, "[data-digest-card]");
    expect(card().getAttribute("data-digest-fingerprint")).toBe("fake-2-t-fail");
    flush(() =>
      fireEvent.click(
        within(card()).getByRole("button", {
          name: "Collapse digest · While you were away",
        }),
      ),
    );

    // Same batch, folded: losing the wait leaves the retryable item, and the
    // already-shown batch stays.
    space.questions = [];
    space.handlers?.onSnapshot?.([], "2", true);
    await waitFor(() =>
      expect(
        within(card()).getByRole("button", {
          name: "Expand digest · While you were away · 1 to retry",
        }),
      ).toBeTruthy(),
    );

    // A replacement batch that arrives while still folded is not shown until
    // expanded; when only its retryable item remains it must clear.
    space.questions = [question("q1", "h1", "Which environment?")];
    space.recentOutcomes = [
      outcome({ task: "t-fail", title: "Deploy failed", state: "failed", seq: "11" }),
      outcome({ task: "t2", title: "Second task", seq: "12" }),
    ];
    space.handlers?.onSnapshot?.([], "3", true);
    await waitFor(() =>
      expect(card().getAttribute("data-digest-fingerprint")).toBe("fake-3-t-fail-t2"),
    );
    const foldedBody = document.getElementById(
      within(card())
        .getByRole("button", { name: "Expand digest · While you were away · 1 waiting for you" })
        .getAttribute("aria-controls") ?? "",
    );
    expect(foldedBody?.hidden).toBe(true);
    space.questions = [];
    space.recentOutcomes = [
      outcome({ task: "t-fail", title: "Deploy failed", state: "failed", seq: "11" }),
    ];
    space.handlers?.onSnapshot?.([], "4", true);
    await waitFor(() => expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull());
  });

  it("does not first-open the digest for a retryable left after handling in the phone inbox", async () => {
    space.boards = [boardFixture()];
    space.questions = [question("q1", "h1")];
    space.recentOutcomes = [
      outcome({ task: "t-fail", title: "Deploy failed", state: "failed", seq: "11" }),
    ];
    away();
    mobile();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    // No main Chat is open yet, so the card has never been shown.
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();

    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: /Staging/ })));
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy(), {
      timeout: 2_000,
    });
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(queryDeckDialog()).toBeNull());

    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(view.container.querySelector("form")).toBeTruthy());
    await drain();
    // The card was never shown before the backlog fell to one retryable item;
    // entering the Chat for the first time must not open it as "last item".
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
  });

  it("keeps the last retryable item after the card was really shown in the phone Chat", async () => {
    space.boards = [boardFixture()];
    space.questions = [question("q1", "h1")];
    space.recentOutcomes = [
      outcome({ task: "t-fail", title: "Deploy failed", state: "failed", seq: "11" }),
    ];
    away();
    mobile();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());

    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(view.container.querySelector("form")).toBeTruthy());
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    expect(element(view, '[data-digest-group="retryable"]').textContent).toContain("1 to retry");

    await goBack();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: /Staging/ })));
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy(), {
      timeout: 2_000,
    });
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(queryDeckDialog()).toBeNull());

    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(view.container.querySelector("form")).toBeTruthy());
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    expect(view.baseElement.querySelector("[data-digest-waiting]")).toBeNull();
    expect(element(view, '[data-digest-group="retryable"]').textContent).toContain("1 to retry");
    expect(framesNamed("digest_ack")).toHaveLength(0);
  });

  it("never opens the digest for muted waits even when the snapshot counts them", async () => {
    space.boards = [boardFixture()];
    space.questions = [question("q1", "h1")];
    space.recentOutcomes = [outcome()];
    space.storedNotificationMutes = [{ scope: { kind: "space" }, muted: true }];
    away();
    const seenCard: boolean[] = [];
    const observer = new MutationObserver((records) => {
      if (cardInserted(records)) seenCard.push(true);
    });
    observer.observe(document.body, { childList: true, subtree: true });
    try {
      const view = await openChat();
      await waitFor(() => expect(space.asked).toContain("attention_list"));
      await drain();
      expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();

      const textarea = element<HTMLTextAreaElement>(view, "textarea");
      flush(() => fireEvent.input(textarea, { target: { value: "show me progress" } }));
      const form = textarea.closest("form");
      if (!form) throw new Error("missing composer form");
      flush(() => fireEvent.submit(form));
      await waitFor(() => expect(space.asked).toContain("digest_snapshot"));
      await drain();
      expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
      expect(seenCard).toEqual([]);
    } finally {
      observer.disconnect();
    }
  });

  it("closes the deck without acknowledging when the reader closes it", async () => {
    space.questions = [question("q1", "h1")];
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(queryDeckDialog()).toBeNull());
    expect(framesNamed("digest_ack")).toHaveLength(0);
  });

  it("opens the deck with Cmd/Ctrl+J even while typing in the composer", async () => {
    space.questions = [question("q1", "h1")];
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    const composer = view.container.querySelector<HTMLTextAreaElement>("textarea")!;
    composer.focus();
    flush(() => fireEvent.keyDown(composer, { key: "j", metaKey: true }));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    expect(document.activeElement).not.toBe(composer);
  });

  it("keeps a confirmed cleared round when an older attention count lands late", async () => {
    space.boards = [boardFixture()];
    space.groups = [groupOf("g1", "Launch")];
    space.questions = [question("g-only", "g1", "Group question")];
    space.recentOutcomes = [
      outcome({ task: "t1", title: "Done one", seq: "10" }),
      outcome({ task: "t2", title: "Done two", seq: "11" }),
    ];
    away();
    const view = await openChat();
    const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
    await waitFor(() => expect(waiting().textContent).toContain("Group question"));
    flush(() => fireEvent.click(waiting()));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="g-only"]')).toBeTruthy());

    // An unrelated event starts a calibration. The Space evaluates the older
    // count of one before the mute, and the answer is held before delivery.
    const attentionBefore = space.asked.filter((name) => name === "attention_list").length;
    const releaseAttention = space.holdCommandResult("attention_list");
    emitSummonDismissed();
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "attention_list").length).toBe(
        attentionBefore + 1,
      ),
    );

    // The user mutes the Group; the effective count drops to zero and the open
    // deck shows the cleared receipt.
    space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
    emitMute({ kind: "group", group: "g1" }, true);
    await waitFor(() =>
      expect(
        document.querySelector("[data-triage-finish]")?.getAttribute("data-triage-finish-state"),
      ).toBe("cleared"),
    );
    expect(document.querySelector("[data-triage-finish-title]")?.textContent).toBe("All done");
    expect(document.querySelector("[data-triage-finish-mark]")).toBeTruthy();
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull(),
    );

    // Releasing the older count of one drops it and asks for a fresh read,
    // which confirms zero; the cleared receipt and check stay put.
    releaseAttention();
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "attention_list").length).toBe(
        attentionBefore + 2,
      ),
    );
    await drain();
    await drain();
    expect(
      document.querySelector("[data-triage-finish]")?.getAttribute("data-triage-finish-state"),
    ).toBe("cleared");
    expect(document.querySelector("[data-triage-finish-title]")?.textContent).toBe("All done");
    expect(document.querySelector("[data-triage-finish-mark]")).toBeTruthy();
    expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull();
    expect(view.baseElement.querySelector("[data-digest-waiting]")).toBeNull();
    expect(space.asked.filter((name) => name === "attention_list").length).toBe(
      attentionBefore + 2,
    );
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(queryDeckDialog()).toBeNull());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(view.container.querySelector("textarea")).toBeTruthy());
    await waitFor(() => expect(space.asked).toContain("attention_list"));
    expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull();
  });

  it("keeps the deck suspended behind the return bar while a full conversation is open", async () => {
    history.replaceState(null, "");
    mobile();
    space.questions = [question("q1", "h1")];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());

    flush(() => fireEvent.click(element(view, "[data-triage-full-top]")));
    await waitFor(() => expect(returnBar(view)).toBeTruthy());
    expect(queryDeckDialog()).toBeNull();
    expect(returnBar(view)?.textContent).toContain("Back to triage (1 left)");
    expect(history.state?.nehaBoardInbox).not.toBe(true);

    flush(() => fireEvent.click(within(returnBar(view)!).getByRole("button")));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(returnBar(view)).toBeNull());
    expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy();

    // The phone's system Back from the full conversation resumes the same card.
    flush(() => fireEvent.click(element(view, "[data-triage-full-top]")));
    await waitFor(() => expect(returnBar(view)).toBeTruthy());
    history.back();
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy();
  });

  for (const count of [1, 2]) {
    it(`keeps the return bar neutral and restores the original card after a recovery snapshot (${count} question${count > 1 ? "s" : ""})`, async () => {
      history.replaceState(null, "");
      mobile();
      space.questions = Array.from({ length: count }, (_, index) =>
        question(`q${index + 1}`, "h1", `Question ${index + 1}`),
      );
      const view = renderApp();
      await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
      await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
      flush(() => fireEvent.click(inbox(view)));
      await waitFor(() => expect(deckDialog()).toBeTruthy());
      await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
      expect(deckDialog().textContent).toContain(`1 / ${count}`);

      flush(() => fireEvent.click(element(view, "[data-triage-full-top]")));
      await waitFor(() => expect(returnBar(view)).toBeTruthy());
      expect(returnBar(view)?.textContent).toContain(`Back to triage (${count} left)`);

      // A recovery snapshot invalidates the mute table; while the new table
      // is held, the question is temporarily unconfirmed rather than handled.
      const releaseMutes = space.holdCommand("notification_list");
      space.handlers?.onSnapshot?.([], "32", true);
      await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
      await drain();
      await drain();
      expect(returnBar(view)?.textContent).toContain(`Back to triage (${count} left)`);
      expect(returnBar(view)?.textContent).not.toContain("Handled");
      expect(document.body.textContent).not.toContain("Handled on another device");

      // Confirming the table restores the selected question in place.
      releaseMutes();
      await waitFor(() =>
        expect(space.asked.filter((name) => name === "notification_list").length).toBeGreaterThan(
          1,
        ),
      );
      await drain();
      await drain();
      expect(returnBar(view)?.textContent).toContain(`Back to triage (${count} left)`);
      expect(returnBar(view)?.textContent).not.toContain("Handled");
      flush(() => fireEvent.click(within(returnBar(view)!).getByRole("button")));
      await waitFor(() => expect(deckDialog()).toBeTruthy());
      await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
      expect(deckDialog().textContent).toContain(`1 / ${count}`);
      expect(document.querySelector("[data-triage-finish]")).toBeNull();
      flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
      await waitFor(() => expect(queryDeckDialog()).toBeNull());
    });
  }

  it("restores the original card after returning before the held mute table answers", async () => {
    history.replaceState(null, "");
    mobile();
    space.questions = [question("q1", "h1", "Question 1")];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-triage-full-top]")));
    await waitFor(() => expect(returnBar(view)).toBeTruthy());

    const releaseMutes = space.holdCommand("notification_list");
    space.handlers?.onSnapshot?.([], "33", true);
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    await drain();
    await drain();
    expect(returnBar(view)?.textContent).toContain("Back to triage (1 left)");

    // Returning before the table answers shows the neutral finish card, not
    // an empty handled round, and the question returns in place afterwards.
    flush(() => fireEvent.click(within(returnBar(view)!).getByRole("button")));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() =>
      expect(
        document.querySelector("[data-triage-finish]")?.getAttribute("data-triage-finish-state"),
      ).toBe("preview"),
    );
    expect(document.querySelector("[data-triage-finish-title]")?.textContent).toBe(
      "Waiting and progress",
    );
    expect(document.body.textContent).not.toContain("Handled on another device");
    expect(deckDialog().textContent).not.toContain("+1");

    releaseMutes();
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    expect(deckDialog().textContent).toContain("1 / 1");
    expect(document.querySelector("[data-triage-finish]")).toBeNull();
  });

  it("opens the Bot's Chat and claims the screen on Take control, then returns to the wrap-up", async () => {
    history.replaceState(null, "");
    mobile();
    space.chats.push({ id: "h2", owner: "u1", bot: "b2" } as unknown as Chat);
    space.otherBot.computer = "p5";
    space.statuses.h2 = "waiting";
    space.activeRuns.h2 = "r2";
    space.runs.r2 = { status: "waiting" };
    space.waiting.r2 = {
      reason: "control_request",
      text: "Sign in to the bank.",
      answer: null,
      request: "q2",
    };
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(document.querySelector('[data-triage-card="q2"]')).toBeTruthy());
    const take = within(deckDialog()).getByRole<HTMLButtonElement>("button", {
      name: "Take control",
    });
    await waitFor(() => expect(take.disabled).toBe(false));
    flush(() => fireEvent.click(take));
    await waitFor(() =>
      expect(space.takeovers).toEqual([{ run: "r2", request: "q2", take_control: true }]),
    );
    await waitFor(() => expect(screens.claims).toEqual(["b2"]));
    await waitFor(() => expect(returnBar(view)).toBeTruthy());
    await waitFor(() => expect(returnBar(view)?.textContent).toContain("Handled · View wrap-up"));
    expect(queryDeckDialog()).toBeNull();
    expect(history.state?.nehaBoardInbox).not.toBe(true);

    flush(() => fireEvent.click(within(returnBar(view)!).getByRole("button")));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    expect(document.querySelector("[data-triage-finish]")).toBeTruthy();
    expect(history.state?.nehaBoardInbox).toBe(true);
  });

  it("keeps the deck open with an inline error when Take control is stale", async () => {
    space.chats.push({ id: "h2", owner: "u1", bot: "b2" } as unknown as Chat);
    space.otherBot.computer = "p5";
    space.statuses.h2 = "waiting";
    space.activeRuns.h2 = "r2";
    space.runs.r2 = { status: "waiting" };
    space.waiting.r2 = {
      reason: "control_request",
      text: "Sign in to the bank.",
      answer: null,
      request: "q2",
    };
    space.controlRequestReply = { status: "stale_request", run_status: "running", waiting: null };
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(document.querySelector('[data-triage-card="q2"]')).toBeTruthy());
    const take = within(deckDialog()).getByRole<HTMLButtonElement>("button", {
      name: "Take control",
    });
    await waitFor(() => expect(take.disabled).toBe(false));
    flush(() => fireEvent.click(take));
    await waitFor(() =>
      expect(within(deckDialog()).getByRole("alert").textContent).toContain(
        "This request changed; reload the Chat and answer it there.",
      ),
    );
    expect(deckDialog()).toBeTruthy();
    expect(screens.opened).toEqual([]);
    expect(screens.claims).toEqual([]);
  });

  it("withdraws the acceptance when the Bot's Chat cannot open", async () => {
    space.chats.push({ id: "h2", owner: "u1", bot: "b2" } as unknown as Chat);
    space.otherBot.computer = "p5";
    space.statuses.h2 = "waiting";
    space.activeRuns.h2 = "r2";
    space.runs.r2 = { status: "waiting" };
    space.waiting.r2 = {
      reason: "control_request",
      text: "Sign in to the bank.",
      answer: null,
      request: "q2",
    };
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(document.querySelector('[data-triage-card="q2"]')).toBeTruthy());
    space.chatDelay = async () => {
      throw new Error("offline");
    };
    const take = within(deckDialog()).getByRole<HTMLButtonElement>("button", {
      name: "Take control",
    });
    await waitFor(() => expect(take.disabled).toBe(false));
    flush(() => fireEvent.click(take));
    await waitFor(() =>
      expect(space.takeovers).toEqual([
        { run: "r2", request: "q2", take_control: true },
        { run: "r2", request: "q2", take_control: false },
      ]),
    );
    await waitFor(() =>
      expect(within(deckDialog()).getByRole("alert").textContent).toContain(
        "Take control is unavailable here. Use a remote client that can control this Computer.",
      ),
    );
    expect(deckDialog()).toBeTruthy();
    expect(screens.opened).toEqual([]);
    expect(screens.claims).toEqual([]);
  });

  it("lists Computer updates on the finish card and opens the computer detail", async () => {
    space.waitingRequestsOverride = 0;
    space.computerUpdateNotices = [
      {
        computer_id: space.computer.id,
        name: "Workstation",
        status: "update_required",
        target_version: "2099.12.99",
        target_build_id: "build-secret-1",
        missing_capabilities: ["computer_mcp"],
        update_capability: { kind: "manual_only", reason: "legacy_daemon" },
      },
      {
        computer_id: space.otherComputer.id,
        name: "Laptop",
        status: "update_available",
        target_version: "2099.12.99",
        target_build_id: "build-secret-2",
        missing_capabilities: ["computer_mcp"],
      },
    ];
    const view = await openChat();
    view.container.id = "root";
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    expect(view.container.inert).toBe(true);
    const sheet = deckDialog();
    const required = sheet.querySelector<HTMLElement>('[data-computer-update="p1"]');
    const available = sheet.querySelector<HTMLElement>('[data-computer-update="p9"]');
    expect(required?.textContent).toContain("Needs update");
    expect(available?.textContent).toContain("Update available");
    expect(sheet.textContent).not.toContain("build-secret-2");
    const open = sheet.querySelector<HTMLButtonElement>('[data-open-computer="p1"]');
    if (!open) throw new Error("no Open computer action");
    flush(() => fireEvent.click(open));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-computer="p1"]')).toBeTruthy(),
    );
    expect(queryDeckDialog()).toBeNull();
    await waitFor(() => expect(returnBar(view)).toBeTruthy());
    flush(() => fireEvent.click(within(returnBar(view)!).getByRole("button")));
    await waitFor(() => expect(queryDeckDialog()).toBeTruthy());
    expect(document.querySelector("[data-triage-finish]")).toBeTruthy();
    expect(returnBar(view)).toBeNull();
    expect(screen.queryByRole("dialog", { name: "Settings" })).toBeNull();
    expect(view.baseElement.querySelector('[data-computer="p1"]')).toBeNull();
    expect(view.container.inert).toBe(true);
    expect(deckDialog().closest("[inert]")).toBeNull();
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(queryDeckDialog()).toBeNull());
    expect(view.container.inert).toBe(false);
  });

  it("resumes the phone deck from the return bar after opening a Computer setting", async () => {
    history.replaceState(null, "");
    mobile();
    space.waitingRequestsOverride = 0;
    space.computerUpdateNotices = [
      {
        computer_id: space.computer.id,
        name: "Workstation",
        status: "update_required",
        target_version: "2099.12.99",
        target_build_id: "build-secret-1",
        missing_capabilities: ["computer_mcp"],
        update_capability: { kind: "manual_only", reason: "legacy_daemon" },
      },
    ];
    const view = renderApp();
    view.container.id = "root";
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    const open = document.querySelector<HTMLButtonElement>('[data-open-computer="p1"]');
    if (!open) throw new Error("no Open computer action");
    flush(() => fireEvent.click(open));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-computer="p1"]')).toBeTruthy(),
    );
    await waitFor(() => expect(returnBar(view)).toBeTruthy());
    flush(() => fireEvent.click(within(returnBar(view)!).getByRole("button")));
    await waitFor(() => expect(queryDeckDialog()).toBeTruthy());
    expect(document.querySelector("[data-triage-finish]")).toBeTruthy();
    expect(screen.queryByRole("dialog", { name: "Settings" })).toBeNull();
    expect(view.baseElement.querySelector('[data-computer="p1"]')).toBeNull();
    expect(returnBar(view)).toBeNull();
    expect(view.container.inert).toBe(true);
    expect(deckDialog().closest("[inert]")).toBeNull();
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(queryDeckDialog()).toBeNull());
    await waitFor(() => expect(view.container.inert).toBe(false));
  });

  it("keeps Settings open and history clean when Back closes a Computer subpage while suspended", async () => {
    history.replaceState(null, "");
    mobile();
    space.waitingRequestsOverride = 0;
    space.computerUpdateNotices = [
      {
        computer_id: space.computer.id,
        name: "Workstation",
        status: "update_required",
        target_version: "2099.12.99",
        target_build_id: "build-secret-1",
        missing_capabilities: ["computer_mcp"],
        update_capability: { kind: "manual_only", reason: "legacy_daemon" },
      },
    ];
    const view = renderApp();
    view.container.id = "root";
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    const open = document.querySelector<HTMLButtonElement>('[data-open-computer="p1"]');
    if (!open) throw new Error("no Open computer action");
    flush(() => fireEvent.click(open));
    await waitFor(() =>
      expect(view.baseElement.querySelector('div[data-computer="p1"]')).toBeTruthy(),
    );
    await waitFor(() => expect(returnBar(view)).toBeTruthy());
    expect(history.state?.nehaSettingsSubpage?.depth).toBe(1);

    history.back();
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-focus-owner='settings-title']")).toBeTruthy(),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('div[data-computer="p1"]')).toBeNull(),
    );
    expect(queryDeckDialog()).toBeNull();
    expect(returnBar(view)).toBeTruthy();
    expect(history.state?.nehaBoardInbox).not.toBe(true);
    expect(history.state?.settings).toBe(true);

    // The return bar still brings the deck back from the Settings list.
    flush(() => fireEvent.click(within(returnBar(view)!).getByRole("button")));
    await waitFor(() => expect(queryDeckDialog()).toBeTruthy());
    expect(view.baseElement.querySelector("[data-focus-owner='settings-title']")).toBeNull();
    expect(returnBar(view)).toBeNull();
    expect(view.container.inert).toBe(true);
  });

  it("returns from a suspended full conversation with Search open in one return-bar click", async () => {
    history.replaceState(null, "");
    mobile();
    space.questions = [question("q1", "h1")];
    const view = renderApp();
    view.container.id = "root";
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-triage-full-top]")));
    await waitFor(() => expect(returnBar(view)).toBeTruthy());
    expect(queryDeckDialog()).toBeNull();
    expect(history.state?.nehaBoardInbox).not.toBe(true);

    const searchButton = view.getAllByRole("button", { name: /Search/i })[0]!;
    flush(() => fireEvent.click(searchButton));
    await waitFor(() => expect(screen.getByRole("dialog", { name: "Search" })).toBeTruthy());
    expect(history.state?.search).toBe(true);

    flush(() => fireEvent.click(within(returnBar(view)!).getByRole("button")));
    await waitFor(() => expect(queryDeckDialog()).toBeTruthy(), { timeout: 2_000 });
    await waitFor(() => expect(returnBar(view)).toBeNull());
    expect(screen.queryByRole("dialog", { name: "Search" })).toBeNull();
    expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy();

    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(queryDeckDialog()).toBeNull());
    expect(screen.queryByRole("dialog", { name: "Search" })).toBeNull();
    expect(view.baseElement.querySelector("[data-focus-owner='settings-title']")).toBeNull();
    expect(history.state?.search).not.toBe(true);
    expect(history.state?.settings).not.toBe(true);
    expect(returnBar(view)).toBeNull();
    expect(view.baseElement.querySelector("[data-triage-return]")).toBeNull();
  });

  it("previews a completed Page over the finish card without losing the deck state", async () => {
    space.boards = [boardFixture()];
    space.pages = [pageFixture()];
    space.waitingRequestsOverride = 1;
    space.recentOutcomes = [
      outcome({ pages: [{ id: "pg1", title: "Launch Report" }] }),
      outcome({ task: "t2", title: "Second task", seq: "11" }),
    ];
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    const page = document.querySelector<HTMLButtonElement>('[data-outcome-page="pg1"]');
    if (!page) throw new Error("outcome page button missing");
    flush(() => fireEvent.click(page));
    await waitFor(() => expect(screen.getByRole("dialog", { name: "Launch Report" })).toBeTruthy());
    expect(framesNamed("digest_ack")).toHaveLength(0);
    expect(document.querySelector("[data-triage-finish]")).toBeTruthy();
    flush(() => fireEvent.keyDown(document.body, { key: "Escape" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Launch Report" })).toBeNull());
    expect(document.querySelector("[data-triage-finish]")).toBeTruthy();
    expect(queryDeckDialog()).toBeTruthy();
  });
  it("opens a completed Task from the digest outcome row without acknowledging", async () => {
    space.boards = [boardFixture()];
    space.tasks = [taskFixture("t1"), taskFixture("t2")];
    space.recentOutcomes = [
      outcome({ task: "t1", title: "Prepare launch", seq: "10" }),
      outcome({ task: "t2", title: "Second task", seq: "11" }),
    ];
    away();
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    expect(view.baseElement.querySelector("[data-chat-stream] [data-digest-card]")).toBeTruthy();
    const rows = view.baseElement.querySelectorAll<HTMLButtonElement>("[data-digest-outcome]");
    expect(rows).toHaveLength(2);
    expect(rows[0]?.textContent).toContain("Prepare launch");
    flush(() => fireEvent.click(rows[0]!));
    await waitFor(() => expect(document.querySelector('[data-task="t1"]')).toBeTruthy());
    expect(framesNamed("digest_ack")).toHaveLength(0);
  });
  it("resumes a suspended deck from Cmd/Ctrl+J while the full conversation is open", async () => {
    history.replaceState(null, "");
    mobile();
    space.questions = [question("q1", "h1")];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-triage-full-top]")));
    await waitFor(() => expect(returnBar(view)).toBeTruthy());
    expect(queryDeckDialog()).toBeNull();
    flush(() => fireEvent.keyDown(document.body, { key: "j", metaKey: true }));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    expect(returnBar(view)).toBeNull();
  });

  it("restores the suspended deck when the desktop browser goes Back", async () => {
    history.replaceState(null, "", "/");
    space.questions = [question("q1", "h1")];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-triage-full-desktop]")));
    await waitFor(() => expect(returnBar(view)).toBeTruthy());
    history.back();
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    expect(returnBar(view)).toBeNull();
  });

  it("folds without acknowledging and dismisses with the shown watermark", async () => {
    space.boards = [boardFixture()];
    space.questions = [question("q1", "h1")];
    space.recentOutcomes = [outcome()];
    space.digestSnapshot = {
      summary: "One task finished while you were away.",
      summary_source: "model",
      fingerprint: "fp-fold",
    };
    away();
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    flush(() =>
      fireEvent.click(
        within(element(view, "[data-digest-card]")).getByRole("button", {
          name: "Collapse digest · While you were away",
        }),
      ),
    );
    expect(framesNamed("digest_ack")).toHaveLength(0);
    flush(() =>
      fireEvent.click(
        within(element(view, "[data-digest-card]")).getByRole("button", {
          name: "Dismiss digest · Mark seen",
        }),
      ),
    );
    await waitFor(() => expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull());
    expect(framesNamed("digest_ack")).toHaveLength(1);
    expect(framesNamed("digest_ack")[0]?.args).toEqual({ up_to_seq: "10" });
  });

  it("recovers the card and deck after a resumed first snapshot while the opening mute read is held", async () => {
    localStorage.setItem(CURSOR_KEY, "146");
    space.boards = [boardFixture()];
    space.groups = [groupOf("g1", "Launch")];
    space.questions = [
      question("a-muted", "g1", "Muted question"),
      question("z-live", "h1", "Live question"),
    ];
    space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
    space.recentOutcomes = [outcome()];
    space.deferSubscribeSnapshot = true;
    const releaseFirstMutes = space.holdCommand("notification_list");
    away();
    const view = await openChat();
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    expect(space.asked).not.toContain("notification_list");

    // The saved-cursor first frame arrives after subscribe resolved, while the
    // opening mute read is still in flight.
    space.handlers?.onSnapshot?.([], "150", true);
    const card = () => element<HTMLElement>(view, "[data-digest-card]");
    const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
    await waitFor(() => expect(waiting().textContent).toContain("Live question"));
    expect(waiting().textContent).toContain("1 waiting for you");
    expect(waiting().textContent).not.toContain("Muted question");
    flush(() =>
      fireEvent.click(
        within(card()).getByRole("button", { name: "Collapse digest · While you were away" }),
      ),
    );
    expect(
      within(card()).getByRole("button", {
        name: "Expand digest · While you were away · 1 waiting for you",
      }),
    ).toBeTruthy();
    flush(() =>
      fireEvent.click(
        within(card()).getByRole("button", {
          name: "Expand digest · While you were away · 1 waiting for you",
        }),
      ),
    );
    flush(() => fireEvent.click(waiting()));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy());
    expect(document.querySelector('[data-triage-card="a-muted"]')).toBeNull();
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(queryDeckDialog()).toBeNull());

    // Releasing the stale opening read does not undo the new generation.
    releaseFirstMutes();
    await drain();
    await drain();
    expect(waiting().textContent).toContain("Live question");
    expect(waiting().textContent).not.toContain("Muted question");
  });

  it("merges a resumed page's historical unmute with the newer mute table", async () => {
    localStorage.setItem(CURSOR_KEY, "146");
    space.boards = [boardFixture()];
    space.groups = [groupOf("g1", "Launch")];
    space.questions = [
      question("a-muted", "g1", "Muted question"),
      question("z-live", "h1", "Live question"),
    ];
    space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
    space.recentOutcomes = [outcome()];
    space.deferSubscribeSnapshot = true;
    const releaseOld = space.holdCommand("notification_list");
    away();
    const view = await openChat();
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    const releaseNew = space.holdCommand("notification_list");

    // Resume page 150 replays the historical unmute of g1; the newer mute
    // frame 151 has not been delivered yet, and the table already says muted.
    space.handlers?.onSnapshot?.(
      [muteEvent("150", { kind: "group", group: "g1" }, false)],
      "150",
      true,
    );
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    await drain();
    await drain();
    releaseOld();
    await drain();
    await drain();
    releaseNew();

    const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
    await waitFor(() => expect(waiting().textContent).toContain("Live question"));
    expect(waiting().textContent).toContain("1 waiting for you");
    expect(waiting().textContent).not.toContain("Muted question");
    const card = () => element<HTMLElement>(view, "[data-digest-card]");
    flush(() =>
      fireEvent.click(
        within(card()).getByRole("button", { name: "Collapse digest · While you were away" }),
      ),
    );
    expect(
      within(card()).getByRole("button", {
        name: "Expand digest · While you were away · 1 waiting for you",
      }),
    ).toBeTruthy();
    flush(() =>
      fireEvent.click(
        within(card()).getByRole("button", {
          name: "Expand digest · While you were away · 1 waiting for you",
        }),
      ),
    );
    expect(
      element(view, "[data-attention-inbox]").querySelector("[data-attention-count]")?.textContent,
    ).toBe("1");

    // Opening and re-entering the deck shows only the live request at 1 / 1.
    for (let pass = 0; pass < 2; pass += 1) {
      flush(() =>
        fireEvent.click(pass === 0 ? waiting() : element(view, "[data-attention-inbox]")),
      );
      await waitFor(() => expect(deckDialog()).toBeTruthy());
      await waitFor(() =>
        expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy(),
      );
      expect(document.querySelector('[data-triage-card="a-muted"]')).toBeNull();
      expect(deckDialog().textContent).toContain("1 / 1");
      flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
      await waitFor(() => expect(queryDeckDialog()).toBeNull());
    }
  });

  for (const resumed of [true, false]) {
    for (const refuseWrite of [true, false]) {
      it(`keeps an explicitly muted Group hidden after a concurrent ${resumed ? "resumed" : "gap"} reconnect and ${refuseWrite ? "refused" : "accepted"} write`, async () => {
        space.boards = [boardFixture()];
        space.groups = [groupOf("g1", "Launch")];
        space.questions = [question("z-live", "h1", "Live question")];
        space.recentOutcomes = [outcome()];
        away();
        const view = await openChat();
        const card = () => element<HTMLElement>(view, "[data-digest-card]");
        const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
        await waitFor(() => expect(waiting().textContent).toContain("Live question"));
        await drain();

        // Another device mutes the Group and adds its question; the reconnect
        // table read overlaps a local mute write from the Group menu.
        space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
        space.questions = [
          question("a-muted", "g1", "Muted question"),
          question("z-live", "h1", "Live question"),
        ];
        const releaseMutes = space.holdCommand("notification_list");
        const releaseWrite = space.holdCommand("notification_mute");
        if (refuseWrite) space.refuse.notification_mute = new Error("notification_mute timed out");
        const attentionBefore = space.asked.filter((name) => name === "attention_list").length;
        space.handlers?.onSnapshot?.([], "22", resumed);
        await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
        await waitFor(() =>
          expect(space.asked.filter((name) => name === "attention_list").length).toBeGreaterThan(
            attentionBefore,
          ),
        );
        await drain();
        await drain();
        expect(waiting().textContent).toContain("1 waiting for you");
        expect(waiting().textContent).not.toContain("Live question");
        expect(waiting().textContent).not.toContain("Muted question");

        await muteLaunchGroup(view);
        await waitFor(() => expect(space.holds.notification_mute?.length ?? 0).toBe(0));
        releaseMutes();
        await drain();
        await drain();
        releaseWrite();
        await waitFor(() => expect(space.asked).toContain("notification_mute"));
        await drain();
        await drain();
        await drain();

        await waitFor(() => expect(waiting().textContent).toContain("Live question"));
        expect(waiting().textContent).toContain("1 waiting for you");
        expect(waiting().textContent).not.toContain("Muted question");
        flush(() =>
          fireEvent.click(
            within(card()).getByRole("button", { name: "Collapse digest · While you were away" }),
          ),
        );
        expect(
          within(card()).getByRole("button", {
            name: "Expand digest · While you were away · 1 waiting for you",
          }),
        ).toBeTruthy();
        flush(() =>
          fireEvent.click(
            within(card()).getByRole("button", {
              name: "Expand digest · While you were away · 1 waiting for you",
            }),
          ),
        );
        for (let pass = 0; pass < 2; pass += 1) {
          flush(() => fireEvent.click(waiting()));
          await waitFor(() => expect(deckDialog()).toBeTruthy());
          await waitFor(() =>
            expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy(),
          );
          expect(document.querySelector('[data-triage-card="a-muted"]')).toBeNull();
          const finish = document.querySelector("[data-triage-finish]");
          if (finish !== null) {
            expect(finish.getAttribute("data-triage-finish-state")).toBe("preview");
            expect(finish.textContent).not.toContain("All done");
          }
          flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
          await waitFor(() => expect(queryDeckDialog()).toBeNull());
        }
      });
    }
  }

  for (const scopeCase of [
    {
      name: "Group",
      scope: { kind: "group", group: "g1" } as const,
      chatId: "g1",
      withGroup: true,
    },
    {
      name: "Bot",
      scope: { kind: "bot", bot: "b1" } as const,
      chatId: "h1",
      withGroup: false,
    },
    {
      name: "Space",
      scope: { kind: "space" } as const,
      chatId: "h1",
      withGroup: false,
    },
  ]) {
    it(`counts a fresh explicit total without claiming cleared after a ${scopeCase.name} mute is lifted while the table read fails`, async () => {
      space.boards = [boardFixture()];
      if (scopeCase.withGroup) space.groups = [groupOf("g1", "Launch")];
      space.questions = [question("q-picked", scopeCase.chatId, "Live question")];
      space.recentOutcomes = [
        outcome({ task: "t1", title: "First done", seq: "10" }),
        outcome({ task: "t2", title: "Second done", seq: "11" }),
      ];
      space.storedNotificationMutes = [{ scope: scopeCase.scope, muted: true }];
      away();
      const view = await openChat();
      const card = () => element<HTMLElement>(view, "[data-digest-card]");
      await waitFor(() => expect(card()).toBeTruthy());
      await waitFor(() => expect(space.asked).toContain("notification_list"));
      await drain();
      await drain();
      // The old table's mute hid the wait: done-only card, no count entry.
      expect(view.baseElement.querySelector("[data-digest-waiting]")).toBeNull();
      expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull();

      // Another device lifts the mute with no event; the reconnect carries a
      // fresh explicit total while the mute table read is refused.
      space.storedNotificationMutes = [];
      space.refuse.notification_list = new Error("notification_list unavailable");
      space.handlers?.onSnapshot?.([], "22", true);
      const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
      await waitFor(() => expect(waiting().textContent).toContain("1 waiting for you"));
      expect(waiting().textContent).not.toContain("Live question");
      const inbox = await waitFor(() => element<HTMLElement>(view, "[data-attention-inbox]"));
      expect(inbox.querySelector("[data-attention-count]")?.textContent).toBe("1");

      for (let pass = 0; pass < 2; pass += 1) {
        flush(() => fireEvent.click(pass === 0 ? waiting() : inbox));
        await waitFor(() => expect(deckDialog()).toBeTruthy());
        await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
        expect(document.querySelector('[data-triage-card="q-picked"]')).toBeNull();
        expect(
          document.querySelector("[data-triage-finish]")?.getAttribute("data-triage-finish-state"),
        ).toBe("preview");
        expect(document.querySelector("[data-triage-finish-title]")?.textContent).toBe(
          "Waiting and progress",
        );
        expect(document.querySelector("[data-triage-finish]")?.textContent).not.toContain(
          "All done",
        );
        flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
        await waitFor(() => expect(queryDeckDialog()).toBeNull());
      }

      // A valid empty table confirms the unmute and the real item returns.
      delete space.refuse.notification_list;
      space.handlers?.onSnapshot?.([], "23", true);
      await waitFor(() => expect(waiting().textContent).toContain("Live question"));
      expect(waiting().textContent).toContain("1 waiting for you");
      expect(
        element(view, "[data-attention-inbox]").querySelector("[data-attention-count]")
          ?.textContent,
      ).toBe("1");
      flush(() => fireEvent.click(waiting()));
      await waitFor(() => expect(deckDialog()).toBeTruthy());
      await waitFor(() =>
        expect(document.querySelector('[data-triage-card="q-picked"]')).toBeTruthy(),
      );
      flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
      await waitFor(() => expect(queryDeckDialog()).toBeNull());
    });
  }

  it("keeps the neutral deck and count when no old mute existed and the table read fails", async () => {
    space.boards = [boardFixture()];
    space.questions = [question("q-picked", "h1", "Live question")];
    space.recentOutcomes = [
      outcome({ task: "t1", title: "First done", seq: "10" }),
      outcome({ task: "t2", title: "Second done", seq: "11" }),
    ];
    away();
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    await waitFor(() => expect(space.asked).toContain("notification_list"));
    space.refuse.notification_list = new Error("notification_list unavailable");
    space.handlers?.onSnapshot?.([], "22", true);
    const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
    await waitFor(() => expect(waiting().textContent).toContain("1 waiting for you"));
    expect(waiting().textContent).not.toContain("Live question");
    expect(
      element(view, "[data-attention-inbox]").querySelector("[data-attention-count]")?.textContent,
    ).toBe("1");
    flush(() => fireEvent.click(waiting()));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    expect(
      document.querySelector("[data-triage-finish]")?.getAttribute("data-triage-finish-state"),
    ).toBe("preview");
    expect(document.querySelector("[data-triage-finish-title]")?.textContent).toBe(
      "Waiting and progress",
    );
    expect(document.querySelector('[data-triage-card="q-picked"]')).toBeNull();
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(queryDeckDialog()).toBeNull());

    delete space.refuse.notification_list;
    space.handlers?.onSnapshot?.([], "23", true);
    await waitFor(() => expect(waiting().textContent).toContain("Live question"));
  });

  for (const doneCount of [1, 2]) {
    it(`keeps a Group mute write neutral while pending or refused and clears after acceptance (${doneCount} done)`, async () => {
      space.boards = [boardFixture()];
      space.groups = [groupOf("g1", "Launch")];
      space.questions = [question("g-only", "g1", "Group question")];
      space.recentOutcomes = Array.from({ length: doneCount }, (_, index) =>
        outcome({ task: `t${index + 1}`, title: `Done ${index + 1}`, seq: String(10 + index) }),
      );
      away();
      const view = await openChat();
      const card = () => element<HTMLElement>(view, "[data-digest-card]");
      const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
      const inboxCount = () =>
        element(view, "[data-attention-inbox]").querySelector("[data-attention-count]")
          ?.textContent;
      await waitFor(() => expect(waiting().textContent).toContain("Group question"));
      expect(waiting().textContent).toContain("1 waiting for you");
      expect(inboxCount()).toBe("1");
      await drain();

      // Pending write: the question text hides, but the effective count stays
      // one and the open deck must not claim the round is cleared.
      const releaseFirstWrite = space.holdCommand("notification_mute");
      await muteLaunchGroup(view);
      await waitFor(() => expect(space.holds.notification_mute?.length ?? 0).toBe(0));
      await waitFor(() => expect(waiting().textContent).not.toContain("Group question"));
      expect(waiting().textContent).toContain("1 waiting for you");
      expect(inboxCount()).toBe("1");
      flush(() =>
        fireEvent.click(
          within(card()).getByRole("button", { name: "Collapse digest · While you were away" }),
        ),
      );
      expect(
        within(card()).getByRole("button", {
          name: "Expand digest · While you were away · 1 waiting for you",
        }),
      ).toBeTruthy();
      flush(() =>
        fireEvent.click(
          within(card()).getByRole("button", {
            name: "Expand digest · While you were away · 1 waiting for you",
          }),
        ),
      );
      flush(() => fireEvent.click(waiting()));
      await waitFor(() => expect(deckDialog()).toBeTruthy());
      await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
      expect(
        document.querySelector("[data-triage-finish]")?.getAttribute("data-triage-finish-state"),
      ).toBe("preview");
      expect(document.querySelector("[data-triage-finish-title]")?.textContent).toBe(
        "Waiting and progress",
      );
      expect(document.querySelector("[data-triage-finish-mark]")).toBeNull();
      expect(deckDialog().textContent).not.toContain("All done");
      expect(document.querySelector('[data-triage-card="g-only"]')).toBeNull();

      // Refusing the write rolls the optimistic mute back; the third table
      // read confirms the unmuted fact and the waiting card returns.
      space.refuse.notification_mute = new Error("notification_mute timed out");
      const listReads = space.asked.filter((name) => name === "notification_list").length;
      releaseFirstWrite();
      await waitFor(() =>
        expect(space.asked.filter((name) => name === "notification_list").length).toBeGreaterThan(
          listReads,
        ),
      );
      await waitFor(() => expect(waiting().textContent).toContain("Group question"));
      await waitFor(() =>
        expect(document.querySelector('[data-triage-card="g-only"]')).toBeTruthy(),
      );
      expect(inboxCount()).toBe("1");
      expect(document.querySelector("[data-triage-finish]")).toBeNull();
      flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
      await waitFor(() => expect(queryDeckDialog()).toBeNull());

      // The accepted retry explains the stale explicit count: the card and
      // inbox clear, and an open deck shows the cleared receipt.
      delete space.refuse.notification_mute;
      const releaseAcceptedWrite = space.holdCommand("notification_mute");
      await muteLaunchGroup(view);
      await waitFor(() => expect(space.holds.notification_mute?.length ?? 0).toBe(0));
      await waitFor(() => expect(waiting().textContent).not.toContain("Group question"));
      expect(waiting().textContent).toContain("1 waiting for you");
      flush(() => fireEvent.click(waiting()));
      await waitFor(() => expect(deckDialog()).toBeTruthy());
      await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
      expect(
        document.querySelector("[data-triage-finish]")?.getAttribute("data-triage-finish-state"),
      ).toBe("preview");
      releaseAcceptedWrite();
      await waitFor(() =>
        expect(
          document.querySelector("[data-triage-finish]")?.getAttribute("data-triage-finish-state"),
        ).toBe("cleared"),
      );
      expect(document.querySelector("[data-triage-finish-title]")?.textContent).toBe("All done");
      expect(document.querySelector("[data-triage-finish-mark]")).toBeTruthy();
      expect(document.querySelector('[data-triage-card="g-only"]')).toBeNull();
      await waitFor(() =>
        expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull(),
      );
      if (doneCount === 1) {
        await waitFor(() =>
          expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull(),
        );
      } else {
        await waitFor(() =>
          expect(view.baseElement.querySelector("[data-digest-waiting]")).toBeNull(),
        );
        expect(view.baseElement.querySelector("[data-digest-card]")).toBeTruthy();
      }
      flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
      await waitFor(() => expect(queryDeckDialog()).toBeNull());
    });
  }

  for (const scopeCase of [
    {
      name: "Group",
      scope: { kind: "group", group: "g1" } as const,
      chatId: "g1",
      withGroup: true,
    },
    {
      name: "Bot",
      scope: { kind: "bot", bot: "b1" } as const,
      chatId: "h1",
      withGroup: false,
    },
  ]) {
    it(`subtracts a confirmed post-projection ${scopeCase.name} mute from the stale explicit count`, async () => {
      space.boards = [boardFixture()];
      if (scopeCase.withGroup) space.groups = [groupOf("g1", "Launch")];
      space.questions = [question("q-picked", scopeCase.chatId, "Live question")];
      space.recentOutcomes = [outcome({ task: "t1", title: "First done", seq: "10" })];
      away();
      const view = await openChat();
      const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
      await waitFor(() => expect(waiting().textContent).toContain("Live question"));
      expect(waiting().textContent).toContain("1 waiting for you");
      await drain();
      flush(() => fireEvent.click(waiting()));
      await waitFor(() => expect(deckDialog()).toBeTruthy());
      await waitFor(() =>
        expect(document.querySelector('[data-triage-card="q-picked"]')).toBeTruthy(),
      );

      // Another device mutes the scope; the queued attention refresh is held
      // and then fails, leaving the stale explicit count of one in place.
      const releaseAttention = space.holdCommand("attention_list");
      space.refuse.attention_list = new Error("attention_list unavailable");
      emitMute(scopeCase.scope, true);
      await waitFor(() => expect(space.holds.attention_list?.length ?? 0).toBe(0));
      releaseAttention();
      await drain();
      await drain();
      await drain();

      await waitFor(() =>
        expect(
          document.querySelector("[data-triage-finish]")?.getAttribute("data-triage-finish-state"),
        ).toBe("cleared"),
      );
      expect(document.querySelector("[data-triage-finish-title]")?.textContent).toBe("All done");
      expect(document.querySelector("[data-triage-finish-mark]")).toBeTruthy();
      expect(document.querySelector('[data-triage-card="q-picked"]')).toBeNull();
      await waitFor(() =>
        expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull(),
      );
      await waitFor(() => expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull());
      flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
      await waitFor(() => expect(queryDeckDialog()).toBeNull());
    });
  }

  it("keeps a Group menu mute write neutral across two held mute reads", async () => {
    localStorage.setItem(CURSOR_KEY, "146");
    space.boards = [boardFixture()];
    space.groups = [groupOf("g1", "Launch")];
    space.questions = [question("g-only", "g1", "Group question")];
    space.recentOutcomes = [outcome({ task: "t1", title: "Done one", seq: "10" })];
    space.deferSubscribeSnapshot = true;
    const releaseOld = space.holdCommand("notification_list");
    away();
    const view = await openChat();
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    const releaseNew = space.holdCommand("notification_list");
    space.handlers?.onSnapshot?.([], "150", true);
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
    await waitFor(() => expect(waiting().textContent).toContain("1 waiting for you"));
    expect(waiting().textContent).not.toContain("Group question");
    await drain();

    // The Group menu write starts while both the opening read and the resumed
    // read are still in flight.
    const releaseWrite = space.holdCommand("notification_mute");
    await muteLaunchGroup(view);
    await waitFor(() => expect(space.holds.notification_mute?.length ?? 0).toBe(0));
    expect(waiting().textContent).toContain("1 waiting for you");
    expect(waiting().textContent).not.toContain("Group question");
    expect(
      element(view, "[data-attention-inbox]").querySelector("[data-attention-count]")?.textContent,
    ).toBe("1");

    // The old read is discarded; the new read confirms the unmuted table while
    // the write is still pending: the count stays one and the deck is neutral.
    releaseOld();
    await drain();
    await drain();
    releaseNew();
    await waitFor(() => expect(space.asked).toContain("notification_list"));
    await drain();
    await drain();
    expect(waiting().textContent).toContain("1 waiting for you");
    expect(waiting().textContent).not.toContain("Group question");
    flush(() => fireEvent.click(waiting()));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    expect(
      document.querySelector("[data-triage-finish]")?.getAttribute("data-triage-finish-state"),
    ).toBe("preview");
    expect(deckDialog().textContent).not.toContain("All done");

    space.refuse.notification_mute = new Error("notification_mute refused");
    releaseWrite();
    await waitFor(() => expect(document.querySelector('[data-triage-card="g-only"]')).toBeTruthy());
    expect(document.querySelector("[data-triage-finish]")).toBeNull();
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(queryDeckDialog()).toBeNull());
    await waitFor(() => expect(waiting().textContent).toContain("Group question"));
  });

  it("keeps a newer mute event when a refused write's third table read answers stale", async () => {
    space.boards = [boardFixture()];
    space.groups = [groupOf("g1", "Launch")];
    space.questions = [question("g-only", "g1", "Group question")];
    space.recentOutcomes = [outcome({ task: "t1", title: "First done", seq: "10" })];
    away();
    const view = await openChat();
    const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
    await waitFor(() => expect(waiting().textContent).toContain("Group question"));
    await drain();

    const releaseWrite = space.holdCommand("notification_mute");
    await muteLaunchGroup(view);
    await waitFor(() => expect(space.holds.notification_mute?.length ?? 0).toBe(0));
    space.refuse.notification_mute = new Error("notification_mute timed out");
    const releaseThirdRead = space.holdCommand("notification_list");
    const releaseAttention = space.holdCommand("attention_list");
    releaseWrite();
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    await waitFor(() => expect(space.holds.attention_list?.length ?? 0).toBe(0));
    await drain();
    await drain();
    await waitFor(() => expect(waiting().textContent).toContain("Group question"));

    // Open the deck, then a newer mute event lands while the refused write's
    // third table read is still in flight.
    flush(() => fireEvent.click(waiting()));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="g-only"]')).toBeTruthy());
    emitMute({ kind: "group", group: "g1" }, true);
    await waitFor(() =>
      expect(
        document.querySelector("[data-triage-finish]")?.getAttribute("data-triage-finish-state"),
      ).toBe("cleared"),
    );
    expect(document.querySelector("[data-triage-finish-title]")?.textContent).toBe("All done");
    expect(document.querySelector("[data-triage-finish-mark]")).toBeTruthy();
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull(),
    );

    // The stale third read answers with an empty table; it must not roll the
    // newer event back to unmuted or resurrect the waiting card.
    releaseThirdRead();
    await drain();
    await drain();
    await drain();
    expect(
      document.querySelector("[data-triage-finish]")?.getAttribute("data-triage-finish-state"),
    ).toBe("cleared");
    expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull();
    expect(view.baseElement.querySelector("[data-digest-waiting]")).toBeNull();

    // The held attention refresh now succeeds with the server's muted count.
    space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
    delete space.refuse.attention_list;
    releaseAttention();
    await drain();
    await drain();
    expect(
      document.querySelector("[data-triage-finish]")?.getAttribute("data-triage-finish-state"),
    ).toBe("cleared");
    expect(view.baseElement.querySelector("[data-digest-waiting]")).toBeNull();
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(queryDeckDialog()).toBeNull());
  });

  it("defers an older Space away card until the mute table confirms", async () => {
    space.boards = [boardFixture()];
    space.legacyAttention = true;
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    const releaseMutes = space.holdCommand("notification_list");
    away();
    const view = await openChat();
    await waitFor(() => expect(space.asked).toContain("attention_list"));
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    await drain();
    await drain();

    // The table is unconfirmed and the older Space omits the count: no card,
    // no inbox entry, and no invented number.
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
    expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull();

    releaseMutes();
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
    await waitFor(() => expect(waiting().textContent).toContain("2 waiting for you"));
    expect(waiting().textContent).toContain("First question");
    expect(waiting().textContent).toContain("Second question");
  });

  it("opens an older Space card when the mute table arrives first", async () => {
    space.boards = [boardFixture()];
    space.legacyAttention = true;
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    away();
    const view = await openChat();
    const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
    await waitFor(() => expect(waiting().textContent).toContain("2 waiting for you"));
    expect(waiting().textContent).toContain("First question");
    expect(waiting().textContent).toContain("Second question");
    flush(() => fireEvent.click(waiting()));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    expect(document.querySelector('[data-triage-queue-item="q1"]')).toBeTruthy();
    expect(document.querySelector('[data-triage-queue-item="q2"]')).toBeTruthy();
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(queryDeckDialog()).toBeNull());
  });

  it("never inserts an older Space card for fully muted waits", async () => {
    space.boards = [boardFixture()];
    space.legacyAttention = true;
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    space.storedNotificationMutes = [{ scope: { kind: "space" }, muted: true }];
    away();
    const seenCard: boolean[] = [];
    const observer = new MutationObserver((records) => {
      if (cardInserted(records)) seenCard.push(true);
    });
    observer.observe(document.body, { childList: true, subtree: true });
    try {
      const view = await openChat();
      await waitFor(() => expect(space.asked).toContain("attention_list"));
      await drain();
      await drain();
      expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
      expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull();
      expect(seenCard).toEqual([]);
    } finally {
      observer.disconnect();
    }
  });

  it("restores an older Space card after a reconnect while its mute table confirms", async () => {
    space.boards = [boardFixture()];
    space.legacyAttention = true;
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    away();
    const view = await openChat();
    const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
    await waitFor(() => expect(waiting().textContent).toContain("2 waiting for you"));
    const releaseMutes = space.holdCommand("notification_list");
    space.resume([]);
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    await drain();
    await drain();
    // The reconnect invalidated the old unmute proof; the parked batch is not
    // rendered or counted while the table is unconfirmed.
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
    expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull();

    releaseMutes();
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    await waitFor(() => expect(waiting().textContent).toContain("2 waiting for you"));
    expect(waiting().textContent).toContain("First question");
    expect(waiting().textContent).toContain("Second question");
  });

  it("does not resurrect an older Space card after it was dismissed", async () => {
    space.boards = [boardFixture()];
    space.legacyAttention = true;
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    away();
    const view = await openChat();
    const card = () => element<HTMLElement>(view, "[data-digest-card]");
    await waitFor(() => expect(card()).toBeTruthy());
    flush(() => fireEvent.click(within(card()).getByRole("button", { name: "Dismiss digest" })));
    await waitFor(() => expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull());
    space.handlers?.onSnapshot?.([], "33", true);
    await drain();
    await drain();
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
  });

  it("does not open a deferred older Space card after its members were replaced", async () => {
    space.boards = [boardFixture()];
    space.legacyAttention = true;
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    const releaseMutes = space.holdCommand("notification_list");
    away();
    const seenCard: boolean[] = [];
    const observer = new MutationObserver((records) => {
      if (cardInserted(records)) seenCard.push(true);
    });
    observer.observe(document.body, { childList: true, subtree: true });
    try {
      const view = await openChat();
      await waitFor(() => expect(space.asked).toContain("attention_list"));
      await drain();
      await drain();
      expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();

      space.questions = [
        question("x1", "h1", "Replacement one"),
        question("x2", "h1", "Replacement two"),
      ];
      emitSummonDismissed();
      await waitFor(() =>
        expect(space.asked.filter((name) => name === "attention_list").length).toBeGreaterThan(1),
      );
      await drain();
      await drain();
      expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();

      releaseMutes();
      await waitFor(() => expect(space.asked).toContain("notification_list"));
      await drain();
      await drain();
      await drain();
      expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
      expect(space.digestCalls).toBe(0);
      expect(seenCard).toEqual([]);
    } finally {
      observer.disconnect();
    }
  });

  it("does not open a deferred older Space card for unrelated outcomes", async () => {
    space.boards = [boardFixture()];
    space.legacyAttention = true;
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    const releaseMutes = space.holdCommand("notification_list");
    away();
    const view = await openChat();
    await waitFor(() => expect(space.asked).toContain("attention_list"));
    await drain();
    await drain();

    space.questions = [];
    space.recentOutcomes = [
      outcome({ task: "t-new", title: "New result", seq: "21" }),
      outcome({ task: "t-next", title: "Next result", seq: "22" }),
    ];
    emitSummonDismissed();
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "attention_list").length).toBeGreaterThan(1),
    );
    await drain();
    await drain();
    await drain();
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
    expect(space.digestCalls).toBe(0);

    releaseMutes();
    await waitFor(() => expect(space.asked).toContain("notification_list"));
    await drain();
    await drain();
    await drain();
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
    expect(space.digestCalls).toBe(0);
  });

  it("never opens an older Space card from an ordinary background replacement without a trigger", async () => {
    space.boards = [boardFixture()];
    space.legacyAttention = true;
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    const releaseMutes = space.holdCommand("notification_list");
    const view = await openChat();
    await waitFor(() => expect(space.asked).toContain("attention_list"));
    await drain();
    await drain();

    space.questions = [
      question("x1", "h1", "Replacement one"),
      question("x2", "h1", "Replacement two"),
    ];
    emitSummonDismissed();
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "attention_list").length).toBeGreaterThan(1),
    );
    releaseMutes();
    await waitFor(() => expect(space.asked).toContain("notification_list"));
    await drain();
    await drain();
    await drain();
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
    expect(space.digestCalls).toBe(0);
  });

  it("revokes a shown older Space batch when its members were all replaced", async () => {
    space.boards = [boardFixture()];
    space.legacyAttention = true;
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    away();
    const view = await openChat();
    const card = () => element<HTMLElement>(view, "[data-digest-card]");
    await waitFor(() => expect(card()).toBeTruthy());
    expect(card().getAttribute("data-digest-fingerprint")).toBe("fake-2-");
    expect(space.digestCalls).toBe(1);

    const releaseMutes = space.holdCommand("notification_list");
    space.questions = [question("x1", "h1", "Replacement question")];
    space.resume([]);
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    await drain();
    await drain();
    await drain();
    // Parked while the new member is unconfirmed; never paints the old
    // fingerprint over it.
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();

    releaseMutes();
    await waitFor(() => expect(space.asked).toContain("notification_list"));
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    await drain();
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
    expect(space.digestCalls).toBe(1);
  });

  it("keeps a shown older Space batch when an original member remains", async () => {
    space.boards = [boardFixture()];
    space.legacyAttention = true;
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    away();
    const view = await openChat();
    const card = () => element<HTMLElement>(view, "[data-digest-card]");
    await waitFor(() => expect(card()).toBeTruthy());
    expect(card().getAttribute("data-digest-fingerprint")).toBe("fake-2-");

    const releaseMutes = space.holdCommand("notification_list");
    space.questions = [question("q1", "h1", "First question")];
    space.resume([]);
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    await drain();
    await drain();
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();

    releaseMutes();
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    const waiting = element<HTMLButtonElement>(view, "[data-digest-waiting]");
    expect(waiting.textContent).toContain("1 waiting for you");
    expect(waiting.textContent).toContain("First question");
    expect(card().getAttribute("data-digest-fingerprint")).toBe("fake-2-");
    expect(space.digestCalls).toBe(1);
  });

  it("shows the cleared receipt after processing the last waiting request", async () => {
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: /Staging/ })));
    await waitFor(() => expect(document.querySelector('[data-triage-card="q2"]')).toBeTruthy(), {
      timeout: 2_000,
    });
    flush(() => fireEvent.click(within(deckDialog()).getByRole("button", { name: /Staging/ })));
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy(), {
      timeout: 2_000,
    });
    await waitFor(() =>
      expect(
        document.querySelector("[data-triage-finish]")?.getAttribute("data-triage-finish-state"),
      ).toBe("cleared"),
    );
    expect(document.querySelector("[data-triage-finish-title]")?.textContent).toBe("All done");
    expect(document.querySelector("[data-triage-finish-mark]")).toBeTruthy();
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull(),
    );
  });

  for (const overlay of [
    {
      name: "image lightbox",
      prepare: () => {},
      setup: seedImageMessage,
      open: openImageLightbox,
      close: closeImageLightbox,
      phone: false,
    },
    {
      name: "phone Page",
      prepare: mobile,
      setup: seedPageCard,
      open: openPageViewer,
      close: closePageViewer,
      phone: true,
    },
    {
      name: "full-screen Screen",
      prepare: () => {
        space.bot.computer = "p5";
      },
      setup: () => {},
      open: openFullScreen,
      close: closeFullScreen,
      phone: false,
    },
  ]) {
    it(`does not qualify a batch behind the ${overlay.name} and clears it when it falls to one`, async () => {
      overlay.prepare();
      const { view } = await openCoveredAway({
        setup: overlay.setup,
        open: overlay.open,
        phone: overlay.phone,
      });
      await dropToLastWait();
      await waitFor(() => expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull());
      await overlay.close(view);
      await waitFor(() => expect(modalStackDepth()).toBe(0));
      await drain();
      expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
    });

    it(`keeps the ${overlay.name} batch after it closes and keeps its last wait`, async () => {
      overlay.prepare();
      const { view } = await openCoveredAway({
        setup: overlay.setup,
        open: overlay.open,
        phone: overlay.phone,
      });
      await overlay.close(view);
      await waitFor(() => expect(modalStackDepth()).toBe(0));
      await drain();
      flush();
      await dropToLastWait();
      const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
      await waitFor(() => expect(waiting().textContent).toContain("1 waiting for you"));
      expect(waiting().textContent).toContain("First question");
    });

    it(`keeps a batch covered until the last stacked layer exits (${overlay.name})`, async () => {
      overlay.prepare();
      const { view } = await openCoveredAway({
        setup: overlay.setup,
        open: overlay.open,
        phone: overlay.phone,
      });
      await openNewBotFromMenu(view);
      expect(modalStackDepth()).toBe(2);
      flush(() => fireEvent.keyDown(document, { key: "Escape" }));
      await waitFor(() => expect(screen.queryByRole("dialog", { name: "New Bot" })).toBeNull());
      expect(modalStackDepth()).toBe(1);
      await dropToLastWait();
      await waitFor(() => expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull());
      await overlay.close(view);
      await waitFor(() => expect(modalStackDepth()).toBe(0));
      await drain();
      expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
    });
  }

  it("keeps the digest interactive beside a docked Page", async () => {
    desktop();
    seedPageCard();
    space.boards = [boardFixture()];
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    away();
    const view = await openChat();
    await openPageViewer(view);
    await waitFor(() =>
      expect(element(view, "[data-page-viewer]").classList.contains("page-viewer--docked")).toBe(
        true,
      ),
    );
    expect(modalStackDepth()).toBe(0);
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    await drain();
    flush();
    await dropToLastWait();
    const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
    await waitFor(() => expect(waiting().textContent).toContain("1 waiting for you"));
    expect(waiting().textContent).toContain("First question");
  });

  for (const entry of ["click-row", "skip", "note-send", "option-key", "note-enter"] as const) {
    it(`AD2 docked Page keeps main-chat question interactions (${entry})`, async () => {
      desktop();
      seedPageCard();
      pushMainQuestion("z", "h1", "Live question");
      away();
      const view = await openChat();
      await openPageViewer(view);
      await waitFor(() =>
        expect(element(view, "[data-page-viewer]").classList.contains("page-viewer--docked")).toBe(
          true,
        ),
      );
      expect(modalStackDepth()).toBe(0);
      const card = () => view.container.querySelector<HTMLElement>('[data-question="z"]')!;
      await waitFor(() => expect(card()).toBeTruthy());
      const withinCard = () => within(card());
      if (entry === "click-row") {
        flush(() => fireEvent.click(withinCard().getByRole("button", { name: /Staging/ })));
      } else if (entry === "skip") {
        flush(() => fireEvent.click(withinCard().getByRole("button", { name: "Skip" })));
      } else if (entry === "note-send") {
        flush(() =>
          fireEvent.click(withinCard().getByRole("button", { name: /Add a note|Write answer/ })),
        );
        const note = card().querySelector<HTMLTextAreaElement>('textarea[name="question_answer"]')!;
        flush(() => fireEvent.input(note, { target: { value: "Note from the docked page" } }));
        flush(() => fireEvent.click(withinCard().getByRole("button", { name: "Send" })));
      } else if (entry === "option-key") {
        const production = withinCard().getByRole<HTMLButtonElement>("button", {
          name: /Production/,
        });
        flush(() => production.focus());
        flush(() => fireEvent.keyDown(production, { key: "b" }));
        flush(() => fireEvent.keyDown(production, { key: "Enter", ctrlKey: true }));
      } else {
        flush(() =>
          fireEvent.click(withinCard().getByRole("button", { name: /Add a note|Write answer/ })),
        );
        const note = card().querySelector<HTMLTextAreaElement>('textarea[name="question_answer"]')!;
        flush(() => note.focus());
        flush(() => fireEvent.input(note, { target: { value: "Note submitted by keyboard" } }));
        flush(() => fireEvent.keyDown(note, { key: "Enter", ctrlKey: true }));
      }
      await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
      const decision = space.questionDecisions[0]!.decision as unknown as Record<string, unknown>;
      if (entry === "click-row") {
        expect(decision).toMatchObject({ kind: "answered", text: "Staging", option: 0 });
      } else if (entry === "skip") {
        expect(decision).toMatchObject({ kind: "skipped" });
      } else if (entry === "note-send") {
        expect(decision).toMatchObject({ kind: "answered", text: "Note from the docked page" });
      } else if (entry === "option-key") {
        expect(decision).toMatchObject({ kind: "answered", text: "Production", option: 1 });
      } else {
        expect(decision).toMatchObject({ kind: "answered", text: "Note submitted by keyboard" });
      }
      expect(element(view, "[data-page-viewer]").classList.contains("page-viewer--docked")).toBe(
        true,
      );
    });
  }

  it("AD2 a covering Page blocks every main-chat question interaction until it closes", async () => {
    mobile();
    seedPageCard();
    pushMainQuestion("z", "h1", "Live question");
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(view.container.querySelector("form")).toBeTruthy());
    await waitFor(() => expect(view.container.querySelector('[data-question="z"]')).toBeTruthy());
    await openPageViewer(view);
    await waitFor(() =>
      expect(element(view, "[data-page-viewer]").classList.contains("page-viewer--docked")).toBe(
        false,
      ),
    );
    const card = () => view.container.querySelector<HTMLElement>('[data-question="z"]')!;
    await waitFor(() => expect(card()).toBeTruthy());
    const withinCard = () => within(card());
    flush(() => fireEvent.click(withinCard().getByRole("button", { name: /Staging/ })));
    flush(() => fireEvent.click(withinCard().getByRole("button", { name: "Skip" })));
    flush(() =>
      fireEvent.click(
        withinCard().getByRole("button", {
          name: new RegExp(`${t("chat.question.addNote")}|${t("chat.question.writeAnswer")}`),
        }),
      ),
    );
    const note = card().querySelector<HTMLTextAreaElement>('textarea[name="question_answer"]')!;
    flush(() => fireEvent.input(note, { target: { value: "Covered note" } }));
    flush(() => fireEvent.click(withinCard().getByRole("button", { name: "Send" })));
    const production = withinCard().getByRole<HTMLButtonElement>("button", {
      name: /Production/,
    });
    flush(() => production.focus());
    flush(() => fireEvent.keyDown(production, { key: "b" }));
    flush(() => fireEvent.keyDown(production, { key: "Enter", ctrlKey: true }));
    flush(() => note.focus());
    flush(() => fireEvent.keyDown(note, { key: "Enter", ctrlKey: true }));
    flush(() => fireEvent.keyDown(document.body, { key: "Enter", ctrlKey: true }));
    await drain();
    expect(space.questionDecisions).toHaveLength(0);
    expect(framesNamed("question_decide")).toHaveLength(0);

    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(view.baseElement.querySelector("[data-page-viewer]")).toBeNull());
    // Clear the blocked note and fold it so the restored one-tap row can answer.
    flush(() => fireEvent.input(note, { target: { value: "" } }));
    flush(() =>
      fireEvent.click(
        withinCard().getByRole("button", { name: new RegExp(t("chat.question.collapse")) }),
      ),
    );
    flush(() => fireEvent.click(withinCard().getByRole("button", { name: /Staging/ })));
    await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
  });

  it("AD2 a modal dialog over a docked Page still blocks the chat card", async () => {
    desktop();
    seedPageCard();
    seedImageMessage();
    pushMainQuestion("z", "h1", "Live question");
    const view = await openChat();
    await openPageViewer(view);
    await waitFor(() =>
      expect(element(view, "[data-page-viewer]").classList.contains("page-viewer--docked")).toBe(
        true,
      ),
    );
    const card = () => view.container.querySelector<HTMLElement>('[data-question="z"]')!;
    await waitFor(() => expect(card()).toBeTruthy());
    await openImageLightbox(view);
    flush(() => fireEvent.click(within(card()).getByRole("button", { name: /Staging/ })));
    flush(() => fireEvent.click(within(card()).getByRole("button", { name: "Skip" })));
    flush(() =>
      fireEvent.click(
        within(card()).getByRole("button", {
          name: new RegExp(`${t("chat.question.addNote")}|${t("chat.question.writeAnswer")}`),
        }),
      ),
    );
    const note = card().querySelector<HTMLTextAreaElement>('textarea[name="question_answer"]')!;
    flush(() => fireEvent.input(note, { target: { value: "Modal note" } }));
    flush(() => fireEvent.click(within(card()).getByRole("button", { name: "Send" })));
    const production = within(card()).getByRole<HTMLButtonElement>("button", {
      name: /Production/,
    });
    flush(() => production.focus());
    flush(() => fireEvent.keyDown(production, { key: "b" }));
    flush(() => fireEvent.keyDown(production, { key: "Enter", ctrlKey: true }));
    flush(() => note.focus());
    flush(() => fireEvent.keyDown(note, { key: "Enter", ctrlKey: true }));
    flush(() => fireEvent.keyDown(document.body, { key: "Enter", ctrlKey: true }));
    await drain();
    expect(space.questionDecisions).toHaveLength(0);

    await closeImageLightbox();
    flush(() => fireEvent.input(note, { target: { value: "" } }));
    flush(() =>
      fireEvent.click(
        within(card()).getByRole("button", { name: new RegExp(t("chat.question.collapse")) }),
      ),
    );
    flush(() => fireEvent.click(within(card()).getByRole("button", { name: /Staging/ })));
    await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
  });

  it("AE2 a docked Page's own button never submits the main-chat question", async () => {
    desktop();
    seedPageCard();
    pushMainQuestion("z", "h1", "Live question");
    away();
    const view = await openChat();
    const card = () => view.container.querySelector<HTMLElement>('[data-question="z"]')!;
    await waitFor(() => expect(card()).toBeTruthy());
    flush(() =>
      fireEvent.click(
        within(card()).getByRole("button", {
          name: new RegExp(`${t("chat.question.addNote")}|${t("chat.question.writeAnswer")}`),
        }),
      ),
    );
    const note = card().querySelector<HTMLTextAreaElement>('textarea[name="question_answer"]')!;
    const draft = "Private page draft 42";
    flush(() => fireEvent.input(note, { target: { value: draft } }));
    await openPageViewer(view);
    await waitFor(() =>
      expect(element(view, "[data-page-viewer]").classList.contains("page-viewer--docked")).toBe(
        true,
      ),
    );
    expect(modalStackDepth()).toBe(0);
    const pageButton = within(element(view, "[data-page-viewer]")).getByRole<HTMLButtonElement>(
      "button",
      { name: t("page.shareExport") },
    );
    flush(() => pageButton.focus());
    expect(document.activeElement).toBe(pageButton);
    await new Promise((resolve) => setTimeout(resolve, 80));
    await drain();
    const framesBefore = space.frames.length;
    // An empty-draft letter key and submit on the Page's own button never reach
    // the Chat card beside it.
    flush(() => fireEvent.keyDown(pageButton, { key: "b" }));
    flush(() => fireEvent.keyDown(pageButton, { key: "Enter", ctrlKey: true }));
    flush(() => fireEvent.keyDown(pageButton, { key: "Enter", metaKey: true }));
    await drain();
    expect(space.questionDecisions).toHaveLength(0);
    expect(framesNamed("question_decide")).toHaveLength(0);
    expect(space.frames.length).toBe(framesBefore);
    expect(
      within(card())
        .getByRole("button", { name: /Staging/ })
        .getAttribute("aria-pressed"),
    ).toBe("false");
    expect(
      within(card())
        .getByRole("button", { name: /Production/ })
        .getAttribute("aria-pressed"),
    ).toBe("false");
    expect(note.value).toBe(draft);
    expect(element(view, "[data-page-viewer]").classList.contains("page-viewer--docked")).toBe(
      true,
    );

    // The Chat card's own controls beside the same docked Page still write.
    flush(() => fireEvent.click(within(card()).getByRole("button", { name: "Send" })));
    await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
    expect(space.questionDecisions[0]).toEqual({
      question: "z",
      decision: { kind: "answered", text: draft },
    });
  });

  it("AE2 a single no-layer question still answers through the outer fallback", async () => {
    desktop();
    pushMainQuestion("z", "h1", "Live question");
    const view = await openChat();
    const card = () => view.container.querySelector<HTMLElement>('[data-question="z"]')!;
    await waitFor(() => expect(card()).toBeTruthy());
    expect(modalStackDepth()).toBe(0);
    flush(() => fireEvent.keyDown(document.body, { key: "b" }));
    flush(() => fireEvent.keyDown(document.body, { key: "Enter", ctrlKey: true }));
    await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
    expect(space.questionDecisions[0]).toEqual({
      question: "z",
      decision: { kind: "answered", text: "Production", option: 1 },
    });
  });

  it("AD1 a suspended deck return bar and body never submit the main-chat draft", async () => {
    mobile();
    space.groups = [groupOf("g1", "Launch")];
    space.questions = [question("a", "g1", "Group question")];
    pushMainQuestion("z", "h1", "Live question");
    away();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(view.container.querySelector("form")).toBeTruthy());
    await waitFor(() => expect(view.container.querySelector('[data-question="z"]')).toBeTruthy());
    const mainCard = () => view.container.querySelector<HTMLElement>('[data-question="z"]')!;
    flush(() =>
      fireEvent.click(
        within(mainCard()).getByRole("button", {
          name: new RegExp(`${t("chat.question.addNote")}|${t("chat.question.writeAnswer")}`),
        }),
      ),
    );
    const mainNote = () =>
      mainCard().querySelector<HTMLTextAreaElement>('textarea[name="question_answer"]')!;
    flush(() => fireEvent.input(mainNote(), { target: { value: "Private text not sent" } }));
    await waitFor(() => expect(element(view, "[data-digest-waiting]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-digest-waiting]")));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="a"]')).toBeTruthy());
    // Select Production on the deck's own instance of z, then open the full
    // conversation (O) so the deck suspends behind the return bar.
    flush(() => fireEvent.keyDown(document.body, { key: "j" }));
    await waitFor(() => expect(document.querySelector('[data-triage-card="z"]')).toBeTruthy());
    flush(() => fireEvent.keyDown(document.body, { key: "b" }));
    await waitFor(() =>
      expect(
        within(document.querySelector<HTMLElement>('[data-triage-card="z"]')!)
          .getByRole("button", { name: /Production/ })
          .getAttribute("aria-pressed"),
      ).toBe("true"),
    );
    flush(() => fireEvent.keyDown(document.body, { key: "o" }));
    await waitFor(() => expect(returnBar(view)).toBeTruthy());
    const returnButton = within(returnBar(view)!).getByRole<HTMLButtonElement>("button");
    flush(() => returnButton.focus());
    expect(document.activeElement).toBe(returnButton);
    flush(() => fireEvent.keyDown(returnButton, { key: "Enter", ctrlKey: true }));
    flush(() => fireEvent.keyDown(returnButton, { key: "b" }));
    flush(() => fireEvent.keyDown(returnButton, { key: "Enter", ctrlKey: true }));
    flush(() => fireEvent.keyDown(document.body, { key: "Enter", ctrlKey: true }));
    flush(() => fireEvent.keyDown(document.body, { key: "b" }));
    flush(() => fireEvent.keyDown(document.body, { key: "Enter", metaKey: true }));
    await drain();
    expect(space.questionDecisions).toHaveLength(0);
    expect(framesNamed("question_decide")).toHaveLength(0);
    expect(mainNote().value).toBe("Private text not sent");

    // Explicitly re-entering the main-chat question (focus/click/typing) is a
    // takeover; only that instance writes, with its own draft.
    flush(() => mainNote().focus());
    flush(() => fireEvent.keyDown(mainNote(), { key: "Enter", ctrlKey: true }));
    await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
    expect(space.questionDecisions[0]).toEqual({
      question: "z",
      decision: { kind: "answered", text: "Private text not sent" },
    });
  });

  it("AD1 a preset main-chat choice is not submitted after a suspended deck handoff", async () => {
    mobile();
    space.groups = [groupOf("g1", "Launch")];
    space.questions = [question("a", "g1", "Group question")];
    pushMainQuestion("z", "h1", "Live question");
    away();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(view.container.querySelector("form")).toBeTruthy());
    await waitFor(() => expect(view.container.querySelector('[data-question="z"]')).toBeTruthy());
    const mainCard = () => view.container.querySelector<HTMLElement>('[data-question="z"]')!;
    flush(() => mainCard().focus());
    flush(() => fireEvent.keyDown(mainCard(), { key: "a" }));
    expect(
      within(mainCard())
        .getByRole("button", { name: /Staging/ })
        .getAttribute("aria-pressed"),
    ).toBe("true");
    await waitFor(() => expect(element(view, "[data-digest-waiting]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-digest-waiting]")));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="a"]')).toBeTruthy());
    flush(() => fireEvent.keyDown(document.body, { key: "j" }));
    await waitFor(() => expect(document.querySelector('[data-triage-card="z"]')).toBeTruthy());
    flush(() => fireEvent.keyDown(document.body, { key: "o" }));
    await waitFor(() => expect(returnBar(view)).toBeTruthy());
    flush(() => fireEvent.keyDown(document.body, { key: "Enter", ctrlKey: true }));
    flush(() => fireEvent.keyDown(document.body, { key: "Enter", metaKey: true }));
    await drain();
    expect(space.questionDecisions).toHaveLength(0);
    expect(framesNamed("question_decide")).toHaveLength(0);
    // Explicit takeover (a completed click on the card) then submits the
    // preset from the main instance once.
    flush(() => fireEvent.click(mainCard()));
    flush(() => fireEvent.keyDown(mainCard(), { key: "Enter", ctrlKey: true }));
    await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
    expect(space.questionDecisions[0]).toEqual({
      question: "z",
      decision: { kind: "answered", text: "Staging", option: 0 },
    });
  });

  for (const layout of ["mobile", "desktop"] as const) {
    it(`AE1 a route focus on the main question card never submits its draft after O (${layout})`, async () => {
      history.replaceState(null, "");
      if (layout === "desktop") desktop();
      else mobile();
      space.groups = [groupOf("g1", "Launch")];
      space.questions = [question("a", "g1", "Group question")];
      pushMainQuestion("z", "h1", "Live question");
      away();
      let view: View;
      if (layout === "desktop") {
        view = await openChat();
      } else {
        view = renderApp();
        await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
        flush(() => fireEvent.click(rosterRow(view, "Scout")));
        await waitFor(() => expect(view.container.querySelector("form")).toBeTruthy());
      }
      await waitFor(() => expect(view.container.querySelector('[data-question="z"]')).toBeTruthy());
      const mainCard = () =>
        view.container.querySelector<HTMLElement>('[data-question="z"]') as HTMLElement;
      const mainNote = () =>
        mainCard().querySelector<HTMLTextAreaElement>('textarea[name="question_answer"]')!;
      flush(() =>
        fireEvent.click(
          within(mainCard()).getByRole("button", {
            name: new RegExp(`${t("chat.question.addNote")}|${t("chat.question.writeAnswer")}`),
          }),
        ),
      );
      const draft = "Private text not sent";
      flush(() => fireEvent.input(mainNote(), { target: { value: draft } }));
      await waitFor(() => expect(element(view, "[data-digest-waiting]")).toBeTruthy());
      flush(() => fireEvent.click(element(view, "[data-digest-waiting]")));
      await waitFor(() => expect(deckDialog()).toBeTruthy());
      await waitFor(() => expect(document.querySelector('[data-triage-card="a"]')).toBeTruthy());
      flush(() => fireEvent.keyDown(document.body, { key: "j" }));
      await waitFor(() => expect(document.querySelector('[data-triage-card="z"]')).toBeTruthy());
      // The deck instance picks Production while the main instance keeps the
      // untouched draft.
      flush(() => fireEvent.keyDown(document.body, { key: "b" }));
      await waitFor(() =>
        expect(
          within(document.querySelector<HTMLElement>('[data-triage-card="z"]')!)
            .getByRole("button", { name: /Production/ })
            .getAttribute("aria-pressed"),
        ).toBe("true"),
      );
      const mainReads = () =>
        space.asked.filter((name) => name === "digest_snapshot" || name === "attention_list")
          .length;
      flush(() => fireEvent.keyDown(document.body, { key: "o" }));
      await waitFor(() => expect(returnBar(view)).toBeTruthy());
      // The real route focuses the main card root. Do not move focus manually.
      await waitFor(() => expect(document.activeElement).toBe(mainCard()));
      expect(mainCard().tagName).toBe("ARTICLE");
      await drain();
      const framesBefore = space.frames.length;
      const readsBefore = mainReads();
      const send = (target: Element, init: KeyboardEventInit) =>
        flush(() => fireEvent.keyDown(target, init));

      // No focus operation at all: Ctrl+Enter and b+Ctrl+Enter do nothing.
      send(document.activeElement!, { key: "Enter", ctrlKey: true });
      send(document.activeElement!, { key: "b" });
      send(document.activeElement!, { key: "Enter", ctrlKey: true });
      await drain();
      expect(space.questionDecisions).toHaveLength(0);
      expect(framesNamed("question_decide")).toHaveLength(0);
      expect(space.frames.length).toBe(framesBefore);
      expect(mainReads()).toBe(readsBefore);
      expect(mainNote().value).toBe(draft);

      // Explicit return button and BODY are still not a takeover.
      const returnButton = within(returnBar(view)!).getByRole<HTMLButtonElement>("button");
      flush(() => returnButton.focus());
      expect(document.activeElement).toBe(returnButton);
      send(returnButton, { key: "Enter", ctrlKey: true });
      send(returnButton, { key: "b" });
      send(returnButton, { key: "Enter", metaKey: true });
      flush(() => returnButton.blur());
      expect(document.activeElement).toBe(document.body);
      send(document.body, { key: "Enter", ctrlKey: true });
      send(document.body, { key: "b" });
      send(document.body, { key: "Enter", ctrlKey: true });
      await drain();
      expect(space.questionDecisions).toHaveLength(0);
      expect(framesNamed("question_decide")).toHaveLength(0);
      expect(space.frames.length).toBe(framesBefore);
      expect(mainNote().value).toBe(draft);

      // A touch slide that cancels (pointerdown then pointercancel, no click)
      // is not a completed interaction either.
      flush(() => {
        fireEvent.pointerDown(mainCard(), { pointerId: 7, isPrimary: true, button: 0 });
        fireEvent.pointerCancel(mainCard(), { pointerId: 7, isPrimary: true });
      });
      flush(() => returnButton.focus());
      send(returnButton, { key: "Enter", ctrlKey: true });
      await drain();
      expect(space.questionDecisions).toHaveLength(0);
      expect(framesNamed("question_decide")).toHaveLength(0);
      expect(space.frames.length).toBe(framesBefore);
      expect(mainNote().value).toBe(draft);

      // A right-button press never engages either.
      flush(() => fireEvent.contextMenu(mainCard(), { button: 2 }));
      flush(() => returnButton.focus());
      send(returnButton, { key: "Enter", ctrlKey: true });
      await drain();
      expect(space.questionDecisions).toHaveLength(0);
      expect(mainNote().value).toBe(draft);

      // Explicitly re-entering the main instance (a real control) writes only
      // that instance once; the deck's own B choice remains untouched.
      flush(() => mainNote().focus());
      send(mainNote(), { key: "Enter", ctrlKey: true });
      await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
      expect(space.questionDecisions[0]).toEqual({
        question: "z",
        decision: { kind: "answered", text: draft },
      });
      expect(framesNamed("question_decide")).toHaveLength(1);
      // The suspended deck is still behind the return bar; resuming it does
      // not replay or duplicate the answer.
      expect(returnBar(view)).toBeTruthy();
      flush(() => fireEvent.click(within(returnBar(view)!).getByRole("button")));
      await waitFor(() => expect(deckDialog()).toBeTruthy());
      await drain();
      expect(space.questionDecisions).toHaveLength(1);
      expect(framesNamed("question_decide")).toHaveLength(1);
    });
  }

  for (const layout of ["mobile", "desktop"] as const) {
    it(`AE1 an empty draft and a preset choice still do not submit from the route focus (${layout})`, async () => {
      history.replaceState(null, "");
      if (layout === "desktop") desktop();
      else mobile();
      space.groups = [groupOf("g1", "Launch")];
      space.questions = [question("a", "g1", "Group question")];
      pushMainQuestion("z", "h1", "Live question");
      away();
      let view: View;
      if (layout === "desktop") {
        view = await openChat();
      } else {
        view = renderApp();
        await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
        flush(() => fireEvent.click(rosterRow(view, "Scout")));
        await waitFor(() => expect(view.container.querySelector("form")).toBeTruthy());
      }
      await waitFor(() => expect(view.container.querySelector('[data-question="z"]')).toBeTruthy());
      const mainCard = () =>
        view.container.querySelector<HTMLElement>('[data-question="z"]') as HTMLElement;
      // Preset A on the main instance before the handoff (the letter key
      // selects without sending; a click in one-tap mode would answer).
      flush(() => mainCard().focus());
      flush(() => fireEvent.keyDown(mainCard(), { key: "a" }));
      expect(
        within(mainCard())
          .getByRole("button", { name: /Staging/ })
          .getAttribute("aria-pressed"),
      ).toBe("true");
      expect(space.questionDecisions).toHaveLength(0);
      await waitFor(() => expect(element(view, "[data-digest-waiting]")).toBeTruthy());
      flush(() => fireEvent.click(element(view, "[data-digest-waiting]")));
      await waitFor(() => expect(deckDialog()).toBeTruthy());
      await waitFor(() => expect(document.querySelector('[data-triage-card="a"]')).toBeTruthy());
      flush(() => fireEvent.keyDown(document.body, { key: "j" }));
      await waitFor(() => expect(document.querySelector('[data-triage-card="z"]')).toBeTruthy());
      flush(() => fireEvent.keyDown(document.body, { key: "b" }));
      flush(() => fireEvent.keyDown(document.body, { key: "o" }));
      await waitFor(() => expect(returnBar(view)).toBeTruthy());
      await waitFor(() => expect(document.activeElement).toBe(mainCard()));
      await new Promise((resolve) => setTimeout(resolve, 80));
      await drain();
      const framesBefore = space.frames.length;
      flush(() => fireEvent.keyDown(document.activeElement!, { key: "Enter", ctrlKey: true }));
      flush(() => fireEvent.keyDown(document.activeElement!, { key: "b" }));
      flush(() => fireEvent.keyDown(document.activeElement!, { key: "Enter", ctrlKey: true }));
      await drain();
      expect(space.questionDecisions).toHaveLength(0);
      expect(framesNamed("question_decide")).toHaveLength(0);
      expect(space.frames.length).toBe(framesBefore);
      expect(
        within(mainCard())
          .getByRole("button", { name: /Staging/ })
          .getAttribute("aria-pressed"),
      ).toBe("true");
      expect(
        within(mainCard())
          .getByRole("button", { name: /Production/ })
          .getAttribute("aria-pressed"),
      ).toBe("false");
      // Clicking the card root is a completed interaction and submits the
      // preset once.
      flush(() => fireEvent.click(mainCard()));
      flush(() => fireEvent.keyDown(mainCard(), { key: "Enter", ctrlKey: true }));
      await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
      expect(space.questionDecisions[0]).toEqual({
        question: "z",
        decision: { kind: "answered", text: "Staging", option: 0 },
      });
    });
  }

  it("does not qualify a digest batch behind a fullscreen AppCard and clears it when it falls to one", async () => {
    desktop();
    serveFiles();
    space.showAppCard(appCard, appHtml);
    space.boards = [boardFixture()];
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    const releaseSnapshot = space.holdCommand("digest_snapshot");
    away();
    const view = await openChat();
    await waitFor(() => expect(view.container.querySelector("textarea")).toBeTruthy());
    const expand = await waitFor(() =>
      within(view.container).getByRole<HTMLButtonElement>("button", {
        name: t("chat.card.fullscreen.enter"),
      }),
    );
    flush(() => fireEvent.click(expand));
    const exit = await waitFor(() =>
      within(view.container).getByRole<HTMLButtonElement>("button", {
        name: t("chat.card.fullscreen.exit"),
      }),
    );
    await waitFor(() => expect(modalStackDepth()).toBe(1));
    await waitFor(() => expect(document.activeElement).toBe(exit));

    // The snapshot resolves behind the fullscreen Card: the card mounts but
    // cannot report itself shown while the modal layer covers the stream.
    flush(() => releaseSnapshot());
    await waitFor(() => expect(view.baseElement.querySelector("[data-digest-card]")).toBeTruthy());
    expect(modalStackDepth()).toBe(1);

    // Dropping to one while still covered withdraws the never-shown batch, so
    // exiting fullscreen does not first-open the last item.
    space.questions = [space.questions[0]!];
    space.resume([]);
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "attention_list").length).toBeGreaterThan(1),
    );
    await waitFor(() => expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull());
    flush(() => fireEvent.click(exit));
    await waitFor(() => expect(modalStackDepth()).toBe(0));
    await drain();
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
  });

  it("reports a covered batch only after the fullscreen AppCard and a stacked dialog exit", async () => {
    desktop();
    serveFiles();
    space.showAppCard(appCard, appHtml);
    space.boards = [boardFixture()];
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    const releaseSnapshot = space.holdCommand("digest_snapshot");
    away();
    const view = await openChat();
    await waitFor(() => expect(view.container.querySelector("textarea")).toBeTruthy());
    const expand = await waitFor(() =>
      within(view.container).getByRole<HTMLButtonElement>("button", {
        name: t("chat.card.fullscreen.enter"),
      }),
    );
    flush(() => fireEvent.click(expand));
    const exit = await waitFor(() =>
      within(view.container).getByRole<HTMLButtonElement>("button", {
        name: t("chat.card.fullscreen.exit"),
      }),
    );
    await waitFor(() => expect(modalStackDepth()).toBe(1));
    await openNewBotFromMenu(view);
    expect(modalStackDepth()).toBe(2);

    flush(() => releaseSnapshot());
    await waitFor(() => expect(view.baseElement.querySelector("[data-digest-card]")).toBeTruthy());
    await drain();
    flush(() => fireEvent.click(exit));
    await waitFor(() => expect(modalStackDepth()).toBe(1));
    await drain();

    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "New Bot" })).toBeNull());
    await waitFor(() => expect(modalStackDepth()).toBe(0));
    const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
    await waitFor(() => expect(waiting().textContent).toContain("2 waiting for you"));

    // The batch reported shown once uncovered, so its last request stays.
    space.questions = [space.questions[0]!];
    space.resume([]);
    await waitFor(() => expect(waiting().textContent).toContain("1 waiting for you"));
    expect(waiting().textContent).toContain("First question");
  });

  it("keeps the digest interactive beside an inline AppCard", async () => {
    desktop();
    serveFiles();
    space.showAppCard(appCard, appHtml);
    space.boards = [boardFixture()];
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    away();
    const view = await openChat();
    await waitFor(() =>
      within(view.container).getByRole<HTMLButtonElement>("button", {
        name: t("chat.card.fullscreen.enter"),
      }),
    );
    expect(modalStackDepth()).toBe(0);
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    await drain();
    await dropToLastWait();
    const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
    await waitFor(() => expect(waiting().textContent).toContain("1 waiting for you"));
    expect(waiting().textContent).toContain("First question");
  });

  it("keeps the digest interactive beside an inline Screen", async () => {
    desktop();
    space.bot.computer = "p5";
    space.boards = [boardFixture()];
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    away();
    const view = await openChat();
    await openInlineScreen(view);
    expect(modalStackDepth()).toBe(0);
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    await drain();
    flush();
    await dropToLastWait();
    const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
    await waitFor(() => expect(waiting().textContent).toContain("1 waiting for you"));
    expect(waiting().textContent).toContain("First question");
  });

  for (const modern of [true, false]) {
    it(`defers a cold-start digest snapshot until the first projection binds its batch (${modern ? "modern" : "legacy"})`, async () => {
      space.legacyAttention = !modern;
      space.questions = [
        question("q1", "h1", "First question"),
        question("q2", "h1", "Second question"),
      ];
      const releaseAttention = space.holdCommand("attention_list");
      const releaseSnapshot = space.holdCommand("digest_snapshot");
      away();
      const view = await openChat();
      await drain();
      await drain();
      // No snapshot left before the first attention projection lands.
      expect(space.holds.digest_snapshot?.length ?? 0).toBe(1);
      flush(() => releaseAttention());
      await waitFor(() => expect(space.holds.digest_snapshot?.length ?? 0).toBe(0));
      await drain();

      // The service replaces the batch while the frozen first answer is on
      // the wire. The old answer must not insert a card for the new batch.
      space.questions = [
        question("x1", "h1", "Replacement one"),
        question("x2", "h1", "Replacement two"),
      ];
      space.digestSnapshot = {
        waiting: 2,
        unread_outcomes: 0,
        backlog: 2,
        summary: "Frozen.",
        summary_source: "fallback",
        fingerprint: "frozen-A",
      };
      emitSummonDismissed();
      await waitFor(() =>
        expect(
          space.asked.filter((name) => name === "attention_list").length,
        ).toBeGreaterThanOrEqual(2),
      );
      await drain();
      await drain();
      flush(() => releaseSnapshot());
      await waitFor(() => expect(space.digestCalls).toBe(1));
      await drain();
      await drain();
      expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();

      // A fresh progress ask opens the replacement batch.
      space.digestSnapshot = null;
      const textarea = element<HTMLTextAreaElement>(view, "textarea");
      flush(() => fireEvent.input(textarea, { target: { value: "show me progress" } }));
      const form = textarea.closest("form");
      if (!form) throw new Error("missing composer form");
      flush(() => fireEvent.submit(form));
      await waitFor(() =>
        expect(element(view, "[data-digest-waiting]").textContent).toContain("Replacement one"),
      );
      expect(element(view, "[data-digest-waiting]").textContent).not.toContain("First question");
      expect(space.digestCalls).toBe(2);
    });
  }

  for (const answerFirst of [true, false]) {
    it(`keeps a same-batch legacy away trigger across a resumed generation (${answerFirst ? "answer-first" : "table-first"})`, async () => {
      space.legacyAttention = true;
      space.questions = [
        question("q1", "h1", "First question"),
        question("q2", "h1", "Second question"),
      ];
      const releaseSnapshot = space.holdCommand("digest_snapshot");
      away();
      const view = await openChat();
      await waitFor(() => expect(space.holds.digest_snapshot?.length ?? 0).toBe(0));
      await drain();

      // A resumed page starts a new generation with the same two members
      // while the new mute table is held.
      const releaseMutes = space.holdCommand("notification_list");
      space.resume([]);
      await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
      await waitFor(() =>
        expect(
          space.asked.filter((name) => name === "attention_list").length,
        ).toBeGreaterThanOrEqual(2),
      );
      await drain();
      if (!answerFirst) {
        releaseMutes();
        await waitFor(() =>
          expect(
            space.asked.filter((name) => name === "notification_list").length,
          ).toBeGreaterThanOrEqual(2),
        );
        await drain();
        await drain();
      }
      space.digestSnapshot = {
        waiting: 2,
        unread_outcomes: 0,
        backlog: 2,
        summary: "Frozen.",
        summary_source: "fallback",
        fingerprint: "frozen-A",
      };
      releaseSnapshot();
      await waitFor(() => expect(space.digestCalls).toBe(1));
      await drain();
      await drain();
      if (answerFirst) {
        // The stale-generation answer is dropped; the original trigger stays
        // parked with its members and re-reads once the table confirms.
        expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
        space.digestSnapshot = null;
        releaseMutes();
        await waitFor(() =>
          expect(element(view, "[data-digest-waiting]").textContent).toContain("First question"),
        );
        expect(space.digestCalls).toBe(2);
      } else {
        space.digestSnapshot = null;
        await waitFor(() =>
          expect(element(view, "[data-digest-waiting]").textContent).toContain("First question"),
        );
        expect(space.digestCalls).toBe(1);
      }
    });
  }

  it("retires a shown card before opening the new batch across a reconnect return", async () => {
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    away();
    const view = await openChat();
    await waitFor(() =>
      expect(element(view, "[data-digest-waiting]").textContent).toContain("First question"),
    );
    const oldFingerprint = element<HTMLElement>(view, "[data-digest-card]").getAttribute(
      "data-digest-fingerprint",
    );
    expect(oldFingerprint).toBeTruthy();
    const handlers = space.handlers;
    if (!handlers) throw new Error("no subscription handlers");
    const commands = FakeCommands.current;
    if (!commands) throw new Error("no fake commands");

    await commands.close();
    space.questions = [
      question("x1", "h1", "Replacement one"),
      question("x2", "h1", "Replacement two"),
    ];
    const realNow = Date.now;
    const spy = vi.spyOn(Date, "now").mockReturnValue(realNow() + 16 * 60_000);
    try {
      flush(() => window.dispatchEvent(new Event("focus")));
    } finally {
      spy.mockRestore();
    }
    await drain();
    await drain();
    expect(space.digestCalls).toBe(1);
    expect(
      element<HTMLElement>(view, "[data-digest-card]").getAttribute("data-digest-fingerprint"),
    ).toBe(oldFingerprint);

    space.deferSubscribeSnapshot = true;
    await commands.subscribe(handlers);
    await drain();
    expect(space.digestCalls).toBe(1);
    space.digestSnapshot = {
      waiting: 2,
      unread_outcomes: 0,
      backlog: 2,
      summary: "New batch.",
      summary_source: "fallback",
      fingerprint: "fp-new-batch",
    };
    space.handlers?.onSnapshot?.([], "32", true);
    await waitFor(() =>
      expect(element(view, "[data-digest-waiting]").textContent).toContain("Replacement one"),
    );
    await waitFor(() => expect(space.digestCalls).toBe(2));
    const newFingerprint = element<HTMLElement>(view, "[data-digest-card]").getAttribute(
      "data-digest-fingerprint",
    );
    expect(newFingerprint).toBe("fp-new-batch");
    expect(newFingerprint).not.toBe(oldFingerprint);
    expect(element(view, "[data-digest-waiting]").textContent).not.toContain("First question");
    space.digestSnapshot = null;
  });

  for (const deliverBefore of [true, false]) {
    it(`waits for a fresh projection before inserting an unshown first-open snapshot across a disconnect (${deliverBefore ? "answer-first" : "projection-first"})`, async () => {
      space.questions = [
        question("q1", "h1", "First question"),
        question("q2", "h1", "Second question"),
      ];
      const releaseSnapshot = space.holdCommand("digest_snapshot");
      away();
      const view = await openChat();
      await waitFor(() => expect(space.holds.digest_snapshot?.length ?? 0).toBe(0));
      await drain();
      expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
      const handlers = space.handlers;
      if (!handlers) throw new Error("no subscription handlers");
      const commands = FakeCommands.current;
      if (!commands) throw new Error("no fake commands");

      await commands.close();
      space.questions = [
        question("x1", "h1", "Replacement one"),
        question("x2", "h1", "Replacement two"),
      ];
      const releaseAttention = space.holdCommand("attention_list");
      space.deferSubscribeSnapshot = true;
      await commands.subscribe(handlers);
      await drain();
      space.handlers?.onSnapshot?.([], "32", true);
      await waitFor(() => expect(space.holds.attention_list?.length ?? 0).toBe(0));

      const seen: boolean[] = [];
      const observer = new MutationObserver((records) => {
        if (cardInserted(records)) seen.push(true);
      });
      observer.observe(document.body, { childList: true, subtree: true });
      try {
        if (!deliverBefore) {
          releaseAttention();
          await waitFor(() =>
            expect(
              space.asked.filter((name) => name === "attention_list").length,
            ).toBeGreaterThanOrEqual(2),
          );
          await drain();
          await drain();
        }
        space.digestSnapshot = {
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          summary: "Frozen.",
          summary_source: "fallback",
          fingerprint: "frozen-A",
        };
        releaseSnapshot();
        await waitFor(() => expect(space.digestCalls).toBe(1));
        await drain();
        await drain();
        expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
        expect(seen).toEqual([]);
        if (deliverBefore) {
          releaseAttention();
          await waitFor(() =>
            expect(
              space.asked.filter((name) => name === "attention_list").length,
            ).toBeGreaterThanOrEqual(2),
          );
          await drain();
          await drain();
        }
        expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
        expect(seen).toEqual([]);
        expect(space.digestCalls).toBe(1);
      } finally {
        observer.disconnect();
        space.digestSnapshot = null;
      }
    });
  }

  it("keeps an already-open deck neutral across two historical pages and three held tables", async () => {
    localStorage.setItem(CURSOR_KEY, "146");
    space.boards = [boardFixture()];
    space.groups = [groupOf("g1", "Launch")];
    space.questions = [
      question("a-muted", "g1", "Muted question"),
      question("z-live", "h1", "Live question"),
    ];
    space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
    space.recentOutcomes = [outcome({ task: "t1", title: "Done one", seq: "10" })];
    const releaseOld = space.holdCommand("notification_list");
    away();
    const view = await openChat();
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());

    // Open the deck before either historical page and while the opening mute
    // read is still held: it is neutral with no card or check.
    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    expect(document.querySelector("[data-triage-finish-title]")?.textContent).toBe(
      "Waiting and progress",
    );
    expect(document.querySelector("[data-triage-card]")).toBeNull();
    expect(document.querySelector("[data-triage-finish-mark]")).toBeNull();

    const releaseFirst = space.holdCommand("notification_list");
    const releaseSecond = space.holdCommand("notification_list");
    space.handlers?.onSnapshot?.(
      [muteEvent("149", { kind: "group", group: "g9" }, true)],
      "149",
      true,
    );
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(1));
    space.handlers?.onSnapshot?.(
      [muteEvent("150", { kind: "group", group: "g1" }, false)],
      "150",
      true,
    );
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    expect(document.querySelector("[data-triage-finish-title]")?.textContent).toBe(
      "Waiting and progress",
    );
    expect(document.querySelector("[data-triage-card]")).toBeNull();

    // The opening read and the first page's read land while the second page's
    // table is still held: the already-open deck stays neutral.
    releaseOld();
    await drain();
    await drain();
    releaseFirst();
    await drain();
    await drain();
    expect(document.querySelector("[data-triage-finish-title]")?.textContent).toBe(
      "Waiting and progress",
    );
    expect(document.querySelector("[data-triage-card]")).toBeNull();
    expect(document.querySelector("[data-triage-finish-mark]")).toBeNull();

    releaseSecond();
    await drain();
    await drain();
    await waitFor(() => expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy());
    expect(document.querySelector('[data-triage-card="a-muted"]')).toBeNull();
    expect(deckDialog().textContent).toContain("1 / 1");
    expect(document.querySelector("[data-triage-finish]")).toBeNull();
  });

  it("keeps a confirmed cleared round when an older count lands late and the follow-up read fails", async () => {
    space.boards = [boardFixture()];
    space.groups = [groupOf("g1", "Launch")];
    space.questions = [question("g-only", "g1", "Group question")];
    space.recentOutcomes = [
      outcome({ task: "t1", title: "Done one", seq: "10" }),
      outcome({ task: "t2", title: "Done two", seq: "11" }),
    ];
    away();
    const view = await openChat();
    const waiting = () => element<HTMLButtonElement>(view, "[data-digest-waiting]");
    await waitFor(() => expect(waiting().textContent).toContain("Group question"));
    flush(() => fireEvent.click(waiting()));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="g-only"]')).toBeTruthy());

    // The Space evaluates the older count of one before the mute and holds
    // that answer before delivery.
    const attentionBefore = space.asked.filter((name) => name === "attention_list").length;
    const releaseAttention = space.holdCommandResult("attention_list");
    emitSummonDismissed();
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "attention_list").length).toBe(
        attentionBefore + 1,
      ),
    );
    space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
    emitMute({ kind: "group", group: "g1" }, true);
    await waitFor(() =>
      expect(
        document.querySelector("[data-triage-finish]")?.getAttribute("data-triage-finish-state"),
      ).toBe("cleared"),
    );
    expect(document.querySelector("[data-triage-finish-mark]")).toBeTruthy();
    expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull();

    // The older count lands, the stale answer is dropped and the follow-up
    // read fails; the cleared round must not come back.
    space.refuse.attention_list = new Error("attention_list unavailable");
    try {
      releaseAttention();
      await waitFor(() =>
        expect(space.asked.filter((name) => name === "attention_list").length).toBe(
          attentionBefore + 2,
        ),
      );
      await new Promise((resolve) => setTimeout(resolve, 160));
      await drain();
      expect(
        document.querySelector("[data-triage-finish]")?.getAttribute("data-triage-finish-state"),
      ).toBe("cleared");
      expect(document.querySelector("[data-triage-finish-title]")?.textContent).toBe("All done");
      expect(document.querySelector("[data-triage-finish-mark]")).toBeTruthy();
      expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull();
      expect(view.baseElement.querySelector("[data-digest-waiting]")).toBeNull();
      expect(space.asked.filter((name) => name === "attention_list").length).toBe(
        attentionBefore + 2,
      );
    } finally {
      delete space.refuse.attention_list;
    }
  });
  it("uses the neutral return label when the last suspended card is confirmed muted", async () => {
    history.replaceState(null, "");
    mobile();
    space.questions = [question("q1", "h1")];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-triage-full-top]")));
    await waitFor(() => expect(returnBar(view)).toBeTruthy());
    expect(returnBar(view)?.textContent).toContain("Back to triage (1 left)");

    flush(() => emitMute({ kind: "bot", bot: "b1" }, true));
    await waitFor(() => expect(returnBar(view)?.textContent).toBe(t("triage.return.resumeZero")));
    expect(returnBar(view)?.textContent).not.toContain("剩 0");
    expect(returnBar(view)?.textContent).not.toContain("(0 left)");
    expect(returnBar(view)?.textContent).not.toContain("Handled");
  });

  for (const mutedGroups of [1, 2]) {
    it(`keeps the suspended remainder trusted across an unconfirmed generation (${mutedGroups} pre-muted group question${mutedGroups > 1 ? "s" : ""})`, async () => {
      history.replaceState(null, "");
      mobile();
      space.boards = [boardFixture()];
      space.groups = [groupOf("g1", "Launch")];
      space.questions = [
        ...Array.from({ length: mutedGroups }, (_, index) =>
          question(`g-muted-${index}`, "g1", `Muted question ${index}`),
        ),
        question("z-live", "h1", "Live question"),
      ];
      space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
      space.recentOutcomes = [outcome({ task: "t1", title: "Done one", seq: "10" })];
      away();
      const view = renderApp();
      await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
      await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
      flush(() => fireEvent.click(inbox(view)));
      await waitFor(() => expect(deckDialog()).toBeTruthy());
      await waitFor(() =>
        expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy(),
      );
      expect(deckDialog().textContent).toContain("1 / 1");
      flush(() => fireEvent.click(element(view, "[data-triage-full-top]")));
      await waitFor(() => expect(returnBar(view)).toBeTruthy());
      expect(returnBar(view)?.textContent).toContain("Back to triage (1 left)");

      // A recovery page invalidates the mute table while the new list already
      // reports the single live wait; the return bar must not count the
      // pre-muted group questions back.
      const releaseMutes = space.holdCommand("notification_list");
      space.handlers?.onSnapshot?.([], "32", true);
      await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
      await drain();
      await drain();
      expect(returnBar(view)?.textContent).toContain("Back to triage (1 left)");
      expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("1");

      releaseMutes();
      await waitFor(() =>
        expect(space.asked.filter((name) => name === "notification_list").length).toBeGreaterThan(
          1,
        ),
      );
      await drain();
      await drain();
      expect(returnBar(view)?.textContent).toContain("Back to triage (1 left)");
      flush(() => fireEvent.click(within(returnBar(view)!).getByRole("button")));
      await waitFor(() => expect(deckDialog()).toBeTruthy());
      await waitFor(() =>
        expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy(),
      );
      expect(deckDialog().textContent).toContain("1 / 1");
      expect(document.body.textContent).not.toContain("0 / 0");
      const directory = within(deckDialog()).getByRole<HTMLButtonElement>("button", {
        name: /1 \/ 1/,
      });
      flush(() => fireEvent.click(directory));
      await waitFor(() =>
        expect(document.querySelector('[data-triage-queue-item="z-live"]')).toBeTruthy(),
      );
      expect(document.querySelector('[data-triage-queue-item="g-muted-0"]')).toBeNull();
      expect(document.body.textContent).not.toContain("0 / 0");
    });
  }

  it("keeps a suspended zero neutral when a confirmed-muted group question turns unknown", async () => {
    history.replaceState(null, "");
    mobile();
    space.boards = [boardFixture()];
    space.groups = [groupOf("g1", "Launch")];
    space.questions = [
      question("g-muted", "g1", "Muted question"),
      question("z-live", "h1", "Live question"),
    ];
    space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
    space.recentOutcomes = [outcome({ task: "t1", title: "Done one", seq: "10" })];
    away();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-triage-full-top]")));
    await waitFor(() => expect(returnBar(view)).toBeTruthy());
    expect(returnBar(view)?.textContent).toContain("Back to triage (1 left)");

    // The live card is truly removed; only the confirmed-muted group question
    // remains, so the round is handled and reports zero.
    space.questions = [question("g-muted", "g1", "Muted question")];
    emitSummonDismissed();
    await waitFor(() => expect(returnBar(view)?.textContent).toContain("Handled"));
    expect(returnBar(view)?.textContent).toContain("View wrap-up");
    expect(returnBar(view)?.textContent).not.toContain("(1 left)");

    // A new generation turns the confirmed mute unknown; the bar must not
    // count that excluded group question back.
    const releaseMutes = space.holdCommand("notification_list");
    space.handlers?.onSnapshot?.([], "33", true);
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    await drain();
    await drain();
    expect(returnBar(view)?.textContent).not.toContain("(1 left)");
    expect(returnBar(view)?.textContent).not.toContain("剩 1");
    releaseMutes();
    await drain();
    await drain();
    expect(returnBar(view)?.textContent).not.toContain("(1 left)");
  });

  for (const replaceWhileDisconnected of [false, true]) {
    it(`does not open the replacement batch after a failed away retry when a shown card is replaced (${replaceWhileDisconnected ? "disconnected" : "connected"})`, async () => {
      space.boards = [boardFixture()];
      space.questions = [
        question("q1", "h1", "First question"),
        question("q2", "h1", "Second question"),
      ];
      away();
      const view = await openChat();
      await waitFor(() =>
        expect(element(view, "[data-digest-waiting]").textContent).toContain("First question"),
      );
      expect(snapshotReads()).toBe(1);

      // A second away return fails while the card stays shown.
      space.refuse.digest_snapshot = new Error("timeout");
      const realNow = Date.now;
      const spy = vi.spyOn(Date, "now").mockReturnValue(realNow());
      try {
        flush(() => window.dispatchEvent(new Event("blur")));
        spy.mockReturnValue(realNow() + 16 * 60_000);
        flush(() => window.dispatchEvent(new Event("focus")));
        await waitFor(() => expect(snapshotReads()).toBe(2));
      } finally {
        spy.mockRestore();
      }
      await drain();
      delete space.refuse.digest_snapshot;
      expect(element(view, "[data-digest-waiting]").textContent).toContain("First question");

      const handlers = space.handlers;
      if (!handlers) throw new Error("no subscription handlers");
      const commands = FakeCommands.current;
      if (!commands) throw new Error("no fake commands");
      space.questions = [
        question("x1", "h1", "Replacement one"),
        question("x2", "h1", "Replacement two"),
      ];
      if (replaceWhileDisconnected) {
        await commands.close();
      } else {
        emitSummonDismissed();
        await waitFor(() =>
          expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull(),
        );
        await drain();
        await drain();
      }
      if (replaceWhileDisconnected) {
        space.deferSubscribeSnapshot = true;
        await commands.subscribe(handlers);
        await drain();
        space.handlers?.onSnapshot?.([], "32", true);
      } else {
        space.deferSubscribeSnapshot = true;
        await commands.close();
        await commands.subscribe(handlers);
        await drain();
        space.handlers?.onSnapshot?.([], "32", true);
      }
      await waitFor(() => expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull());
      await drain();
      await drain();
      expect(snapshotReads()).toBe(2);
      expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();

      // A 7-minute return is not a new trigger either.
      const spy7 = vi.spyOn(Date, "now").mockReturnValue(realNow());
      try {
        flush(() => window.dispatchEvent(new Event("blur")));
        spy7.mockReturnValue(realNow() + 7 * 60_000);
        flush(() => window.dispatchEvent(new Event("focus")));
      } finally {
        spy7.mockRestore();
      }
      await drain();
      await drain();
      expect(snapshotReads()).toBe(2);
      expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
    });
  }

  it("keeps a queued progress ask bound to its own four members when only the old pair leaves", async () => {
    space.boards = [boardFixture()];
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    const releaseA = space.holdCommand("digest_snapshot");
    away();
    const view = await openChat();
    await waitFor(() => expect(space.holds.digest_snapshot?.length ?? 0).toBe(0));
    await drain();

    // A complete calibration grows the batch to four questions.
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
      question("x1", "h1", "Replacement one"),
      question("x2", "h1", "Replacement two"),
    ];
    emitSummonDismissed();
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "attention_list").length).toBeGreaterThanOrEqual(
        2,
      ),
    );
    await drain();
    await drain();

    // The real progress ask queues behind the frozen first read with the four
    // members it observed.
    submitProgressAsk(view);
    await drain();
    expect(space.holds.digest_snapshot?.length ?? 0).toBe(0);

    // Only the old pair leaves; x never left the queued ask's batch.
    space.questions = [
      question("x1", "h1", "Replacement one"),
      question("x2", "h1", "Replacement two"),
    ];
    emitSummonDismissed();
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "attention_list").length).toBeGreaterThanOrEqual(
        3,
      ),
    );
    await drain();
    await drain();
    releaseA();
    await waitFor(() => expect(snapshotReads()).toBe(2));
    await waitFor(() =>
      expect(element(view, "[data-digest-waiting]").textContent).toContain("Replacement one"),
    );
    expect(element(view, "[data-digest-card]").textContent).toContain("Latest updates");
    expect(element(view, "[data-digest-waiting]").textContent).not.toContain("First question");
  });

  it("revokes a queued progress ask when its own batch is fully replaced even if it returns", async () => {
    space.boards = [boardFixture()];
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    const releaseA = space.holdCommand("digest_snapshot");
    away();
    const view = await openChat();
    await waitFor(() => expect(space.holds.digest_snapshot?.length ?? 0).toBe(0));
    await drain();

    space.questions = [
      question("x1", "h1", "Replacement one"),
      question("x2", "h1", "Replacement two"),
    ];
    emitSummonDismissed();
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "attention_list").length).toBeGreaterThanOrEqual(
        2,
      ),
    );
    await drain();
    await drain();

    submitProgressAsk(view);
    await drain();

    space.questions = [question("y1", "h1", "Other one"), question("y2", "h1", "Other two")];
    emitSummonDismissed();
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "attention_list").length).toBeGreaterThanOrEqual(
        3,
      ),
    );
    await drain();
    await drain();
    space.questions = [
      question("x1", "h1", "Replacement one"),
      question("x2", "h1", "Replacement two"),
    ];
    emitSummonDismissed();
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "attention_list").length).toBeGreaterThanOrEqual(
        4,
      ),
    );
    await drain();
    await drain();
    releaseA();
    await drain();
    await drain();
    await new Promise((resolve) => setTimeout(resolve, 160));
    await drain();
    expect(snapshotReads()).toBe(1);
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
  });

  it("replaces a revoked queued progress ask with a later real away return", async () => {
    space.boards = [boardFixture()];
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    const releaseA = space.holdCommand("digest_snapshot");
    away();
    const view = await openChat();
    await waitFor(() => expect(space.holds.digest_snapshot?.length ?? 0).toBe(0));
    await drain();

    space.questions = [
      question("x1", "h1", "Replacement one"),
      question("x2", "h1", "Replacement two"),
    ];
    emitSummonDismissed();
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "attention_list").length).toBeGreaterThanOrEqual(
        2,
      ),
    );
    await drain();
    await drain();

    submitProgressAsk(view);
    await drain();
    space.questions = [question("y1", "h1", "Other one"), question("y2", "h1", "Other two")];
    emitSummonDismissed();
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "attention_list").length).toBeGreaterThanOrEqual(
        3,
      ),
    );
    await drain();
    await drain();

    const realNow = Date.now;
    const spy = vi.spyOn(Date, "now").mockReturnValue(realNow());
    try {
      flush(() => window.dispatchEvent(new Event("blur")));
      spy.mockReturnValue(realNow() + 16 * 60_000);
      flush(() => window.dispatchEvent(new Event("focus")));
    } finally {
      spy.mockRestore();
    }
    await drain();
    await drain();
    expect(snapshotReads()).toBe(0);

    releaseA();
    await waitFor(() => expect(snapshotReads()).toBe(2));
    await waitFor(() =>
      expect(element(view, "[data-digest-card]").getAttribute("data-digest-fingerprint")).toBe(
        "fake-2-",
      ),
    );
    expect(element(view, "[data-digest-card]").textContent).toContain("While you were away");
    expect(element(view, "[data-digest-waiting]").textContent).toContain("Other one");
    expect(element(view, "[data-digest-waiting]").textContent).not.toContain("First question");
  });

  for (const answerAfterTable of [false, true]) {
    it(`opens the replacement batch for a real progress ask while the old legacy card is hidden (${answerAfterTable ? "answer-after" : "answer-before"})`, async () => {
      space.legacyAttention = true;
      space.boards = [boardFixture()];
      space.questions = [
        question("q1", "h1", "First question"),
        question("q2", "h1", "Second question"),
      ];
      away();
      const view = await openChat();
      await waitFor(() =>
        expect(element(view, "[data-digest-waiting]").textContent).toContain("First question"),
      );
      expect(snapshotReads()).toBe(1);

      // The service replaces the batch; the recovery page invalidates the mute
      // table while the new table is held, so the old card is hidden.
      space.questions = [
        question("x1", "h1", "Replacement one"),
        question("x2", "h1", "Replacement two"),
      ];
      const releaseMutes = space.holdCommand("notification_list");
      space.handlers?.onSnapshot?.([], "32", true);
      await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
      await drain();
      await drain();
      expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
      expect(snapshotReads()).toBe(1);

      const releaseSnapshot = answerAfterTable ? space.holdCommand("digest_snapshot") : null;
      submitProgressAsk(view);
      if (answerAfterTable) {
        await waitFor(() => expect(space.holds.digest_snapshot?.length ?? 0).toBe(0));
      } else {
        await waitFor(() => expect(snapshotReads()).toBe(2));
        await drain();
        await drain();
      }
      releaseMutes();
      await waitFor(() =>
        expect(space.asked.filter((name) => name === "notification_list").length).toBeGreaterThan(
          1,
        ),
      );
      await drain();
      await drain();
      releaseSnapshot?.();
      await waitFor(() =>
        expect(element(view, "[data-digest-waiting]").textContent).toContain("Replacement one"),
      );
      expect(element(view, "[data-digest-card]").textContent).toContain("Latest updates");
      expect(element(view, "[data-digest-waiting]").textContent).not.toContain("First question");
      expect(snapshotReads()).toBe(answerAfterTable ? 2 : 3);
    });
  }

  it("opens the replacement batch for a 16-minute return while the old legacy card is hidden", async () => {
    space.legacyAttention = true;
    space.boards = [boardFixture()];
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    away();
    const view = await openChat();
    await waitFor(() =>
      expect(element(view, "[data-digest-waiting]").textContent).toContain("First question"),
    );
    expect(snapshotReads()).toBe(1);

    space.questions = [
      question("x1", "h1", "Replacement one"),
      question("x2", "h1", "Replacement two"),
    ];
    const releaseMutes = space.holdCommand("notification_list");
    space.handlers?.onSnapshot?.([], "32", true);
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    await drain();
    await drain();
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();

    const realNow = Date.now;
    const spy = vi.spyOn(Date, "now").mockReturnValue(realNow());
    try {
      flush(() => window.dispatchEvent(new Event("blur")));
      spy.mockReturnValue(realNow() + 16 * 60_000);
      flush(() => window.dispatchEvent(new Event("focus")));
    } finally {
      spy.mockRestore();
    }
    await drain();
    await drain();
    // The return waits for the fresh table instead of reading the old batch.
    expect(snapshotReads()).toBe(1);
    releaseMutes();
    await waitFor(() =>
      expect(element(view, "[data-digest-waiting]").textContent).toContain("Replacement one"),
    );
    expect(element(view, "[data-digest-card]").textContent).toContain("While you were away");
    expect(element(view, "[data-digest-waiting]").textContent).not.toContain("First question");
    expect(snapshotReads()).toBe(2);
  });

  it("keeps the newer explicit ask title over an earlier parked legacy away trigger", async () => {
    space.legacyAttention = true;
    space.boards = [boardFixture()];
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    const releaseA = space.holdCommand("digest_snapshot");
    away();
    const view = await openChat();
    await waitFor(() => expect(space.holds.digest_snapshot?.length ?? 0).toBe(0));
    await drain();

    // A resumed page starts a new generation while the mute table is held;
    // releasing the old answer parks the away trigger.
    const releaseMutes = space.holdCommand("notification_list");
    space.resume([]);
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    await drain();
    releaseA();
    await waitFor(() => expect(space.digestCalls).toBe(1));
    await drain();
    await drain();
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();

    // A real progress ask freezes its read, then the table confirms first.
    const releaseB = space.holdCommand("digest_snapshot");
    submitProgressAsk(view);
    await waitFor(() => expect(space.holds.digest_snapshot?.length ?? 0).toBe(0));
    await drain();
    releaseMutes();
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "notification_list").length).toBeGreaterThan(1),
    );
    await drain();
    await drain();
    expect(snapshotReads()).toBe(1);
    releaseB();
    await waitFor(() =>
      expect(element(view, "[data-digest-waiting]").textContent).toContain("First question"),
    );
    expect(element(view, "[data-digest-card]").textContent).toContain("Latest updates");
    expect(element(view, "[data-digest-card]").textContent).not.toContain("While you were away");
    expect(snapshotReads()).toBe(2);
    expect(space.digestCalls).toBe(2);
  });

  for (const minutes of [7, 16]) {
    it(`defers a shown legacy card's background refresh until the fresh projection (${minutes} min)`, async () => {
      space.legacyAttention = true;
      space.boards = [boardFixture()];
      space.questions = [
        question("q1", "h1", "First question"),
        question("q2", "h1", "Second question"),
      ];
      away();
      const view = await openChat();
      await waitFor(() =>
        expect(element(view, "[data-digest-waiting]").textContent).toContain("First question"),
      );
      expect(snapshotReads()).toBe(1);

      const handlers = space.handlers;
      if (!handlers) throw new Error("no subscription handlers");
      const commands = FakeCommands.current;
      if (!commands) throw new Error("no fake commands");
      await commands.close();
      space.questions = [
        question("x1", "h1", "Replacement one"),
        question("x2", "h1", "Replacement two"),
      ];
      const releaseAttention = space.holdCommand("attention_list");
      space.deferSubscribeSnapshot = true;
      await commands.subscribe(handlers);
      await drain();
      space.handlers?.onSnapshot?.([], "32", true);
      await waitFor(() => expect(space.holds.attention_list?.length ?? 0).toBe(0));
      await drain();
      await drain();

      const realNow = Date.now;
      const spy = vi.spyOn(Date, "now").mockReturnValue(realNow());
      try {
        flush(() => window.dispatchEvent(new Event("blur")));
        spy.mockReturnValue(realNow() + minutes * 60_000);
        flush(() => window.dispatchEvent(new Event("focus")));
      } finally {
        spy.mockRestore();
      }
      await drain();
      await drain();
      // Before the fresh projection lands no snapshot read runs against q.
      expect(snapshotReads()).toBe(1);
      releaseAttention();
      await drain();
      await drain();
      if (minutes === 7) {
        await waitFor(() =>
          expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull(),
        );
        expect(snapshotReads()).toBe(1);
        expect(document.body.textContent).not.toContain("First question");
      } else {
        await waitFor(() =>
          expect(element(view, "[data-digest-waiting]").textContent).toContain("Replacement one"),
        );
        expect(element(view, "[data-digest-card]").textContent).toContain("While you were away");
        expect(element(view, "[data-digest-waiting]").textContent).not.toContain("First question");
        expect(snapshotReads()).toBe(2);
      }
    });
  }

  it("reports the current explicit remainder when the new list drops from two to one while the table is held", async () => {
    history.replaceState(null, "");
    mobile();
    space.boards = [boardFixture()];
    space.groups = [groupOf("g1", "Launch")];
    space.questions = [
      question("g-live", "g1", "Group question"),
      question("z-live", "h1", "Live question"),
    ];
    space.recentOutcomes = [outcome({ task: "t1", title: "Done one", seq: "10" })];
    away();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    await waitFor(() => expect(element(view, "[data-digest-waiting]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-digest-waiting]")));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="g-live"]')).toBeTruthy());
    flush(() => fireEvent.keyDown(document.body, { key: "j" }));
    await waitFor(() => expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-triage-full-top]")));
    await waitFor(() => expect(returnBar(view)).toBeTruthy());
    expect(returnBar(view)?.textContent).toContain("Back to triage (2 left)");

    // The service muted the group; no live event arrives and the recovery page
    // carries an explicit new total of one while the mute table is held.
    space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
    const releaseMutes = space.holdCommand("notification_list");
    space.handlers?.onSnapshot?.([], "32", true);
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    await drain();
    await drain();
    expect(returnBar(view)?.textContent).toContain("Back to triage (1 left)");
    expect(returnBar(view)?.textContent).not.toContain("2 left");
    expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("1");

    // A refused table and an unrelated calibration do not bring the older
    // trusted count back.
    space.refuse.notification_list = new Error("notification_list unavailable");
    releaseMutes();
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "notification_list").length).toBeGreaterThan(1),
    );
    await drain();
    await drain();
    expect(returnBar(view)?.textContent).toContain("Back to triage (1 left)");
    emitSummonDismissed();
    await drain();
    await drain();
    expect(returnBar(view)?.textContent).toContain("Back to triage (1 left)");
    delete space.refuse.notification_list;
    space.handlers?.onSnapshot?.([], "33", true);
    await drain();
    await drain();
    expect(returnBar(view)?.textContent).toContain("Back to triage (1 left)");

    flush(() => fireEvent.click(within(returnBar(view)!).getByRole("button")));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="z-live"]')).toBeTruthy());
    expect(deckDialog().textContent).toContain("1 / 1");
    expect(document.body.textContent).not.toContain("0 / 0");
    flush(() =>
      fireEvent.click(
        within(deckDialog()).getByRole("button", { name: /Queue 1 \/ 1|队列目录 1 \/ 1/ }),
      ),
    );
    await waitFor(() =>
      expect(document.querySelector('[data-triage-queue-item="z-live"]')).toBeTruthy(),
    );
    expect(document.querySelector('[data-triage-queue-item="g-live"]')).toBeNull();
  });

  for (const scenario of [
    {
      name: "same-member drop",
      initial: ["a", "z"],
      before: 4,
      after: ["z"],
      afterTotal: 3,
      expected: "3",
    },
    {
      name: "same total with swapped members",
      initial: ["a", "z"],
      before: 4,
      after: ["z"],
      afterTotal: 4,
      expected: "4",
    },
    {
      name: "unhydrated total with no local members",
      initial: ["a"],
      before: 4,
      after: [],
      afterTotal: 3,
      expected: "3",
    },
    {
      name: "explicit one with no local members keeps the finish neutral",
      initial: ["a"],
      before: 2,
      after: [],
      afterTotal: 1,
      expected: "1",
    },
    {
      name: "trusted floor for a surviving member",
      initial: ["a", "z"],
      before: 2,
      after: ["z"],
      afterTotal: 1,
      expected: "1",
    },
  ]) {
    it(`AD3 a new list landing before the question receipt never double-deducts (${scenario.name})`, async () => {
      history.replaceState(null, "");
      mobile();
      space.questions = scenario.initial.map((id) => question(id, "h1", `${id} question`));
      space.waitingRequestsOverride = scenario.before;
      away();
      const view = renderApp();
      await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
      flush(() => fireEvent.click(rosterRow(view, "Scout")));
      await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
      await waitFor(() =>
        expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe(
          String(scenario.before),
        ),
      );
      flush(() => fireEvent.click(inbox(view)));
      await waitFor(() => expect(deckDialog()).toBeTruthy());
      await waitFor(() => expect(document.querySelector('[data-triage-card="a"]')).toBeTruthy());
      const releaseWrite = space.holdCommandResult("question_decide");
      flush(() =>
        fireEvent.click(
          within(document.querySelector<HTMLElement>('[data-triage-card="a"]')!).getByRole(
            "button",
            { name: /Staging/ },
          ),
        ),
      );
      await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
      // The Space has already computed the answer and emitted its event, but
      // its receipt is still on the wire. A newer attention list lands first.
      space.questions = scenario.after.map((id) => question(id, "h1", `${id} question`));
      space.waitingRequestsOverride = scenario.afterTotal;
      space.handlers?.onSnapshot?.([], "32", true);
      await waitFor(() =>
        expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe(
          scenario.expected,
        ),
      );
      releaseWrite();
      await new Promise((resolve) => setTimeout(resolve, 620));
      await drain();
      await drain();
      expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe(
        scenario.expected,
      );
      if (scenario.after.length === 0) {
        const finish = document.querySelector<HTMLElement>("[data-triage-finish]");
        expect(finish?.getAttribute("data-triage-finish-state")).toBe("preview");
        expect(document.querySelector("[data-triage-finish-mark]")).toBeNull();
        expect(deckDialog().textContent).not.toContain("All done");
      } else {
        flush(() => fireEvent.click(element(view, "[data-triage-full-top]")));
        await waitFor(() => expect(returnBar(view)).toBeTruthy());
        expect(returnBar(view)?.textContent).toContain(
          `Back to triage (${scenario.expected} left)`,
        );
      }
    });
  }

  it("AD3 a receipt landing before the new list deducts once and lets the newer total take over", async () => {
    history.replaceState(null, "");
    mobile();
    space.questions = [question("a", "h1", "a question"), question("z", "h1", "z question")];
    space.waitingRequestsOverride = 4;
    away();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    await waitFor(() =>
      expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("4"),
    );
    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="a"]')).toBeTruthy());
    const releaseWrite = space.holdCommandResult("question_decide");
    flush(() =>
      fireEvent.click(
        within(document.querySelector<HTMLElement>('[data-triage-card="a"]')!).getByRole("button", {
          name: /Staging/,
        }),
      ),
    );
    await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
    releaseWrite();
    await waitFor(() =>
      expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("3"),
    );
    // The new list drops the answered request; its explicit total already
    // excludes it, so the migrated local success must not deduct a second time.
    space.questions = [question("z", "h1", "z question")];
    space.waitingRequestsOverride = 3;
    space.handlers?.onSnapshot?.([], "32", true);
    await drain();
    await drain();
    await new Promise((resolve) => setTimeout(resolve, 620));
    await drain();
    expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("3");
  });

  for (const scenario of [
    {
      name: "two hydrated rows with one already excluded from an explicit three",
      questions: ["a", "z"],
      before: 4,
      after: 3,
      expected: "3",
      finishPreview: false,
    },
    {
      name: "only a raw row already excluded from an explicit one",
      questions: ["a"],
      before: 2,
      after: 1,
      expected: "1",
      finishPreview: true,
    },
  ]) {
    it(`AE3 a raw row excluded by the explicit total is not deducted again after the receipt (${scenario.name})`, async () => {
      history.replaceState(null, "");
      mobile();
      space.groups = [groupOf("g1", "Launch")];
      space.questions = scenario.questions.map((id) =>
        question(id, id === "a" ? "g1" : "h1", `${id} question`),
      );
      space.waitingRequestsOverride = scenario.before;
      away();
      const view = renderApp();
      await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
      flush(() => fireEvent.click(rosterRow(view, "Scout")));
      await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
      await waitFor(() =>
        expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe(
          String(scenario.before),
        ),
      );
      flush(() => fireEvent.click(inbox(view)));
      await waitFor(() => expect(deckDialog()).toBeTruthy());
      await waitFor(() => expect(document.querySelector('[data-triage-card="a"]')).toBeTruthy());
      const releaseWrite = space.holdCommand("question_decide");
      flush(() =>
        fireEvent.click(
          within(document.querySelector<HTMLElement>('[data-triage-card="a"]')!).getByRole(
            "button",
            { name: /Production/ },
          ),
        ),
      );
      flush(() =>
        fireEvent.click(
          within(document.querySelector<HTMLElement>('[data-triage-card="a"]')!).getByRole(
            "button",
            { name: "Send" },
          ),
        ),
      );
      // The Space already muted the Group; its explicit total excludes a even
      // though the raw list still names both rows. Confirm the table and
      // deliver the new list while the write receipt is still held.
      space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
      space.waitingRequestsOverride = scenario.after;
      const releaseList = space.holdCommandResult("attention_list");
      const tableReads = () => space.asked.filter((name) => name === "notification_list").length;
      const tableBefore = tableReads();
      space.handlers?.onSnapshot?.([], "32", true);
      await waitFor(() => expect(tableReads()).toBeGreaterThan(tableBefore));
      await drain();
      await drain();
      releaseList();
      await waitFor(() =>
        expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe(
          scenario.expected,
        ),
      );
      await drain();
      if (!scenario.finishPreview) {
        await waitFor(() => expect(document.querySelector('[data-triage-card="z"]')).toBeTruthy());
        flush(() => fireEvent.keyDown(document.body, { key: "o" }));
        await waitFor(() => expect(returnBar(view)).toBeTruthy());
        expect(returnBar(view)?.textContent).toContain(
          `Back to triage (${scenario.expected} left)`,
        );
        await waitFor(() =>
          expect(element(view, "[data-digest-waiting]").textContent).toContain(
            `${scenario.expected} waiting for you`,
          ),
        );
      } else {
        await waitFor(() =>
          expect(document.querySelector<HTMLElement>("[data-triage-finish]")).toBeTruthy(),
        );
        expect(
          document
            .querySelector<HTMLElement>("[data-triage-finish]")
            ?.getAttribute("data-triage-finish-state"),
        ).toBe("preview");
        expect(document.querySelector("[data-triage-finish-mark]")).toBeNull();
        expect(deckDialog().textContent).not.toContain("All done");
      }

      // Release the write receipt: it settles its own round, but the already
      // excluded raw row cannot be deducted a second time from the total.
      const releaseAfterList = space.holdCommandResult("attention_list");
      releaseWrite();
      await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
      await new Promise((resolve) => setTimeout(resolve, 690));
      await drain();
      await drain();
      expect(space.questionDecisions).toHaveLength(1);
      expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe(
        scenario.expected,
      );
      // Unmuting the Group after the projection excluded it does not turn the
      // old receipt into a deduction either: the projection stays muted-at-
      // projection until the next explicit list arrives.
      emitMute({ kind: "group", group: "g1" }, false);
      await drain();
      await drain();
      expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe(
        scenario.expected,
      );
      releaseAfterList();
      await drain();
      await drain();
      expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe(
        scenario.expected,
      );
      if (scenario.finishPreview) {
        expect(
          document
            .querySelector<HTMLElement>("[data-triage-finish]")
            ?.getAttribute("data-triage-finish-state"),
        ).toBe("preview");
        expect(document.querySelector("[data-triage-finish-mark]")).toBeNull();
        expect(deckDialog().textContent).not.toContain("All done");
      } else {
        expect(returnBar(view)?.textContent).toContain(
          `Back to triage (${scenario.expected} left)`,
        );
        expect(element(view, "[data-digest-waiting]").textContent).toContain(
          `${scenario.expected} waiting for you`,
        );
      }
      // A later calibration keeps the same explicit total.
      space.handlers?.onSnapshot?.([], "33", true);
      await drain();
      await drain();
      await new Promise((resolve) => setTimeout(resolve, 120));
      await drain();
      expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe(
        scenario.expected,
      );
    });
  }

  it("AE3 a held mute table never turns a cross-generation receipt into a cleared check", async () => {
    history.replaceState(null, "");
    mobile();
    space.groups = [groupOf("g1", "Launch")];
    space.questions = [question("a", "g1", "Group question"), question("z", "h1", "Live question")];
    away();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    await waitFor(() =>
      expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("2"),
    );
    await waitFor(() => expect(element(view, "[data-digest-waiting]")).toBeTruthy());
    await new Promise((resolve) => setTimeout(resolve, 40));
    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="a"]')).toBeTruthy());
    const releaseWrite = space.holdCommand("question_decide");
    flush(() =>
      fireEvent.click(
        within(document.querySelector<HTMLElement>('[data-triage-card="a"]')!).getByRole("button", {
          name: /Production/,
        }),
      ),
    );
    flush(() =>
      fireEvent.click(
        within(document.querySelector<HTMLElement>('[data-triage-card="a"]')!).getByRole("button", {
          name: "Send",
        }),
      ),
    );
    // Another device muted the Group; the new list drops the explicit total to
    // one, but the mute table read is still held, so the projection cannot
    // prove which raw row it counted.
    space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
    const releaseTable = space.holdCommand("notification_list");
    space.handlers?.onSnapshot?.([], "32", true);
    await waitFor(() =>
      expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("1"),
    );
    await drain();
    releaseWrite();
    await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
    await new Promise((resolve) => setTimeout(resolve, 690));
    await drain();
    await drain();
    expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("1");
    expect(element(view, "[data-digest-waiting]").textContent).toContain("1 waiting for you");
    expect(
      document
        .querySelector<HTMLElement>("[data-triage-finish]")
        ?.getAttribute("data-triage-finish-state"),
    ).not.toBe("cleared");
    expect(document.querySelector("[data-triage-finish-mark]")).toBeNull();
    // Confirming the table now resolves the uncertainty: z remains the one
    // wait, and the card/inbox agree without a double deduction.
    releaseTable();
    await waitFor(() => expect(document.querySelector('[data-triage-card="z"]')).toBeTruthy());
    await drain();
    expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("1");
    expect(element(view, "[data-digest-waiting]").textContent).toContain("1 waiting for you");
  });

  it("AE3 a refused mute table keeps the explicit total and converges on the next list", async () => {
    history.replaceState(null, "");
    mobile();
    space.groups = [groupOf("g1", "Launch")];
    space.questions = [question("a", "g1", "Group question"), question("z", "h1", "Live question")];
    away();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    await waitFor(() =>
      expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("2"),
    );
    await waitFor(() => expect(element(view, "[data-digest-waiting]")).toBeTruthy());
    await new Promise((resolve) => setTimeout(resolve, 40));
    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="a"]')).toBeTruthy());
    const releaseWrite = space.holdCommand("question_decide");
    flush(() =>
      fireEvent.click(
        within(document.querySelector<HTMLElement>('[data-triage-card="a"]')!).getByRole("button", {
          name: /Production/,
        }),
      ),
    );
    flush(() =>
      fireEvent.click(
        within(document.querySelector<HTMLElement>('[data-triage-card="a"]')!).getByRole("button", {
          name: "Send",
        }),
      ),
    );
    space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
    const releaseTable = space.holdCommand("notification_list");
    space.handlers?.onSnapshot?.([], "32", true);
    await waitFor(() =>
      expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("1"),
    );
    await drain();
    releaseWrite();
    await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
    await new Promise((resolve) => setTimeout(resolve, 690));
    await drain();
    await drain();
    expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("1");
    expect(element(view, "[data-digest-waiting]").textContent).toContain("1 waiting for you");
    // The table read is refused: the unproven inclusion stays unproven and the
    // count does not drop or show a cleared round.
    space.refuse.notification_list = new Error("notification_list unavailable");
    const tableReadsBeforeRefuse = space.asked.filter(
      (name) => name === "notification_list",
    ).length;
    releaseTable();
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "notification_list").length).toBeGreaterThan(
        tableReadsBeforeRefuse,
      ),
    );
    await drain();
    await drain();
    expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("1");
    expect(element(view, "[data-digest-waiting]").textContent).toContain("1 waiting for you");
    expect(document.querySelector("[data-triage-finish-mark]")).toBeNull();
    expect(deckDialog().textContent).not.toContain("All done");
    // A later successful table/list confirms the mute and keeps the one wait.
    delete space.refuse.notification_list;
    space.handlers?.onSnapshot?.([], "33", true);
    await waitFor(() => expect(document.querySelector('[data-triage-card="z"]')).toBeTruthy());
    await drain();
    await drain();
    expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("1");
    expect(element(view, "[data-digest-waiting]").textContent).toContain("1 waiting for you");
  });

  it("AE4 a real Task round swap without an empty list clears the old reply draft", async () => {
    history.replaceState(null, "");
    mobile();
    space.boards = [boardFixture()];
    space.attentionTaskRequests = [
      taskRequestRound("10", "2026-01-01T09:00:00.000Z", "First round reason", "First round"),
    ];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    await waitFor(() =>
      expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("1"),
    );
    flush(() => fireEvent.click(inbox(view)));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() =>
      expect(document.querySelector('[data-triage-card="task:t1"]')).toBeTruthy(),
    );
    const reply = () =>
      document.querySelector<HTMLTextAreaElement>(
        '[data-triage-card="task:t1"] textarea[name="triage_reply"]',
      )!;
    flush(() => fireEvent.input(reply(), { target: { value: "1234567890123" } }));
    expect(reply().value).toBe("1234567890123");
    // No empty-list gap: the same Task key immediately reports a new round.
    space.attentionTaskRequests = [
      taskRequestRound("11", "2026-01-01T09:05:00.000Z", "Second round reason", "Second round"),
    ];
    const attentionReads = () => space.asked.filter((name) => name === "attention_list").length;
    const readsBefore = attentionReads();
    space.handlers?.onSnapshot?.([], "32", true);
    await waitFor(() => expect(attentionReads()).toBeGreaterThan(readsBefore));
    await drain();
    await waitFor(() => expect(deckDialog().textContent).toContain("Second round reason"));
    expect(deckDialog().textContent).not.toContain("First round reason");
    expect(
      document.querySelector<HTMLTextAreaElement>(
        '[data-triage-card="task:t1"] textarea[name="triage_reply"]',
      )?.value,
    ).toBe("");
    flush(() =>
      fireEvent.click(
        within(deckDialog()).getByRole("button", {
          name: /Queue \d+ \/ \d+|队列目录/,
        }),
      ),
    );
    await waitFor(() =>
      expect(document.querySelector('[data-triage-queue-item="task:t1"]')).toBeTruthy(),
    );
  });

  for (const timing of ["in-flight", "during-receipt", "after-receipt"] as const) {
    it(`AE4 a real Task round stays reachable when the next round arrives ${timing}`, async () => {
      history.replaceState(null, "");
      mobile();
      space.boards = [boardFixture()];
      space.attentionTaskRequests = [
        taskRequestRound("20", "2026-01-01T09:00:00.000Z", "Old round reason", "Old round"),
      ];
      const view = renderApp();
      await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
      flush(() => fireEvent.click(rosterRow(view, "Scout")));
      await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
      await waitFor(() =>
        expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("1"),
      );
      flush(() => fireEvent.click(inbox(view)));
      await waitFor(() => expect(deckDialog()).toBeTruthy());
      await waitFor(() =>
        expect(document.querySelector('[data-triage-card="task:t1"]')).toBeTruthy(),
      );
      const reply = () =>
        document.querySelector<HTMLTextAreaElement>(
          '[data-triage-card="task:t1"] textarea[name="triage_reply"]',
        )!;
      flush(() => fireEvent.input(reply(), { target: { value: "1234567890123" } }));
      const releaseWrite =
        timing === "in-flight" ? space.holdCommandResult("summon_dismiss") : null;
      flush(() =>
        fireEvent.click(within(deckDialog()).getByRole("button", { name: t("triage.ack") })),
      );
      await waitFor(() =>
        expect(space.asked.filter((name) => name === "summon_dismiss")).toHaveLength(1),
      );
      if (timing === "during-receipt") {
        await new Promise((resolve) => setTimeout(resolve, 30));
      } else if (timing === "after-receipt") {
        await new Promise((resolve) => setTimeout(resolve, 790));
      }
      space.attentionTaskRequests = [
        taskRequestRound("21", "2026-01-01T09:05:00.000Z", "New round reason", "New round"),
      ];
      const attentionReads = () => space.asked.filter((name) => name === "attention_list").length;
      const readsBefore = attentionReads();
      space.handlers?.onSnapshot?.([], "33", true);
      await waitFor(() => expect(attentionReads()).toBeGreaterThan(readsBefore));
      await drain();
      await waitFor(() => expect(deckDialog().textContent).toContain("New round reason"), {
        timeout: 2_000,
      });
      expect(deckDialog().textContent).not.toContain("Old round reason");
      expect(
        document.querySelector<HTMLTextAreaElement>(
          '[data-triage-card="task:t1"] textarea[name="triage_reply"]',
        )?.value,
      ).toBe("");
      releaseWrite?.();
      await new Promise((resolve) => setTimeout(resolve, 700));
      await drain();
      expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("1");
      expect(document.querySelector('[data-triage-card="task:t1"]')).toBeTruthy();
      expect(deckDialog().textContent).toContain("New round reason");
      expect(
        document.querySelector<HTMLTextAreaElement>(
          '[data-triage-card="task:t1"] textarea[name="triage_reply"]',
        )?.value,
      ).toBe("");
      expect(document.querySelector("[data-triage-finish-mark]")).toBeNull();
    });
  }

  for (const answerFirst of [true, false]) {
    it(`AE6 a held mute table on the answer-first path still renames the last-item card with two reads and no diagnostic (${answerFirst ? "answer-first" : "table-first"})`, async () => {
      desktop();
      space.legacyAttention = true;
      space.questions = [
        question("q1", "h1", "First question"),
        question("q2", "h1", "Second question"),
      ];
      away();
      const view = await openChat();
      await waitFor(() =>
        expect(element(view, "[data-digest-waiting]").textContent).toContain("First question"),
      );
      expect(snapshotReads()).toBe(1);
      expect(element(view, "[data-digest-card]").getAttribute("data-digest-fingerprint")).toBe(
        "fake-2-",
      );
      expect(element(view, "[data-digest-card]").textContent).toContain("While you were away");
      // Hold only the mute table; the recovery page starts a new list read.
      const releaseTable = space.holdCommand("notification_list");
      space.handlers?.onSnapshot?.([], "32", true);
      const listReads = () => space.asked.filter((name) => name === "attention_list").length;
      const listBefore = listReads();
      await waitFor(() => expect(listReads()).toBeGreaterThan(listBefore));
      await drain();
      // The real composer ask holds its computed second snapshot while q2 is
      // removed and an unrelated event calibrates the list.
      const releaseAsk = space.holdCommandResult("digest_snapshot");
      submitProgressAsk(view);
      await waitFor(() => expect(snapshotReads()).toBe(2));
      await waitFor(() => expect(space.resultHolds.digest_snapshot?.length ?? 0).toBe(0));
      space.questions = [question("q1", "h1", "First question")];
      const listAfterDelete = listReads();
      emitSummonDismissed();
      await waitFor(() => expect(listReads()).toBeGreaterThan(listAfterDelete));
      await drain();
      await drain();
      if (answerFirst) {
        releaseAsk();
        await new Promise((resolve) => setTimeout(resolve, 180));
        releaseTable();
      } else {
        releaseTable();
        await new Promise((resolve) => setTimeout(resolve, 180));
        releaseAsk();
      }
      await waitFor(() =>
        expect(element(view, "[data-digest-card]").textContent).toContain("Latest updates"),
      );
      await new Promise((resolve) => setTimeout(resolve, 600));
      await drain();
      await drain();
      emitSummonDismissed();
      await new Promise((resolve) => setTimeout(resolve, 180));
      await drain();
      await drain();
      expect(snapshotReads()).toBe(2);
      expect(element(view, "[data-digest-card]").getAttribute("data-digest-fingerprint")).toBe(
        "fake-2-",
      );
      expect(element(view, "[data-digest-waiting]").textContent).toContain("First question");
      expect(element(view, "[data-digest-card]").textContent).toContain("Latest updates");
      expect(element(view, "[data-digest-card]").textContent).not.toContain("While you were away");
    });
  }

  for (const answerFirst of [true, false]) {
    it(`AD5 a legacy same-batch ask whose q2 disappears in flight keeps the newer title with two reads (${answerFirst ? "answer-first" : "table-first"})`, async () => {
      desktop();
      space.legacyAttention = true;
      space.questions = [
        question("q1", "h1", "First question"),
        question("q2", "h1", "Second question"),
      ];
      away();
      const view = await openChat();
      await waitFor(() =>
        expect(element(view, "[data-digest-waiting]").textContent).toContain("First question"),
      );
      expect(snapshotReads()).toBe(1);
      const fingerprint = () =>
        element<HTMLElement>(view, "[data-digest-card]").getAttribute("data-digest-fingerprint");
      expect(fingerprint()).toBe("fake-2-");

      const releaseMutes = space.holdCommand("notification_list");
      space.handlers?.onSnapshot?.([], "32", true);
      await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
      await drain();
      const releaseAsk = space.holdCommandResult("digest_snapshot");
      submitProgressAsk(view);
      await waitFor(() => expect(snapshotReads()).toBe(2));
      await waitFor(() => expect(space.resultHolds.digest_snapshot?.length ?? 0).toBe(0));

      // The ask is on the wire when q2 disappears; the fresh projection names
      // only the remaining q1.
      space.questions = [question("q1", "h1", "First question")];
      const attentionBefore = space.asked.filter((name) => name === "attention_list").length;
      space.handlers?.onSnapshot?.([], "33", true);
      await waitFor(() =>
        expect(space.asked.filter((name) => name === "attention_list").length).toBeGreaterThan(
          attentionBefore,
        ),
      );
      await drain();
      if (answerFirst) {
        releaseAsk();
        await new Promise((resolve) => setTimeout(resolve, 80));
        releaseMutes();
      } else {
        releaseMutes();
        await drain();
        await drain();
        releaseAsk();
      }
      await waitFor(() =>
        expect(element(view, "[data-digest-card]").textContent).toContain("Latest updates"),
      );
      await new Promise((resolve) => setTimeout(resolve, 620));
      await drain();
      await drain();
      expect(snapshotReads()).toBe(2);
      expect(fingerprint()).toBe("fake-2-");
      expect(element(view, "[data-digest-waiting]").textContent).toContain("First question");
      expect(element(view, "[data-digest-card]").textContent).not.toContain("While you were away");
    });
  }

  for (const fullReplacement of [true, false]) {
    it(`AE7 an ask before the first fresh reconnect list binds the new connection (${fullReplacement ? "full replacement" : "same members"})`, async () => {
      desktop();
      space.questions = [
        question("q1", "h1", "First question"),
        question("q2", "h1", "Second question"),
      ];
      away();
      const view = await openChat();
      await waitFor(() =>
        expect(element(view, "[data-digest-waiting]").textContent).toContain("First question"),
      );
      expect(snapshotReads()).toBe(1);
      const handlers = space.handlers;
      const commands = FakeCommands.current;
      if (!handlers || !commands) throw new Error("missing fake connection");
      await commands.close();
      if (fullReplacement) {
        space.questions = [
          question("x1", "h1", "Replacement one"),
          question("x2", "h1", "Replacement two"),
        ];
      }
      const releaseAttention = space.holdCommand("attention_list");
      space.deferSubscribeSnapshot = true;
      await commands.subscribe(handlers);
      await drain();
      space.handlers?.onSnapshot?.([], "32", true);
      await waitFor(() => expect(space.holds.attention_list?.length ?? 0).toBe(0));
      // The ask arrives after reconnect but before the first fresh list lands:
      // it waits for that projection instead of reading the stale batch.
      submitProgressAsk(view);
      await drain();
      await drain();
      expect(snapshotReads()).toBe(1);
      releaseAttention();
      await waitFor(() =>
        expect(element(view, "[data-digest-waiting]").textContent).toContain(
          fullReplacement ? "Replacement one" : "First question",
        ),
      );
      await waitFor(() =>
        expect(element(view, "[data-digest-card]").textContent).toContain("Latest updates"),
      );
      expect(element(view, "[data-digest-card]").textContent).not.toContain("While you were away");
      expect(snapshotReads()).toBe(2);
    });
  }

  it("AE7 a reconnect ask outranks an earlier real return on the fresh batch", async () => {
    desktop();
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    away();
    const view = await openChat();
    await waitFor(() =>
      expect(element(view, "[data-digest-waiting]").textContent).toContain("First question"),
    );
    expect(snapshotReads()).toBe(1);
    const handlers = space.handlers;
    const commands = FakeCommands.current;
    if (!handlers || !commands) throw new Error("missing fake connection");
    await commands.close();
    space.questions = [
      question("x1", "h1", "Replacement one"),
      question("x2", "h1", "Replacement two"),
    ];
    const releaseAttention = space.holdCommand("attention_list");
    space.deferSubscribeSnapshot = true;
    await commands.subscribe(handlers);
    await drain();
    space.handlers?.onSnapshot?.([], "32", true);
    await waitFor(() => expect(space.holds.attention_list?.length ?? 0).toBe(0));
    const realNow = Date.now;
    const spy = vi.spyOn(Date, "now").mockReturnValue(realNow());
    try {
      flush(() => window.dispatchEvent(new Event("blur")));
      spy.mockReturnValue(realNow() + 16 * 60_000);
      flush(() => window.dispatchEvent(new Event("focus")));
    } finally {
      spy.mockRestore();
    }
    await drain();
    submitProgressAsk(view);
    await drain();
    await drain();
    expect(snapshotReads()).toBe(1);
    releaseAttention();
    await waitFor(() =>
      expect(element(view, "[data-digest-waiting]").textContent).toContain("Replacement one"),
    );
    expect(element(view, "[data-digest-card]").textContent).toContain("Latest updates");
    expect(element(view, "[data-digest-card]").textContent).not.toContain("While you were away");
    expect(snapshotReads()).toBe(2);
  });

  it("AE7/N6 a keep-last card updates its device row from the current projection without another read", async () => {
    desktop();
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    away();
    const view = await openChat();
    await waitFor(() =>
      expect(element(view, "[data-digest-waiting]").textContent).toContain("First question"),
    );
    expect(snapshotReads()).toBe(1);
    space.questions = [space.questions[0]!];
    emitSummonDismissed();
    await waitFor(() =>
      expect(element(view, "[data-digest-waiting]").textContent).toContain("1 waiting for you"),
    );
    expect(snapshotReads()).toBe(1);
    const notice = {
      computer_id: "c1",
      name: "Workstation",
      status: "update_required",
      target_version: "2099.12.99",
      target_build_id: "build-keep",
      missing_capabilities: ["computer_mcp"],
      update_capability: { kind: "manual_only", reason: "legacy_daemon" },
    };
    space.computerUpdateNotices = [notice as never];
    emitSummonDismissed();
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-digest-group="computers"]')).toBeTruthy(),
    );
    expect(snapshotReads()).toBe(1);
    space.computerUpdateNotices = [];
    emitSummonDismissed();
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-digest-group="computers"]')).toBeNull(),
    );
    expect(snapshotReads()).toBe(1);
    expect(element(view, "[data-digest-waiting]").textContent).toContain("1 waiting for you");
  });

  for (const blockedFirst of [true, false]) {
    it(`AE7 a reconnect return then ask keeps the newer ask title (${blockedFirst ? "blocked-first" : "blocked-last"})`, async () => {
      desktop();
      const notice = {
        computer_id: "c1",
        name: "Workstation",
        status: "update_required",
        target_version: "2099.12.99",
        target_build_id: "build-ae7",
        missing_capabilities: ["computer_mcp"],
        update_capability: { kind: "manual_only", reason: "legacy_daemon" },
      };
      space.questions = [
        question("q1", "h1", "First question"),
        question("q2", "h1", "Second question"),
      ];
      if (blockedFirst) space.computerUpdateNotices = [notice as never];
      away();
      const view = await openChat();
      await waitFor(() =>
        expect(element(view, "[data-digest-waiting]").textContent).toContain("First question"),
      );
      expect(snapshotReads()).toBe(1);
      // A background refresh B is in flight while the card is shown.
      const releaseB = space.holdCommandResult("digest_snapshot");
      space.computerUpdateNotices = blockedFirst
        ? [
            notice as never,
            {
              ...notice,
              computer_id: "c2",
              name: "Laptop",
            } as never,
          ]
        : [notice as never];
      emitSummonDismissed();
      await waitFor(() => expect(snapshotReads()).toBe(2));
      await waitFor(() => expect(space.resultHolds.digest_snapshot?.length ?? 0).toBe(0));
      // Disconnect, remove the blocking update, and reconnect with the fresh
      // list held.
      const handlers = space.handlers;
      const commands = FakeCommands.current;
      if (!handlers || !commands) throw new Error("missing fake connection");
      await commands.close();
      space.computerUpdateNotices = [];
      const releaseAttention = space.holdCommand("attention_list");
      space.deferSubscribeSnapshot = true;
      await commands.subscribe(handlers);
      await drain();
      space.handlers?.onSnapshot?.([], "32", true);
      await waitFor(() => expect(space.holds.attention_list?.length ?? 0).toBe(0));
      await drain();
      // A real return followed by a real progress ask.
      const realNow = Date.now;
      const spy = vi.spyOn(Date, "now").mockReturnValue(realNow());
      try {
        flush(() => window.dispatchEvent(new Event("blur")));
        spy.mockReturnValue(realNow() + 16 * 60_000);
        flush(() => window.dispatchEvent(new Event("focus")));
      } finally {
        spy.mockRestore();
      }
      await drain();
      submitProgressAsk(view);
      await drain();
      await drain();
      releaseB();
      await new Promise((resolve) => setTimeout(resolve, 180));
      releaseAttention();
      await new Promise((resolve) => setTimeout(resolve, 180));
      await drain();
      await drain();
      await waitFor(() =>
        expect(element(view, "[data-digest-card]").textContent).toContain("Latest updates"),
      );
      await new Promise((resolve) => setTimeout(resolve, 600));
      await drain();
      await drain();
      expect(element(view, "[data-digest-card]").textContent).not.toContain("While you were away");
      expect(element(view, "[data-digest-card]").getAttribute("data-digest-fingerprint")).toBe(
        "fake-2-",
      );
      expect(view.baseElement.querySelector('[data-digest-group="computers"]')).toBeNull();
    });
  }

  for (const answerFirst of [true, false]) {
    it(`AE7 a fully replaced batch withdraws the shown card in both release orders (${answerFirst ? "answer-first" : "table-first"})`, async () => {
      desktop();
      space.questions = [
        question("q1", "h1", "First question"),
        question("q2", "h1", "Second question"),
      ];
      away();
      const view = await openChat();
      await waitFor(() =>
        expect(element(view, "[data-digest-waiting]").textContent).toContain("First question"),
      );
      expect(snapshotReads()).toBe(1);
      const releaseTable = space.holdCommand("notification_list");
      space.handlers?.onSnapshot?.([], "32", true);
      await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
      await drain();
      const releaseAsk = space.holdCommandResult("digest_snapshot");
      submitProgressAsk(view);
      await waitFor(() => expect(snapshotReads()).toBe(2));
      await waitFor(() => expect(space.resultHolds.digest_snapshot?.length ?? 0).toBe(0));
      space.questions = [
        question("x1", "h1", "Replacement one"),
        question("x2", "h1", "Replacement two"),
      ];
      const listReads = () => space.asked.filter((name) => name === "attention_list").length;
      const before = listReads();
      emitSummonDismissed();
      await waitFor(() => expect(listReads()).toBeGreaterThan(before));
      await drain();
      await drain();
      if (answerFirst) {
        releaseAsk();
        await new Promise((resolve) => setTimeout(resolve, 180));
        releaseTable();
      } else {
        releaseTable();
        await new Promise((resolve) => setTimeout(resolve, 180));
        releaseAsk();
      }
      await new Promise((resolve) => setTimeout(resolve, 600));
      await drain();
      await drain();
      expect(snapshotReads()).toBe(2);
      expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
    });
  }

  for (const answerFirst of [true, false]) {
    it(`AE7 an unseen first open that falls to one never inserts a card (${answerFirst ? "answer-first" : "projection-first"})`, async () => {
      desktop();
      serveFiles();
      space.showAppCard(appCard, appHtml);
      space.questions = [
        question("q1", "h1", "First question"),
        question("q2", "h1", "Second question"),
      ];
      const releaseSnapshot = space.holdCommand("digest_snapshot");
      away();
      const view = await openChat();
      await waitFor(() => expect(view.container.querySelector("textarea")).toBeTruthy());
      const expand = await waitFor(() =>
        within(view.container).getByRole<HTMLButtonElement>("button", {
          name: t("chat.card.fullscreen.enter"),
        }),
      );
      flush(() => fireEvent.click(expand));
      const exit = await waitFor(() =>
        within(view.container).getByRole<HTMLButtonElement>("button", {
          name: t("chat.card.fullscreen.exit"),
        }),
      );
      await waitFor(() => expect(modalStackDepth()).toBe(1));
      const dropToLast = async () => {
        space.questions = [space.questions[0]!];
        const listReads = () => space.asked.filter((name) => name === "attention_list").length;
        const before = listReads();
        emitSummonDismissed();
        await waitFor(() => expect(listReads()).toBeGreaterThan(before));
        await drain();
        await drain();
      };
      if (answerFirst) {
        flush(() => releaseSnapshot());
        await waitFor(() =>
          expect(view.baseElement.querySelector("[data-digest-card]")).toBeTruthy(),
        );
        await dropToLast();
      } else {
        await dropToLast();
        flush(() => releaseSnapshot());
        await new Promise((resolve) => setTimeout(resolve, 120));
        await drain();
      }
      await waitFor(() => expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull());
      flush(() => fireEvent.click(exit));
      await waitFor(() => expect(modalStackDepth()).toBe(0));
      await drain();
      expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
      expect(snapshotReads()).toBe(1);
    });
  }

  it("AE7 dismissing after the table lands keeps a late old answer from reviving the card", async () => {
    desktop();
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    away();
    const view = await openChat();
    await waitFor(() =>
      expect(element(view, "[data-digest-waiting]").textContent).toContain("First question"),
    );
    expect(snapshotReads()).toBe(1);
    const releaseTable = space.holdCommand("notification_list");
    space.handlers?.onSnapshot?.([], "32", true);
    await waitFor(() => expect(space.holds.notification_list?.length ?? 0).toBe(0));
    await drain();
    const releaseAsk = space.holdCommandResult("digest_snapshot");
    submitProgressAsk(view);
    await waitFor(() => expect(snapshotReads()).toBe(2));
    await waitFor(() => expect(space.resultHolds.digest_snapshot?.length ?? 0).toBe(0));
    releaseTable();
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "notification_list").length).toBeGreaterThan(1),
    );
    await drain();
    await drain();
    flush(() =>
      fireEvent.click(
        within(element(view, "[data-digest-card]")).getByRole("button", {
          name: t("digest.dismiss"),
        }),
      ),
    );
    await waitFor(() => expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull());
    releaseAsk();
    await new Promise((resolve) => setTimeout(resolve, 300));
    await drain();
    await drain();
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
    expect(snapshotReads()).toBe(2);
  });

  it("AD7 an identical unrelated calibration during a background refresh does not add a third read", async () => {
    desktop();
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    away();
    const view = await openChat();
    await waitFor(() =>
      expect(element(view, "[data-digest-waiting]").textContent).toContain("First question"),
    );
    expect(snapshotReads()).toBe(1);
    const releaseB = space.holdCommandResult("digest_snapshot");
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
      question("x1", "h1", "Replacement one"),
    ];
    emitSummonDismissed();
    await waitFor(() => expect(snapshotReads()).toBe(2));
    await waitFor(() => expect(space.resultHolds.digest_snapshot?.length ?? 0).toBe(0));
    // A complete calibration lands for the exact same three-item projection
    // while B is in flight: a generation bump with no content change.
    const attentionBefore = space.asked.filter((name) => name === "attention_list").length;
    space.handlers?.onSnapshot?.([], "32", true);
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "attention_list").length).toBeGreaterThan(
        attentionBefore,
      ),
    );
    await drain();
    await drain();
    releaseB();
    await waitFor(() =>
      expect(element(view, "[data-digest-card]").getAttribute("data-digest-fingerprint")).toBe(
        "fake-3-",
      ),
    );
    await new Promise((resolve) => setTimeout(resolve, 620));
    await drain();
    await drain();
    expect(snapshotReads()).toBe(2);
    expect(element(view, "[data-digest-waiting]").textContent).toContain("3 waiting for you");
  });

  it("AD7/N6 a device-only Computer update change refreshes the shown digest", async () => {
    desktop();
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    away();
    const view = await openChat();
    await waitFor(() =>
      expect(element(view, "[data-digest-waiting]").textContent).toContain("First question"),
    );
    expect(snapshotReads()).toBe(1);
    expect(view.baseElement.querySelector('[data-digest-group="computers"]')).toBeNull();
    space.computerUpdateNotices = [
      {
        computer_id: "c1",
        name: "Workstation",
        status: "update_required",
        target_version: "2099.12.99",
        target_build_id: "build-n6",
        missing_capabilities: ["computer_mcp"],
        update_capability: { kind: "manual_only", reason: "legacy_daemon" },
      },
    ];
    const attentionBefore = space.asked.filter((name) => name === "attention_list").length;
    space.handlers?.onSnapshot?.([], "32", true);
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "attention_list").length).toBeGreaterThan(
        attentionBefore,
      ),
    );
    await waitFor(() => expect(snapshotReads()).toBe(2));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-digest-group="computers"]')).toBeTruthy(),
    );
  });

  it("keeps a queued progress ask when a shown card retires and opens the new batch once", async () => {
    space.boards = [boardFixture()];
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    away();
    const view = await openChat();
    await waitFor(() =>
      expect(element(view, "[data-digest-waiting]").textContent).toContain("First question"),
    );
    expect(snapshotReads()).toBe(1);
    expect(element(view, "[data-digest-card]").getAttribute("data-digest-fingerprint")).toBe(
      "fake-2-",
    );

    // The full list grows to four; the normal background refresh computes its
    // four-item snapshot and is held before delivery.
    const releaseB = space.holdCommandResult("digest_snapshot");
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
      question("x1", "h1", "Replacement one"),
      question("x2", "h1", "Replacement two"),
    ];
    emitSummonDismissed();
    await waitFor(() => expect(snapshotReads()).toBe(2));
    await waitFor(() => expect(space.resultHolds.digest_snapshot?.length ?? 0).toBe(0));

    // A real progress ask queues behind the held background read with its own
    // four members; only the old pair leaves, retiring the shown card.
    submitProgressAsk(view);
    await drain();
    await drain();
    expect(snapshotReads()).toBe(2);
    space.questions = [
      question("x1", "h1", "Replacement one"),
      question("x2", "h1", "Replacement two"),
    ];
    emitSummonDismissed();
    await waitFor(() => expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull());
    await drain();
    await drain();
    expect(snapshotReads()).toBe(2);

    // Releasing the old background snapshot drops it; the queued ask reads
    // once and opens the new batch with the explicit ask title.
    releaseB();
    await waitFor(() => expect(snapshotReads()).toBe(3));
    await waitFor(() => expect(element(view, "[data-digest-waiting]")).toBeTruthy());
    expect(element(view, "[data-digest-waiting]").textContent).toContain("Replacement one");
    expect(element(view, "[data-digest-card]").textContent).toContain("Latest updates");
    expect(element(view, "[data-digest-card]").getAttribute("data-digest-fingerprint")).toBe(
      "fake-2-",
    );
    expect(element(view, "[data-digest-waiting]").textContent).not.toContain("First question");
  });

  for (const blockedFirst of [false, true]) {
    it(`follows up once when two member changes and a blocking update land during a background refresh (${blockedFirst ? "blocked first" : "blocked last"})`, async () => {
      space.boards = [boardFixture()];
      space.questions = [
        question("q1", "h1", "First question"),
        question("q2", "h1", "Second question"),
      ];
      const notice = {
        computer_id: "c1",
        name: "Workstation",
        status: "update_required",
        target_version: "2099.12.99",
        target_build_id: "build-1",
        missing_capabilities: ["computer_mcp"],
        update_capability: { kind: "manual_only", reason: "legacy_daemon" },
      };
      if (blockedFirst) space.computerUpdateNotices = [notice as never];
      away();
      const view = await openChat();
      await waitFor(() =>
        expect(element(view, "[data-digest-waiting]").textContent).toContain("First question"),
      );
      expect(snapshotReads()).toBe(1);
      expect(Boolean(view.baseElement.querySelector('[data-digest-group="computers"]'))).toBe(
        blockedFirst,
      );

      const releaseB = space.holdCommandResult("digest_snapshot");
      space.questions = [
        question("q1", "h1", "First question"),
        question("q2", "h1", "Second question"),
        question("x1", "h1", "Replacement one"),
      ];
      emitSummonDismissed();
      await waitFor(() => expect(snapshotReads()).toBe(2));
      await waitFor(() => expect(space.resultHolds.digest_snapshot?.length ?? 0).toBe(0));

      const attentionBefore = space.asked.filter((name) => name === "attention_list").length;
      space.questions = [
        question("q1", "h1", "First question"),
        question("q2", "h1", "Second question"),
        question("x1", "h1", "Replacement one"),
        question("x2", "h1", "Replacement two"),
      ];
      space.computerUpdateNotices = blockedFirst ? [] : [notice as never];
      emitSummonDismissed();
      await waitFor(() =>
        expect(space.asked.filter((name) => name === "attention_list").length).toBeGreaterThan(
          attentionBefore,
        ),
      );
      await drain();
      await drain();
      expect(snapshotReads()).toBe(2);

      releaseB();
      await waitFor(() => expect(snapshotReads()).toBe(3));
      await waitFor(() =>
        expect(element(view, "[data-digest-card]").getAttribute("data-digest-fingerprint")).toBe(
          "fake-4-",
        ),
      );
      expect(element(view, "[data-digest-waiting]").textContent).toContain("First question");
      expect(Boolean(view.baseElement.querySelector('[data-digest-group="computers"]'))).toBe(
        !blockedFirst,
      );
    });
  }

  it("keeps a background main-chat question out of deck shortcuts under help and routes the deck card only after help closes", async () => {
    mobile();
    space.groups = [groupOf("g1", "Launch")];
    space.questions = [question("a", "g1", "Group question")];
    pushMainQuestion("z", "h1", "Live question");
    away();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(view.container.querySelector('[data-question="z"]')).toBeTruthy());
    const mainCard = view.container.querySelector<HTMLElement>('[data-question="z"]')!;
    flush(() =>
      fireEvent.click(
        within(mainCard).getByRole("button", {
          name: new RegExp(`${t("chat.question.addNote")}|${t("chat.question.writeAnswer")}`),
        }),
      ),
    );
    const mainNote = mainCard.querySelector<HTMLTextAreaElement>(
      'textarea[name="question_answer"]',
    )!;
    flush(() => fireEvent.input(mainNote, { target: { value: "Private text not sent" } }));
    await waitFor(() => expect(element(view, "[data-digest-waiting]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-digest-waiting]")));
    await waitFor(() => expect(document.querySelector('[data-triage-card="a"]')).toBeTruthy());
    const article = document.querySelector<HTMLElement>('[data-triage-card="a"]')!;
    article.setAttribute("tabindex", "-1");
    flush(() => article.focus());
    flush(() => fireEvent.keyDown(article, { key: "?" }));
    await waitFor(() =>
      expect(screen.getByRole("dialog", { name: t("triage.keys.title") })).toBeTruthy(),
    );
    const help = screen.getByRole("dialog", { name: t("triage.keys.title") });
    const close = within(help).getByRole<HTMLButtonElement>("button", {
      name: t("common.close"),
    });
    flush(() => close.focus());
    flush(() => fireEvent.keyDown(close, { key: "Enter", ctrlKey: true }));
    flush(() => fireEvent.keyDown(close, { key: "b" }));
    await drain();
    expect(space.questionDecisions).toHaveLength(0);
    expect(
      within(article)
        .getByRole("button", { name: /Production/ })
        .getAttribute("aria-pressed"),
    ).toBe("false");
    expect(mainNote.value).toBe("Private text not sent");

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
    expect(space.questionDecisions).toHaveLength(0);
    flush(() => fireEvent.keyDown(article, { key: "Enter", ctrlKey: true }));
    await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
    expect(space.questionDecisions[0]).toEqual({
      question: "a",
      decision: { kind: "answered", text: "Production", option: 1 },
    });
    expect(mainNote.value).toBe("Private text not sent");
  });

  it("keeps the phone directory from letting a background main-chat question write", async () => {
    mobile();
    space.groups = [groupOf("g1", "Launch")];
    space.questions = [question("a", "g1", "Group question")];
    pushMainQuestion("z", "h1", "Live question");
    away();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(view.container.querySelector('[data-question="z"]')).toBeTruthy());
    const mainCard = view.container.querySelector<HTMLElement>('[data-question="z"]')!;
    flush(() =>
      fireEvent.click(
        within(mainCard).getByRole("button", {
          name: new RegExp(`${t("chat.question.addNote")}|${t("chat.question.writeAnswer")}`),
        }),
      ),
    );
    const mainNote = mainCard.querySelector<HTMLTextAreaElement>(
      'textarea[name="question_answer"]',
    )!;
    flush(() => fireEvent.input(mainNote, { target: { value: "Private text not sent" } }));
    await waitFor(() => expect(element(view, "[data-digest-waiting]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-digest-waiting]")));
    await waitFor(() => expect(document.querySelector('[data-triage-card="a"]')).toBeTruthy());
    flush(() => fireEvent.click(screen.getByRole("button", { name: /Queue/ })));
    await waitFor(() =>
      expect(document.querySelector('[data-triage-queue-item="a"]')).toBeTruthy(),
    );
    const close = screen.getAllByRole("dialog").at(-1)!;
    const closeButton = within(close).getByRole<HTMLButtonElement>("button", {
      name: t("common.close"),
    });
    flush(() => closeButton.focus());
    flush(() => fireEvent.keyDown(closeButton, { key: "Enter", ctrlKey: true }));
    flush(() => fireEvent.keyDown(closeButton, { key: "b" }));
    await drain();
    expect(space.questionDecisions).toHaveLength(0);
    expect(mainNote.value).toBe("Private text not sent");
    flush(() => closeShortcutLayer());
    await waitFor(() => expect(document.querySelector('[data-triage-queue-item="a"]')).toBeNull());
    const article = document.querySelector<HTMLElement>('[data-triage-card="a"]')!;
    article.setAttribute("tabindex", "-1");
    flush(() => article.focus());
    flush(() => fireEvent.keyDown(article, { key: "b" }));
    flush(() => fireEvent.keyDown(article, { key: "Enter", ctrlKey: true }));
    await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
    expect(space.questionDecisions[0]?.question).toBe("a");
    expect(mainNote.value).toBe("Private text not sent");
  });

  it("reports the same effective remainder on the return bar and inbox after a local answer before the held attention list lands", async () => {
    history.replaceState(null, "");
    mobile();
    space.questions = [
      question("q1", "h1", "First question"),
      question("q2", "h1", "Second question"),
    ];
    away();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    await waitFor(() => expect(element(view, "[data-digest-waiting]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-digest-waiting]")));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    const releaseList = space.holdCommandResult("attention_list");
    flush(() =>
      fireEvent.click(
        within(document.querySelector<HTMLElement>('[data-triage-card="q1"]')!).getByRole(
          "button",
          { name: /Staging/ },
        ),
      ),
    );
    await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
    await waitFor(() => expect(document.querySelector('[data-triage-card="q2"]')).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-triage-full-top]")));
    await waitFor(() => expect(returnBar(view)).toBeTruthy());
    await waitFor(() => expect(returnBar(view)?.textContent).toContain("Back to triage (1 left)"));
    expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("1");
    expect(returnBar(view)?.textContent).not.toContain("2 left");
    releaseList();
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "attention_list").length).toBeGreaterThan(1),
    );
    await drain();
    await drain();
    expect(returnBar(view)?.textContent).toContain("Back to triage (1 left)");
    expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("1");
  });

  it("AD9 an App credential save that succeeds shows Submitted and never an invalidation notice", async () => {
    desktop();
    space.waitingRequestsOverride = 1;
    siteLoginWait();
    const view = await openChat();
    const dialog = await openSiteLoginFromDeck(view);
    const secret = dialog.querySelector<HTMLInputElement>('input[name="vault_value"]')!;
    flush(() => fireEvent.input(secret, { target: { value: "fixture-pass-1" } }));
    const release = space.holdCommandResult("vault_submit");
    flush(() =>
      fireEvent.click(
        within(dialog).getByRole("button", { name: t("chat.credential.saveAndProvide") }),
      ),
    );
    await waitFor(() => expect(space.vaultSubmits).toHaveLength(1));
    // The record event lands before the command's answer: the dialog closes
    // and scrubs without an invalidation notice; the answer then shows once.
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Site login" })).toBeNull());
    expect(secret.value).toBe("");
    expect(document.body.textContent).not.toContain(t("chat.credential.invalidated"));
    release();
    await waitFor(() => expect(document.body.textContent).toContain(t("triage.submitted")));
    expect(document.body.textContent).not.toContain(t("chat.credential.invalidated"));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull(),
    );
    expect(document.body.textContent).not.toContain("fixture-pass-1");
  });

  it("AD9 an App credential decline that succeeds shows Denied and never an invalidation notice", async () => {
    desktop();
    space.waitingRequestsOverride = 1;
    siteLoginWait();
    const view = await openChat();
    const dialog = await openSiteLoginFromDeck(view);
    const secret = dialog.querySelector<HTMLInputElement>('input[name="vault_value"]')!;
    flush(() => fireEvent.input(secret, { target: { value: "fixture-pass-2" } }));
    flush(() =>
      fireEvent.click(within(dialog).getByRole("button", { name: t("chat.credential.decline") })),
    );
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Site login" })).toBeNull());
    await waitFor(() => expect(document.body.textContent).toContain(t("triage.denied")));
    expect(document.body.textContent).not.toContain(t("triage.submitted"));
    expect(document.body.textContent).not.toContain(t("chat.credential.invalidated"));
    expect(secret.value).toBe("");
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull(),
    );
  });

  for (const kind of ["save", "decline"] as const) {
    it(`AD9 an expired App credential ${kind} reports invalidation, clears the old input, and keeps the count`, async () => {
      desktop();
      space.waitingRequestsOverride = 1;
      space.expiredCommands.push(kind === "save" ? "vault_submit" : "vault_decline");
      siteLoginWait();
      const view = await openChat();
      const dialog = await openSiteLoginFromDeck(view);
      const secret = dialog.querySelector<HTMLInputElement>('input[name="vault_value"]')!;
      flush(() => fireEvent.input(secret, { target: { value: "fixture-pass-3" } }));
      flush(() =>
        fireEvent.click(
          within(dialog).getByRole("button", {
            name:
              kind === "save" ? t("chat.credential.saveAndProvide") : t("chat.credential.decline"),
          }),
        ),
      );
      await waitFor(() => expect(screen.queryByRole("dialog", { name: "Site login" })).toBeNull());
      await waitFor(() =>
        expect(document.body.textContent).toContain(t("chat.credential.invalidated")),
      );
      expect(document.body.textContent).not.toContain(t("triage.submitted"));
      expect(document.body.textContent).not.toContain(t("triage.denied"));
      expect(document.body.textContent).not.toContain("fixture-pass-3");
      expect(secret.value).toBe("");
      expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("1");
      const finish = document.querySelector<HTMLElement>("[data-triage-finish]");
      expect(finish?.getAttribute("data-triage-finish-state")).toBe("preview");
      expect(document.querySelector("[data-triage-finish-mark]")).toBeNull();
    });
  }

  it("AD9 an expired App credential grant reports invalidation without counting the request", async () => {
    desktop();
    space.waitingRequestsOverride = 1;
    space.expiredCommands.push("vault_submit_scoped");
    siteLoginWait();
    space.vaultEntries.push({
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
    } as never);
    const view = await openChat();
    const dialog = await openSiteLoginFromDeck(view);
    flush(() =>
      fireEvent.click(
        within(dialog).getByRole("button", { name: t("chat.credential.grant.once.action") }),
      ),
    );
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Site login" })).toBeNull());
    await waitFor(() =>
      expect(document.body.textContent).toContain(t("chat.credential.invalidated")),
    );
    expect(document.body.textContent).not.toContain(t("triage.submitted"));
    expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("1");
    const finish = document.querySelector<HTMLElement>("[data-triage-finish]");
    expect(finish?.getAttribute("data-triage-finish-state")).toBe("preview");
    expect(document.querySelector("[data-triage-finish-mark]")).toBeNull();
  });

  it("AE10 an externally removed credential keeps the specific cleared notice", async () => {
    desktop();
    space.waitingRequestsOverride = 1;
    siteLoginWait();
    const view = await openChat();
    const dialog = await openSiteLoginFromDeck(view);
    const secret = dialog.querySelector<HTMLInputElement>('input[name="vault_value"]')!;
    flush(() => fireEvent.input(secret, { target: { value: "fixture-pass-remove" } }));
    space.vaultRequests = [];
    const attentionReads = () => space.asked.filter((name) => name === "attention_list").length;
    const before = attentionReads();
    space.handlers?.onSnapshot?.([], "32", true);
    await waitFor(() => expect(attentionReads()).toBeGreaterThan(before));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Site login" })).toBeNull());
    await drain();
    expect(secret.value).toBe("");
    expect(document.body.textContent).toContain(t("chat.credential.invalidated"));
    expect(document.body.textContent).not.toContain(t("triage.status.elsewhere"));
    expect(document.body.textContent).not.toContain("fixture-pass-remove");
  });

  it("AE10 a credential command that fails after its request left reports the failure", async () => {
    desktop();
    space.waitingRequestsOverride = 1;
    siteLoginWait();
    const view = await openChat();
    const dialog = await openSiteLoginFromDeck(view);
    const secret = dialog.querySelector<HTMLInputElement>('input[name="vault_value"]')!;
    flush(() => fireEvent.input(secret, { target: { value: "fixture-pass-fail" } }));
    const releaseWrite = space.holdCommand("vault_submit");
    flush(() =>
      fireEvent.click(
        within(dialog).getByRole("button", { name: t("chat.credential.saveAndProvide") }),
      ),
    );
    await waitFor(() => expect(space.holds.vault_submit?.length ?? 0).toBe(0));
    // The request is withdrawn while the command is still on the wire.
    space.vaultRequests = [];
    const attentionReads = () => space.asked.filter((name) => name === "attention_list").length;
    const before = attentionReads();
    space.handlers?.onSnapshot?.([], "32", true);
    await waitFor(() => expect(attentionReads()).toBeGreaterThan(before));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Site login" })).toBeNull());
    await drain();
    space.refuse.vault_submit = new Error("vault write failed");
    releaseWrite();
    await waitFor(() => expect(document.body.textContent).toContain(t("error.generic")));
    await drain();
    expect(secret.value).toBe("");
    expect(document.body.textContent).not.toContain(t("triage.status.elsewhere"));
    expect(document.body.textContent).not.toContain("fixture-pass-fail");
  });

  it("keeps an unhydrated explicit remainder after a local answer instead of reporting zero", async () => {
    history.replaceState(null, "");
    mobile();
    space.questions = [question("q1", "h1", "Only hydrated question")];
    space.waitingRequestsOverride = 4;
    away();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    await waitFor(() => expect(element(view, "[data-digest-waiting]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-digest-waiting]")));
    await waitFor(() => expect(deckDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    const releaseList = space.holdCommandResult("attention_list");
    space.waitingRequestsOverride = 3;
    flush(() =>
      fireEvent.click(
        within(document.querySelector<HTMLElement>('[data-triage-card="q1"]')!).getByRole(
          "button",
          { name: /Staging/ },
        ),
      ),
    );
    await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
    await waitFor(() => expect(document.querySelector("[data-triage-finish]")).toBeTruthy());
    expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("3");
    expect(deckDialog().textContent).not.toContain("All done");
    releaseList();
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "attention_list").length).toBeGreaterThan(1),
    );
    await drain();
    await drain();
    expect(inbox(view).querySelector("[data-attention-count]")?.textContent).toBe("3");
  });
});
