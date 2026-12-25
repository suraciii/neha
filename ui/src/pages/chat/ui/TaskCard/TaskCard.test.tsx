import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, Commands, Group, TaskView } from "@/shared/api";
import TaskCard from "./TaskCard";

const ownerAccount: Account = { id: "u1", display_name: "Ada", is_admin: false, role: "member" };

function groupOf(overrides: Partial<Group> = {}): Group {
  return {
    id: "g1",
    owner: "u1",
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [
      { member: { kind: "user", id: "u1" }, role: "manage" },
      { member: { kind: "user", id: "u2" }, role: "read" },
    ],
    status: "idle",
    active_runs: [],
    ...overrides,
  } as Group;
}

function task(id: string, state: TaskView["state"], overrides: Partial<TaskView> = {}): TaskView {
  return {
    task: id,
    group: "g1",
    root_message: `m-${id}`,
    thread: `m-${id}`,
    owner: "u1",
    assignee: null,
    tags: [],
    needs: [],
    state,
    active_run: null,
    claimed_by: null,
    created: "2026-01-01T00:00:00.000Z",
    changed_seq: id,
    ...overrides,
  };
}

function commandSpy(
  handler: (name: string, args: Record<string, unknown>) => unknown = () => ({}),
): { commands: Commands; calls: Array<[string, Record<string, unknown>]> } {
  const calls: Array<[string, Record<string, unknown>]> = [];
  const command = vi.fn(async (name: string, args: Record<string, unknown>) => {
    calls.push([name, args]);
    return handler(name, args);
  });
  return { commands: { command } as unknown as Commands, calls };
}

function renderCard(options: {
  task: TaskView;
  commands: Commands;
  account?: Account;
  group?: Group;
  withSource?: boolean;
}) {
  const onEdit = vi.fn<(task: TaskView) => void>();
  const onChanged = vi.fn<() => void>();
  const onOpen = vi.fn<(task: TaskView) => void>();
  const onOpenSource = options.withSource ? vi.fn<(task: TaskView) => void>() : undefined;
  const view = render(() => (
    <TaskCard
      task={options.task}
      group={options.group ?? groupOf()}
      account={options.account ?? ownerAccount}
      users={[]}
      bots={[]}
      tasks={[options.task]}
      titles={{ [options.task.thread]: `Title ${options.task.task}` }}
      commands={options.commands}
      onEdit={onEdit}
      onChanged={onChanged}
      onOpen={onOpen}
      onOpenSource={onOpenSource}
    />
  ));
  return { view, onEdit, onChanged, onOpen, onOpenSource };
}

function actionIds(): string[] {
  return [...document.querySelectorAll<HTMLButtonElement>("[data-task-menu-action]")].map(
    (item) => item.dataset.taskMenuAction ?? "",
  );
}

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  vi.restoreAllMocks();
});

describe("TaskCard quick menu", () => {
  it("shares one permission table across the card's inline controls and its menu", async () => {
    const row = task("t1", "ready");
    const { commands, calls } = commandSpy();
    const { view, onEdit, onChanged, onOpen } = renderCard({ task: row, commands });
    await waitFor(() => expect(view.container.querySelector(".task-card")).toBeTruthy());

    // The existing inline actions stay: Edit and the inline Cancel confirmation.
    const actions = [
      ...view.container.querySelectorAll<HTMLButtonElement>(".task-card__actions button"),
    ].map((button) => button.textContent?.trim());
    expect(actions).toEqual(["Edit Task", "Cancel Task"]);
    expect(view.container.querySelector(".task-card__cancel")).toBeTruthy();

    // A right-click on the card opens the same actions at the pointer.
    const card = view.container.querySelector<HTMLElement>(".task-card")!;
    const event = new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
      button: 2,
      clientX: 30,
      clientY: 40,
    });
    flush(() => card.dispatchEvent(event));
    expect(event.defaultPrevented).toBe(true);
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(actionIds()).toEqual(["open", "set-draft", "edit", "cancel"]);
    // The group source is not duplicated beside Open Task without a callback.
    expect(document.querySelector('[data-task-menu-action="source"]')).toBeNull();
    flush(() => fireEvent.click(document.querySelector('[data-task-menu-action="open"]')!));
    expect(onOpen).toHaveBeenCalledTimes(1);
    expect((onOpen.mock.calls[0]![0] as TaskView).task).toBe("t1");
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());

    // Shift+F10 opens the menu from the keyboard.
    flush(() => fireEvent.keyDown(card, { key: "F10", shiftKey: true }));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector('[data-task-menu-action="edit"]')!));
    expect(onEdit).toHaveBeenCalledTimes(1);
    expect((onEdit.mock.calls[0]![0] as TaskView).task).toBe("t1");
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());

    // Cancel from the menu waits in the shared confirmation dialog.
    const trigger = view.container.querySelector<HTMLButtonElement>('[data-task-menu="t1"]')!;
    expect(trigger.getAttribute("aria-label")).toBe("Task actions for Title t1");
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector('[data-task-menu-action="cancel"]')!));
    await waitFor(() => expect(document.querySelector('[role="alertdialog"]')).toBeTruthy());
    expect(calls.some(([name]) => name === "task_cancel")).toBe(false);
    flush(() =>
      fireEvent.click(document.querySelector('[role="alertdialog"] .dialog__foot .btn--danger')!),
    );
    await waitFor(() => expect(calls.at(-1)).toEqual(["task_cancel", { task: "t1" }]));
    await waitFor(() => expect(onChanged).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(document.querySelector('[role="alertdialog"]')).toBeNull());
  });

  it("shows Reopen for completed work and Retry for failed work", async () => {
    const failed = task("t-failed", "failed");
    const { commands, calls } = commandSpy();
    const failedView = renderCard({
      task: failed,
      commands,
      withSource: true,
    });
    await waitFor(() => expect(failedView.view.container.querySelector(".task-card")).toBeTruthy());
    flush(() =>
      fireEvent.click(failedView.view.container.querySelector('[data-task-menu="t-failed"]')!),
    );
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(actionIds()).toEqual(["open", "source", "set-draft", "edit", "retry"]);
    expect(document.querySelector('[data-task-menu-action="source"]')?.textContent).toContain(
      "Open Group Thread",
    );
    flush(() => fireEvent.click(document.querySelector('[data-task-menu-action="source"]')!));
    expect(failedView.onOpenSource).toHaveBeenCalledTimes(1);
    expect((failedView.onOpenSource!.mock.calls[0]![0] as TaskView).task).toBe("t-failed");
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());

    flush(() =>
      fireEvent.click(failedView.view.container.querySelector('[data-task-menu="t-failed"]')!),
    );
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(document.querySelector('[data-task-menu-action="retry"]')?.textContent).toBe("Retry");
    flush(() => fireEvent.click(document.querySelector('[data-task-menu-action="retry"]')!));
    await waitFor(() => expect(calls.at(-1)).toEqual(["task_reopen", { task: "t-failed" }]));
    await waitFor(() => expect(failedView.onChanged).toHaveBeenCalledTimes(1));
    cleanup();
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());

    const completed = task("t-completed", "completed");
    const completedView = renderCard({ task: completed, commands });
    await waitFor(() =>
      expect(completedView.view.container.querySelector(".task-card")).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(
        completedView.view.container.querySelector('[data-task-menu="t-completed"]')!,
      ),
    );
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(actionIds()).toEqual(["open", "set-draft", "edit", "reopen"]);
    expect(document.querySelector('[data-task-menu-action="reopen"]')?.textContent).toBe(
      "Reopen Task",
    );
  });

  it("runs Stop from the menu and surfaces a refused action in the card's error line", async () => {
    const claimed = task("t-stop", "claimed", { active_run: "run-1" });
    let fail = true;
    const { commands, calls } = commandSpy((name) => {
      if (name === "run_stop" && fail) throw new Error("refused");
      return {};
    });
    const { view, onChanged } = renderCard({ task: claimed, commands });
    await waitFor(() => expect(view.container.querySelector(".task-card")).toBeTruthy());

    flush(() => fireEvent.click(view.container.querySelector('[data-task-menu="t-stop"]')!));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(actionIds()).toEqual(["open", "set-draft", "edit", "stop", "cancel"]);
    flush(() => fireEvent.click(document.querySelector('[data-task-menu-action="stop"]')!));
    await waitFor(() =>
      expect(view.container.querySelector(".task-card__error")?.textContent).toContain(
        "The Space cannot complete this request.",
      ),
    );
    expect(onChanged).not.toHaveBeenCalled();

    // The same action succeeds once the Space accepts it and clears the error.
    fail = false;
    flush(() => fireEvent.click(view.container.querySelector('[data-task-menu="t-stop"]')!));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector('[data-task-menu-action="stop"]')!));
    await waitFor(() => expect(calls.at(-1)).toEqual(["run_stop", { run: "run-1" }]));
    await waitFor(() => expect(onChanged).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(view.container.querySelector(".task-card__error")).toBeNull());
  });

  it("leaves a read-only card without a menu trigger or a hijacked right-click", async () => {
    const group = groupOf({
      owner: "u2",
      members: [
        { member: { kind: "user", id: "u1" }, role: "read" },
        { member: { kind: "user", id: "u2" }, role: "manage" },
      ],
    });
    const row = task("t-read", "ready", { owner: "u2" });
    const { commands } = commandSpy();
    const { view, onOpen } = renderCard({
      task: row,
      group,
      account: ownerAccount,
      commands,
    });
    await waitFor(() => expect(view.container.querySelector(".task-card")).toBeTruthy());
    expect(view.container.querySelector(".task-card__actions")).toBeNull();
    expect(view.container.querySelector("[data-task-menu]")).toBeNull();
    const card = view.container.querySelector<HTMLElement>(".task-card")!;
    const event = new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
      button: 2,
    });
    flush(() => card.dispatchEvent(event));
    expect(event.defaultPrevented).toBe(false);
    expect(document.querySelector('[role="menu"]')).toBeNull();
    expect(onOpen).not.toHaveBeenCalled();
  });
});
