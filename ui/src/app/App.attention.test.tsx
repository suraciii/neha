// Cross-surface `<App />` coordination for the morning triage deck: quiet zero
// state, the authoritative roster badge, digest entry, full-conversation
// suspension with the return bar, Take control handoff, finish-card outcomes,
// Computer updates, and Page previews that keep the deck state.
import { cleanup, fireEvent, screen, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ScreenCallbacks } from "@/pages/chat/model/screen";
import type {
  BoardTaskOutcome,
  BoardView,
  Chat,
  PageView,
  QuestionView,
  TaskView,
} from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { pageOf, space } from "@/test/fakeSpace";
import { goBack, groupOf } from "@/test/threadNavigation";
import {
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
});

afterEach(() => {
  localStorage.removeItem(LAST_ACTIVE_KEY);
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
    await waitFor(() => expect(space.digestCalls).toBeGreaterThanOrEqual(1));
    const seenCard: boolean[] = [];
    const observer = new MutationObserver(() => {
      if (document.querySelector("[data-digest-card]")) seenCard.push(true);
    });
    observer.observe(document.body, { childList: true, subtree: true });
    try {
      flush(() => releaseAttention());
      await waitFor(() => expect(space.asked).toContain("attention_list"));
      await drain();
      await drain();
      // attention_list reports one unmuted wait with no outcomes (backlog 1):
      // the snapshot's two waits included a muted one and must never mount.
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
    const observer = new MutationObserver(() => {
      if (document.querySelector("[data-digest-card]")) seenCard.push(true);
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
});
