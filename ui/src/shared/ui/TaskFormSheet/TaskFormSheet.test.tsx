// The one Task form assigns a Bot by ID. Two Bots named alike must still read
// apart before the write names one, or the User cannot choose which comes.
import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, Bot, Commands, Group } from "@/shared/api";
import { botUsageOf } from "@/test/fakeSpace";
import TaskFormSheet from "./TaskFormSheet";

const account: Account = { id: "u1", display_name: "Ada", is_admin: false, role: "owner" };

const group: Group = {
  id: "g1",
  owner: "u1",
  name: "Design",
  created: "2026-01-01T00:00:00.000Z",
  members: [
    { member: { kind: "user", id: "u1" }, role: "manage" },
    { member: { kind: "bot", id: "bot-1" }, role: "post" },
    { member: { kind: "bot", id: "bot-2" }, role: "post" },
  ],
  status: "idle",
  active_runs: [],
} as Group;

function botOf(id: string, name: string): Bot {
  return {
    id,
    owner: "u1",
    name,
    computer: "p1",
    chat: `h-${id}`,
    created: "2026-01-01T00:00:00.000Z",
    access: { kind: "owner_only" },
    computer_access: {},
    manage_bots: false,
    full_access: false,
    grants: [],
    read_grants: [],
    thinking: null,
    model: null,
    response_mode: "mentions",
    usage: botUsageOf(),
    skills: [],
    mcps: [],
  };
}

afterEach(() => {
  document.body.replaceChildren();
});

describe("TaskFormSheet", () => {
  it("assigns the Bot whose ID the User chose, not one sharing its name", async () => {
    const command = vi.fn(async () => ({ task: "t1", message: "m1" }));
    const onSaved = vi.fn();
    render(() => (
      <TaskFormSheet
        mode="create"
        group={group}
        account={account}
        tasks={[]}
        bots={[botOf("bot-1", "Scout"), botOf("bot-2", "Scout")]}
        commands={{ command } as unknown as Commands}
        onClose={() => {}}
        onSaved={onSaved}
      />
    ));

    const assignee = document.querySelector<HTMLSelectElement>('select[name="task_assignee"]');
    if (!assignee) throw new Error("no assignee picker");
    const labels = [...assignee.options]
      .filter((option) => option.value !== "")
      .map((option) => option.textContent?.trim() ?? "");
    expect(labels).toHaveLength(2);
    expect(labels.every((label) => label.includes("Scout"))).toBe(true);
    // Two options reading "Scout" would leave the choice to record order.
    expect(new Set(labels).size).toBe(2);

    const text = document.querySelector<HTMLTextAreaElement>('textarea[name="task_text"]');
    if (!text) throw new Error("no Task name field");
    flush(() => fireEvent.input(text, { target: { value: "Plan launch" } }));
    flush(() => fireEvent.change(assignee, { target: { value: "bot-2" } }));
    const form = document.querySelector("form");
    if (!form) throw new Error("no Task form");
    fireEvent.submit(form);

    await waitFor(() =>
      expect(command).toHaveBeenCalledWith(
        "task_create",
        expect.objectContaining({ assignee: "bot-2" }),
      ),
    );
    expect(onSaved).toHaveBeenCalled();
  });

  it("offers the standard quiet Button when promotion has no writable Board", () => {
    const onClose = vi.fn();
    const onCreateBoard = vi.fn();
    render(() => (
      <TaskFormSheet
        mode="promote"
        group={group}
        boards={[]}
        onCreateBoard={onCreateBoard}
        onClose={onClose}
        tasks={[]}
        bots={[]}
        commands={{ command: vi.fn() } as unknown as Commands}
        onSaved={() => {}}
      />
    ));

    const action = [...document.querySelectorAll<HTMLButtonElement>("button")].find(
      (candidate) => candidate.textContent?.trim() === "New Board",
    );
    if (!action) throw new Error("no New Board button");
    // The old `btn--secondary` was never defined; the shared Button supplies
    // the quiet variant instead.
    expect(action.classList.contains("btn")).toBe(true);
    expect(action.classList.contains("btn--quiet")).toBe(true);
    expect(action.getAttribute("type")).toBe("button");
    fireEvent.click(action);
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(onCreateBoard).toHaveBeenCalledTimes(1);
  });
});
