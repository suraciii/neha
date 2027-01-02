import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Account, BoardView, Commands, TaskView } from "@/shared/api";
import {
  type TaskLiveInfo,
  type TaskPermissions,
  type TaskRequestItem,
  taskPermissions,
} from "@/shared/lib/domain";
import { stubScrollIntoView } from "@/test/browserEnv";
import {
  ago,
  botOf,
  cardsIn,
  Harness,
  installNarrow,
  installWide,
  mockWidth,
  task,
  useBoardLanesHooks,
} from "./BoardLanes.testkit";

useBoardLanesHooks();

describe("BoardTaskLanes Group reading variant", () => {
  const ownerAccount: Account = {
    id: "u1",
    display_name: "Ada",
    is_admin: false,
    role: "member",
  };

  function boardFixture(): BoardView {
    return {
      board: "board1",
      owner: "u1",
      name: "Launch Board",
      claimants: [],
      tags: [],
      created: "2026-01-01T00:00:00.000Z",
      standalone: true,
      members: [],
      archived: false,
    };
  }

  function menuProps() {
    const commands = { command: vi.fn(async () => ({})) } as unknown as Commands;
    const permissionsOf = (row: TaskView) =>
      taskPermissions({ kind: "board", board: boardFixture(), task: row, account: ownerAccount });
    return {
      account: ownerAccount,
      commands,
      permissionsOf,
      onEdit: () => {},
    };
  }

  function cardOf(root: ParentNode, id: string): HTMLButtonElement {
    const card = root.querySelector<HTMLButtonElement>(`[data-task="${id}"]`);
    if (!card) throw new Error(`missing card ${id}`);
    return card;
  }

  function hasText(card: HTMLElement, text: string): boolean {
    return within(card).queryByText(text) !== null;
  }

  it("promotes direct requests first on a narrow board with decision cards and compact quiet rows", async () => {
    installNarrow();
    mockWidth(700);
    const onOpen = vi.fn();
    const rows = [
      task("direct", "in_progress", { title: "Confirm demo time", tags: ["design"] }),
      task("attention", "blocked", {
        title: "Export screenshots",
        state_reason: "Waiting on owner D1–D2",
        tags: ["ops"],
      }),
      task("doing", "claimed", {
        title: "Check usage card",
        claimed_by: "bot-a",
        active_run: "run-1",
        tags: ["design"],
      }),
      task("todo", "ready", {
        title: "Prepare demo",
        assignee: "bot-a",
        created: ago(60 * 60_000),
        tags: ["release"],
      }),
      task("done", "completed", { title: "Fix preview orientation", tags: ["design"] }),
    ];
    const liveMap: Record<string, TaskLiveInfo | null> = {
      doing: { activity: "running" },
    };
    const menu = menuProps();
    const view = render(() => (
      <Harness
        tasks={rows}
        bots={[botOf("bot-a", "Assigned")]}
        requestEntries={{
          direct: [{ id: "a1", kind: "approval", summary: "Use the browser" }],
        }}
        dependentsByTask={{ attention: 2 }}
        liveOf={(row) => liveMap[row.task] ?? null}
        groupReading
        barActions={
          <button type="button" data-test-bar-action>
            Filter
          </button>
        }
        onOpen={onOpen}
        account={menu.account}
        commands={menu.commands}
        permissionsOf={menu.permissionsOf}
        onEdit={menu.onEdit}
      />
    ));
    await waitFor(() => expect(view.container.querySelector("[data-current]")).toBeTruthy());

    expect(
      [...view.container.querySelectorAll<HTMLElement>("[data-lane]")].map(
        (lane) => lane.dataset.lane,
      ),
    ).toEqual(["direct", "attention", "doing", "todo", "done"]);
    expect(cardsIn(view.container, "direct")).toEqual(["direct"]);
    expect(cardsIn(view.container, "attention")).toEqual(["attention"]);
    expect(cardsIn(view.container, "doing")).toEqual(["doing"]);
    expect(cardsIn(view.container, "todo")).toEqual(["todo"]);
    expect(cardsIn(view.container, "done")).toEqual(["done"]);

    // The current-group bar owns the group name and the board actions.
    const current = view.container.querySelector<HTMLElement>("[data-current]");
    expect(current?.querySelector("button[aria-haspopup='menu']")?.textContent).toContain(
      "Waiting on you",
    );
    expect(current?.querySelector("[data-test-bar-action]")).toBeTruthy();

    // The first group is named by the bar, so its heading is only semantic.
    expect(
      [...view.container.querySelectorAll("h2")].filter(
        (heading) => !heading.classList.contains("sr-only"),
      ),
    ).toHaveLength(4);
    const directSection = view.container.querySelector<HTMLElement>('[data-lane="direct"]');
    expect(directSection?.querySelector("button[aria-expanded]")).toBeNull();

    // Even with menu capabilities present, the phone list has no per-row menu:
    // the whole card opens the Thread detail where the task actions live.
    expect(view.container.querySelector("[data-task-menu]")).toBeNull();
    const directCard = cardOf(view.container, "direct");
    expect(directCard.classList.contains("board-lanes__card--decision")).toBe(true);
    expect(directCard.textContent).toContain("Needs approval");
    expect(directCard.textContent).toContain("Use the browser");
    expect(directCard.textContent).toContain("Confirm demo time");
    expect(directCard.querySelector("use")?.getAttribute("href")).toContain("i-shield");
    expect(directCard.getAttribute("aria-label")).toBe(
      "Waiting on you · Needs approval · Use the browser · Confirm demo time",
    );
    expect(hasText(directCard, "Unassigned")).toBe(false);
    expect(hasText(directCard, "design")).toBe(false);
    expect(hasText(directCard, "ops")).toBe(false);
    flush(() => fireEvent.click(directCard));
    expect(onOpen).toHaveBeenCalledWith(expect.objectContaining({ task: "direct" }));

    const attentionCard = cardOf(view.container, "attention");
    expect(attentionCard.textContent).toContain("Blocked");
    expect(attentionCard.textContent).toContain("Waiting on owner D1–D2");
    expect(attentionCard.textContent).toContain("Export screenshots");
    expect(attentionCard.textContent).toContain("Affects 2 Tasks");
    expect(within(attentionCard).getByText("Blocked").parentElement?.className).toContain(
      "board-lanes__cue--danger",
    );
    expect(hasText(attentionCard, "Unassigned")).toBe(false);

    const doingCard = cardOf(view.container, "doing");
    expect(doingCard.classList.contains("board-lanes__card--decision")).toBe(true);
    expect(doingCard.textContent).toContain("Check usage card");
    expect(doingCard.textContent).toContain("Working");
    expect(within(doingCard).getByText("Assigned")).toBeTruthy();
    expect(doingCard.querySelector("[data-task-meta]")).toBeTruthy();
    expect(doingCard.textContent).not.toMatch(/Created|\bago\b/);
    expect(hasText(doingCard, "design")).toBe(false);

    const todoCard = cardOf(view.container, "todo");
    expect(todoCard.classList.contains("board-lanes__card--compact")).toBe(true);
    expect(todoCard.classList.contains("board-lanes__card--decision")).toBe(false);
    expect(todoCard.textContent).toContain("Prepare demo");
    expect(within(todoCard).getByText("Assigned")).toBeTruthy();
    expect(within(todoCard).getByText("Created 1 hr ago")).toBeTruthy();
    // Group-reading per-card attribution is plain text; only the shared lane
    // row carries a Bot avatar.
    expect(todoCard.querySelector("div[aria-hidden='true']")).toBeNull();
    expect(hasText(todoCard, "release")).toBe(false);

    const doneCard = cardOf(view.container, "done");
    expect(doneCard.classList.contains("board-lanes__card--compact")).toBe(true);
    expect(doneCard.textContent).toBe("Fix preview orientation");
    expect(doneCard.querySelector("[data-task-meta]")).toBeNull();
    expect(doneCard.querySelector("div[aria-hidden='true']")).toBeNull();
    expect(hasText(doneCard, "design")).toBe(false);

    // Other groups fold as a whole row and keep their count.
    const attentionFold = view.container.querySelector<HTMLButtonElement>(
      '[data-lane="attention"] button[aria-expanded]',
    );
    if (!attentionFold) throw new Error("no attention fold");
    expect(attentionFold.getAttribute("aria-expanded")).toBe("true");
    flush(() => fireEvent.click(attentionFold));
    expect(attentionFold.getAttribute("aria-expanded")).toBe("false");
    expect(cardsIn(view.container, "attention")).toEqual([]);
    expect(attentionFold.textContent).toContain("1");

    // Jumping to a folded group expands it first.
    const scroll = stubScrollIntoView();
    const jump = view.container.querySelector<HTMLButtonElement>(
      "[data-current] button[aria-haspopup='menu']",
    );
    if (!jump) throw new Error("no jump control");
    flush(() => fireEvent.click(jump));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(view.container.querySelector('[role="menu"]')).toBeNull();
    const directItem = document.querySelector<HTMLButtonElement>('[data-lane-jump="direct"]');
    if (!directItem) throw new Error("no direct jump row");
    const directDot = directItem.querySelector<HTMLElement>('[data-reading-dot="direct"]');
    expect(directDot?.getAttribute("class")).toContain("board-lanes__dot");
    expect(directDot?.getAttribute("class")).toContain("board-lanes__dot--waiting");
    const item = document.querySelector<HTMLButtonElement>('[data-lane-jump="attention"]');
    if (!item) throw new Error("no attention jump row");
    flush(() => fireEvent.click(item));
    await waitFor(() => expect(cardsIn(view.container, "attention")).toEqual(["attention"]));
    expect(scroll.mock).toHaveBeenCalledWith({ block: "start", behavior: "smooth" });
  });

  it("shows one request as its main line and summarizes several requests by kind", async () => {
    installNarrow();
    mockWidth(700);
    const rows = [
      task("question", "ready", { title: "Confirm demo time" }),
      task("same", "ready", { title: "Send invitations" }),
      task("blank", "ready", { title: "Blank summary" }),
      task("approval", "blocked", { title: "Send beta invitations" }),
      task("credential", "blocked", { title: "Connect mail" }),
      task("control", "blocked", { title: "Share screen" }),
      task("multi", "blocked", { title: "Prepare beta invitations" }),
      task("mixed", "blocked", { title: "Mixed requests" }),
      task("replies", "blocked", { title: "Two replies" }),
      task("approvals", "blocked", { title: "Two approvals" }),
    ];
    const requestEntries: Record<string, TaskRequestItem[]> = {
      question: [{ id: "q1", kind: "question", summary: "Does Thursday at 10 am work?" }],
      same: [{ id: "q2", kind: "question", summary: "Send invitations" }],
      blank: [{ id: "q3", kind: "question", summary: "   " }],
      approval: [{ id: "a1", kind: "approval", summary: "Allow the invitation email?" }],
      credential: [{ id: "c1", kind: "credential", summary: "Vault entry" }],
      control: [{ id: "t1", kind: "control_request", summary: "Take control of the screen" }],
      multi: [
        { id: "q4", kind: "question", summary: "Which list?" },
        { id: "a2", kind: "approval", summary: "Allow sending email?" },
      ],
      mixed: [
        { id: "q5", kind: "question", summary: "Which?" },
        { id: "c2", kind: "credential", summary: "Sign in" },
      ],
      replies: [
        { id: "q6", kind: "question", summary: "First?" },
        { id: "q7", kind: "question", summary: "Second?" },
      ],
      approvals: [
        { id: "a3", kind: "approval", summary: "First approval?" },
        { id: "a4", kind: "approval", summary: "Second approval?" },
      ],
    };
    const view = render(() => (
      <Harness tasks={rows} requestEntries={requestEntries} groupReading />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );

    const question = cardOf(view.container, "question");
    expect(within(question).getByText("Needs a reply")).toBeTruthy();
    expect(question.querySelector("use")?.getAttribute("href")).toContain("i-message");
    expect(question.textContent).toContain("Does Thursday at 10 am work?");
    expect(question.textContent).toContain("Confirm demo time");
    expect(question.getAttribute("aria-label")).toBe(
      "Waiting on you · Needs a reply · Does Thursday at 10 am work? · Confirm demo time",
    );
    expect(question.getAttribute("aria-label")).not.toContain("Waiting on you · Waiting on you");
    expect(hasText(question, "Unassigned")).toBe(false);

    const same = cardOf(view.container, "same");
    expect(same.textContent?.match(/Send invitations/g)).toHaveLength(1);
    expect(same.textContent).toContain("Needs a reply");
    expect(same.getAttribute("aria-label")).toBe(
      "Waiting on you · Needs a reply · Send invitations",
    );

    const blank = cardOf(view.container, "blank");
    expect(blank.textContent?.match(/Blank summary/g)).toHaveLength(1);
    expect(blank.textContent).toContain("Needs a reply");
    expect(blank.getAttribute("aria-label")).toBe("Waiting on you · Needs a reply · Blank summary");

    const approval = cardOf(view.container, "approval");
    expect(within(approval).getByText("Needs approval")).toBeTruthy();
    expect(approval.querySelector("use")?.getAttribute("href")).toContain("i-shield");
    expect(approval.textContent).toContain("Allow the invitation email?");
    expect(approval.getAttribute("aria-label")).toBe(
      "Waiting on you · Needs approval · Allow the invitation email? · Send beta invitations",
    );

    const credential = cardOf(view.container, "credential");
    expect(within(credential).getByText("Credential needed")).toBeTruthy();
    expect(credential.textContent).toContain("Vault entry");

    const control = cardOf(view.container, "control");
    expect(within(control).getByText("Take control requested")).toBeTruthy();

    const multi = cardOf(view.container, "multi");
    expect(within(multi).getByText("1 to answer · 1 to approve")).toBeTruthy();
    expect(multi.querySelector("svg")).toBeNull();
    expect(multi.textContent).not.toContain("Which list?");
    expect(multi.textContent).toContain("Prepare beta invitations");
    expect(multi.getAttribute("aria-label")).toBe(
      "Waiting on you · 1 to answer · 1 to approve · Prepare beta invitations",
    );

    const mixed = cardOf(view.container, "mixed");
    expect(within(mixed).getByText("2 pending")).toBeTruthy();
    expect(mixed.textContent).not.toContain("Which?");
    expect(mixed.textContent).toContain("Mixed requests");

    const replies = cardOf(view.container, "replies");
    expect(within(replies).getByText("2 to answer")).toBeTruthy();
    expect(replies.getAttribute("aria-label")).toBe("Waiting on you · 2 to answer · Two replies");

    const approvals = cardOf(view.container, "approvals");
    expect(within(approvals).getByText("2 to approve")).toBeTruthy();
    expect(approvals.getAttribute("aria-label")).toBe(
      "Waiting on you · 2 to approve · Two approvals",
    );
  });

  it("leads failed and blocked cards with the reason, impact, and a title-only fallback", async () => {
    installNarrow();
    mockWidth(700);
    const rows = [
      task("failed", "failed", {
        title: "Export screenshots",
        state_reason: "Original expired. Upload it again.",
      }),
      task("blocked", "blocked", {
        title: "Collect test results",
        state_reason: "Missing test report.",
      }),
      task("noreason", "failed", { title: "Combine demo files" }),
      task("same", "blocked", { title: "Send report", state_reason: "Send report" }),
      task("zero", "blocked", { title: "Zero dependents", state_reason: "Waiting on files." }),
      task("direct", "in_progress", { title: "Direct with dependents" }),
    ];
    const view = render(() => (
      <Harness
        tasks={rows}
        requestEntries={{
          direct: [{ id: "a1", kind: "approval", summary: "Allow it" }],
        }}
        dependentsByTask={{
          failed: 1,
          blocked: 3,
          noreason: 2,
          same: 4,
          zero: 0,
          direct: 2,
        }}
        groupReading
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );

    const failed = cardOf(view.container, "failed");
    expect(within(failed).getByText("Failed")).toBeTruthy();
    expect(within(failed).getByText("Failed").parentElement?.className).toContain(
      "board-lanes__cue--danger",
    );
    expect(failed.textContent).toContain("Original expired. Upload it again.");
    expect(failed.textContent).toContain("Export screenshots");
    expect(failed.textContent).toContain("Affects 1 Task");

    const blocked = cardOf(view.container, "blocked");
    expect(within(blocked).getByText("Blocked")).toBeTruthy();
    expect(blocked.textContent).toContain("Missing test report.");
    expect(blocked.textContent).toContain("Affects 3 Tasks");

    const noreason = cardOf(view.container, "noreason");
    expect(within(noreason).getByText("Failed")).toBeTruthy();
    expect(noreason.textContent).toBe("FailedCombine demo filesAffects 2 Tasks");

    const same = cardOf(view.container, "same");
    expect(same.textContent?.match(/Send report/g)).toHaveLength(1);
    expect(same.textContent).toContain("Affects 4 Tasks");

    const zero = cardOf(view.container, "zero");
    expect(zero.textContent).toContain("Waiting on files.");
    expect(zero.textContent).not.toContain("Affects");

    const direct = cardOf(view.container, "direct");
    expect(direct.textContent).toContain("Needs approval");
    expect(direct.textContent).not.toContain("Affects");
  });

  it("shows paused attention cards with the paused label and warning cue", async () => {
    installNarrow();
    mockWidth(700);
    const rows = [
      task("paused", "paused", {
        title: "Wait for the next instruction",
        state_reason: "Stopped by owner",
      }),
      task("blocked", "blocked", {
        title: "Collect test results",
        state_reason: "Missing test report.",
      }),
    ];
    const view = render(() => <Harness tasks={rows} groupReading />);
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );

    expect(cardsIn(view.container, "attention")).toEqual(["paused", "blocked"]);
    const paused = cardOf(view.container, "paused");
    expect(within(paused).getByText("Paused")).toBeTruthy();
    expect(paused.textContent).toContain("Stopped by owner");
    expect(paused.textContent).toContain("Wait for the next instruction");
    expect(paused.textContent).not.toContain("Blocked");
    expect(paused.textContent).not.toContain("Status unavailable");
    expect(within(paused).getByText("Paused").parentElement?.className).toContain(
      "board-lanes__cue--warning",
    );
    expect(paused.querySelector("use")?.getAttribute("href")).toContain("i-pause");
    expect(paused.getAttribute("aria-label")).toBe(
      "Needs attention · Paused · Stopped by owner · Wait for the next instruction",
    );

    const blocked = cardOf(view.container, "blocked");
    expect(within(blocked).getByText("Blocked")).toBeTruthy();
    expect(within(blocked).getByText("Blocked").parentElement?.className).toContain(
      "board-lanes__cue--danger",
    );
  });

  it("keeps doing status on the left and leaves the time slot empty", async () => {
    installNarrow();
    mockWidth(700);
    const rows = [
      task("working", "claimed", { title: "Check usage card", claimed_by: "bot-a" }),
      task("not-running", "in_progress", { title: "Keep reading place", claimed_by: "bot-a" }),
      task("failed", "claimed", { title: "Fix keyboard overlap", claimed_by: "bot-b" }),
      task("missing", "claimed", { title: "Check empty board", claimed_by: "bot-a" }),
      task("grace", "in_progress", { title: "Grace window task", claimed_by: "bot-a" }),
    ];
    const liveMap: Record<string, TaskLiveInfo | null> = {
      working: { activity: "running" },
      "not-running": { activity: "idle", lastActivity: ago(12 * 60_000) },
      failed: { activity: "failed" },
      missing: null,
      grace: { activity: "idle", lastActivity: ago(5 * 60_000) },
    };
    const view = render(() => (
      <Harness
        tasks={rows}
        bots={[botOf("bot-a", "Assigned"), botOf("bot-b", "Worker")]}
        liveOf={(row) => liveMap[row.task] ?? null}
        groupReading
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );

    const working = cardOf(view.container, "working");
    expect(within(working).getByText("Working")).toBeTruthy();
    expect(within(working).getByText("Assigned")).toBeTruthy();
    expect(working.querySelector("[data-task-meta]")).toBeTruthy();
    expect(working.getAttribute("aria-label")).toBe(
      "In progress · Check usage card · Working · Assigned",
    );

    const notRunning = cardOf(view.container, "not-running");
    expect(within(notRunning).getByText("Not running")).toBeTruthy();
    expect(within(notRunning).getByText("Assigned")).toBeTruthy();
    expect(notRunning.getAttribute("aria-label")).toBe(
      "In progress · Keep reading place · Not running · Assigned",
    );

    const failed = cardOf(view.container, "failed");
    expect(within(failed).getByText("Failed")).toBeTruthy();
    expect(within(failed).getByText("Failed").className).toContain("board-lanes__cue--failed");
    expect(within(failed).getByText("Worker")).toBeTruthy();
    expect(failed.getAttribute("aria-label")).toBe(
      "In progress · Fix keyboard overlap · Failed · Worker",
    );

    // Missing live signal: no visible status, but the non-shared executor row
    // stays visible and only this case announces the unavailable status.
    const missing = cardOf(view.container, "missing");
    expect(missing.textContent).toBe("Check empty boardAssigned");
    expect(missing.querySelector("[data-task-meta]")).toBeTruthy();
    expect(missing.getAttribute("aria-label")).toBe(
      "In progress · Check empty board · Status unavailable · Assigned",
    );

    // Idle inside the ten-minute grace period and waiting are not missing
    // signals: no "Status unavailable" and no "Not running".
    const grace = cardOf(view.container, "grace");
    expect(grace.textContent).toBe("Grace window taskAssigned");
    expect(grace.querySelector("[data-task-meta]")).toBeTruthy();
    expect(grace.getAttribute("aria-label")).toBe("In progress · Grace window task · Assigned");
    expect(grace.getAttribute("aria-label")).not.toContain("Status unavailable");
    expect(grace.textContent).not.toContain("Not running");

    for (const card of view.container.querySelectorAll<HTMLButtonElement>("button[data-task]")) {
      expect(card.textContent).not.toMatch(/Created|\bago\b|\b\d+\s*(?:m|min|hr|h)\b/);
    }
  });

  it("renders To start rows with assignment or prerequisite and a created age", async () => {
    installNarrow();
    mockWidth(700);
    const rows = [
      task("assigned", "ready", {
        title: "Prepare demo",
        assignee: "bot-a",
        created: ago(60 * 60_000),
      }),
      task("unassigned", "ready", {
        title: "Collect feedback",
        created: ago(2 * 60 * 60_000),
      }),
      task("dep-one", "waiting", { title: "Check loading time", needs: ["assigned"] }),
      task("dep-many", "waiting", {
        title: "Review invite",
        needs: ["assigned", "unassigned"],
      }),
      task("dep-unknown", "waiting", { title: "Wait on hidden", needs: ["gone"] }),
      task("future", "ready", {
        title: "Future task",
        created: new Date(Date.now() + 60 * 60_000).toISOString(),
      }),
      task("just", "ready", { title: "Just now", created: ago(10_000) }),
      task("minutes", "ready", { title: "Five minutes", created: ago(5 * 60_000) }),
      task("one-day", "ready", { title: "One day", created: ago(25 * 60 * 60_000) }),
      task("three-days", "ready", { title: "Three days", created: ago(73 * 60 * 60_000) }),
      task("invalid", "ready", { title: "Invalid time", created: "not-a-date" }),
    ];
    const view = render(() => (
      <Harness
        tasks={rows}
        bots={[botOf("bot-a", "Assigned")]}
        requestEntries={{ gone: [{ id: "stale", kind: "question", summary: "Stale?" }] }}
        groupReading
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );

    const todoSection = view.container.querySelector<HTMLElement>('[data-lane="todo"]');
    expect(within(todoSection!).queryByText(/Assigned to/)).toBeNull();
    expect(todoSection?.querySelector("div[aria-hidden='true']")).toBeNull();

    const assigned = cardOf(view.container, "assigned");
    expect(assigned.classList.contains("board-lanes__card--compact")).toBe(true);
    expect(within(assigned).getByText("Assigned")).toBeTruthy();
    expect(within(assigned).getByText("Created 1 hr ago")).toBeTruthy();
    expect(assigned.querySelector("div[aria-hidden='true']")).toBeNull();

    const unassigned = cardOf(view.container, "unassigned");
    expect(within(unassigned).getByText("Unassigned")).toBeTruthy();
    expect(within(unassigned).getByText("Created 2 hr ago")).toBeTruthy();

    const depOne = cardOf(view.container, "dep-one");
    expect(within(depOne).getByText("Waiting for Prepare demo")).toBeTruthy();
    expect(hasText(depOne, "Assigned")).toBe(false);
    expect(depOne.textContent).not.toContain("Created");

    const depMany = cardOf(view.container, "dep-many");
    expect(within(depMany).getByText("Waiting on 2 prerequisites")).toBeTruthy();
    expect(depMany.textContent).not.toContain("Created");

    const depUnknown = cardOf(view.container, "dep-unknown");
    expect(within(depUnknown).getByText("Waiting on prerequisites")).toBeTruthy();
    expect(depUnknown.textContent).not.toContain("Created");

    const future = cardOf(view.container, "future");
    expect(within(future).getByText("Unassigned")).toBeTruthy();
    expect(future.textContent).not.toContain("Created");

    const just = cardOf(view.container, "just");
    expect(within(just).getByText("Just created")).toBeTruthy();

    const minutes = cardOf(view.container, "minutes");
    expect(within(minutes).getByText("Created 5 min ago")).toBeTruthy();

    const oneDay = cardOf(view.container, "one-day");
    expect(within(oneDay).getByText("Created 1 day ago")).toBeTruthy();

    const threeDays = cardOf(view.container, "three-days");
    expect(within(threeDays).getByText("Created 3 days ago")).toBeTruthy();

    const invalid = cardOf(view.container, "invalid");
    expect(within(invalid).getByText("Unassigned")).toBeTruthy();
    expect(invalid.textContent).not.toContain("Created");
  });

  it("shares one attribution row only for a doing lane assigned to the same known Bot", async () => {
    installNarrow();
    mockWidth(700);
    const rows = [
      task("do1", "claimed", {
        title: "One",
        assignee: "bot-a",
        claimed_by: "bot-a",
      }),
      task("do2", "claimed", {
        title: "Two",
        assignee: "bot-a",
        claimed_by: "bot-a",
      }),
      task("do3", "claimed", {
        title: "Three",
        assignee: "bot-a",
        claimed_by: null,
      }),
    ];
    const view = render(() => (
      <Harness
        tasks={rows}
        bots={[botOf("bot-a", "Assigned")]}
        liveOf={(row) => (row.task === "do3" ? null : { activity: "running" as const })}
        groupReading
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );

    const doingSection = view.container.querySelector<HTMLElement>('[data-lane="doing"]');
    expect(within(doingSection!).getByText("Assigned to Assigned")).toBeTruthy();
    expect(doingSection?.querySelector("div[aria-hidden='true']")).toBeTruthy();
    expect(within(doingSection!).queryAllByText(/Assigned to/)).toHaveLength(1);
    expect(doingSection?.querySelector("[data-task-meta]")).toBeTruthy();

    const do1 = cardOf(view.container, "do1");
    expect(do1.textContent).toBe("OneWorking");
    expect(do1.getAttribute("aria-label")).toBe("In progress · One · Working · Assigned");
    const do3 = cardOf(view.container, "do3");
    expect(do3.textContent).toBe("Three");
    expect(do3.querySelector("[data-task-meta]")).toBeNull();
    expect(do3.getAttribute("aria-label")).toBe(
      "In progress · Three · Status unavailable · Assigned",
    );

    cleanup();
    const todo = render(() => (
      <Harness
        tasks={[
          task("todo1", "ready", { title: "Todo one", assignee: "bot-b" }),
          task("todo2", "ready", { title: "Todo two", assignee: "bot-b" }),
        ]}
        bots={[botOf("bot-b", "Worker")]}
        groupReading
      />
    ));
    await waitFor(() =>
      expect(todo.container.querySelectorAll("button[data-task]")).toHaveLength(2),
    );
    const todoSection = todo.container.querySelector<HTMLElement>('[data-lane="todo"]');
    expect(within(todoSection!).queryByText(/Assigned to/)).toBeNull();
    expect(within(cardOf(todo.container, "todo1")).getByText("Worker")).toBeTruthy();
    expect(within(cardOf(todo.container, "todo2")).getByText("Worker")).toBeTruthy();

    cleanup();
    const unassigned = render(() => (
      <Harness
        tasks={[
          task("u1", "claimed", { title: "Unassigned one" }),
          task("u2", "claimed", { title: "Unassigned two" }),
        ]}
        liveOf={() => ({ activity: "running" })}
        groupReading
      />
    ));
    await waitFor(() =>
      expect(unassigned.container.querySelectorAll("button[data-task]")).toHaveLength(2),
    );
    expect(within(unassigned.container).queryByText(/Assigned to/)).toBeNull();
    expect(within(cardOf(unassigned.container, "u1")).getByText("Unassigned")).toBeTruthy();

    cleanup();
    const deleted = render(() => (
      <Harness
        tasks={[
          task("d1", "claimed", {
            title: "Deleted one",
            assignee: "bot-gone",
            claimed_by: "bot-gone",
          }),
          task("d2", "claimed", {
            title: "Deleted two",
            assignee: "bot-gone",
            claimed_by: "bot-gone",
          }),
        ]}
        deletedBots={[{ bot: "bot-gone", name: "Gone" }]}
        liveOf={() => ({ activity: "running" })}
        groupReading
      />
    ));
    await waitFor(() =>
      expect(deleted.container.querySelectorAll("button[data-task]")).toHaveLength(2),
    );
    expect(within(deleted.container).queryByText(/Assigned to/)).toBeNull();
    expect(within(cardOf(deleted.container, "d1")).getByText("Gone (deleted)")).toBeTruthy();

    cleanup();
    const unknown = render(() => (
      <Harness
        tasks={[
          task("k1", "claimed", {
            title: "Unknown one",
            assignee: "bot-missing",
            claimed_by: "bot-missing",
          }),
          task("k2", "claimed", {
            title: "Unknown two",
            assignee: "bot-missing",
            claimed_by: "bot-missing",
          }),
        ]}
        liveOf={() => ({ activity: "running" })}
        groupReading
      />
    ));
    await waitFor(() =>
      expect(unknown.container.querySelectorAll("button[data-task]")).toHaveLength(2),
    );
    expect(within(unknown.container).queryByText(/Assigned to/)).toBeNull();
    expect(within(cardOf(unknown.container, "k1")).getByText("Bot unavailable")).toBeTruthy();

    cleanup();
    const conflicting = render(() => (
      <Harness
        tasks={[
          task("c1", "claimed", {
            title: "Conflict one",
            assignee: "bot-a",
            claimed_by: "bot-a",
          }),
          task("c2", "claimed", {
            title: "Conflict two",
            assignee: "bot-a",
            claimed_by: "bot-b",
          }),
        ]}
        bots={[botOf("bot-a", "Assigned"), botOf("bot-b", "Worker")]}
        liveOf={() => ({ activity: "running" })}
        groupReading
      />
    ));
    await waitFor(() =>
      expect(conflicting.container.querySelectorAll("button[data-task]")).toHaveLength(2),
    );
    expect(within(conflicting.container).queryByText(/Assigned to/)).toBeNull();
    expect(within(cardOf(conflicting.container, "c1")).getByText("Assigned")).toBeTruthy();
    expect(within(cardOf(conflicting.container, "c2")).getByText("Worker")).toBeTruthy();

    cleanup();
    const otherLanes = render(() => (
      <Harness
        tasks={[
          task("direct-a", "in_progress", { title: "Direct A", assignee: "bot-a" }),
          task("direct-b", "in_progress", { title: "Direct B", assignee: "bot-a" }),
          task("attention-a", "blocked", {
            title: "Attention A",
            assignee: "bot-a",
            state_reason: "Blocked A",
          }),
          task("attention-b", "blocked", {
            title: "Attention B",
            assignee: "bot-a",
            state_reason: "Blocked B",
          }),
          task("done-a", "completed", { title: "Done A", assignee: "bot-a" }),
          task("done-b", "completed", { title: "Done B", assignee: "bot-a" }),
        ]}
        requestEntries={{
          "direct-a": [{ id: "q1", kind: "question", summary: "First question?" }],
          "direct-b": [{ id: "q2", kind: "question", summary: "Second question?" }],
        }}
        bots={[botOf("bot-a", "Assigned")]}
        groupReading
      />
    ));
    await waitFor(() =>
      expect(otherLanes.container.querySelectorAll("button[data-task]")).toHaveLength(6),
    );
    expect(within(otherLanes.container).queryByText(/Assigned to/)).toBeNull();
  });

  it("renders Completed and Canceled as compact title-only rows", async () => {
    installNarrow();
    mockWidth(700);
    const rows = [
      task("done1", "completed", {
        title: "Fix preview orientation",
        tags: ["design"],
        claimed_by: "bot-a",
      }),
      task("done2", "completed", { title: "Archive rollout plan" }),
      task("gone", "canceled", { title: "Old plan" }),
    ];
    const view = render(() => (
      <Harness tasks={rows} bots={[botOf("bot-a", "Assigned")]} groupReading />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );

    for (const id of ["done1", "done2", "gone"]) {
      const card = cardOf(view.container, id);
      expect(card.classList.contains("board-lanes__card--compact")).toBe(true);
      expect(card.querySelector("[data-task-meta]")).toBeNull();
      expect(card.querySelector("div[aria-hidden='true']")).toBeNull();
      expect(card.textContent).not.toContain("Created");
      expect(hasText(card, "design")).toBe(false);
    }
    expect(cardOf(view.container, "done1").textContent).toBe("Fix preview orientation");
    expect(cardOf(view.container, "gone").textContent).toBe("Old plan");
    expect(cardOf(view.container, "gone").getAttribute("aria-label")).toBe("Canceled · Old plan");
  });

  it("shows matched tag chips only when several tags filter the Board", async () => {
    installNarrow();
    mockWidth(700);
    const rows = [
      task("three", "claimed", {
        title: "Three tags",
        tags: ["ui", "chat", "design", "extra"],
        claimed_by: "bot-a",
      }),
      task("two", "claimed", {
        title: "Two tags",
        tags: ["design", "chat"],
        claimed_by: "bot-a",
      }),
      task("one", "claimed", {
        title: "One tag",
        tags: ["chat"],
        claimed_by: "bot-a",
      }),
      task("todo-three", "ready", {
        title: "Todo tags",
        tags: ["ui", "chat", "design"],
        created: ago(60 * 60_000),
      }),
      task("done-two", "completed", {
        title: "Done tags",
        tags: ["design", "chat"],
      }),
      task("canceled-one", "canceled", {
        title: "Canceled tag",
        tags: ["chat"],
      }),
    ];
    const liveOf = () => ({ activity: "running" as const });

    const none = render(() => <Harness tasks={rows} liveOf={liveOf} groupReading />);
    await waitFor(() =>
      expect(none.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );
    for (const id of ["three", "two", "one", "todo-three", "done-two", "canceled-one"]) {
      const card = cardOf(none.container, id);
      expect(hasText(card, "chat")).toBe(false);
      expect(hasText(card, "design")).toBe(false);
      expect(hasText(card, "ui")).toBe(false);
    }
    cleanup();

    const single = render(() => (
      <Harness
        tasks={rows}
        liveOf={liveOf}
        groupReading
        initialFilter={{ tags: ["chat"], assignee: null }}
      />
    ));
    await waitFor(() =>
      expect(single.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );
    for (const id of ["three", "two", "one", "todo-three", "done-two", "canceled-one"]) {
      expect(hasText(cardOf(single.container, id), "chat")).toBe(false);
    }
    cleanup();

    const multi = render(() => (
      <Harness
        tasks={rows}
        liveOf={liveOf}
        groupReading
        initialFilter={{ tags: ["chat", "design", "ui"], assignee: null }}
      />
    ));
    await waitFor(() =>
      expect(multi.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );

    const three = cardOf(multi.container, "three");
    expect(within(three).getByText("chat")).toBeTruthy();
    expect(within(three).getByText("design")).toBeTruthy();
    expect(within(three).getByText("+1")).toBeTruthy();
    expect(three.querySelectorAll("button")).toHaveLength(0);
    expect(three.textContent?.indexOf("chat")).toBeLessThan(
      three.textContent?.indexOf("design") ?? -1,
    );
    expect(three.getAttribute("aria-label")).toContain("chat · design · ui");

    const two = cardOf(multi.container, "two");
    expect(within(two).getByText("chat")).toBeTruthy();
    expect(within(two).getByText("design")).toBeTruthy();
    expect(hasText(two, "+1")).toBe(false);

    const one = cardOf(multi.container, "one");
    expect(within(one).getByText("chat")).toBeTruthy();
    expect(hasText(one, "design")).toBe(false);

    const todoThree = cardOf(multi.container, "todo-three");
    expect(todoThree.classList.contains("board-lanes__card--compact")).toBe(true);
    expect(within(todoThree).getByText("chat")).toBeTruthy();
    expect(within(todoThree).getByText("design")).toBeTruthy();
    expect(within(todoThree).getByText("+1")).toBeTruthy();

    const doneTwo = cardOf(multi.container, "done-two");
    expect(doneTwo.classList.contains("board-lanes__card--compact")).toBe(true);
    expect(within(doneTwo).getByText("chat")).toBeTruthy();
    expect(within(doneTwo).getByText("design")).toBeTruthy();

    const canceledOne = cardOf(multi.container, "canceled-one");
    expect(canceledOne.classList.contains("board-lanes__card--compact")).toBe(true);
    expect(within(canceledOne).getByText("chat")).toBeTruthy();
  });

  it("keeps four wide columns with decision work cards, compact history, direct requests, and the card menu sibling", async () => {
    installWide();
    mockWidth(900);
    const rows = [
      task("direct", "in_progress", { title: "Confirm demo time", tags: ["design"] }),
      task("attention", "blocked", {
        title: "Export screenshots",
        state_reason: "Waiting on owner D1–D2",
        tags: ["ops"],
      }),
      task("doing", "claimed", {
        title: "Check usage card",
        claimed_by: "bot-a",
        active_run: "run-1",
        tags: ["design"],
      }),
      task("todo", "ready", { title: "Prepare demo", tags: ["release"] }),
      task("done", "completed", { title: "Fix preview orientation", tags: ["design"] }),
    ];
    const menu = menuProps();
    const view = render(() => (
      <Harness
        tasks={rows}
        bots={[botOf("bot-a", "Assigned")]}
        requestEntries={{
          direct: [{ id: "a1", kind: "approval", summary: "Use the browser" }],
        }}
        liveOf={(row) => (row.task === "doing" ? { activity: "running" } : { activity: "idle" })}
        groupReading
        barActions={
          <button type="button" data-test-bar-action>
            Filter
          </button>
        }
        account={menu.account}
        commands={menu.commands}
        permissionsOf={menu.permissionsOf}
        onEdit={menu.onEdit}
      />
    ));
    await waitFor(() => expect(view.container.querySelector("[data-group-bar]")).toBeTruthy());
    expect(
      [...view.container.querySelectorAll<HTMLElement>("[data-lane]")].map(
        (lane) => lane.dataset.lane,
      ),
    ).toEqual(["todo", "doing", "attention", "done"]);
    expect(view.container.querySelector("[data-current]")).toBeNull();
    expect(view.container.querySelector("[data-group-bar] [data-test-bar-action]")).toBeTruthy();
    expect(view.container.querySelector("[data-group-bar]")?.textContent).toContain("Tasks");
    expect(view.container.querySelector("[data-group-bar]")?.textContent).toContain("5");

    // The direct request is promoted to the top of the Needs attention column,
    // never into a fifth column, and keeps its Task once.
    expect(cardsIn(view.container, "attention")).toEqual(["direct", "attention"]);
    expect(cardsIn(view.container, "doing")).toEqual(["doing"]);
    expect(view.container.querySelectorAll('[data-task="direct"]')).toHaveLength(1);
    const attentionHeadings = [
      ...view.container.querySelectorAll<HTMLElement>('[data-lane="attention"] h2'),
    ];
    expect(attentionHeadings.map((heading) => heading.getAttribute("aria-label"))).toEqual([
      "Waiting on you 1",
      "Needs attention 1",
    ]);

    const directCard = cardOf(view.container, "direct");
    expect(directCard.classList.contains("board-lanes__card--decision")).toBe(true);
    expect(directCard.textContent).toContain("Needs approval");
    expect(directCard.textContent).toContain("Use the browser");
    expect(directCard.textContent).toContain("Confirm demo time");
    // Wide columns keep the TaskCardMenu as a sibling trigger.
    expect(view.container.querySelectorAll("[data-task-menu]").length).toBeGreaterThan(0);

    const workCard = cardOf(view.container, "doing");
    expect(workCard.classList.contains("board-lanes__card--decision")).toBe(true);
    expect(workCard.querySelector("[data-task-meta]")).toBeTruthy();
    expect(workCard.textContent).toContain("Assigned");
    expect(workCard.textContent).toContain("Working");
    expect(hasText(workCard, "design")).toBe(false);

    const todoCard = cardOf(view.container, "todo");
    expect(todoCard.classList.contains("board-lanes__card--compact")).toBe(true);
    expect(hasText(todoCard, "release")).toBe(false);

    const doneCard = cardOf(view.container, "done");
    expect(doneCard.classList.contains("board-lanes__card--compact")).toBe(true);
    expect(doneCard.querySelector("[data-task-meta]")).toBeNull();
    expect(doneCard.textContent).toBe("Fix preview orientation");
  });

  it("omits an empty attention heading when the column holds only direct requests", async () => {
    installWide();
    mockWidth(900);
    const view = render(() => (
      <Harness
        tasks={[task("direct", "ready"), task("done", "completed")]}
        requestEntries={{ direct: [{ id: "a1", kind: "question", summary: "Pick one" }] }}
        groupReading
      />
    ));
    await waitFor(() => expect(view.container.querySelector("[data-group-bar]")).toBeTruthy());
    expect(cardsIn(view.container, "attention")).toEqual(["direct"]);
    const attentionHeadings = [
      ...view.container.querySelectorAll<HTMLElement>('[data-lane="attention"] h2'),
    ];
    expect(attentionHeadings).toHaveLength(1);
    expect(attentionHeadings[0]?.getAttribute("aria-label")).toBe("Waiting on you 1");
  });

  it("keeps a blank Group Board to its single create action and text archive entry", async () => {
    installNarrow();
    mockWidth(700);
    const onCreateTask = vi.fn();
    const onLoadArchived = vi.fn();
    const view = render(() => (
      <Harness
        tasks={[]}
        groupReading
        onCreateTask={onCreateTask}
        onLoadArchived={onLoadArchived}
        barActions={
          <button type="button" data-test-bar-action>
            Filter
          </button>
        }
      />
    ));
    await waitFor(() => expect(view.getByText("No Tasks yet.")).toBeTruthy());
    expect(
      view.container.querySelector(".board-lanes")?.classList.contains("board-lanes--empty"),
    ).toBe(true);
    expect(view.container.querySelector("[data-current]")).toBeNull();
    expect(view.container.querySelector("[data-group-bar]")).toBeNull();
    expect(view.container.querySelector("[data-test-bar-action]")).toBeNull();
    expect(view.queryByRole("button", { name: /Jump to group/ })).toBeNull();
    expect(view.container.textContent).toContain("No Tasks yet.");
    const creates = view.getAllByRole("button", { name: "New Task" });
    expect(creates).toHaveLength(1);
    const archives = view.getAllByRole("button", { name: "View archived" });
    expect(archives).toHaveLength(1);
    flush(() => fireEvent.click(creates[0]!));
    expect(onCreateTask).toHaveBeenCalledTimes(1);
  });

  it("keeps bar actions and a static Canceled label when only canceled tasks match the filter", async () => {
    installNarrow();
    mockWidth(700);
    const view = render(() => (
      <Harness
        tasks={[
          task("todo", "ready", { tags: ["active"] }),
          task("gone", "canceled", { tags: ["archived"] }),
        ]}
        initialFilter={{ tags: ["archived"], assignee: null }}
        groupReading
        barActions={
          <button type="button" data-test-bar-action>
            Filter
          </button>
        }
      />
    ));
    await waitFor(() => expect(view.container.querySelector("[data-current]")).toBeTruthy());
    const current = view.container.querySelector<HTMLElement>("[data-current]");
    expect(current?.querySelector("[data-test-bar-action]")).toBeTruthy();
    expect(current?.textContent).toContain("Canceled");
    expect(view.container.querySelector('[data-task="gone"]')).toBeTruthy();
  });

  it("keeps wide bar actions off an empty Group Board and never collapses it to sparse", async () => {
    installWide();
    mockWidth(900);
    const onCreateTask = vi.fn();
    const onLoadArchived = vi.fn();
    const empty = render(() => (
      <Harness
        tasks={[]}
        groupReading
        onCreateTask={onCreateTask}
        onLoadArchived={onLoadArchived}
        barActions={
          <button type="button" data-test-bar-action>
            Filter
          </button>
        }
      />
    ));
    await waitFor(() => expect(empty.getByText("No Tasks yet.")).toBeTruthy());
    expect(empty.container.querySelector("[data-group-bar]")).toBeNull();
    expect(empty.container.querySelector("[data-test-bar-action]")).toBeNull();
    expect(empty.queryByRole("button", { name: /Jump to group/ })).toBeNull();
    expect(empty.getAllByRole("button", { name: "New Task" })).toHaveLength(1);
    expect(empty.getAllByRole("button", { name: "View archived" })).toHaveLength(1);
    empty.unmount();

    const single = render(() => (
      <Harness
        tasks={[task("only", "ready")]}
        groupReading
        barActions={
          <button type="button" data-test-bar-action>
            Filter
          </button>
        }
      />
    ));
    await waitFor(() => expect(single.container.querySelector("[data-group-bar]")).toBeTruthy());
    expect(single.container.querySelector("[data-group-bar] [data-test-bar-action]")).toBeTruthy();
    expect(single.container.querySelector("[class~='board-lanes--sparse']")).toBeNull();
  });

  it("renders the clearable filter summary under the Group Board bar", async () => {
    installWide();
    mockWidth(900);
    const view = render(() => (
      <Harness
        tasks={[
          task("direct", "in_progress", { tags: ["design"] }),
          task("attention", "blocked", { state_reason: "Waiting on owner D1–D2", tags: ["ops"] }),
          task("doing", "claimed", { claimed_by: "bot-a", tags: ["design"] }),
          task("todo", "ready", { tags: ["release"] }),
          task("done", "completed", { tags: ["design"] }),
        ]}
        groupReading
        filterInfo={
          <button type="button" data-test-filter-info>
            design
          </button>
        }
      />
    ));
    await waitFor(() => expect(view.container.querySelector("[data-group-bar]")).toBeTruthy());
    expect(view.container.querySelector("[data-test-filter-info]")).toBeTruthy();
  });

  it("restores the Board scroll and finds a visible neighbour by thread id after a task leaves", async () => {
    installNarrow();
    mockWidth(700);
    const [rows, setRows] = createSignal([
      task("a", "ready"),
      task("b", "ready"),
      task("c", "ready"),
    ]);
    const [restore, setRestore] = createSignal<string | null>(null);
    const view = render(() => <Harness tasks={rows()} groupReading restoreFocus={restore()} />);
    await waitFor(() => expect(view.container.querySelectorAll("[data-task]")).toHaveLength(3));
    const scroller = view.container.querySelector<HTMLElement>("[data-test-scroll]")!;
    scroller.scrollTop = 180;
    flush(() => fireEvent.click(view.container.querySelector('[data-task="b"]')!));
    flush(() => setRows([task("a", "ready"), task("c", "ready")]));
    flush(() => setRestore("m-b"));
    await waitFor(() => expect(document.activeElement?.getAttribute("data-task")).toBe("a"));
    expect(scroller.scrollTop).toBe(180);
  });

  it("skips a folded Canceled neighbour when restoring focus", async () => {
    installNarrow();
    mockWidth(700);
    const [rows, setRows] = createSignal([
      task("a", "ready"),
      task("b", "ready"),
      task("c", "canceled"),
    ]);
    const [restore, setRestore] = createSignal<string | null>(null);
    const view = render(() => <Harness tasks={rows()} groupReading restoreFocus={restore()} />);
    await waitFor(() => expect(view.container.querySelectorAll("[data-task]")).toHaveLength(3));
    flush(() => fireEvent.click(view.container.querySelector('[data-task="b"]')!));
    flush(() => setRows([task("a", "ready"), task("c", "canceled")]));
    flush(() => setRestore("m-b"));
    await waitFor(() => expect(document.activeElement?.getAttribute("data-task")).toBe("a"));
  });

  it("returns focus to the nearest visible neighbour when the returned Task changed group", async () => {
    installNarrow();
    mockWidth(700);
    const [rows, setRows] = createSignal([
      task("a", "ready"),
      task("b", "ready"),
      task("c", "ready"),
    ]);
    const [restore, setRestore] = createSignal<string | null>(null);
    const restored = vi.fn();
    const view = render(() => (
      <Harness tasks={rows()} groupReading restoreFocus={restore()} onFocusRestored={restored} />
    ));
    await waitFor(() => expect(view.container.querySelectorAll("[data-task]")).toHaveLength(3));
    flush(() => fireEvent.click(view.container.querySelector('[data-task="b"]')!));
    flush(() => setRows([task("a", "ready"), task("c", "ready")]));
    flush(() => setRestore("b"));
    await waitFor(() => expect(document.activeElement?.getAttribute("data-task")).toBe("a"));
    expect(restored).toHaveBeenCalledTimes(1);
  });

  it("offers archive in the jump menu for a single group and lazy-loads it", async () => {
    installNarrow();
    mockWidth(700);
    const onLoadArchived = vi.fn();
    const archived = task("archived-1", "completed", {
      archived_at: "2026-01-02T00:00:00.000Z",
    });
    const view = render(() => (
      <Harness
        tasks={[task("todo-1", "ready")]}
        archivedTasks={[archived]}
        archivedTasksLoaded
        onLoadArchived={onLoadArchived}
        groupReading
      />
    ));
    await waitFor(() => expect(view.container.querySelector("[data-current]")).toBeTruthy());
    const jump = view.getByRole("button", { name: /^Jump to group ·/ });
    flush(() => fireEvent.click(jump));
    const menu = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="menu"]');
      if (!found) throw new Error("no jump menu");
      return found;
    });
    expect([...menu.querySelectorAll("[data-lane-jump]")]).toHaveLength(1);
    expect(within(menu).getByRole("separator")).toBeTruthy();
    const archive = within(menu).getByRole("menuitem", { name: "View archived" });
    flush(() => fireEvent.click(archive));
    await waitFor(() => expect(onLoadArchived).toHaveBeenCalledTimes(1));
    expect(view.getByRole("heading", { name: "Archived" })).toBeTruthy();
    const back = view.getByRole("button", { name: "Back to Tasks" });
    await waitFor(() => expect(document.activeElement).toBe(back));
    flush(() => fireEvent.click(back));
    await waitFor(() => expect(view.queryByRole("heading", { name: "Archived" })).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: /Jump to group/ })),
    );
  });

  it("keeps the empty board's View archived text entry and hides the body archive entry", async () => {
    installNarrow();
    mockWidth(700);
    const onLoadArchived = vi.fn();
    const view = render(() => <Harness tasks={[]} groupReading onLoadArchived={onLoadArchived} />);
    await waitFor(() => expect(view.getByText("No Tasks yet.")).toBeTruthy());
    expect(view.container.querySelector("[data-current]")).toBeNull();
    expect(view.container.textContent).toContain("No Tasks yet.");
    expect(view.queryByRole("button", { name: /Jump to group/ })).toBeNull();
    const entries = view.getAllByRole("button", { name: "View archived" });
    expect(entries).toHaveLength(1);
    flush(() => fireEvent.click(entries[0]!));
    await waitFor(() => expect(onLoadArchived).toHaveBeenCalledTimes(1));
    expect(view.getByRole("heading", { name: "Archived" })).toBeTruthy();
    const back = view.getByRole("button", { name: "Back to Tasks" });
    await waitFor(() => expect(document.activeElement).toBe(back));
    flush(() => fireEvent.click(back));
    await waitFor(() => expect(view.queryByRole("heading", { name: "Archived" })).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "View archived" })),
    );
  });

  it("puts the jump control and archive in the wide group board bar", async () => {
    installWide();
    mockWidth(900);
    const onLoadArchived = vi.fn();
    const view = render(() => (
      <Harness tasks={[task("todo-1", "ready")]} groupReading onLoadArchived={onLoadArchived} />
    ));
    const bar = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>("[data-group-bar]");
      if (!found) throw new Error("no group bar");
      return found;
    });
    const jump = within(bar).getByRole("button", { name: "Jump to group" });
    flush(() => fireEvent.click(jump));
    const menu = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="menu"]');
      if (!found) throw new Error("no jump menu");
      return found;
    });
    const archive = within(menu).getByRole("menuitem", { name: "View archived" });
    flush(() => fireEvent.click(archive));
    await waitFor(() => expect(onLoadArchived).toHaveBeenCalledTimes(1));
    expect(view.getByRole("heading", { name: "Archived" })).toBeTruthy();
    const back = view.getByRole("button", { name: "Back to Tasks" });
    await waitFor(() => expect(document.activeElement).toBe(back));
    flush(() => fireEvent.click(back));
    await waitFor(() => expect(view.queryByRole("heading", { name: "Archived" })).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: /Jump to group/ })),
    );
  });

  it("keeps the wide lane icons without a play glyph", async () => {
    installWide();
    mockWidth(900);
    const view = render(() => (
      <Harness
        tasks={[
          task("doing-1", "claimed", { claimed_by: "bot-a" }),
          task("attention-1", "blocked"),
          task("done-1", "completed"),
        ]}
        bots={[botOf("bot-a", "Assigned")]}
        groupReading
      />
    ));
    await waitFor(() => expect(view.container.querySelector("[data-group-bar]")).toBeTruthy());
    const hrefs = [...view.container.querySelectorAll("[data-lane] h2 use")].map((use) =>
      use.getAttribute("href"),
    );
    expect(hrefs).not.toContain("/sprite.svg#i-play");
    expect(hrefs).toContain("/sprite.svg#i-clock");
    expect(hrefs).toContain("/sprite.svg#i-alert");
    expect(hrefs).toContain("/sprite.svg#i-check");
  });

  it("offers a quiet archive entry when only canceled Tasks remain on a narrow board", async () => {
    installNarrow();
    mockWidth(700);
    const onLoadArchived = vi.fn();
    const view = render(() => (
      <Harness
        tasks={[task("canceled-1", "canceled")]}
        groupReading
        onLoadArchived={onLoadArchived}
      />
    ));
    const details = view.container.querySelector<HTMLDetailsElement>("details");
    await waitFor(() => expect(details?.open).toBe(true));
    expect(view.container.querySelector(".board-lanes__current-visual")).toBeNull();
    expect(view.container.querySelector("[data-current]")?.textContent).toContain("View archived");
    expect(details?.querySelector("summary")?.textContent).toContain("Canceled");
    expect(details?.querySelector("summary")?.textContent).toContain("1");
    expect(view.queryByRole("button", { name: /Jump to group/ })).toBeNull();
    const entry = view.getByRole("button", { name: "View archived" });
    expect(entry.classList.contains("board-lanes__archive-link")).toBe(true);
    flush(() => fireEvent.click(entry));
    await waitFor(() => expect(onLoadArchived).toHaveBeenCalledTimes(1));
    const back = view.getByRole("button", { name: "Back to Tasks" });
    await waitFor(() => expect(document.activeElement).toBe(back));
    flush(() => fireEvent.click(back));
    await waitFor(() => expect(view.queryByRole("heading", { name: "Archived" })).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "View archived" })),
    );

    const currentDetails = view.container.querySelector<HTMLDetailsElement>("details");
    const summary = currentDetails?.querySelector<HTMLElement>("summary");
    if (!summary) throw new Error("no canceled summary");
    await waitFor(() => expect(currentDetails?.open).toBe(true));
    flush(() => fireEvent.click(summary));
    await waitFor(() => expect(currentDetails?.open).toBe(false));
    expect(view.getByRole("button", { name: "View archived" })).toBeTruthy();
  });

  it("keeps archive reachable for a wide canceled-only board whether expanded or collapsed", async () => {
    installWide();
    mockWidth(900);
    const onLoadArchived = vi.fn();
    const view = render(() => (
      <Harness
        tasks={[task("canceled-1", "canceled")]}
        groupReading
        onLoadArchived={onLoadArchived}
      />
    ));
    const details = view.container.querySelector<HTMLDetailsElement>("details");
    await waitFor(() => expect(details?.open).toBe(true));
    const bar = view.container.querySelector<HTMLElement>("[data-group-bar]");
    if (!bar) throw new Error("no wide bar");
    const jump = within(bar).getByRole("button", { name: "Jump to group" });
    flush(() => fireEvent.click(jump));
    const menu = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="menu"]');
      if (!found) throw new Error("no jump menu");
      return found;
    });
    expect(
      [...menu.querySelectorAll<HTMLButtonElement>("[data-lane-jump]")].map(
        (item) => item.dataset.laneJump,
      ),
    ).toEqual(["canceled"]);
    flush(() => fireEvent.click(within(menu).getByRole("menuitem", { name: "View archived" })));
    await waitFor(() => expect(onLoadArchived).toHaveBeenCalledTimes(1));
    const back = view.getByRole("button", { name: "Back to Tasks" });
    await waitFor(() => expect(document.activeElement).toBe(back));
    flush(() => fireEvent.click(back));
    await waitFor(() => expect(view.queryByRole("heading", { name: "Archived" })).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: /Jump to group/ })),
    );

    const currentDetails = view.container.querySelector<HTMLDetailsElement>("details");
    const summary = currentDetails?.querySelector<HTMLElement>("summary");
    if (!summary) throw new Error("no canceled summary");
    await waitFor(() => expect(currentDetails?.open).toBe(true));
    flush(() => fireEvent.click(summary));
    await waitFor(() => expect(currentDetails?.open).toBe(false));
    expect(view.queryByRole("button", { name: /Jump to group/ })).toBeNull();
    const entry = view.getByRole("button", { name: "View archived" });
    flush(() => fireEvent.click(entry));
    await waitFor(() => expect(onLoadArchived).toHaveBeenCalledTimes(2));
    const backAgain = view.getByRole("button", { name: "Back to Tasks" });
    await waitFor(() => expect(document.activeElement).toBe(backAgain));
    flush(() => fireEvent.click(backAgain));
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "View archived" })),
    );
  });

  it("does not mount a triggerless menu or archive entry without archive access", async () => {
    installNarrow();
    mockWidth(700);
    const view = render(() => <Harness tasks={[task("canceled-1", "canceled")]} groupReading />);
    const details = view.container.querySelector<HTMLDetailsElement>("details");
    await waitFor(() => expect(details?.open).toBe(true));
    expect(view.queryByRole("button", { name: /Jump to group/ })).toBeNull();
    expect(view.queryByRole("button", { name: "View archived" })).toBeNull();
    expect(document.querySelector('[role="menu"]')).toBeNull();
  });

  it("lists a direct request group on the wide board menu without an empty attention item", async () => {
    installWide();
    mockWidth(900);
    const scrolling = stubScrollIntoView();
    const onLoadArchived = vi.fn();
    const view = render(() => (
      <Harness
        tasks={[task("direct", "in_progress")]}
        requestEntries={{ direct: [{ id: "a1", kind: "approval", summary: "Use the browser" }] }}
        groupReading
        onLoadArchived={onLoadArchived}
      />
    ));
    const bar = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>("[data-group-bar]");
      if (!found) throw new Error("no wide bar");
      return found;
    });
    expect(bar.textContent).not.toContain("Needs attention");
    const jump = within(bar).getByRole("button", { name: "Jump to group" });
    jump.focus();
    flush(() => fireEvent.click(jump));
    const menu = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="menu"]');
      if (!found) throw new Error("no jump menu");
      return found;
    });
    const items = [...menu.querySelectorAll<HTMLButtonElement>("[data-lane-jump]")];
    expect(items.map((item) => item.dataset.laneJump)).toEqual(["direct"]);
    expect(items[0]?.textContent).toContain("Waiting on you");
    expect(items[0]?.textContent).toContain("1");
    expect(menu.textContent).not.toContain("Needs attention");
    expect(within(menu).getByRole("separator")).toBeTruthy();
    expect(within(menu).getAllByRole("menuitem").at(-1)?.textContent).toContain("View archived");
    flush(() => fireEvent.click(items[0]!));
    await waitFor(() => expect(document.activeElement).toBe(cardOf(view.container, "direct")));
    expect(scrolling.mock).toHaveBeenCalledWith({ block: "start", behavior: "smooth" });
    expect((scrolling.targets[0] as HTMLElement | undefined)?.id).toBe("board-lane-direct");
  });

  it("splits direct requests and other attention work into separate wide menu items", async () => {
    installWide();
    mockWidth(900);
    const scrolling = stubScrollIntoView();
    const view = render(() => (
      <Harness
        tasks={[task("direct", "in_progress"), task("attention", "blocked")]}
        requestEntries={{ direct: [{ id: "a1", kind: "approval", summary: "Use the browser" }] }}
        groupReading
      />
    ));
    const bar = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>("[data-group-bar]");
      if (!found) throw new Error("no wide bar");
      return found;
    });
    expect(
      [...view.container.querySelectorAll<HTMLElement>('[data-lane="attention"] h2')].map(
        (heading) => heading.getAttribute("aria-label"),
      ),
    ).toEqual(["Waiting on you 1", "Needs attention 1"]);
    const jump = within(bar).getByRole("button", { name: "Jump to group" });
    flush(() => fireEvent.click(jump));
    const menu = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="menu"]');
      if (!found) throw new Error("no jump menu");
      return found;
    });
    const items = [...menu.querySelectorAll<HTMLButtonElement>("[data-lane-jump]")];
    expect(items.map((item) => item.dataset.laneJump)).toEqual(["direct", "attention"]);
    expect(items.map((item) => item.textContent)).toEqual(["Waiting on you1", "Needs attention1"]);
    flush(() => fireEvent.click(items[1]!));
    await waitFor(() => expect(document.activeElement).toBe(cardOf(view.container, "attention")));
    expect(scrolling.targets[0]).toBe(view.container.querySelector("#board-lane-attention"));
  });

  it("jumps from the wide menu with the keyboard and focuses the first Task", async () => {
    installWide();
    mockWidth(900);
    const scrolling = stubScrollIntoView();
    const view = render(() => (
      <Harness
        tasks={[task("todo-1", "ready"), task("doing-1", "claimed", { claimed_by: "bot-a" })]}
        bots={[botOf("bot-a", "Assigned")]}
        groupReading
      />
    ));
    const bar = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>("[data-group-bar]");
      if (!found) throw new Error("no wide bar");
      return found;
    });
    const jump = within(bar).getByRole("button", { name: "Jump to group" });
    jump.focus();
    flush(() => fireEvent.click(jump));
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-lane-jump")).toBe("todo"),
    );
    fireEvent.keyDown(document.activeElement!, { key: "ArrowDown" });
    expect(document.activeElement?.getAttribute("data-lane-jump")).toBe("doing");
    flush(() => fireEvent.click(document.activeElement!));
    await waitFor(() => expect(document.activeElement).toBe(cardOf(view.container, "doing-1")));
    expect(scrolling.targets[0]).toBe(view.container.querySelector('[data-lane="doing"]'));
  });

  it("jumps by keyboard from a long direct column to the first attention card", async () => {
    installWide();
    mockWidth(900);
    const scrolling = stubScrollIntoView();
    const directRows = Array.from({ length: 12 }, (_, index) =>
      task(`direct-${index + 1}`, "in_progress"),
    );
    const attentionRows = [task("attention-1", "blocked"), task("attention-2", "blocked")];
    const requestEntries = Object.fromEntries(
      directRows.map((row) => [
        row.task,
        [{ id: `q-${row.task}`, kind: "question" as const, summary: "Pick one" }],
      ]),
    );
    const view = render(() => (
      <Harness
        tasks={[...directRows, ...attentionRows]}
        requestEntries={requestEntries}
        groupReading
      />
    ));
    const bar = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>("[data-group-bar]");
      if (!found) throw new Error("no wide bar");
      return found;
    });
    const jump = within(bar).getByRole("button", { name: "Jump to group" });
    jump.focus();
    flush(() => fireEvent.click(jump));
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-lane-jump")).toBe("direct"),
    );
    fireEvent.keyDown(document.activeElement!, { key: "ArrowDown" });
    expect(document.activeElement?.getAttribute("data-lane-jump")).toBe("attention");
    flush(() => fireEvent.click(document.activeElement!));
    await waitFor(() => expect(document.activeElement).toBe(cardOf(view.container, "attention-1")));
    expect(scrolling.targets[0]).toBe(view.container.querySelector("#board-lane-attention"));
  });

  it("keeps filter no-match clear on the Group Board instead of treating it as blank", async () => {
    installNarrow();
    mockWidth(700);
    const view = render(() => (
      <Harness
        tasks={[task("todo-1", "ready", { tags: ["design"] })]}
        initialFilter={{ tags: ["release"], assignee: null }}
        groupReading
        onLoadArchived={vi.fn()}
      />
    ));
    expect(view.getByText("No Tasks match these filters.")).toBeTruthy();
    expect(
      view.container.querySelector(".board-lanes")?.classList.contains("board-lanes--empty"),
    ).toBe(false);
    expect(view.queryByRole("button", { name: "New Task" })).toBeNull();
    const empty = view.container.querySelector<HTMLElement>(".board-lanes__empty");
    if (!empty) throw new Error("no filtered empty state");
    const clear = within(empty).getByRole("button", { name: "Clear filters" });
    flush(() => fireEvent.click(clear));
    await waitFor(() => expect(view.container.querySelectorAll("[data-task]")).toHaveLength(1));
    expect(view.container.querySelector("[data-current]")).toBeTruthy();
  });

  it("keeps archived titles, full dates, and independent open/restore controls per row", async () => {
    installNarrow();
    mockWidth(700);
    const archivedA = task("archived-a", "completed", {
      title: "Archive the old rollout plan",
      archived_at: "2026-12-30T12:34:00.000Z",
    });
    const archivedB = task("archived-b", "completed", {
      title: "Export feedback screenshots",
      archived_at: "2026-12-29T08:05:00.000Z",
    });
    const commands = { command: vi.fn(async () => ({})) } as unknown as Commands;
    const permissionsOf = (row: TaskView) =>
      ({ canUnarchive: row.task === "archived-a" }) as TaskPermissions;
    const onOpen = vi.fn();
    const view = render(() => (
      <Harness
        tasks={[]}
        archivedTasks={[archivedA, archivedB]}
        archivedTasksLoaded
        onLoadArchived={vi.fn()}
        commands={commands}
        permissionsOf={permissionsOf}
        account={ownerAccount}
        onOpen={onOpen}
        groupReading
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: "View archived" })));
    await waitFor(() => expect(view.getByRole("heading", { name: "Archived" })).toBeTruthy());
    const rows = [...view.container.querySelectorAll<HTMLLIElement>(".board-lanes__archived-row")];
    expect(rows).toHaveLength(2);
    const opens = rows.map((row) =>
      row.querySelector<HTMLButtonElement>(".board-lanes__archived-open"),
    );
    expect(
      opens.map((open) => open?.querySelector(".board-lanes__archived-name")?.textContent),
    ).toEqual(["Archive the old rollout plan", "Export feedback screenshots"]);
    expect(opens.map((open) => open?.querySelector("time")?.getAttribute("datetime"))).toEqual([
      "2026-12-30T12:34:00.000Z",
      "2026-12-29T08:05:00.000Z",
    ]);
    for (const open of opens) {
      expect(open?.querySelector("time")?.textContent).toMatch(/2026/);
    }
    const restores = [
      ...view.container.querySelectorAll<HTMLButtonElement>(".board-lanes__archived-row > .btn"),
    ];
    expect(restores).toHaveLength(1);
    expect(restores[0]?.closest(".board-lanes__archived-row")).toBe(rows[0]);
    opens[0]?.focus();
    expect(document.activeElement).toBe(opens[0]);
    restores[0]?.focus();
    expect(document.activeElement).toBe(restores[0]);
    opens[1]?.focus();
    expect(document.activeElement).toBe(opens[1]);
    flush(() => fireEvent.click(opens[1]!));
    expect(onOpen).toHaveBeenCalledWith(archivedB);
  });

  it("keeps only-canceled counts complete for 1/12/123 tasks with and without create", async () => {
    installNarrow();
    mockWidth(700);
    for (const count of [1, 12, 123]) {
      const rows = Array.from({ length: count }, (_, index) =>
        task(`canceled-${index + 1}`, "canceled", {
          title: index === 0 ? "Old rollout draft" : `Old rollout draft ${index + 1}`,
        }),
      );
      const view = render(() => (
        <Harness
          tasks={rows}
          groupReading
          onLoadArchived={vi.fn()}
          barActions={
            <button type="button" data-test-bar-action>
              Create Task
            </button>
          }
        />
      ));
      const details = view.container.querySelector<HTMLDetailsElement>("details");
      await waitFor(() => expect(details?.open).toBe(true));
      const summary = details?.querySelector("summary");
      expect(summary?.textContent).toContain("Canceled");
      expect(summary?.textContent).toContain(String(count));
      expect(summary?.textContent?.replace(/\s+/g, " ").trim()).toBe(`Canceled ${count}`);
      expect(view.container.querySelector(".board-lanes__current-visual")).toBeNull();
      expect(view.getByRole("button", { name: "View archived" })).toBeTruthy();
      expect(view.container.querySelector("[data-test-bar-action]")).toBeTruthy();
      flush(() => fireEvent.click(summary!));
      await waitFor(() => expect(details?.open).toBe(false));
      expect(summary?.textContent).toContain(String(count));
      flush(() => fireEvent.click(summary!));
      await waitFor(() => expect(details?.open).toBe(true));
      cleanup();
    }
    const readonly = render(() => (
      <Harness
        tasks={Array.from({ length: 12 }, (_, index) =>
          task(`canceled-ro-${index + 1}`, "canceled"),
        )}
        groupReading
        onLoadArchived={vi.fn()}
      />
    ));
    const details = readonly.container.querySelector<HTMLDetailsElement>("details");
    await waitFor(() => expect(details?.open).toBe(true));
    expect(details?.querySelector("summary")?.textContent).toContain("12");
    expect(readonly.getByRole("button", { name: "View archived" })).toBeTruthy();
    expect(readonly.container.querySelector("[data-test-bar-action]")).toBeNull();
  });

  it("keeps the canceled fold and actions reachable without archive access on narrow and wide boards", async () => {
    for (const wide of [false, true]) {
      if (wide) {
        installWide();
        mockWidth(900);
      } else {
        installNarrow();
        mockWidth(700);
      }
      for (const collapsed of [false, true]) {
        const view = render(() => (
          <Harness tasks={[task("canceled-only", "canceled")]} groupReading />
        ));
        const details = view.container.querySelector<HTMLDetailsElement>("details");
        await waitFor(() => expect(details?.open).toBe(true));
        if (collapsed) {
          flush(() => fireEvent.click(details!.querySelector("summary")!));
          await waitFor(() => expect(details?.open).toBe(false));
        }
        expect(view.queryByRole("button", { name: "View archived" })).toBeNull();
        expect(view.queryByRole("button", { name: /Jump to group/ })).toBeNull();
        expect(document.querySelector('[role="menu"]')).toBeNull();
        expect(view.container.querySelector(".board-lanes__archive-link")).toBeNull();
        cleanup();
      }
      vi.restoreAllMocks();
    }
  });

  it("keeps the non-Group lane icons on the shared play/clock/alert/check set", async () => {
    installWide();
    mockWidth(900);
    const view = render(() => (
      <Harness
        tasks={[
          task("todo-1", "ready"),
          task("doing-1", "claimed"),
          task("attention-1", "blocked"),
          task("done-1", "completed"),
        ]}
      />
    ));
    await waitFor(() => expect(view.container.querySelectorAll("[data-lane]")).toHaveLength(4));
    const hrefs = [...view.container.querySelectorAll("[data-lane] h2 use")].map((use) =>
      use.getAttribute("href"),
    );
    expect(hrefs).toContain("/sprite.svg#i-clock");
    expect(hrefs).toContain("/sprite.svg#i-play");
    expect(hrefs).toContain("/sprite.svg#i-alert");
    expect(hrefs).toContain("/sprite.svg#i-check");
    expect(hrefs).not.toContain("/sprite.svg#i-inbox");
  });

  it("keeps focus outside the board when Archived closes on return", async () => {
    const scenarios: Array<{ name: string; narrow: boolean; run: () => Promise<void> }> = [
      {
        name: "a container reset closes Archived",
        narrow: false,
        run: async () => {
          mockWidth(900);
          const onLoadArchived = vi.fn();
          const [containerKey, setContainerKey] = createSignal("g1");
          const view = render(() => (
            <Harness
              containerKey={containerKey()}
              tasks={[task("todo-1", "ready")]}
              groupReading
              onLoadArchived={onLoadArchived}
            />
          ));
          const bar = await waitFor(() => {
            const found = view.container.querySelector<HTMLElement>("[data-group-bar]");
            if (!found) throw new Error("no wide bar");
            return found;
          });
          const jump = within(bar).getByRole("button", { name: "Jump to group" });
          flush(() => fireEvent.click(jump));
          const menu = await waitFor(() => {
            const found = document.querySelector<HTMLElement>('[role="menu"]');
            if (!found) throw new Error("no jump menu");
            return found;
          });
          flush(() =>
            fireEvent.click(within(menu).getByRole("menuitem", { name: "View archived" })),
          );
          await waitFor(() =>
            expect(document.activeElement).toBe(
              view.getByRole("button", { name: "Back to Tasks" }),
            ),
          );
          const outside = document.createElement("button");
          outside.type = "button";
          outside.textContent = "Outside";
          document.body.append(outside);
          try {
            outside.focus();
            flush(() => setContainerKey("g2"));
            await waitFor(() =>
              expect(view.queryByRole("heading", { name: "Archived" })).toBeNull(),
            );
            await new Promise((resolve) => setTimeout(resolve, 0));
            expect(document.activeElement).toBe(outside);
          } finally {
            outside.remove();
          }
        },
      },
      {
        name: "the reader moved focus before returning",
        narrow: true,
        run: async () => {
          mockWidth(700);
          const view = render(() => (
            <Harness
              tasks={[task("canceled-1", "canceled")]}
              groupReading
              onLoadArchived={vi.fn()}
            />
          ));
          const entry = await waitFor(() => view.getByRole("button", { name: "View archived" }));
          flush(() => fireEvent.click(entry));
          const back = await waitFor(() => view.getByRole("button", { name: "Back to Tasks" }));
          const outside = document.createElement("button");
          outside.type = "button";
          outside.textContent = "Outside";
          document.body.append(outside);
          try {
            outside.focus();
            flush(() => fireEvent.click(back));
            await waitFor(() =>
              expect(view.queryByRole("heading", { name: "Archived" })).toBeNull(),
            );
            await new Promise((resolve) => setTimeout(resolve, 0));
            expect(document.activeElement).toBe(outside);
          } finally {
            outside.remove();
          }
        },
      },
      {
        name: "a standalone Board archive keeps its baseline focus",
        narrow: false,
        run: async () => {
          mockWidth(900);
          const view = render(() => (
            <Harness tasks={[task("todo-1", "ready")]} onLoadArchived={vi.fn()} />
          ));
          const entry = await waitFor(() => view.getByRole("button", { name: "View archived" }));
          entry.focus();
          flush(() => fireEvent.click(entry));
          await waitFor(() => expect(view.getByRole("heading", { name: "Archived" })).toBeTruthy());
          const back = view.getByRole("button", { name: "Back to Tasks" });
          expect(document.activeElement).not.toBe(back);
          const outside = document.createElement("button");
          outside.type = "button";
          outside.textContent = "Outside";
          document.body.append(outside);
          try {
            outside.focus();
            flush(() => fireEvent.click(back));
            await waitFor(() =>
              expect(view.queryByRole("heading", { name: "Archived" })).toBeNull(),
            );
            await new Promise((resolve) => setTimeout(resolve, 0));
            expect(document.activeElement).toBe(outside);
          } finally {
            outside.remove();
          }
        },
      },
    ];
    for (const scenario of scenarios) {
      const media = scenario.narrow ? installNarrow() : installWide();
      try {
        await scenario.run();
      } catch (error) {
        throw new Error(`focus scenario failed: ${scenario.name}`, { cause: error });
      } finally {
        cleanup();
        media.restore();
        vi.restoreAllMocks();
      }
    }
  });

  it("falls back to the view switch when the archive entry disappears on return", async () => {
    installWide();
    mockWidth(900);
    const onLoadArchived = vi.fn();
    const [hasArchive, setHasArchive] = createSignal(true);
    const unrelated = document.createElement("div");
    unrelated.className = "chat__group-views";
    const unrelatedTab = document.createElement("button");
    unrelatedTab.type = "button";
    unrelatedTab.className = "segmented__item";
    unrelatedTab.tabIndex = 0;
    unrelatedTab.textContent = "Unrelated";
    unrelated.append(unrelatedTab);
    document.body.append(unrelated);
    const fallbackTab = document.createElement("button");
    fallbackTab.type = "button";
    fallbackTab.tabIndex = 0;
    fallbackTab.textContent = "Fallback";
    document.body.append(fallbackTab);
    try {
      const view = render(() => (
        <Harness
          tasks={[task("todo-1", "ready")]}
          groupReading
          onLoadArchived={hasArchive() ? onLoadArchived : undefined}
          archiveReturnFallback={() => fallbackTab}
        />
      ));
      const bar = await waitFor(() => {
        const found = view.container.querySelector<HTMLElement>("[data-group-bar]");
        if (!found) throw new Error("no wide bar");
        return found;
      });
      const jump = within(bar).getByRole("button", { name: "Jump to group" });
      flush(() => fireEvent.click(jump));
      const menu = await waitFor(() => {
        const found = document.querySelector<HTMLElement>('[role="menu"]');
        if (!found) throw new Error("no jump menu");
        return found;
      });
      flush(() => fireEvent.click(within(menu).getByRole("menuitem", { name: "View archived" })));
      await waitFor(() => expect(onLoadArchived).toHaveBeenCalledTimes(1));
      const back = view.getByRole("button", { name: "Back to Tasks" });
      await waitFor(() => expect(document.activeElement).toBe(back));
      flush(() => setHasArchive(false));
      flush(() => fireEvent.click(back));
      await waitFor(() => expect(view.queryByRole("heading", { name: "Archived" })).toBeNull());
      await waitFor(() => expect(document.activeElement).toBe(fallbackTab));
      expect(document.activeElement).not.toBe(unrelatedTab);
    } finally {
      unrelated.remove();
      fallbackTab.remove();
    }
  });
});
