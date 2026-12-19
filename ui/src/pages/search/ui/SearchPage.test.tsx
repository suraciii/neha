import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { Account, BoardView, Bot, Commands, Group } from "@/shared/api";
import { forgetShortcutLayers } from "@/shared/lib/interaction";
import SearchPage from "./SearchPage";

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };
const sage = { id: "b2", name: "Sage", owner: "u1", primary: false } as Bot;

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
  vi.restoreAllMocks();
});

describe("the recent visits", () => {
  it("drops a recent Bot as soon as it leaves the readable list", async () => {
    const [open, setOpen] = createSignal(true);
    const [bots, setBots] = createSignal<Bot[]>([sage]);
    const [groups] = createSignal<Group[]>([]);
    const [boards] = createSignal<BoardView[]>([]);
    const commands = {
      command: vi.fn(async () => ({
        groups: [{ kind: "bot", more: false, results: [{ id: sage.id, title: "Sage" }] }],
      })),
    } as unknown as Commands;

    render(() => (
      <SearchPage
        commands={commands}
        account={() => account}
        bots={bots}
        groups={groups}
        boards={boards}
        users={() => []}
        open={open}
        onOpen={() => true}
        onClose={() => setOpen(false)}
      />
    ));
    const field = document.querySelector<HTMLInputElement>(".search-input__field");
    if (!field) throw new Error("no search field");
    flush(() => fireEvent.input(field, { target: { value: "sage" } }));
    await waitFor(() => expect(document.querySelectorAll(".search__row")).toHaveLength(1));
    flush(() => fireEvent.click(document.querySelector<HTMLButtonElement>(".search__row")!));
    await waitFor(() => expect(document.querySelector(".search")).toBeNull());

    // Reopening offers the Bot just opened, re-resolved from the readable list.
    flush(() => setOpen(true));
    await waitFor(() => expect(document.querySelector(".search__recent")).toBeTruthy());
    expect(document.querySelector(".search__recent")?.textContent).toContain("Sage");

    // The moment the Bot is no longer readable, its title leaves the surface.
    flush(() => setBots([]));
    await waitFor(() => expect(document.querySelector(".search__recent")).toBeNull());
  });
});
