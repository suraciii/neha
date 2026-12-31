// BoardSettingsSheet slice test backed by an isolated fake Space.

import { fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { describe, expect, it } from "vitest";
import type { BoardView as Board, Commands, User } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { t } from "@/shared/i18n";
import { createFakeSpace } from "@/test/fakeSpace";
import { drain, stubApi, useView } from "@/test/view";
import BoardSettingsSheet from "./BoardSettingsSheet";

const fake = createFakeSpace();
useView(fake.space);

function boardFixture(overrides: Partial<Board> = {}): Board {
  return {
    board: "board1",
    owner: "u1",
    name: "Launch Board",
    claimants: ["b2"],
    tags: ["launch"],
    created: "2026-01-01T00:00:00.000Z",
    standalone: true,
    members: [
      { member: { kind: "user", id: "u3" }, role: "read" },
      { member: { kind: "bot", id: "b2" }, added_by: "u1", role: "post" },
    ],
    archived: false,
    ...overrides,
  };
}

describe("BoardSettingsSheet slice", () => {
  it("edits members and Grants against the fake Space and reports refusals", async () => {
    stubApi({ space: fake.space });
    fake.space.extraBots = [fake.space.otherBot];
    fake.space.boards = [boardFixture()];
    const commands = fake.createCommands() as unknown as Commands;
    const [board, setBoard] = createSignal<Board>(fake.space.boards[0]!);

    render(() => (
      <BoardSettingsSheet
        board={board}
        account={fake.space.account}
        users={fake.space.users as unknown as User[]}
        bots={[fake.space.bot, ...fake.space.extraBots]}
        computers={fake.space.computers}
        commands={commands}
        initialTab="share"
        onRefresh={async () => {
          const latest = await commands.command("board_show", { board: "board1" });
          setBoard(latest);
        }}
        onClose={() => {}}
      />
    ));

    const dialog = await waitFor(() => within(document.body).getByRole("dialog"));

    // Adding Grace grants Post; the sheet re-reads the Board and shows her row.
    const userSelect = within(dialog).getByRole<HTMLSelectElement>("combobox", {
      name: t("boards.grants.addUser"),
    });
    flush(() => fireEvent.change(userSelect, { target: { value: "u2" } }));
    flush(() =>
      fireEvent.click(within(dialog).getByRole("button", { name: t("boards.grants.addUser") })),
    );
    await waitFor(() =>
      expect(fake.space.boardGrants).toContainEqual({
        board: "board1",
        principal: { kind: "user", id: "u2" },
        role: "post",
      }),
    );

    const setRole = async (name: string, role: "read" | "post" | "manage"): Promise<void> => {
      const trigger = await waitFor(() =>
        within(dialog).getByRole<HTMLButtonElement>("button", {
          name: t("boards.grants.roleFor", { name }),
        }),
      );
      await waitFor(() => expect(trigger.disabled).toBe(false));
      flush(() => fireEvent.click(trigger));
      const roleLabel =
        role === "manage"
          ? t("group.role.manage")
          : role === "read"
            ? t("group.role.read")
            : t("group.role.post");
      const item = await waitFor(() =>
        within(document.body).getByRole("menuitemradio", {
          name: new RegExp(`^${roleLabel}`),
        }),
      );
      flush(() => fireEvent.click(item));
    };

    // Changing Grace's role writes an immediate Grant update.
    await drain();
    await setRole("Grace", "manage");
    await waitFor(() =>
      expect(fake.space.boardGrants.at(-1)).toEqual({
        board: "board1",
        principal: { kind: "user", id: "u2" },
        role: "manage",
      }),
    );

    // Everyone may read.
    const everyoneSelect = await waitFor(() =>
      within(dialog).getByRole<HTMLSelectElement>("combobox", {
        name: t("boards.grants.roleFor", { name: t("boards.grants.everyone") }),
      }),
    );
    await drain();
    flush(() => fireEvent.change(everyoneSelect, { target: { value: "read" } }));
    await waitFor(() =>
      expect(fake.space.boardGrants.at(-1)).toEqual({
        board: "board1",
        principal: { kind: "everyone" },
        role: "read",
      }),
    );

    // The Bot Grant is revoked from its own row with inline confirmation.
    const revokeQuill = await waitFor(() => {
      const found = within(dialog).getByRole<HTMLButtonElement>("button", {
        name: /Remove.*Quill/i,
      });
      expect(found.disabled).toBe(false);
      return found;
    });
    flush(() => fireEvent.click(revokeQuill));
    const confirm = await waitFor(() => {
      const fieldset = dialog.querySelector("fieldset");
      if (!fieldset) throw new Error("no revoke confirmation");
      return fieldset;
    });
    flush(() => fireEvent.click(within(confirm).getByRole("button", { name: "Remove" })));
    await waitFor(() =>
      expect(fake.space.boardGrantRevokes).toContainEqual({
        board: "board1",
        principal: { kind: "bot", id: "b2" },
      }),
    );

    // A refused Grant stays on screen with actionable words.
    fake.space.refuse.board_grant_set = new ProtocolError(
      "forbidden",
      "only a Board manager may change the Board",
    );
    await drain();
    await setRole("Grace", "read");
    await waitFor(() =>
      expect(within(dialog).getByRole("alert").textContent).toContain(
        "You do not have permission to change this Board.",
      ),
    );
  });
});
