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

it("clears cached Board details on reset and drops Boards missing from a readable list", async () => {
  board("board1");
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
  const draft = (id: string) => ({
    board: {
      board: id,
      owner: "u1",
      name: id,
      claimants: [],
      tags: [],
      created: "2026-01-01T00:00:00.000Z",
      standalone: true,
      members: [],
      archived: false,
    },
    tasks: [],
    titles: {},
    files: {},
    threadHints: {},
    replyCounts: {},
  });
  store.detailCache.save("board1", draft("board1"));
  store.detailCache.save("gone", draft("gone"));
  expect(store.detailCache.size()).toBe(2);

  await store.refresh();
  expect(store.detailCache.get("gone")).toBeUndefined();
  expect(store.detailCache.get("board1")).toBeDefined();

  store.reset();
  flush();
  expect(store.detailCache.size()).toBe(0);
  expect(store.detailCache.get("board1")).toBeUndefined();
  dispose();
});

it("notifies onBoardsSynced with readable Board ids only after refresh succeeds", async () => {
  board("board1");
  const synced: (readonly string[])[] = [];
  let dispose!: () => void;
  const store = createRoot((stop) => {
    dispose = stop;
    return createBoardsStore({
      commands: new FakeCommands() as unknown as Commands,
      ready: () => true,
      events: () => 0,
      onBoardsSynced: (ids) => synced.push([...ids]),
    });
  });
  await settle();
  expect(synced).toEqual([["board1"]]);

  space.refuse.board_list = new ProtocolError("unavailable", "unavailable");
  expect(await store.refresh()).toBe(false);
  expect(synced).toEqual([["board1"]]);

  delete space.refuse.board_list;
  board("board2");
  expect(await store.refresh()).toBe(true);
  expect(synced).toEqual([["board1"], ["board2"]]);
  dispose();
});
