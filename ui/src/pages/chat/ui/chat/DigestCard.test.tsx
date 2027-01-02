import { cleanup, render, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { DigestCardView } from "@/pages/chat/model/surface";
import type { AttentionEntry, BoardTaskOutcome } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import type { AttentionSheetTarget } from "@/shared/lib/domain";
import DigestCard from "./DigestCard";

function outcome(overrides: Partial<BoardTaskOutcome> = {}): BoardTaskOutcome {
  return {
    board: "b1",
    board_name: "Board",
    task: "t1",
    thread: "th1",
    title: "Task",
    state: "completed",
    result_hint: "Done",
    files: [],
    pages: [],
    at: "2026-01-01T09:00:00.000Z",
    seq: "1",
    ...overrides,
  };
}

function questionEntry(text: string): AttentionEntry {
  return {
    kind: "question",
    question: { input: { text } },
    conversation: null,
    bot: "b1",
    botName: "Neha",
    detail: "Question detail",
  } as unknown as AttentionEntry;
}

function approvalEntry(detail: string): AttentionEntry {
  return {
    kind: "approval",
    approval: { tool: "shell", server: null },
    conversation: null,
    bot: "b1",
    botName: "Neha",
    detail,
  } as unknown as AttentionEntry;
}

function groups(
  options: {
    waiting?: AttentionEntry[];
    retryable?: BoardTaskOutcome[];
    progress?: BoardTaskOutcome[];
    done?: BoardTaskOutcome[];
  } = {},
): DigestCardView["attention"] {
  const waiting = options.waiting ?? [];
  const retryable = options.retryable ?? [];
  const progress = options.progress ?? [];
  const done = options.done ?? [];
  return {
    waiting,
    summons: [],
    taskRequests: [],
    retryable,
    progress,
    done,
    counts: {
      waiting: waiting.length,
      retryable: retryable.length,
      progress: progress.length,
      done: done.length,
    },
  };
}

function makeDigest(overrides: Partial<DigestCardView> = {}): DigestCardView {
  const attention = overrides.attention ?? groups();
  return {
    fingerprint: "fp-1",
    summary: "Summary text.",
    source: "fallback",
    waiting: 0,
    unreadOutcomes: 0,
    backlog: 2,
    collapsed: false,
    trigger: "away",
    computerUpdates: [],
    attention,
    waitingRequests: attention.waiting.length,
    waitingPreviews: [],
    ...overrides,
  };
}

function renderCard(
  digest: DigestCardView,
  handlers: Partial<{
    interactive: boolean;
    onToggle: () => void;
    onDismiss: () => void;
    onOpenWaiting: (target: AttentionSheetTarget) => void;
    onOpenOutcome: (outcome: BoardTaskOutcome) => void;
    onShown: (fingerprint: string) => void;
  }> = {},
) {
  return render(() => (
    <DigestCard
      digest={digest}
      interactive={handlers.interactive}
      onToggle={handlers.onToggle ?? (() => {})}
      onDismiss={handlers.onDismiss ?? (() => {})}
      onOpenWaiting={handlers.onOpenWaiting ?? (() => {})}
      onOpenOutcome={handlers.onOpenOutcome ?? (() => {})}
      onShown={handlers.onShown}
    />
  ));
}

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
});

describe("DigestCard blocking update notices", () => {
  it("shows Space update copy for space_outdated without blaming the computer", () => {
    const digest = makeDigest({
      attention: groups({ done: [outcome()] }),
      computerUpdates: [{ computer_id: "c1", name: "Desk Mac", status: "space_outdated" }],
    });
    const view = renderCard(digest);
    flush();
    expect(view.container.querySelector('[data-digest-group="computers"]')?.textContent).toBe(
      "Space needs an update",
    );
    expect(view.container.textContent).not.toContain("computer needs an update");

    flush(() => setLocale("zh-CN"));
    expect(view.container.querySelector('[data-digest-group="computers"]')?.textContent).toBe(
      "Space 需要更新",
    );
  });

  it("shows combined copy when both space_outdated and update_required block connection", () => {
    const digest = makeDigest({
      collapsed: true,
      attention: groups({ done: [outcome()] }),
      computerUpdates: [
        { computer_id: "c1", name: "Desk Mac", status: "space_outdated" },
        { computer_id: "c2", name: "Lab PC", status: "update_required" },
      ],
    });
    const view = renderCard(digest);
    flush();
    expect(view.container.querySelector("[data-digest-folded]")?.textContent).toBe(
      "Space and computer updates needed",
    );

    flush(() => setLocale("zh-CN"));
    expect(view.container.querySelector("[data-digest-folded]")?.textContent).toBe(
      "Space 与电脑需要更新",
    );
  });

  it("uses singular and plural copy for computer updates alone", () => {
    const one = renderCard(
      makeDigest({
        attention: groups({ done: [outcome()] }),
        computerUpdates: [{ computer_id: "c1", name: "Desk Mac", status: "update_required" }],
      }),
    );
    flush();
    expect(one.container.querySelector('[data-digest-group="computers"]')?.textContent).toBe(
      "1 computer needs an update",
    );
    flush(() => setLocale("zh-CN"));
    expect(one.container.querySelector('[data-digest-group="computers"]')?.textContent).toBe(
      "1 台电脑需要更新",
    );
    cleanup();
    flush(() => setLocale("en-US"));

    const two = renderCard(
      makeDigest({
        attention: groups({ done: [outcome()] }),
        computerUpdates: [
          { computer_id: "c1", name: "Desk Mac", status: "update_required" },
          { computer_id: "c2", name: "Lab PC", status: "update_required" },
        ],
      }),
    );
    flush();
    expect(two.container.querySelector('[data-digest-group="computers"]')?.textContent).toBe(
      "2 computers need an update",
    );
    flush(() => setLocale("zh-CN"));
    expect(two.container.querySelector('[data-digest-group="computers"]')?.textContent).toBe(
      "2 台电脑需要更新",
    );
  });

  it("does not paint a card for a blocking update alone or an empty projection", () => {
    const updateOnly = makeDigest({
      computerUpdates: [{ computer_id: "c1", name: "Desk Mac", status: "space_outdated" }],
    });
    const view = renderCard(updateOnly);
    flush();
    expect(view.container.querySelector("[data-digest-card]")).toBeNull();
    cleanup();

    const empty = renderCard(makeDigest({ attention: groups() }));
    flush();
    expect(empty.container.querySelector("[data-digest-card]")).toBeNull();
  });

  it("reports the rendered batch to the view only while a card has attention", () => {
    const onShown = vi.fn();
    const view = renderCard(makeDigest({ attention: groups({ done: [outcome()] }) }), {
      onShown,
    });
    flush();
    expect(onShown).toHaveBeenCalledWith("fp-1");
    cleanup();

    const emptyOnShown = vi.fn();
    const empty = renderCard(makeDigest({ attention: groups() }), { onShown: emptyOnShown });
    flush();
    expect(empty.container.querySelector("[data-digest-card]")).toBeNull();
    expect(emptyOnShown).not.toHaveBeenCalled();
  });

  it("reports shown only while expanded and interactive, then after expanding or uncovering", () => {
    const onShown = vi.fn();
    const [interactive, setInteractive] = createSignal(false);
    const [collapsed, setCollapsed] = createSignal(false);
    const digest = () =>
      makeDigest({
        fingerprint: "fp-1",
        collapsed: collapsed(),
        attention: groups({ done: [outcome()] }),
      });
    const view = render(() => (
      <DigestCard
        digest={digest()}
        interactive={interactive()}
        onToggle={() => setCollapsed(!collapsed())}
        onDismiss={() => {}}
        onOpenWaiting={() => {}}
        onOpenOutcome={() => {}}
        onShown={onShown}
      />
    ));
    flush();
    expect(onShown).not.toHaveBeenCalled();

    flush(() => setInteractive(true));
    expect(onShown).toHaveBeenCalledWith("fp-1");
    onShown.mockClear();

    // Collapsing the same batch stops reporting without withdrawing it; a new
    // batch while collapsed is not reported until it is expanded.
    flush(() => setCollapsed(true));
    expect(onShown).not.toHaveBeenCalled();
    flush(() => setCollapsed(false));
    expect(onShown).toHaveBeenCalledWith("fp-1");
    onShown.mockClear();
    flush(() => setCollapsed(true));
    flush(() => setInteractive(false));
    flush(() => setInteractive(true));
    expect(onShown).not.toHaveBeenCalled();
    flush(() => setCollapsed(false));
    expect(onShown).toHaveBeenCalledWith("fp-1");
    expect(view.container.querySelector("[data-digest-card]")).toBeTruthy();
  });
});

describe("DigestCard actions and completed rows", () => {
  it("keeps fold and dismiss callback-only and names the seen action only with outcomes", () => {
    const onToggle = vi.fn();
    const onDismiss = vi.fn();
    const waitingOnly = renderCard(
      makeDigest({ attention: groups({ waiting: [questionEntry("Which environment?")] }) }),
      { onToggle, onDismiss },
    );
    flush();
    flush(() =>
      waitingOnly.getByRole("button", { name: "Collapse digest · While you were away" }).click(),
    );
    expect(onToggle).toHaveBeenCalledTimes(1);
    flush(() => waitingOnly.getByRole("button", { name: "Dismiss digest" }).click());
    expect(onDismiss).toHaveBeenCalledTimes(1);
    cleanup();

    const withDone = renderCard(
      makeDigest({ attention: groups({ done: [outcome({ title: "Done" })] }) }),
    );
    flush();
    expect(withDone.getByRole("button", { name: "Dismiss digest · Mark seen" })).toBeTruthy();
    flush(() => setLocale("zh-CN"));
    expect(withDone.getByRole("button", { name: "关闭简报 · 标记已阅" })).toBeTruthy();
    cleanup();

    flush(() => setLocale("en-US"));
    const withRetryable = renderCard(
      makeDigest({
        attention: groups({ retryable: [outcome({ task: "t-fail", state: "failed" })] }),
      }),
    );
    flush();
    expect(withRetryable.getByRole("button", { name: "Dismiss digest · Mark seen" })).toBeTruthy();
  });

  it("lists three completed Tasks directly without the summary or group rows", () => {
    const done = [
      outcome({ task: "t1", title: "First task", seq: "1" }),
      outcome({ task: "t2", title: "Second task", seq: "2" }),
      outcome({ task: "t3", title: "Third task", seq: "3" }),
    ];
    const onOpenOutcome = vi.fn();
    const onOpenWaiting = vi.fn();
    const view = renderCard(makeDigest({ attention: groups({ done }) }), {
      onOpenOutcome,
      onOpenWaiting,
    });
    flush();
    expect(view.container.textContent).not.toContain("Summary text.");
    expect(view.container.querySelector("[data-digest-waiting]")).toBeNull();
    expect(view.container.querySelector('[data-digest-group="done"]')).toBeNull();
    expect(view.container.textContent).not.toContain("0 completed");
    expect(view.container.textContent).not.toContain("0 waiting");
    expect(view.container.querySelector("[data-digest-folded]")?.textContent).toBe("3 completed");
    const rows = view.container.querySelectorAll<HTMLButtonElement>("[data-digest-outcome]");
    expect(rows).toHaveLength(3);
    expect(rows[0]?.textContent).toContain("First task");
    flush(() => rows[1]?.click());
    expect(onOpenOutcome).toHaveBeenCalledTimes(1);
    expect(onOpenOutcome).toHaveBeenCalledWith(done[1]);
    expect(onOpenWaiting).not.toHaveBeenCalled();
  });

  it("expands more completed Tasks in place and collapses them again", () => {
    const done = Array.from({ length: 5 }, (_, index) =>
      outcome({ task: `t${index + 1}`, title: `Task ${index + 1}`, seq: String(index + 1) }),
    );
    const view = renderCard(makeDigest({ attention: groups({ done }) }));
    flush();
    expect(view.container.querySelectorAll("[data-digest-outcome]")).toHaveLength(3);
    const more = view.container.querySelector<HTMLButtonElement>("[data-digest-more]");
    expect(more?.textContent).toContain("Show 2 more completed");
    expect(more?.getAttribute("aria-expanded")).toBe("false");
    flush(() => more?.click());
    expect(view.container.querySelectorAll("[data-digest-outcome]")).toHaveLength(5);
    expect(
      view.container.querySelector<HTMLButtonElement>("[data-digest-more]")?.textContent,
    ).toContain("Collapse completed");
    expect(
      view.container
        .querySelector<HTMLButtonElement>("[data-digest-more]")
        ?.getAttribute("aria-expanded"),
    ).toBe("true");
    flush(() => view.container.querySelector<HTMLButtonElement>("[data-digest-more]")?.click());
    expect(view.container.querySelectorAll("[data-digest-outcome]")).toHaveLength(3);
  });

  it("puts waiting first with safe previews and routes each row to its group", () => {
    const done = [
      outcome({ task: "t1", title: "First task", seq: "1" }),
      outcome({ task: "t2", title: "Second task", seq: "2" }),
      outcome({ task: "t3", title: "Third task", seq: "3" }),
    ];
    const retryable = [
      outcome({ task: "t-retry", title: "Export weekly report", state: "failed", seq: "4" }),
    ];
    const progress = [
      outcome({ task: "t-fail", title: "Sync archived designs", state: "failed", seq: "5" }),
    ];
    const digest = makeDigest({
      attention: groups({
        waiting: [questionEntry("Which environment?"), approvalEntry("shell: printf 42")],
        retryable,
        progress,
        done,
      }),
      waitingRequests: 2,
      waitingPreviews: ["Which environment?", "Shell command"],
      computerUpdates: [{ computer_id: "c1", name: "Desk Mac", status: "update_required" }],
    });
    const onOpenWaiting = vi.fn();
    const view = renderCard(digest, { onOpenWaiting });
    flush();
    const waiting = view.container.querySelector<HTMLButtonElement>("[data-digest-waiting]");
    expect(waiting?.textContent).toContain("2 waiting for you");
    expect(waiting?.textContent).toContain("Which environment?");
    expect(waiting?.textContent).toContain("Shell command");
    expect(waiting?.textContent).not.toContain("printf 42");
    expect(waiting?.textContent).toContain("View");
    const retryableRow = view.container.querySelector<HTMLButtonElement>(
      '[data-digest-group="retryable"]',
    );
    expect(retryableRow?.textContent).toContain("1 to retry");
    expect(retryableRow?.textContent).toContain("Export weekly report");
    const progressRow = view.container.querySelector<HTMLButtonElement>(
      '[data-digest-group="progress"]',
    );
    expect(progressRow?.textContent).toContain("1 failed");
    const computersRow = view.container.querySelector<HTMLButtonElement>(
      '[data-digest-group="computers"]',
    );
    expect(computersRow?.textContent).toContain("1 computer needs an update");
    expect(
      waiting &&
        retryableRow &&
        waiting.compareDocumentPosition(retryableRow) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    flush(() => waiting?.click());
    flush(() => retryableRow?.click());
    flush(() => progressRow?.click());
    flush(() => computersRow?.click());
    expect(onOpenWaiting.mock.calls.map(([target]) => target)).toEqual([
      "waiting",
      "retryable",
      "progress",
      "computers",
    ]);

    const doneRow = view.container.querySelector<HTMLButtonElement>('[data-digest-group="done"]');
    expect(doneRow?.getAttribute("aria-expanded")).toBe("false");
    expect(view.container.querySelectorAll("[data-digest-outcome]")).toHaveLength(0);
    flush(() => doneRow?.click());
    expect(doneRow?.getAttribute("aria-expanded")).toBe("true");
    expect(view.container.querySelectorAll("[data-digest-outcome]")).toHaveLength(3);
  });

  it("shows a read-only failure row with its first title and no retry action", () => {
    const failed = outcome({
      task: "t-fail",
      title: "Sync archived designs",
      state: "failed",
      seq: "2",
    });
    const view = renderCard(makeDigest({ attention: groups({ progress: [failed] }) }));
    flush();
    const row = view.container.querySelector<HTMLButtonElement>('[data-digest-group="progress"]');
    expect(row?.textContent).toContain("1 failed");
    expect(row?.textContent).toContain("Sync archived designs");
    expect(view.container.querySelector('[data-digest-group="retryable"]')).toBeNull();
    expect(row && within(row).queryByRole("button", { name: /retry/i })).toBeNull();

    flush(() => setLocale("zh-CN"));
    expect(row?.textContent).toContain("1 项失败");
  });

  it("names the fold action with context and the highest-priority group", () => {
    const digest = makeDigest({
      collapsed: true,
      attention: groups({
        waiting: [questionEntry("Which environment?"), approvalEntry("Allow sending preview?")],
        done: [
          outcome({ task: "t1", title: "First task", seq: "1" }),
          outcome({ task: "t2", title: "Second task", seq: "2" }),
          outcome({ task: "t3", title: "Third task", seq: "3" }),
        ],
      }),
      waitingRequests: 2,
      waitingPreviews: ["Which environment?", "Approval needed"],
    });
    const [current, setCurrent] = createSignal(digest);
    const view = render(() => (
      <DigestCard
        digest={current()}
        onToggle={() => setCurrent({ ...current(), collapsed: !current().collapsed })}
        onDismiss={() => {}}
        onOpenWaiting={() => {}}
        onOpenOutcome={() => {}}
      />
    ));
    flush();
    const expand = view.getByRole("button", {
      name: "Expand digest · While you were away · 2 waiting for you",
    });
    expect(expand.getAttribute("aria-expanded")).toBe("false");
    expect(view.container.querySelector("[data-digest-folded]")?.textContent).toBe(
      "2 waiting for you",
    );
    expect(view.container.querySelector("[data-digest-folded]")?.textContent).not.toContain(
      "3 completed",
    );
    flush(() => expand.click());
    const collapse = view.getByRole("button", {
      name: "Collapse digest · While you were away",
    });
    expect(collapse.getAttribute("aria-expanded")).toBe("true");
    expect(view.container.querySelector("[data-digest-folded]")).toBeNull();
    expect(view.container.querySelector("[data-digest-waiting]")).toBeTruthy();
  });

  it("names the quiet expanded card and an asked card with their context", () => {
    const done = [
      outcome({ task: "t1", title: "First task", seq: "1" }),
      outcome({ task: "t2", title: "Second task", seq: "2" }),
      outcome({ task: "t3", title: "Third task", seq: "3" }),
    ];
    const quietView = renderCard(makeDigest({ attention: groups({ done }) }));
    flush();
    expect(
      quietView.getByRole("button", {
        name: "Collapse digest · While you were away · 3 completed",
      }),
    ).toBeTruthy();
    cleanup();

    const askedView = renderCard(
      makeDigest({
        trigger: "asked",
        attention: groups({ done: [outcome({ title: "Task one", seq: "1" })] }),
      }),
    );
    flush();
    expect(askedView.container.textContent).toContain("Latest updates");
    expect(askedView.container.textContent).not.toContain("While you were away");
    expect(
      askedView.getByRole("button", {
        name: "Collapse digest · Latest updates · 1 completed",
      }),
    ).toBeTruthy();
    flush(() => setLocale("zh-CN"));
    expect(askedView.container.textContent).toContain("最新进展");
    expect(
      askedView.getByRole("button", {
        name: "收起简报 · 最新进展 · 1 项已完成",
      }),
    ).toBeTruthy();
  });

  it("resets show-all across quiet/mixed and collapse transitions and omits empty rows", () => {
    const done = Array.from({ length: 5 }, (_, index) =>
      outcome({ task: `t${index + 1}`, title: `Task ${index + 1}`, seq: String(index + 1) }),
    );
    const [current, setCurrent] = createSignal(makeDigest({ attention: groups({ done }) }));
    const view = render(() => (
      <DigestCard
        digest={current()}
        onToggle={() => setCurrent({ ...current(), collapsed: !current().collapsed })}
        onDismiss={() => {}}
        onOpenWaiting={() => {}}
        onOpenOutcome={() => {}}
      />
    ));
    flush();
    const more = view.container.querySelector<HTMLButtonElement>("[data-digest-more]");
    flush(() => more?.click());
    expect(view.container.querySelectorAll("[data-digest-outcome]")).toHaveLength(5);

    // quiet -> mixed: the leftover show-all resets, so opening done shows 3.
    flush(() =>
      setCurrent(
        makeDigest({
          attention: groups({ waiting: [questionEntry("Which environment?")], done }),
          waitingRequests: 1,
          waitingPreviews: ["Which environment?"],
        }),
      ),
    );
    const doneRow = view.container.querySelector<HTMLButtonElement>('[data-digest-group="done"]');
    expect(doneRow?.getAttribute("aria-expanded")).toBe("false");
    flush(() => doneRow?.click());
    expect(view.container.querySelectorAll("[data-digest-outcome]")).toHaveLength(3);
    const mixedMore = view.container.querySelector<HTMLButtonElement>("[data-digest-more]");
    flush(() => mixedMore?.click());
    expect(view.container.querySelectorAll("[data-digest-outcome]")).toHaveLength(5);

    // Collapsing the whole card resets show-all too.
    const fold = view.getByRole("button", {
      name: "Collapse digest · While you were away",
    });
    flush(() => fold.click());
    const expand = view.getByRole("button", {
      name: "Expand digest · While you were away · 1 waiting for you",
    });
    flush(() => expand.click());
    expect(view.container.querySelectorAll("[data-digest-outcome]")).toHaveLength(3);

    // A done group that empties drops its rows container instead of a seam.
    flush(() =>
      setCurrent(
        makeDigest({
          attention: groups({ waiting: [questionEntry("Which environment?")] }),
          waitingRequests: 1,
          waitingPreviews: ["Which environment?"],
        }),
      ),
    );
    expect(view.container.querySelector('[data-digest-group="done"]')).toBeNull();
    expect(view.container.querySelector("[data-digest-rows]")).toBeNull();
  });

  it("makes the collapsing body inert at once and returns focus to the fold button", () => {
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    const originalAnimate = HTMLElement.prototype.animate;
    let rectCalls = 0;
    const animation = {
      onfinish: null as (() => void) | null,
      oncancel: null as (() => void) | null,
      cancel() {
        this.oncancel?.();
      },
    };
    HTMLElement.prototype.getBoundingClientRect = () =>
      ({
        x: 0,
        y: 0,
        width: 358,
        height: rectCalls++ === 0 ? 200 : 52,
        top: 0,
        right: 358,
        bottom: 0,
        left: 0,
        toJSON: () => ({}),
      }) as DOMRect;
    HTMLElement.prototype.animate = (() =>
      animation) as unknown as typeof HTMLElement.prototype.animate;
    try {
      const [current, setCurrent] = createSignal(
        makeDigest({
          attention: groups({ waiting: [questionEntry("Which environment?")] }),
          waitingRequests: 1,
          waitingPreviews: ["Which environment?"],
        }),
      );
      const view = render(() => (
        <DigestCard
          digest={current()}
          onToggle={() => setCurrent({ ...current(), collapsed: !current().collapsed })}
          onDismiss={() => {}}
          onOpenWaiting={() => {}}
          onOpenOutcome={() => {}}
        />
      ));
      flush();
      const waiting = view.container.querySelector<HTMLButtonElement>("[data-digest-waiting]");
      const fold = view.getByRole<HTMLButtonElement>("button", {
        name: "Collapse digest · While you were away",
      });
      const body = document.getElementById(fold.getAttribute("aria-controls") ?? "");
      if (!waiting || !body) throw new Error("missing card body");
      waiting.focus();
      flush(() => fold.click());

      // While the collapse animation still paints the body, it is already
      // inert and focus has moved back to the header button.
      expect(body.hidden).toBe(false);
      expect(body.hasAttribute("inert")).toBe(true);
      expect(document.activeElement).toBe(fold);

      // Expanding restores the body synchronously.
      flush(() => fold.click());
      expect(body.hasAttribute("inert")).toBe(false);
      expect(body.hidden).toBe(false);

      // A collapse driven from outside the button still returns focus.
      waiting.focus();
      flush(() => setCurrent({ ...current(), collapsed: true }));
      expect(body.hasAttribute("inert")).toBe(true);
      expect(document.activeElement).toBe(fold);
    } finally {
      HTMLElement.prototype.getBoundingClientRect = originalRect;
      HTMLElement.prototype.animate = originalAnimate;
    }
  });

  it("keeps the body painted through a rapid collapse-expand-collapse sequence", () => {
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    const originalAnimate = HTMLElement.prototype.animate;
    const heights = [400, 52, 300, 400, 220, 400];
    let cardCalls = 0;
    const animations: Array<{
      keyframes: Array<{ height?: string }>;
      onfinish: (() => void) | null;
      oncancel: (() => void) | null;
      cancel(): void;
    }> = [];
    HTMLElement.prototype.getBoundingClientRect = function () {
      if (this.classList?.contains("digest-card__body")) {
        return { height: 348, width: 358 } as DOMRect;
      }
      const height = heights[cardCalls] ?? 52;
      cardCalls += 1;
      return { height, width: 358 } as DOMRect;
    };
    HTMLElement.prototype.animate = ((keyframes: Array<{ height?: string }>) => {
      const animation = {
        keyframes,
        onfinish: null as (() => void) | null,
        oncancel: null as (() => void) | null,
        cancel() {
          this.oncancel?.();
        },
      };
      animations.push(animation);
      return animation;
    }) as unknown as typeof HTMLElement.prototype.animate;
    try {
      const [current, setCurrent] = createSignal(
        makeDigest({
          attention: groups({ waiting: [questionEntry("Which environment?")] }),
          waitingRequests: 1,
          waitingPreviews: ["Which environment?"],
        }),
      );
      const view = render(() => (
        <DigestCard
          digest={current()}
          onToggle={() => setCurrent({ ...current(), collapsed: !current().collapsed })}
          onDismiss={() => {}}
          onOpenWaiting={() => {}}
          onOpenOutcome={() => {}}
        />
      ));
      flush();
      const fold = view.getByRole<HTMLButtonElement>("button", {
        name: "Collapse digest · While you were away",
      });
      const body = document.getElementById(fold.getAttribute("aria-controls") ?? "");
      if (!body) throw new Error("missing card body");

      // Collapse → expand → collapse within 140ms: each segment starts from
      // the height currently painted and keeps the body visible while the
      // final collapse animates.
      flush(() => fold.click());
      expect(body.hidden).toBe(false);
      expect(body.hasAttribute("inert")).toBe(true);
      flush(() => fold.click());
      flush(() => fold.click());
      expect(animations).toHaveLength(3);
      expect(animations[2]?.keyframes[0]?.height).toBe("220px");
      expect(animations[2]?.keyframes[1]?.height).toBe("52px");
      expect(body.hidden).toBe(false);
      expect(body.hasAttribute("inert")).toBe(true);

      flush(() => animations[2]?.onfinish?.());
      expect(body.hidden).toBe(true);
      expect(body.hasAttribute("inert")).toBe(true);
    } finally {
      HTMLElement.prototype.getBoundingClientRect = originalRect;
      HTMLElement.prototype.animate = originalAnimate;
    }
  });

  it("settles hidden and inert when a collapse has no height to animate", () => {
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    const originalAnimate = HTMLElement.prototype.animate;
    const animate = vi.fn();
    HTMLElement.prototype.getBoundingClientRect = () => ({ height: 52, width: 358 }) as DOMRect;
    HTMLElement.prototype.animate = animate as unknown as typeof HTMLElement.prototype.animate;
    try {
      const [current, setCurrent] = createSignal(
        makeDigest({
          attention: groups({ waiting: [questionEntry("Which environment?")] }),
          waitingRequests: 1,
          waitingPreviews: ["Which environment?"],
        }),
      );
      const view = render(() => (
        <DigestCard
          digest={current()}
          onToggle={() => setCurrent({ ...current(), collapsed: !current().collapsed })}
          onDismiss={() => {}}
          onOpenWaiting={() => {}}
          onOpenOutcome={() => {}}
        />
      ));
      flush();
      const fold = view.getByRole<HTMLButtonElement>("button", {
        name: "Collapse digest · While you were away",
      });
      const body = document.getElementById(fold.getAttribute("aria-controls") ?? "");
      if (!body) throw new Error("missing card body");
      flush(() => fold.click());
      expect(animate).not.toHaveBeenCalled();
      expect(body.hidden).toBe(true);
      expect(body.hasAttribute("inert")).toBe(true);
    } finally {
      HTMLElement.prototype.getBoundingClientRect = originalRect;
      HTMLElement.prototype.animate = originalAnimate;
    }
  });
});
