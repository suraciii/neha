import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  DepartureImpact,
  DeploymentConfig,
  SpaceInvitation,
  SpaceMember,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import MembersSection from "./MembersSection";
import { createInvitationsSectionState, createMembersSectionState } from "./sectionState";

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
const adminMember: SpaceMember = {
  ...member,
  local_user_id: "u3",
  account_id: "a3",
  username: "linus",
  display_name: "Linus",
  role: "admin",
  has_authenticator: false,
};
const impact: DepartureImpact = {
  owned_bots: 1,
  shared_bots: 0,
  affected_other_standing_work: 0,
  shared_pages_to_archive: 0,
  private_pages_deleted: 0,
  groups_needing_successor: 0,
};

type TestDeployment = DeploymentConfig & { direct_invitations?: boolean };

const localDeployment: TestDeployment = {
  initialized: true,
  ux_mode: "single",
  address_mode: "single_origin",
  deployment_mode: "local",
  require_email: false,
  email_delivery: false,
  email_otp_enabled: false,
  registration_mode: "invite_only",
  default_space_quota: 0,
  passkey_enabled: false,
  default_space_id: "s1",
  root_origin: window.location.origin,
  domain: "neha.test",
  password_login: true,
  external_providers: [],
  account: null,
  direct_invitations: false,
};

const directInvitation: SpaceInvitation = {
  id: "d1",
  label: "",
  created_at: 1_700_000_000_000_000,
  expires_at: 1_700_086_400_000_000,
  status: "pending",
  max_uses: 1,
  use_count: 0,
  kind: "direct",
  recipient: "grace",
};

const linkInvitation: SpaceInvitation = {
  id: "l1",
  label: "Grace",
  created_at: 1_700_000_000_000_000,
  expires_at: 1_700_086_400_000_000,
  status: "pending",
  max_uses: 1,
  use_count: 0,
  kind: "link",
  recipient: null,
};

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

function defaults(overrides: Partial<Parameters<typeof MembersSection>[0]> = {}) {
  return {
    shown: true,
    state: createMembersSectionState(),
    account,
    members: [owner, member],
    status: "ready" as const,
    canManage: true,
    busy: false,
    onRefresh: async () => {},
    onSetRole: async () => true,
    onTransfer: async () => true,
    onRemoveImpact: async () => impact,
    onRemove: async () => "removed" as const,
    onLeaveImpact: async () => impact,
    onLeave: async () => "left" as const,
    onLeaveSpace: () => {},
    onNote: () => {},
    ...overrides,
  };
}

function renderSection(overrides: Partial<Parameters<typeof MembersSection>[0]> = {}) {
  const props = defaults(overrides);
  // Portalled menus land on the body, beside the render container.
  return render(() => <MembersSection {...props} />, { baseElement: document.body });
}

async function openManage(view: ReturnType<typeof renderSection>, name: string): Promise<void> {
  flush(() => fireEvent.click(view.getByRole("button", { name: `Manage ${name}` })));
  // The overflow menu is portalled to the body, outside the render container.
  await waitFor(() => expect(screen.getByRole("menu")).toBeTruthy());
}

describe("MembersSection", () => {
  it("cancels an ownership transfer if the chosen person leaves the roster", () => {
    const [members, setMembers] = createSignal([owner, member, adminMember]);
    const onTransfer = vi.fn(async () => true);
    const props = defaults({ onTransfer });
    const view = render(() => <MembersSection {...props} members={members()} />);
    flush(() => fireEvent.click(view.getByText("Transfer ownership")));
    const recipient = view.getByRole("combobox", { name: "New Space Owner" }) as HTMLSelectElement;
    flush(() => fireEvent.change(recipient, { target: { value: adminMember.local_user_id } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Transfer Space" })));
    expect(view.getByRole("button", { name: "Transfer to Linus?" })).toBeTruthy();
    flush(() => setMembers([owner, member]));
    expect(view.getByText("2 people")).toBeTruthy();
    expect(recipient.disabled).toBe(false);
    expect(view.getByRole("button", { name: "Transfer Space" })).toBeTruthy();
    expect(onTransfer).not.toHaveBeenCalled();
  });

  it("previews removal from the row menu before sending the remove request", async () => {
    const onRemoveImpact = vi.fn(async () => impact);
    const onRemove = vi.fn(async () => "removed" as const);
    const view = renderSection({ onRemoveImpact, onRemove });

    await openManage(view, "Grace");
    flush(() => fireEvent.click(screen.getByRole("menuitem", { name: "Remove from Space Grace" })));
    await waitFor(() => expect(view.getByRole("button", { name: "Confirm remove" })).toBeTruthy());
    expect(onRemoveImpact).toHaveBeenCalledWith("u2");
    expect(onRemove).not.toHaveBeenCalled();
    expect(view.getByText(/Cleanup: 1 owned Bots/)).toBeTruthy();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Confirm remove" })));
    await waitFor(() => expect(onRemove).toHaveBeenCalledWith("u2"));
  });

  it("confirms a promotion before granting Admin abilities", async () => {
    const onSetRole = vi.fn(async () => true);
    const view = renderSection({ onSetRole });

    await openManage(view, "Grace");
    flush(() => fireEvent.click(screen.getByRole("menuitem", { name: "Make Admin Grace" })));
    await waitFor(() => expect(view.getByRole("button", { name: "Confirm change" })).toBeTruthy());
    expect(onSetRole).not.toHaveBeenCalled();
    expect(view.getByText(/will be able to manage member invitations/)).toBeTruthy();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Confirm change" })));
    await waitFor(() => expect(onSetRole).toHaveBeenCalledWith("u2", "admin"));
  });

  it("confirms a demotion before taking Admin abilities away", async () => {
    const onSetRole = vi.fn(async () => true);
    const view = renderSection({ members: [owner, adminMember], onSetRole });

    await openManage(view, "Linus");
    flush(() => fireEvent.click(screen.getByRole("menuitem", { name: "Make Member Linus" })));
    await waitFor(() => expect(view.getByRole("button", { name: "Confirm change" })).toBeTruthy());
    expect(view.getByText(/will lose Space Admin permissions/)).toBeTruthy();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Confirm change" })));
    await waitFor(() => expect(onSetRole).toHaveBeenCalledWith("u3", "member"));
  });

  it("closes a stale role confirmation when the Member changed underneath it", async () => {
    const [members, setMembers] = createSignal<SpaceMember[]>([owner, member]);
    const onSetRole = vi.fn(async () => true);
    const view = render(() => <MembersSection {...defaults({ members: members(), onSetRole })} />, {
      baseElement: document.body,
    });

    await openManage(view, "Grace");
    flush(() => fireEvent.click(screen.getByRole("menuitem", { name: "Make Admin Grace" })));
    await waitFor(() => expect(view.getByRole("button", { name: "Confirm change" })).toBeTruthy());

    flush(() => setMembers([owner, { ...member, role: "admin" }]));
    await waitFor(() => expect(view.queryByRole("button", { name: "Confirm change" })).toBeNull());
    expect(onSetRole).not.toHaveBeenCalled();
  });

  it("ignores a removal preview that settles after the section was left", async () => {
    let settle: ((value: DepartureImpact) => void) | undefined;
    const preview = new Promise<DepartureImpact>((resolve) => {
      settle = resolve;
    });
    const [shown, setShown] = createSignal(true);
    const view = render(
      () => (
        <MembersSection
          {...defaults({
            get shown() {
              return shown();
            },
            onRemoveImpact: () => preview,
          })}
        />
      ),
      { baseElement: document.body },
    );

    await openManage(view, "Grace");
    flush(() => fireEvent.click(screen.getByRole("menuitem", { name: "Remove from Space Grace" })));
    flush(() => setShown(false));
    settle?.(impact);
    flush();
    setShown(true);
    await waitFor(() => expect(view.queryByRole("button", { name: "Confirm remove" })).toBeNull());
  });

  it("returns focus to the menu of the member whose confirmation was cancelled", async () => {
    const view = renderSection({ members: [owner, member, adminMember] });

    await openManage(view, "Linus");
    flush(() => fireEvent.click(screen.getByRole("menuitem", { name: "Make Member Linus" })));
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Cancel" })),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Cancel" })));

    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Manage Linus" })),
    );
  });

  it("shows each member's role without Operator or Authenticator markers", () => {
    const view = renderSection();
    // The roster names roles and nothing else about how a member signs in.
    expect(view.queryByText("Authenticator on")).toBeNull();
    expect(view.queryByText("Operator")).toBeNull();
    expect(view.baseElement.querySelectorAll(".settings-member__role")).toHaveLength(2);
  });

  it("does not repeat a username that already is the display name", () => {
    const view = renderSection({
      members: [owner, { ...member, display_name: "grace", username: "grace" }, adminMember],
    });

    const row = view.getByText("grace", { selector: ".row__name" }).closest(".row");
    expect(row).toBeTruthy();
    expect(within(row as HTMLElement).getAllByText("grace")).toHaveLength(1);
    expect(view.getByText("Linus", { selector: ".row__name" })).toBeTruthy();
  });

  it("keeps management on the Owner and hides row actions from a Member", () => {
    const view = renderSection({
      account: { ...account, role: "member", is_admin: false },
      canManage: false,
    });
    expect(view.queryByRole("button", { name: "Manage Grace" })).toBeNull();
    expect(view.queryByRole("button", { name: "Manage Ada" })).toBeNull();
    expect(view.getByRole("button", { name: "Leave Space" })).toBeTruthy();
  });

  it("keeps the Owner transfer last and safe behind its disclosure", () => {
    const view = renderSection();
    expect(view.getByRole("heading", { name: "Ownership" })).toBeTruthy();
    const summary = view.getByText("Transfer ownership");
    expect(summary.closest("summary")).toBeTruthy();
    expect(view.getByRole("button", { name: "Transfer Space" })).toBeTruthy();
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

  it("offers only a shareable link on a Local Space through the embedded invitations form", async () => {
    const onInvite = vi.fn(async () => ({
      url: `${location.origin}/space-invite#one-time`,
      invitation: linkInvitation,
    }));
    const view = renderSection({
      deployment: localDeployment,
      invitationsState: createInvitationsSectionState(),
      canManageInvitations: true,
      invitations: [],
      invitationsStatus: "ready",
      onInvite,
    });

    flush(() => fireEvent.click(view.getByRole("button", { name: "Invite member" })));
    expect(view.queryByRole("button", { name: "By username" })).toBeNull();
    expect(view.queryByRole("button", { name: "By email" })).toBeNull();
    expect(view.getByLabelText("Uses")).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Create invitation" })));

    await waitFor(() => expect(onInvite).toHaveBeenCalledWith("", 1));
  });

  it("revokes a pending direct invitation from the embedded list", async () => {
    const onRevokeInvitation = vi.fn(async () => true);
    const view = renderSection({
      invitationsState: createInvitationsSectionState(),
      canManageInvitations: true,
      invitations: [directInvitation],
      invitationsStatus: "ready",
      onInvite: async () => null,
      onRevokeInvitation,
    });

    flush(() => fireEvent.click(view.getByRole("button", { name: "Revoke grace" })));
    expect(view.getByText(/Revoke the invitation to grace\?/)).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Confirm revoke" })));

    await waitFor(() => expect(onRevokeInvitation).toHaveBeenCalledWith("d1"));
  });
});
