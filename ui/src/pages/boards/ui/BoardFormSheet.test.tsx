// The create Board form grants and claims Bots by ID. Two Bots named alike
// must read apart before the write names one, or the User cannot tell which
// joins the Board.
import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, Bot, Commands } from "@/shared/api";
import { botUsageOf } from "@/test/fakeSpace";
import BoardFormSheet from "./BoardFormSheet";

const account: Account = { id: "u1", display_name: "Ada", is_admin: false, role: "owner" };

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

describe("BoardFormSheet", () => {
  it("claims the Bot whose ID the User chose, not one sharing its name", async () => {
    const command = vi.fn(async () => ({ board: "board1" }));
    const onCreated = vi.fn();
    render(() => (
      <BoardFormSheet
        account={account}
        bots={[botOf("bot-1", "Scout"), botOf("bot-2", "Scout")]}
        users={[]}
        commands={{ command } as unknown as Commands}
        onClose={() => {}}
        onCreated={onCreated}
      />
    ));

    const labelsOf = (prefix: string) =>
      [...document.querySelectorAll<HTMLInputElement>(`input[name^="${prefix}"]`)].map(
        (input) => input.closest("label")?.textContent?.trim() ?? "",
      );
    for (const prefix of ["board_bot_", "board_claimant_"]) {
      const labels = labelsOf(prefix);
      expect(labels).toHaveLength(2);
      expect(labels.every((label) => label.includes("Scout"))).toBe(true);
      // Two options reading "Scout" would leave the choice to record order.
      expect(new Set(labels).size).toBe(2);
    }

    const name = document.querySelector<HTMLInputElement>('input[name="board_name"]');
    const claimant = document.querySelector<HTMLInputElement>('input[name="board_claimant_bot-2"]');
    if (!name || !claimant) throw new Error("no Board form fields");
    flush(() => fireEvent.input(name, { target: { value: "Launch" } }));
    flush(() => fireEvent.click(claimant));
    const form = document.querySelector("form");
    if (!form) throw new Error("no Board form");
    fireEvent.submit(form);

    await waitFor(() =>
      expect(command).toHaveBeenCalledWith(
        "board_create",
        expect.objectContaining({ bots: ["bot-2"], claimants: ["bot-2"] }),
      ),
    );
    expect(onCreated).toHaveBeenCalledWith("board1");
  });

  it("sends the trimmed one-line description with the new Board", async () => {
    const command = vi.fn(async () => ({ board: "board1" }));
    render(() => (
      <BoardFormSheet
        account={account}
        bots={[]}
        users={[]}
        commands={{ command } as unknown as Commands}
        onClose={() => {}}
        onCreated={() => {}}
      />
    ));

    const name = document.querySelector<HTMLInputElement>('input[name="board_name"]');
    const description = document.querySelector<HTMLInputElement>('input[name="board_description"]');
    if (!name || !description) throw new Error("no Board description field");
    flush(() => fireEvent.input(name, { target: { value: "Launch" } }));
    flush(() => fireEvent.input(description, { target: { value: " Ships launch work. " } }));
    const form = document.querySelector("form");
    if (!form) throw new Error("no Board form");
    fireEvent.submit(form);

    await waitFor(() =>
      expect(command).toHaveBeenCalledWith(
        "board_create",
        expect.objectContaining({ name: "Launch", description: "Ships launch work." }),
      ),
    );
  });
});
