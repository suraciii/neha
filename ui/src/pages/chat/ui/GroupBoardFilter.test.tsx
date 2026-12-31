import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Bot, TaskView } from "@/shared/api";
import { noTaskFilter, type TaskFilter } from "@/shared/lib/domain";
import GroupBoardFilter from "./GroupBoardFilter";

const bot = {
  id: "b1",
  name: "Scout",
  owner: "u1",
  computer: "c1",
  chat: "h1",
  access: { kind: "owner_only" },
  tools: [],
  status: "idle",
  created: "2026-01-01T00:00:00.000Z",
} as unknown as Bot;

function task(id: string, overrides: Partial<TaskView> = {}): TaskView {
  return {
    task: id,
    group: "g1",
    root_message: `m-${id}`,
    thread: `m-${id}`,
    owner: "u1",
    assignee: null,
    tags: [],
    needs: [],
    state: "ready",
    active_run: null,
    claimed_by: null,
    created: "2026-01-01T00:00:00.000Z",
    changed_seq: id,
    ...overrides,
  };
}

afterEach(() => {
  cleanup();
});

describe("GroupBoardFilter", () => {
  it("keeps a draft choice until Apply and binds the assignee label to its select", async () => {
    const onApply = vi.fn();
    const onClose = vi.fn();
    render(() => (
      <GroupBoardFilter
        filter={noTaskFilter()}
        tasks={[task("t1", { tags: ["design"], assignee: "b1" })]}
        bots={[bot]}
        onApply={onApply}
        onClose={onClose}
      />
    ));
    const screen = within(document.body);
    const sheet = await waitFor(() => screen.getByRole("dialog"));
    expect(screen.queryByRole("button", { name: "Clear filters" })).toBeNull();
    const select = screen.getByLabelText("Assigned to") as HTMLSelectElement;
    flush(() => fireEvent.change(select, { target: { value: "b1" } }));
    flush(() => fireEvent.click(screen.getByRole("button", { name: "design" })));
    expect(onApply).not.toHaveBeenCalled();
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Apply filters" })));
    expect(onApply).toHaveBeenCalledWith({ tags: ["design"], assignee: "b1" });
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(sheet).toBeTruthy();
  });

  it("clears an active filter in one step and leaves state untouched when closed", async () => {
    const onApply = vi.fn();
    const onClose = vi.fn();
    const active: TaskFilter = { tags: ["design"], assignee: "" };
    render(() => (
      <GroupBoardFilter
        filter={active}
        tasks={[task("t1", { tags: ["design"] })]}
        bots={[bot]}
        onApply={onApply}
        onClose={onClose}
      />
    ));
    const screen = within(document.body);
    await waitFor(() => expect(screen.getByRole("dialog")).toBeTruthy());
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Clear filters" })));
    expect(onApply).toHaveBeenCalledWith(noTaskFilter());
    expect(onClose).toHaveBeenCalledTimes(1);

    onApply.mockClear();
    onClose.mockClear();
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Close" })));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(onApply).not.toHaveBeenCalled();
  });

  it("shows the Not running chip on demand, retains it while open at count 0, and resets on clear", async () => {
    const onApply = vi.fn();
    const onClose = vi.fn();
    render(() => (
      <GroupBoardFilter
        filter={noTaskFilter()}
        tasks={[task("t1", { state: "in_progress" })]}
        bots={[bot]}
        notRunningCount={2}
        onApply={onApply}
        onClose={onClose}
      />
    ));
    const screen = within(document.body);
    await waitFor(() => expect(screen.getByRole("dialog")).toBeTruthy());
    const chip = screen.getByRole("button", { name: "Not running · 2" });
    flush(() => fireEvent.click(chip));
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Apply filters" })));
    expect(onApply).toHaveBeenCalledWith({ tags: [], assignee: null, notRunning: true });

    cleanup();
    onApply.mockClear();
    render(() => (
      <GroupBoardFilter
        filter={{ tags: [], assignee: null, notRunning: true }}
        tasks={[task("t1", { state: "in_progress" })]}
        bots={[bot]}
        notRunningCount={0}
        onApply={onApply}
        onClose={onClose}
      />
    ));
    await waitFor(() => expect(screen.getByRole("dialog")).toBeTruthy());
    const retained = screen.getByRole("button", { name: "Not running" });
    retained.focus();
    flush(() => fireEvent.click(retained));
    // Chip stays mounted for the open sheet so keyboard focus does not drop.
    expect(screen.getByRole("button", { name: "Not running" })).toBe(retained);
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Apply filters" })));
    expect(onApply).toHaveBeenCalledWith({ tags: [], assignee: null });
  });
});
