import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PlanEntry, WorkPlanSummary } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import type { WorkProgressUpdate as WorkProgressUpdateModel } from "@/shared/lib/chat";
import {
  closeShortcutLayer,
  forgetShortcutLayers,
  shortcutLayerCount,
} from "@/shared/lib/interaction";
import {
  WorkProgressDockBar,
  WorkProgressInline,
  WorkProgressList,
  WorkProgressPanel,
  WorkProgressStateLine,
  WorkProgressTrack,
  WorkProgressUpdate,
} from "@/shared/ui/WorkProgress";
import { stubMatchMedia } from "@/test/browserEnv";

beforeEach(() => {
  flush(() => setLocale("en-US"));
});

afterEach(() => {
  forgetShortcutLayers();
  cleanup();
  document.body.replaceChildren();
  flush(() => setLocale("en-US"));
});

const summary = (overrides: Partial<WorkPlanSummary> = {}): WorkPlanSummary => ({
  done: 2,
  total: 4,
  doing_count: 1,
  current_title: "Write report",
  next_title: "Send report",
  updated_at: "2026-01-01T10:00:00.000Z",
  ...overrides,
});

const entries: PlanEntry[] = [
  { title: "Read request", state: "done" },
  { title: "Write report", state: "doing", note: "Drafting the summary" },
  { title: "Review", state: "pending" },
  { title: "Send report", state: "pending" },
];

describe("WorkProgressTrack", () => {
  it("draws one discrete segment per step up to ten", () => {
    const view = render(() => (
      <WorkProgressTrack
        summary={{ done: 2, total: 4, doing_count: 1 }}
        state="run"
        variant="overview"
      />
    ));
    const track = view.container.querySelector("[data-work-progress-track]");
    expect(track?.getAttribute("data-total")).toBe("4");
    expect(track?.getAttribute("aria-hidden")).toBe("true");
    expect(
      [...view.container.querySelectorAll("[data-segment-role]")].map((seg) =>
        seg.getAttribute("data-segment-role"),
      ),
    ).toEqual(["solid", "solid", "doing", "todo"]);
  });

  it("draws three proportional segments above ten steps", () => {
    const view = render(() => (
      <WorkProgressTrack
        summary={{ done: 5, total: 18, doing_count: 2 }}
        state="run"
        variant="dock"
      />
    ));
    const track = view.container.querySelector("[data-work-progress-track]");
    expect(track?.getAttribute("data-total")).toBe("18");
    const segs = [...view.container.querySelectorAll<HTMLElement>("[data-segment-role]")];
    expect(segs.map((seg) => seg.style.getPropertyValue("--seg-grow"))).toEqual(["5", "2", "11"]);
  });
});

describe("WorkProgressDockBar", () => {
  it("states the count, current step, remaining steps, and opens on click", () => {
    const onOpen = vi.fn();
    const view = render(() => (
      <WorkProgressDockBar
        summary={summary()}
        state="run"
        expanded={false}
        now={Date.parse("2026-01-01T10:00:30.000Z")}
        onOpen={onOpen}
      />
    ));
    const button = view.container.querySelector<HTMLButtonElement>("[data-work-progress-dock]");
    if (!button) throw new Error("no dock button");
    expect(button.type).toBe("button");
    expect(button.getAttribute("aria-haspopup")).toBe("dialog");
    expect(button.getAttribute("aria-expanded")).toBe("false");
    expect(button.getAttribute("aria-label")).toBe(
      t("workProgress.ariaDock", {
        title: t("workProgress.title"),
        done: 2,
        total: 4,
        brief: "Working on: Write report",
        remaining: "2 steps left",
      }),
    );
    expect(button.textContent).toContain("2/4");
    expect(button.textContent).toContain("Working on: Write report");
    expect(button.textContent).toContain("Now: Write report");
    expect(button.textContent).toContain("2 steps left");
    fireEvent.click(button);
    expect(onOpen).toHaveBeenCalledWith(button);
  });

  it("keeps the expanded state and waiting copy", () => {
    const view = render(() => (
      <WorkProgressDockBar
        summary={summary({ current_title: undefined, doing_count: 0, next_title: "Review" })}
        state="waiting"
        waitingOn={1}
        waitingTitle="PR-2"
        expanded
      />
    ));
    const button = view.container.querySelector<HTMLButtonElement>("[data-work-progress-dock]");
    expect(button?.getAttribute("aria-expanded")).toBe("true");
    expect(button?.textContent).toContain("Waiting on 1 prerequisite · PR-2");
    expect(button?.textContent).toContain("2 steps left");
  });
});

describe("WorkProgressInline", () => {
  it("shows count, remaining, and the current step when present", () => {
    const view = render(() => <WorkProgressInline summary={summary()} state="run" />);
    const root = view.container.querySelector("[data-work-progress-inline]");
    expect(root?.textContent).toContain("2/4");
    expect(root?.textContent).toContain("2 steps left");
    expect(root?.textContent).toContain("Write report");
    cleanup();
    const noCurrent = render(() => (
      <WorkProgressInline summary={summary({ current_title: undefined })} state="paused" />
    ));
    expect(noCurrent.container.textContent).not.toContain("Write report");
  });
});

describe("WorkProgressStateLine", () => {
  it("names each surface state", () => {
    const view = render(() => <WorkProgressStateLine state="blocked" />);
    expect(view.container.textContent).toBe("Blocked");
    expect(
      view.container
        .querySelector("[data-work-progress-state]")
        ?.getAttribute("data-work-progress-state"),
    ).toBe("blocked");
  });
});

describe("WorkProgressList", () => {
  it("shows overview, legend, and step rows with states", () => {
    const view = render(() => (
      <WorkProgressList
        summary={summary()}
        entries={entries}
        state="run"
        showHeading
        scopeTitle="Ship the report"
        why="Waiting on the draft"
        now={Date.parse("2026-01-01T10:00:30.000Z")}
      />
    ));
    expect(view.getByRole("heading", { name: "Work progress" })).toBeTruthy();
    expect(view.container.querySelector("[data-work-progress-scope]")?.textContent).toBe(
      "Ship the report",
    );
    expect(view.container.querySelector("[data-work-progress-done]")?.textContent).toBe("2");
    expect(view.container.querySelector("[data-work-progress-total]")?.textContent).toBe("/ 4");
    expect(view.container.querySelector("[data-work-progress-remaining]")?.textContent).toBe(
      "2 steps left",
    );
    expect(view.container.querySelector("[data-work-progress-updated]")?.textContent).toBe(
      "Updated just now",
    );
    expect(view.container.querySelector("[data-work-progress-why]")?.textContent).toContain(
      "Waiting on the draft",
    );
    const rows = [...view.container.querySelectorAll<HTMLElement>("[data-work-progress-step]")];
    expect(rows).toHaveLength(4);
    expect(rows.map((row) => row.dataset.step)).toEqual(["done", "doing", "pending", "pending"]);
    expect(rows[1]?.getAttribute("aria-current")).toBe("step");
    expect(rows[1]?.textContent).toContain("Drafting the summary");
    expect(rows[2]?.textContent).toContain("Not started");
  });

  it("folds completed steps beyond three until expanded", () => {
    const many: PlanEntry[] = [
      { title: "One", state: "done" },
      { title: "Two", state: "done" },
      { title: "Three", state: "done" },
      { title: "Four", state: "done" },
      { title: "Five", state: "doing" },
      { title: "Six", state: "pending" },
    ];
    const view = render(() => (
      <WorkProgressList
        summary={summary({ done: 4, total: 6, doing_count: 1, current_title: "Five" })}
        entries={many}
        state="run"
      />
    ));
    expect(view.container.querySelectorAll("[data-work-progress-step]")).toHaveLength(2);
    const fold = view.container.querySelector<HTMLButtonElement>("[data-work-progress-fold]");
    expect(fold?.textContent).toContain("Show 4 completed steps");
    flush(() => fireEvent.click(fold!));
    expect(view.container.querySelectorAll("[data-work-progress-step]")).toHaveLength(6);
    expect(view.container.querySelector("[data-work-progress-fold]")?.textContent).toContain(
      "Hide 4 completed steps",
    );
  });

  it("archives terminal lists behind a one-row disclosure", () => {
    const view = render(() => (
      <WorkProgressList
        summary={summary({ done: 4, total: 4, doing_count: 0, current_title: undefined })}
        entries={entries.map((entry) => ({ ...entry, state: "done" as const }))}
        state="done"
        archive
      />
    ));
    const archive = view.container.querySelector<HTMLButtonElement>("[data-work-progress-archive]");
    expect(archive?.getAttribute("aria-expanded")).toBe("false");
    expect(archive?.textContent).toContain("4/4");
    expect(archive?.textContent).toContain("Completed");
    expect(view.container.querySelector("[data-work-progress-step]")).toBeNull();
    flush(() => fireEvent.click(archive!));
    expect(view.container.querySelectorAll("[data-work-progress-step]")).toHaveLength(4);
  });

  it("reveals the whole step only when the note overflows", async () => {
    const scrollHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "scrollHeight");
    const clientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientHeight");
    Object.defineProperty(HTMLElement.prototype, "scrollHeight", {
      configurable: true,
      get(this: HTMLElement) {
        return this.classList.contains("work-progress__note") ? 80 : 20;
      },
    });
    Object.defineProperty(HTMLElement.prototype, "clientHeight", {
      configurable: true,
      get() {
        return 20;
      },
    });
    try {
      const view = render(() => (
        <WorkProgressList summary={summary()} entries={entries} state="run" />
      ));
      const row = view.container.querySelector<HTMLElement>('[data-step-index="1"]');
      expect(row?.className).toContain("work-progress__step--more");
      const unfold = row?.querySelector<HTMLButtonElement>("[data-work-progress-unfold]");
      expect(unfold?.getAttribute("aria-expanded")).toBe("false");
      flush(() => fireEvent.click(unfold!));
      expect(row?.className).toContain("work-progress__step--expanded");
      expect(unfold?.getAttribute("aria-expanded")).toBe("true");
    } finally {
      if (scrollHeight) Object.defineProperty(HTMLElement.prototype, "scrollHeight", scrollHeight);
      if (clientHeight) Object.defineProperty(HTMLElement.prototype, "clientHeight", clientHeight);
    }
  });

  it("shows a loading line until entries arrive", () => {
    const view = render(() => <WorkProgressList summary={summary()} entries={null} state="run" />);
    expect(view.container.querySelector("[data-work-progress-loading]")?.textContent).toBe(
      t("common.loading"),
    );
  });

  it("leaves the loading line for a retryable error when the plan read fails", () => {
    const onRetryEntries = vi.fn();
    const view = render(() => (
      <WorkProgressList
        summary={summary()}
        entries={null}
        state="run"
        entriesFailed
        onRetryEntries={onRetryEntries}
      />
    ));
    expect(view.container.querySelector("[data-work-progress-loading]")).toBeNull();
    expect(view.container.querySelector("[data-work-progress-error]")?.textContent).toContain(
      t("workProgress.loadFailed"),
    );
    flush(() =>
      fireEvent.click(
        view.container.querySelector<HTMLButtonElement>("[data-work-progress-retry]")!,
      ),
    );
    expect(onRetryEntries).toHaveBeenCalledTimes(1);
  });

  it("says all done and keeps every step visible when a running plan finishes", () => {
    const finished = entries.map((entry) => ({ ...entry, state: "done" as const }));
    const view = render(() => (
      <WorkProgressList
        summary={summary({ done: 4, total: 4, doing_count: 0, current_title: undefined })}
        entries={finished}
        state="run"
      />
    ));
    expect(view.container.querySelector("[data-work-progress-remaining]")?.textContent).toBe(
      "All done",
    );
    expect(view.container.querySelector("[data-work-progress-fold]")).toBeNull();
    expect(view.container.querySelectorAll("[data-work-progress-step]")).toHaveLength(4);
  });
});

describe("WorkProgressUpdate", () => {
  const update = (overrides: Partial<WorkProgressUpdateModel> = {}): WorkProgressUpdateModel => ({
    id: "s2",
    seq: "s2",
    at: "2026-01-01T10:05:00.000Z",
    chat: "h1",
    thread: null,
    run: "r1",
    authorId: "b1",
    entries: [
      { title: "Read", state: "done" },
      { title: "Write", state: "done" },
      { title: "Send", state: "pending" },
    ],
    previousEntries: [
      { title: "Read", state: "done" },
      { title: "Write", state: "doing" },
      { title: "Send", state: "pending" },
    ],
    previousDone: 1,
    previousTotal: 3,
    changed: [
      { title: "Read", state: "done" },
      { title: "Write", state: "done" },
    ],
    finishedCount: 1,
    noteOnly: false,
    removedCount: 0,
    ...overrides,
  });

  it("keeps the summary closed and opens the change detail on demand", () => {
    const onOpenProgress = vi.fn();
    const view = render(() => (
      <WorkProgressUpdate update={update()} onOpenProgress={onOpenProgress} />
    ));
    const toggle = view.container.querySelector<HTMLButtonElement>(
      "[data-work-progress-update-toggle]",
    );
    expect(toggle?.getAttribute("aria-expanded")).toBe("false");
    expect(view.container.textContent).toContain("2/3");
    expect(view.container.textContent).toContain("1 just finished");
    const jump = view.container.querySelector<HTMLButtonElement>(
      "[data-work-progress-update-jump]",
    );
    expect(jump?.getAttribute("aria-label")).toBe("Open current progress");
    fireEvent.click(jump!);
    expect(onOpenProgress).toHaveBeenCalledWith(jump);

    flush(() => fireEvent.click(toggle!));
    expect(toggle?.getAttribute("aria-expanded")).toBe("true");
    expect(view.container.querySelector("[data-work-progress-delta]")?.textContent).toBe(
      "1/3 → 2/3",
    );
    expect(view.container.querySelector("[data-work-progress-detail]")?.textContent).toBe(
      "2 changes",
    );
    expect(
      view.container.querySelectorAll("[data-work-progress-changes] [data-work-progress-step]"),
    ).toHaveLength(2);
    const all = view.container.querySelector<HTMLButtonElement>("[data-work-progress-all]");
    expect(all?.textContent).toContain("View all 3 steps");
    fireEvent.click(all!);
    expect(onOpenProgress).toHaveBeenCalledTimes(2);
  });

  it("marks a note-only update without inventing progress", () => {
    const view = render(() => (
      <WorkProgressUpdate
        update={update({
          entries: [
            { title: "Read", state: "done" },
            { title: "Write", state: "doing", note: "New note" },
            { title: "Send", state: "pending" },
          ],
          previousEntries: [
            { title: "Read", state: "done" },
            { title: "Write", state: "doing" },
            { title: "Send", state: "pending" },
          ],
          changed: [{ title: "Write", state: "doing", note: "New note" }],
          previousDone: 1,
          previousTotal: 3,
          finishedCount: 0,
          noteOnly: true,
        })}
      />
    ));
    flush(() =>
      fireEvent.click(view.container.querySelector("[data-work-progress-update-toggle]")!),
    );
    expect(view.container.querySelector("[data-work-progress-delta]")?.textContent).toBe("1/3");
    expect(view.container.querySelector("[data-work-progress-detail]")?.textContent).toBe(
      "Updated the note",
    );
  });

  it("shows the previous total when a step is added or removed", () => {
    const shrunk = render(() => (
      <WorkProgressUpdate
        update={update({
          entries: [
            { title: "Read", state: "done" },
            { title: "Write", state: "done" },
            { title: "Send", state: "pending" },
          ],
          previousEntries: [
            { title: "Read", state: "done" },
            { title: "Write", state: "done" },
            { title: "Send", state: "done" },
            { title: "Review", state: "done" },
            { title: "Archive", state: "done" },
          ],
          previousDone: 4,
          previousTotal: 5,
          changed: [{ title: "Send", state: "pending" }],
          finishedCount: null,
        })}
      />
    ));
    flush(() =>
      fireEvent.click(shrunk.container.querySelector("[data-work-progress-update-toggle]")!),
    );
    expect(shrunk.container.querySelector("[data-work-progress-delta]")?.textContent).toBe(
      "4/5 → 2/3",
    );
    shrunk.unmount();

    const grown = render(() => (
      <WorkProgressUpdate
        update={update({
          entries: [
            { title: "Read", state: "done" },
            { title: "Write", state: "pending" },
            { title: "Send", state: "pending" },
            { title: "Review", state: "pending" },
            { title: "Archive", state: "pending" },
          ],
          previousEntries: [
            { title: "Read", state: "done" },
            { title: "Write", state: "pending" },
            { title: "Send", state: "pending" },
          ],
          previousDone: 1,
          previousTotal: 3,
          changed: [],
          finishedCount: 0,
        })}
      />
    ));
    flush(() =>
      fireEvent.click(grown.container.querySelector("[data-work-progress-update-toggle]")!),
    );
    expect(grown.container.querySelector("[data-work-progress-delta]")?.textContent).toBe(
      "1/3 → 1/5",
    );
  });
});

describe("WorkProgressPanel", () => {
  it("opens as a non-modal desktop drawer, closes on Escape, and restores focus", () => {
    const opener = document.createElement("button");
    opener.textContent = "Opener";
    document.body.append(opener);
    opener.focus();
    const onClose = vi.fn();
    const onNeedPlan = vi.fn();
    const before = shortcutLayerCount();
    const view = render(() => (
      <WorkProgressPanel
        summary={summary()}
        entries={entries}
        state="run"
        surface="chat"
        scopeTitle="Ship the report"
        onClose={onClose}
        onNeedPlan={onNeedPlan}
      />
    ));
    const panel = document.querySelector<HTMLElement>("[data-work-progress-panel]");
    if (!panel) throw new Error("no panel");
    expect(panel.getAttribute("role")).toBe("dialog");
    expect(panel.getAttribute("aria-modal")).toBeNull();
    expect(document.querySelector('[data-work-progress-layer][data-modal="true"]')).toBeNull();
    expect(shortcutLayerCount()).toBe(before + 1);
    expect(document.activeElement).toBe(panel);
    expect(panel.textContent).toContain("Ship the report");
    expect(onNeedPlan).not.toHaveBeenCalled();

    expect(closeShortcutLayer()).toBe(true);
    expect(onClose).toHaveBeenCalledTimes(1);
    view.unmount();
    expect(document.activeElement).toBe(opener);
  });

  it("asks for the full plan when opened with only a summary", () => {
    const onNeedPlan = vi.fn();
    render(() => (
      <WorkProgressPanel
        summary={summary()}
        entries={null}
        state="run"
        surface="thread"
        onClose={() => {}}
        onNeedPlan={onNeedPlan}
      />
    ));
    expect(onNeedPlan).toHaveBeenCalledTimes(1);
    expect(document.querySelector("[data-work-progress-loading]")).toBeTruthy();
  });

  it("confirms clear, lets Escape cancel the confirmation first, and reports failures", async () => {
    const onClose = vi.fn();
    const onClear = vi.fn(async () => null as string | null);
    const view = render(() => (
      <WorkProgressPanel
        summary={summary({ current_title: undefined, doing_count: 0 })}
        entries={entries.map((entry) => ({ ...entry, state: "pending" as const }))}
        state="idle"
        surface="chat"
        onClear={onClear}
        onClose={onClose}
      />
    ));
    const clear = within(
      document.querySelector<HTMLElement>("[data-work-progress-panel]")!,
    ).getByRole<HTMLButtonElement>("button", { name: "Clear progress" });
    flush(() => fireEvent.click(clear));
    expect(document.querySelector("[data-work-progress-confirm]")?.textContent).toContain(
      "Messages and updates stay",
    );

    // First Escape only cancels the confirmation; the panel keeps the layer.
    const before = shortcutLayerCount();
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(onClose).not.toHaveBeenCalled();
    expect(document.querySelector("[data-work-progress-confirm]")).toBeNull();
    expect(shortcutLayerCount()).toBe(before);

    // A second Escape closes the panel.
    expect(closeShortcutLayer()).toBe(true);
    expect(onClose).toHaveBeenCalledTimes(1);

    onClose.mockClear();
    flush(() =>
      fireEvent.click(
        within(document.querySelector<HTMLElement>("[data-work-progress-panel]")!).getByRole(
          "button",
          { name: "Clear progress" },
        ),
      ),
    );
    const confirm = within(
      document.querySelector<HTMLElement>("[data-work-progress-confirm]")!,
    ).getByRole<HTMLButtonElement>("button", { name: "Clear" });
    flush(() => fireEvent.click(confirm));
    await waitFor(() => expect(onClear).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));

    view.unmount();
    onClear.mockResolvedValueOnce("Could not clear progress. Try again.");
    onClose.mockClear();
    const failed = render(() => (
      <WorkProgressPanel
        summary={summary({ current_title: undefined, doing_count: 0 })}
        entries={entries.map((entry) => ({ ...entry, state: "pending" as const }))}
        state="idle"
        surface="chat"
        onClear={onClear}
        onClose={onClose}
      />
    ));
    const failedPanel = document.querySelector<HTMLElement>("[data-work-progress-panel]");
    flush(() =>
      fireEvent.click(within(failedPanel!).getByRole("button", { name: "Clear progress" })),
    );
    flush(() =>
      fireEvent.click(
        within(document.querySelector<HTMLElement>("[data-work-progress-confirm]")!).getByRole(
          "button",
          { name: "Clear" },
        ),
      ),
    );
    await waitFor(() =>
      expect(within(failedPanel!).getByRole("alert").textContent).toBe(
        "Could not clear progress. Try again.",
      ),
    );
    expect(onClose).not.toHaveBeenCalled();
    failed.unmount();
  });

  it("hides clear for bound Tasks even when idle", () => {
    const view = render(() => (
      <WorkProgressPanel
        summary={summary({ current_title: undefined, doing_count: 0 })}
        entries={entries.map((entry) => ({ ...entry, state: "pending" as const }))}
        state="idle"
        surface="thread"
        boundTask
        onClear={vi.fn(async () => null)}
        onClose={() => {}}
      />
    ));
    expect(
      within(document.querySelector<HTMLElement>("[data-work-progress-panel]")!).queryByRole(
        "button",
        { name: "Clear progress" },
      ),
    ).toBeNull();
    view.unmount();
  });

  it("hides clear and offers Run details while running", () => {
    const onOpenRun = vi.fn();
    const view = render(() => (
      <WorkProgressPanel
        summary={summary()}
        entries={entries}
        state="run"
        surface="thread"
        onClear={vi.fn(async () => null)}
        onOpenRun={onOpenRun}
        onClose={() => {}}
      />
    ));
    expect(
      within(document.querySelector<HTMLElement>("[data-work-progress-panel]")!).queryByRole(
        "button",
        { name: "Clear progress" },
      ),
    ).toBeNull();
    const run = within(
      document.querySelector<HTMLElement>("[data-work-progress-panel]")!,
    ).getByRole<HTMLButtonElement>("button", { name: /View run details/ });
    expect(run.textContent).toContain("View run details");
    fireEvent.click(run!);
    expect(onOpenRun).toHaveBeenCalledWith(run);
    view.unmount();
  });

  it("keeps the shortcut layer and ignores Escape while clearing", async () => {
    let resolveClear!: (value: string | null) => void;
    const onClose = vi.fn();
    const onClear = vi.fn(
      () =>
        new Promise<string | null>((resolve) => {
          resolveClear = resolve;
        }),
    );
    const view = render(() => (
      <WorkProgressPanel
        summary={summary({ current_title: undefined, doing_count: 0 })}
        entries={entries.map((entry) => ({ ...entry, state: "pending" as const }))}
        state="idle"
        surface="chat"
        onClear={onClear}
        onClose={onClose}
      />
    ));
    flush(() =>
      fireEvent.click(
        within(document.querySelector<HTMLElement>("[data-work-progress-panel]")!).getByRole(
          "button",
          { name: "Clear progress" },
        ),
      ),
    );
    flush(() =>
      fireEvent.click(
        within(document.querySelector<HTMLElement>("[data-work-progress-confirm]")!).getByRole(
          "button",
          { name: "Clear" },
        ),
      ),
    );
    expect(closeShortcutLayer()).toBe(true);
    expect(onClose).not.toHaveBeenCalled();
    resolveClear("Could not clear progress. Try again.");
    await waitFor(() => expect(document.querySelector('[role="alert"]')).toBeTruthy());
    view.unmount();
  });

  it("clears a previous clear error when the confirmation is cancelled", async () => {
    const onClear = vi.fn(async () => "Could not clear progress. Try again.");
    const view = render(() => (
      <WorkProgressPanel
        summary={summary({ current_title: undefined, doing_count: 0 })}
        entries={entries.map((entry) => ({ ...entry, state: "pending" as const }))}
        state="idle"
        surface="chat"
        onClear={onClear}
        onClose={() => {}}
      />
    ));
    const panel = document.querySelector<HTMLElement>("[data-work-progress-panel]")!;
    flush(() => fireEvent.click(within(panel).getByRole("button", { name: "Clear progress" })));
    flush(() =>
      fireEvent.click(
        within(document.querySelector<HTMLElement>("[data-work-progress-confirm]")!).getByRole(
          "button",
          { name: "Clear" },
        ),
      ),
    );
    await waitFor(() => expect(within(panel).getByRole("alert")).toBeTruthy());
    flush(() =>
      fireEvent.click(
        within(document.querySelector<HTMLElement>("[data-work-progress-confirm]")!).getByRole(
          "button",
          { name: "Cancel" },
        ),
      ),
    );
    expect(within(panel).queryByRole("alert")).toBeNull();
    view.unmount();
  });

  it("leaves focus alone when a non-modal panel closes after focus moved away", () => {
    const opener = document.createElement("button");
    const composer = document.createElement("button");
    document.body.append(opener, composer);
    opener.focus();
    const view = render(() => (
      <WorkProgressPanel
        summary={summary()}
        entries={entries}
        state="run"
        surface="chat"
        onClose={() => {}}
      />
    ));
    composer.focus();
    view.unmount();
    expect(document.activeElement).toBe(composer);
  });

  it("asks for the plan again when a newer summary invalidates the open list", () => {
    const onNeedPlan = vi.fn();
    const [current, setCurrent] = createSignal(summary());
    render(() => (
      <WorkProgressPanel
        summary={current()}
        entries={null}
        state="run"
        surface="chat"
        onClose={() => {}}
        onNeedPlan={onNeedPlan}
      />
    ));
    expect(onNeedPlan).toHaveBeenCalledTimes(1);
    flush(() => setCurrent(summary({ updated_at: "2026-01-01T10:05:00.000Z" })));
    expect(onNeedPlan).toHaveBeenCalledTimes(2);
  });

  it("uses a modal bottom sheet with inert siblings on a phone", () => {
    stubMatchMedia({ width: 390 });
    const view = render(() => (
      <WorkProgressPanel
        summary={summary()}
        entries={entries}
        state="run"
        surface="chat"
        onClose={() => {}}
      />
    ));
    flush();
    const layer = document.querySelector("[data-work-progress-layer]");
    const panel = document.querySelector("[data-work-progress-panel]");
    expect(layer?.getAttribute("data-modal")).toBe("true");
    expect(panel?.getAttribute("aria-modal")).toBe("true");
    expect(document.querySelector("[data-work-progress-grabber]")).toBeTruthy();
    // Siblings mounted before the portal are inert while the sheet is open.
    const host = layer?.parentElement;
    const siblings = Array.from(host?.children ?? []).filter((child) => child !== layer);
    expect(siblings.some((child) => (child as HTMLElement).inert)).toBe(true);
    view.unmount();
    expect(siblings.every((child) => (child as HTMLElement).inert === false)).toBe(true);
  });
});
