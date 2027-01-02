import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import type { JSX } from "@solidjs/web";
import { createSignal, flush, Show } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Commands, TaskView } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import type { TaskPermissions } from "@/shared/lib/domain";
import TaskCardMenu from "./TaskCardMenu";

const permissions: TaskPermissions = {
  archived: false,
  soloOwner: false,
  canPost: true,
  canManage: true,
  canManageTask: true,
  canSetState: true,
  canComplete: true,
  canStop: true,
  canCancel: true,
  canReopen: true,
  canArchive: false,
  canUnarchive: false,
};

function taskOf(id: string, overrides: Partial<TaskView> = {}): TaskView {
  return {
    task: id,
    group: "g1",
    root_message: `m-${id}`,
    thread: `m-${id}`,
    title: `Task ${id}`,
    owner: "u1",
    assignee: "b1",
    tags: [],
    needs: [],
    state: "in_progress",
    active_run: null,
    claimed_by: null,
    created: "2026-01-01T00:00:00.000Z",
    changed_seq: "1",
    ...overrides,
  };
}

function renderMenu(options: {
  task: () => TaskView;
  busy?: () => boolean;
  commands: Commands;
  extraItems?: () => JSX.Element;
  onBusyChange?: (busy: boolean) => void;
  onChanged?: (task: TaskView) => void;
  onError?: (message: string, task: TaskView) => void;
}) {
  return render(() => (
    <TaskCardMenu
      open={true}
      task={options.task()}
      title={options.task().title ?? options.task().task}
      permissions={permissions}
      commands={options.commands}
      busy={options.busy?.()}
      onBusyChange={options.onBusyChange}
      onChanged={options.onChanged}
      onError={options.onError}
      onCopyLink={() => {}}
      extraItems={options.extraItems?.()}
      onClose={() => {}}
    />
  ));
}

function menuItem(name: string): HTMLButtonElement {
  return within(document.body).getByRole("menuitem", { name });
}

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
});

describe("TaskCardMenu task identity", () => {
  it("clears an open confirmation when the bound Task changes", async () => {
    const [task, setTask] = createSignal(taskOf("task-a"));
    const commands = { command: vi.fn(async () => ({})) } as unknown as Commands;
    renderMenu({ task, commands });
    const cancel = await waitFor(() => menuItem("Cancel Task"));
    flush(() => fireEvent.click(cancel));
    await waitFor(() => expect(document.querySelector('[role="alertdialog"]')).toBeTruthy());

    flush(() => setTask(taskOf("task-b")));
    await waitFor(() => expect(document.querySelector('[role="alertdialog"]')).toBeNull());
  });

  it("ignores a stale settled write after the bound Task changes and keeps the new Task busy", async () => {
    const [task, setTask] = createSignal(taskOf("task-a"));
    const [busy, setBusy] = createSignal(false);
    let resolveCancelA!: (value: unknown) => void;
    let resolveCompleteB!: (value: unknown) => void;
    const command = vi.fn((name: string, args?: Record<string, unknown>) => {
      if (name === "task_cancel" && args?.task === "task-a") {
        return new Promise((resolve) => {
          resolveCancelA = resolve;
        });
      }
      if (name === "task_complete" && args?.task === "task-b") {
        return new Promise((resolve) => {
          resolveCompleteB = resolve;
        });
      }
      throw new Error(`unexpected command ${name}`);
    });
    const commands = { command } as unknown as Commands;
    const onBusyChange = vi.fn((value: boolean) => setBusy(value));
    const onChanged = vi.fn();
    const onError = vi.fn();
    renderMenu({ task, busy, commands, onBusyChange, onChanged, onError });

    const cancel = await waitFor(() => menuItem("Cancel Task"));
    flush(() => fireEvent.click(cancel));
    const dialog = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="alertdialog"]');
      if (!found) throw new Error("no cancel confirmation");
      return found;
    });
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Cancel Task" })));
    await waitFor(() => expect(command).toHaveBeenCalledWith("task_cancel", { task: "task-a" }));
    expect(busy()).toBe(true);

    // The host switches Tasks and resets its own busy flag.
    flush(() => {
      setTask(taskOf("task-b"));
      setBusy(false);
    });
    await waitFor(() => expect(document.querySelector('[role="alertdialog"]')).toBeNull());
    const complete = await waitFor(() => menuItem("Mark complete"));
    expect(complete.hasAttribute("disabled")).toBe(false);
    flush(() => fireEvent.click(complete));
    await waitFor(() => expect(command).toHaveBeenCalledWith("task_complete", { task: "task-b" }));
    expect(busy()).toBe(true);

    // Task A settles late: it must not notify the host or clear Task B's busy state.
    resolveCancelA({ task: "task-a", state: "canceled" });
    await Promise.resolve();
    await Promise.resolve();
    expect(onChanged).not.toHaveBeenCalled();
    expect(onError).not.toHaveBeenCalled();
    expect(busy()).toBe(true);
    expect(menuItem("Mark complete").hasAttribute("disabled")).toBe(true);

    resolveCompleteB({ task: "task-b", state: "completed" });
    await waitFor(() =>
      expect(onChanged).toHaveBeenCalledWith(expect.objectContaining({ task: "task-b" })),
    );
    await waitFor(() => expect(busy()).toBe(false));
    expect(onChanged).toHaveBeenCalledTimes(1);
    expect(onBusyChange.mock.calls).toEqual([[true], [true], [false]]);
  });

  it("ignores a stale failure after the bound Task changes", async () => {
    const [task, setTask] = createSignal(taskOf("task-a"));
    let rejectCompleteA!: (reason: unknown) => void;
    const command = vi.fn((name: string) => {
      if (name === "task_complete") {
        return new Promise((_, reject) => {
          rejectCompleteA = reject;
        });
      }
      throw new Error(`unexpected command ${name}`);
    });
    const commands = { command } as unknown as Commands;
    const onBusyChange = vi.fn();
    const onChanged = vi.fn();
    const onError = vi.fn();
    renderMenu({ task, busy: () => false, commands, onBusyChange, onChanged, onError });

    const complete = await waitFor(() => menuItem("Mark complete"));
    flush(() => fireEvent.click(complete));
    await waitFor(() => expect(command).toHaveBeenCalledWith("task_complete", { task: "task-a" }));
    flush(() => setTask(taskOf("task-b")));
    await waitFor(() => expect(menuItem("Mark complete").hasAttribute("disabled")).toBe(false));

    rejectCompleteA(new ProtocolError("unavailable", "late failure"));
    await Promise.resolve();
    await Promise.resolve();
    expect(onError).not.toHaveBeenCalled();
    expect(onChanged).not.toHaveBeenCalled();
    expect(onBusyChange).not.toHaveBeenCalledWith(false);
  });

  it("omits the secondary separator for empty conditional extra items", async () => {
    const commands = { command: vi.fn(async () => ({})) } as unknown as Commands;
    renderMenu({
      task: () => taskOf("task-a"),
      commands,
      extraItems: () => (
        <Show when={false}>
          <span>Extra</span>
        </Show>
      ),
    });
    await waitFor(() => expect(menuItem("Mark complete")).toBeTruthy());
    expect(within(document.body).getAllByRole("separator")).toHaveLength(1);
  });

  it("starts a paused Task by setting it Ready", async () => {
    const command = vi.fn(async () => ({}));
    const commands = { command } as unknown as Commands;
    renderMenu({
      task: () => taskOf("task-a", { state: "paused", assignee: null }),
      commands,
    });
    const start = await waitFor(() => menuItem("Start"));
    flush(() => fireEvent.click(start));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("task_set_state", {
        task: "task-a",
        state: "ready",
      }),
    );
  });
});
