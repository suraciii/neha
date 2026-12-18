import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it } from "vitest";
import type { Account, Group } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { GroupRow } from "./Groups";

const account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } as Account;

const group: Group = {
  id: "g1",
  owner: "u1",
  name: "Launch",
  created: "2026-01-01T00:00:00.000Z",
  members: [{ member: { kind: "user", id: "u1" }, role: "manage" }],
  everyone: "read",
  status: "idle",
  active_runs: [],
} as Group;

function renderRow(soloLocal?: boolean) {
  return render(() => (
    <GroupRow
      group={group}
      account={account}
      soloLocal={soloLocal}
      bots={[]}
      users={[]}
      active={false}
      status="idle"
      unread={false}
      waitingOn={undefined}
      onOpen={() => undefined}
    />
  ));
}

afterEach(() => {
  cleanup();
  setLocale("en-US");
});

describe("GroupRow", () => {
  it("hides the Public badge in a personal Local Deployment", () => {
    const solo = renderRow(true);
    expect(solo.container.textContent).not.toContain(t("group.public"));
    solo.unmount();

    // A shared Space, and a Local Space with another member, keep the badge.
    const shared = renderRow();
    expect(shared.container.textContent).toContain(t("group.public"));
    shared.unmount();
  });
});
