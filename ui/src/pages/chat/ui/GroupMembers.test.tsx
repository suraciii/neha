// The Group members sheet takes the keyboard when it opens, holds a stray
// focus, and gives the keyboard back to the control that opened it.
import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, Bot, Group, User } from "@/shared/api";
import { closeShortcutLayer } from "@/shared/lib/shortcuts";
import GroupMembers from "./GroupMembers";

const account: Account = { id: "u1", display_name: "Ada", is_admin: false, role: "owner" };

const group: Group = {
  id: "g1",
  owner: "u1",
  name: "Design",
  created: "2026-01-01T00:00:00.000Z",
  members: [{ member: { kind: "user", id: "u1" }, role: "manage" }],
  status: "idle",
  active_runs: [],
} as Group;

const users: User[] = [{ id: "u1", display_name: "Ada" } as User];
const bots: Bot[] = [];

afterEach(() => {
  document.body.replaceChildren();
});

describe("GroupMembers", () => {
  it("focuses inside the sheet, holds a stray focus, and restores the opener", async () => {
    const opener = document.createElement("button");
    opener.textContent = "Members";
    document.body.append(opener);
    opener.focus();
    const onClose = vi.fn();
    const view = render(() => (
      <GroupMembers
        account={account}
        group={group}
        users={users}
        bots={bots}
        onChange={async () => null}
        onChangeGrant={async () => null}
        onChangeSubscription={async () => null}
        onOpenThreads={() => undefined}
        onClose={onClose}
      />
    ));
    const sheet = document.querySelector<HTMLElement>(".group-sheet");
    if (!sheet) throw new Error("no members sheet");
    await waitFor(() => expect(sheet.contains(document.activeElement)).toBe(true));

    const outside = document.createElement("button");
    document.body.append(outside);
    outside.focus();
    await waitFor(() => expect(sheet.contains(document.activeElement)).toBe(true));

    fireEvent.keyDown(document, { key: "Escape" });
    flush();
    closeShortcutLayer();
    expect(onClose).toHaveBeenCalled();
    view.unmount();
    expect(document.activeElement).toBe(opener);
  });
});
