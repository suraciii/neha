import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it } from "vitest";
import type { Account, Group, Preview } from "@/shared/api";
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

function renderRow(soloLocal?: boolean, preview?: Preview) {
  return render(() => (
    <GroupRow
      group={group}
      account={account}
      soloLocal={soloLocal}
      preview={preview}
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

  it("localizes an anchored failure preview in Chinese without rewriting prose", () => {
    setLocale("zh-CN");
    const failed = renderRow(undefined, {
      text: "I could not answer: the Provider cut the reply at its output limit",
      file: false,
    });
    expect(failed.container.querySelector(".roster__preview")?.textContent).toBe(
      t("chat.failure.truncated"),
    );
    failed.unmount();

    const quoted = renderRow(undefined, {
      text: 'It quoted "has no configured price" in passing.',
      file: false,
    });
    expect(quoted.container.querySelector(".roster__preview")?.textContent).toBe(
      'It quoted "has no configured price" in passing.',
    );
  });
});
