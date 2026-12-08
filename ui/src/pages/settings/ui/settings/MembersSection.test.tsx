import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Account, User } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import type { DepartureImpact, DirectoryMember } from "../../model/store";
import MembersSection from "./MembersSection";
import { createMembersSectionState } from "./sectionState";

const owner: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };
const admin: Account = { id: "u3", display_name: "Linus", is_admin: true, role: "admin" };
const grace: User = {
  id: "u2",
  display_name: "Grace",
  role: "member",
  authenticator: true,
};
const hostedGrace: DirectoryMember = {
  local_user_id: "u2",
  display_name: "Grace",
  email: "grace@example.test",
  username: null,
  role: "member",
  is_owner: false,
  is_operator: false,
  has_authenticator: true,
};
const hostedOwner: DirectoryMember = {
  local_user_id: "u1",
  display_name: "Ada",
  email: "ada@example.test",
  username: null,
  role: "owner",
  is_owner: true,
  is_operator: true,
  has_authenticator: true,
};
const hostedAdmin: DirectoryMember = {
  local_user_id: "u3",
  display_name: "Linus",
  email: "linus@example.test",
  username: null,
  role: "admin",
  is_owner: false,
  is_operator: false,
  has_authenticator: false,
};
const impact: DepartureImpact = {
  owned_bots: 2,
  shared_bots: 1,
  affected_other_standing_work: 0,
  shared_pages_to_archive: 0,
  private_pages_deleted: 0,
  groups_needing_successor: 0,
};

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

function renderSection(overrides: Partial<Parameters<typeof MembersSection>[0]> = {}) {
  return render(() => (
    <MembersSection
      shown
      state={createMembersSectionState()}
      account={owner}
      users={[]}
      directoryMembers={[]}
      managePending={false}
      status="ready"
      hosted={false}
      canManage
      busy={false}
      onRefresh={async () => {}}
      onSetRole={async () => true}
      onTransfer={async () => true}
      onAuthenticatorReset={async () => true}
      onMemberRemoveImpact={async () => null}
      onMemberRemove={async () => true}
      onNote={() => {}}
      {...overrides}
    />
  ));
}

function textAfter(container: HTMLElement, first: Element, selector: string): boolean {
  const nodes = Array.from(container.querySelectorAll(selector));
  return nodes.some(
    (node) => first.compareDocumentPosition(node) & Node.DOCUMENT_POSITION_FOLLOWING,
  );
}

describe("MembersSection roles and Authenticator", () => {
  it("shows every Member's Authenticator state, resets another Admin's, and keeps Transfer at the foot", () => {
    const view = renderSection({ users: [grace, { ...grace, id: "u4", display_name: "Ken" }] });

    expect(view.container.textContent).toContain("Authenticator · On");
    expect(view.getAllByRole("button", { name: "Make Admin" })).toHaveLength(2);
    expect(view.getAllByRole("button", { name: "Reset Authenticator" })).toHaveLength(2);
    expect(view.queryByRole("button", { name: "Remove" })).toBeNull();
    // The transfer control follows the member list, not each row.
    expect(view.queryAllByRole("button", { name: "Transfer Space" })).toHaveLength(1);
    const list = view.container.querySelector(".rows");
    if (!list) throw new Error("no member rows");
    expect(textAfter(view.container, list, ".panel__foot button, .panel__foot select")).toBe(true);
  });

  it("lets a Hosted Owner remove a Member after the directory names the impact", async () => {
    const onMemberRemoveImpact = vi.fn(async () => impact);
    const onMemberRemove = vi.fn(async () => true);
    const view = renderSection({
      hosted: true,
      users: [grace],
      directoryMembers: [hostedOwner, hostedGrace],
      onMemberRemoveImpact,
      onMemberRemove,
    });

    const remove = view.getByRole("button", { name: "Remove Grace" });
    fireEvent.click(remove);
    await waitFor(() => expect(onMemberRemoveImpact).toHaveBeenCalledWith("u2"));
    await waitFor(() => expect(view.getByText("Owned Bots: 2")).toBeTruthy());
    expect(onMemberRemove).not.toHaveBeenCalled();

    fireEvent.click(view.getByRole("button", { name: "Confirm remove" }));
    await waitFor(() => expect(onMemberRemove).toHaveBeenCalledWith("u2"));
  });

  it("announces a removal whose Space cleanup continues in the background", async () => {
    const onNote = vi.fn();
    const onMemberRemove = vi.fn(async () => true);
    const view = renderSection({
      hosted: true,
      users: [grace],
      directoryMembers: [hostedOwner, hostedGrace],
      managePending: true,
      onMemberRemove,
      onNote,
    });

    fireEvent.click(view.getByRole("button", { name: "Remove Grace" }));
    await waitFor(() =>
      expect(view.container.textContent).toContain("This ends their access at once."),
    );
    fireEvent.click(view.getByRole("button", { name: "Confirm remove" }));
    await waitFor(() => expect(onMemberRemove).toHaveBeenCalledWith("u2"));
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.members.remove.pending"));
  });

  it("shows reset only to an Operator, for another Account with an Authenticator", () => {
    const operator = renderSection({
      hosted: true,
      directoryMembers: [hostedOwner, hostedGrace],
    });
    expect(operator.getByRole("button", { name: "Reset Authenticator" })).toBeTruthy();
    expect(operator.container.textContent).toContain("Authenticator · On");
    cleanup();

    const plainOwner = renderSection({
      hosted: true,
      directoryMembers: [
        { ...hostedOwner, is_operator: false },
        { ...hostedGrace, has_authenticator: true },
      ],
    });
    expect(plainOwner.queryByRole("button", { name: "Reset Authenticator" })).toBeNull();
  });

  it("lets a Hosted Admin remove only a Member", () => {
    const view = renderSection({
      account: admin,
      hosted: true,
      canManage: true,
      directoryMembers: [hostedOwner, hostedAdmin, hostedGrace],
    });

    expect(view.getByRole("button", { name: "Remove Grace" })).toBeTruthy();
    expect(view.queryByRole("button", { name: "Remove Linus" })).toBeNull();
    expect(view.queryByRole("button", { name: "Make Member" })).toBeNull();
    expect(view.queryByRole("button", { name: "Transfer Space" })).toBeNull();
  });
});

describe("MembersSection read states", () => {
  it("distinguishes loading from ready-empty", () => {
    const loading = renderSection({ status: "loading" });
    expect(loading.getByText("Loading…")).toBeTruthy();
    expect(loading.queryByText("No members yet.")).toBeNull();
    cleanup();

    const ready = renderSection({ status: "ready" });
    expect(ready.getByText("No members yet.")).toBeTruthy();
    expect(ready.queryByText("Loading…")).toBeNull();
  });

  it("keeps known members on a failed read and offers Retry", async () => {
    const onRefresh = vi.fn(async () => {});
    const view = renderSection({ users: [grace], status: "error", onRefresh });

    expect(view.getAllByText("Grace").length).toBeGreaterThan(0);
    expect(view.getByText("This could not be read.")).toBeTruthy();
    fireEvent.click(view.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(onRefresh).toHaveBeenCalledOnce());
  });
});
