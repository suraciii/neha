import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Account, DepartureImpact, SpaceMember } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import MembersSection from "./MembersSection";
import { createMembersSectionState } from "./sectionState";

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };
const owner: SpaceMember = {
  local_user_id: "u1",
  account_id: "a1",
  email: null,
  username: "ada",
  display_name: "Ada",
  role: "owner",
  joined_at: 0,
  is_owner: true,
  is_operator: true,
  has_authenticator: false,
};
const member: SpaceMember = {
  local_user_id: "u2",
  account_id: "a2",
  email: null,
  username: "grace",
  display_name: "Grace",
  role: "member",
  joined_at: 0,
  is_owner: false,
  is_operator: false,
  has_authenticator: true,
};
const impact: DepartureImpact = {
  owned_bots: 1,
  shared_bots: 0,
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
      account={account}
      members={[owner, member]}
      status="ready"
      canManage
      busy={false}
      onRefresh={async () => {}}
      onSetRole={async () => true}
      onTransfer={async () => true}
      onAuthenticatorReset={async () => true}
      onRemoveImpact={async () => impact}
      onRemove={async () => "removed"}
      onLeaveImpact={async () => impact}
      onLeave={async () => "left"}
      onLeaveSpace={() => {}}
      onNote={() => {}}
      {...overrides}
    />
  ));
}

describe("MembersSection", () => {
  it("previews removal before sending the remove request", async () => {
    const onRemoveImpact = vi.fn(async () => impact);
    const onRemove = vi.fn(async () => "removed" as const);
    const view = renderSection({ onRemoveImpact, onRemove });

    flush(() => fireEvent.click(view.getByRole("button", { name: "Remove from Space Grace" })));
    await waitFor(() => expect(view.getByRole("button", { name: "Confirm remove" })).toBeTruthy());
    expect(onRemoveImpact).toHaveBeenCalledWith("u2");
    expect(onRemove).not.toHaveBeenCalled();
    expect(view.getByText(/Cleanup: 1 owned Bots/)).toBeTruthy();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Confirm remove" })));
    await waitFor(() => expect(onRemove).toHaveBeenCalledWith("u2"));
  });

  it("shows Reset Authenticator only to an Operator and never for self", () => {
    const operatorView = renderSection();
    expect(operatorView.getAllByRole("button", { name: "Reset Authenticator" })).toHaveLength(1);
    cleanup();

    const adminView = renderSection({ members: [{ ...owner, is_operator: false }, member] });
    expect(adminView.queryByRole("button", { name: "Reset Authenticator" })).toBeNull();
    cleanup();

    const selfView = renderSection({ members: [{ ...owner, has_authenticator: true }, member] });
    expect(selfView.getAllByRole("button", { name: "Reset Authenticator" })).toHaveLength(1);
  });

  it("keeps role changes on the Owner and hides Invitations-only actions for a Member", () => {
    const view = renderSection({
      account: { ...account, role: "member", is_admin: false },
      canManage: false,
    });
    expect(view.queryByRole("button", { name: "Make Admin" })).toBeNull();
    expect(view.queryByRole("button", { name: "Remove from Space Grace" })).toBeNull();
    expect(view.getByRole("button", { name: "Leave Space" })).toBeTruthy();
  });

  it("carries a cleanup-pending leave to the destination instead of expiring the session", async () => {
    const onLeaveSpace = vi.fn();
    const view = renderSection({
      account: { ...account, role: "member", is_admin: false },
      canManage: false,
      onLeave: async () => "cleanup_pending",
      onLeaveSpace,
    });

    flush(() => fireEvent.click(view.getByRole("button", { name: "Leave Space" })));
    await waitFor(() => expect(view.getByRole("button", { name: "Confirm leave" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("button", { name: "Confirm leave" })));

    await waitFor(() => expect(onLeaveSpace).toHaveBeenCalledWith("cleanup_pending"));
  });

  it("disarms Leave Space on Escape through InlineConfirm", async () => {
    const onLeave = vi.fn(async () => "left" as const);
    const view = renderSection({
      account: { ...account, role: "member", is_admin: false },
      canManage: false,
      onLeave,
    });
    flush(() => fireEvent.click(view.getByRole("button", { name: "Leave Space" })));
    await waitFor(() => expect(view.getByRole("button", { name: "Confirm leave" })).toBeTruthy());
    fireEvent.keyDown(view.getByRole("button", { name: "Cancel" }), { key: "Escape" });
    await waitFor(() => expect(view.queryByRole("button", { name: "Confirm leave" })).toBeNull());
    expect(onLeave).not.toHaveBeenCalled();
  });
});
