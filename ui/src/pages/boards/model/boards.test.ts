// The Board list store outlives a signed-in account. Leaving the workspace
// must forget its rows before the next account can read them.
import { createRoot, flush } from "solid-js";
import { afterEach, expect, it } from "vitest";
import type { Commands } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { FakeCommands, space } from "@/test/fakeSpace";
import { createBoardsStore } from "./boards";

afterEach(() => {
  space.reset();
});

function board(id = "board1"): void {
  space.boards = [
    {
      board: id,
      owner: "u1",
      name: "Launch Board",
      claimants: [],
      tags: ["launch"],
      created: "2026-01-01T00:00:00.000Z",
      standalone: true,
      members: [],
      archived: false,
    },
  ];
}

async function settle(): Promise<void> {
  for (let step = 0; step < 6; step += 1) await Promise.resolve();
}

it("forgets the previous account's Boards when the session resets", async () => {
  board();
  let dispose!: () => void;
  const store = createRoot((stop) => {
    dispose = stop;
    return createBoardsStore({
      commands: new FakeCommands() as unknown as Commands,
      ready: () => true,
      events: () => 0,
    });
  });
  await settle();
  expect(store.active().map((known) => known.name)).toEqual(["Launch Board"]);

  store.reset();
  flush();
  expect(store.active()).toEqual([]);
  expect(store.archived()).toEqual([]);
  expect(store.status()).toBe("loading");
  expect(store.error()).toBeNull();

  // A failed first read for the next account keeps the store empty instead of
  // resurrecting the rows the previous account could read.
  space.refuse.board_list = new ProtocolError("unavailable", "unavailable");
  store.refresh();
  await settle();
  flush();
  expect(store.active()).toEqual([]);
  dispose();
});
