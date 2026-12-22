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
import { closeShortcutLayer, forgetShortcutLayers } from "@/shared/lib/interaction";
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
  open_tasks_to_cancel: 2,
};
const richImpact: DepartureImpact = {
  owned_bots: 2,
  shared_bots: 1,
  affected_other_standing_work: 1,
  shared_pages_to_archive: 3,
  private_pages_deleted: 2,
  groups_needing_successor: 1,
  open_tasks_to_cancel: 4,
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
  forgetShortcutLayers();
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
    expect(view.getByText(/Remove Grace from “this Space”\?/)).toBeTruthy();
    expect(view.getByText(/Grace loses access immediately/)).toBeTruthy();
    expect(view.getByText(/Owned Bots: 1 Bot/)).toBeTruthy();
    expect(view.getByText(/Other Members' Automations: 0 affected/)).toBeTruthy();
    expect(view.getByText(/Shared Pages: 0 moved to read-only/)).toBeTruthy();
    expect(view.getByText(/Private Pages: 0 will be deleted/)).toBeTruthy();
    expect(view.getByText(/Groups needing a new owner: 0/)).toBeTruthy();
    expect(view.getByText(/Unfinished Tasks: 2 will be canceled/)).toBeTruthy();
    expect(
      view.getByText(/This cannot be undone\. Their account and other Spaces are unaffected\./),
    ).toBeTruthy();
    for (const name of ["Cancel", "Confirm remove"]) {
      const ids =
        view.getByRole("button", { name }).getAttribute("aria-describedby")?.split(" ") ?? [];
      expect(ids).toHaveLength(2);
      expect(document.getElementById(ids[0] ?? "")?.textContent).toContain("Remove Grace");
      expect(document.getElementById(ids[1] ?? "")?.textContent).toContain(
        "This cannot be undone.",
      );
    }

    flush(() => fireEvent.click(view.getByRole("button", { name: "Confirm remove" })));
    await waitFor(() => expect(onRemove).toHaveBeenCalledWith("u2"));
  });

  it("shows zero unfinished Tasks when an older preview omits the field", async () => {
    const legacyImpact = {
      ...impact,
      open_tasks_to_cancel: undefined,
    } as unknown as DepartureImpact;
    const view = renderSection({ onRemoveImpact: async () => legacyImpact });

    await openManage(view, "Grace");
    flush(() => fireEvent.click(screen.getByRole("menuitem", { name: "Remove from Space Grace" })));
    await waitFor(() => expect(view.getByRole("button", { name: "Confirm remove" })).toBeTruthy());
    expect(view.getByText(/Unfinished Tasks: 0 will be canceled/)).toBeTruthy();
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

  it("leads with the Space's identity and lets the Owner rename it inline", async () => {
    const onRenameSpace = vi.fn(async () => true);
    const onNote = vi.fn();
    const view = renderSection({ spaceName: "Design Team", onRenameSpace, onNote });

    // The card comes before the roster: the Space's name, how many people are
    // in it, and what the reader is called here.
    const card = view.container.querySelector(".settings-members__space");
    expect(card?.textContent).toContain("Space name");
    expect(card?.textContent).toContain("Design Team");
    expect(card?.textContent).toContain("2 people · Space Owner (you)");
    expect(
      (card?.compareDocumentPosition(
        view.container.querySelector(".settings-members__head") as Node,
      ) ?? 0) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(view.queryByRole("button", { name: "Edit" })).toBeTruthy();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Edit" })));
    const input = view.getByRole("textbox", { name: "Space name" }) as HTMLInputElement;
    expect(input.value).toBe("Design Team");
    expect(input.maxLength).toBe(64);
    const form = input.closest("form") as HTMLFormElement;
    const save = () => within(form).getByRole("button", { name: "Save" }) as HTMLButtonElement;
    // An unchanged or blank name has nothing to save.
    expect(save().disabled).toBe(true);
    flush(() => fireEvent.input(input, { target: { value: "   " } }));
    expect(save().disabled).toBe(true);

    flush(() => fireEvent.input(input, { target: { value: "  Platform Space  " } }));
    expect(save().disabled).toBe(false);
    flush(() => fireEvent.submit(form));
    await waitFor(() => expect(onRenameSpace).toHaveBeenCalledWith("Platform Space"));
    await waitFor(() => expect(view.queryByRole("textbox", { name: "Space name" })).toBeNull());
    expect(onNote).toHaveBeenLastCalledWith("settings.general.spaceName.saved");
  });

  it("cancels an inline rename without writing and keeps the name read-only for a Member", async () => {
    const onRenameSpace = vi.fn(async () => true);
    const ownerView = renderSection({ spaceName: "Design Team", onRenameSpace });
    flush(() => fireEvent.click(ownerView.getByRole("button", { name: "Edit" })));
    const input = ownerView.getByRole("textbox", { name: "Space name" }) as HTMLInputElement;
    flush(() => fireEvent.input(input, { target: { value: "Platform Space" } }));
    flush(() =>
      fireEvent.click(
        within(input.closest("form") as HTMLElement).getByRole("button", { name: "Cancel" }),
      ),
    );
    expect(onRenameSpace).not.toHaveBeenCalled();
    expect(ownerView.queryByRole("textbox", { name: "Space name" })).toBeNull();
    expect(ownerView.container.textContent).toContain("Design Team");
    // Cancel hands the keyboard back to the Edit control.
    await waitFor(() =>
      expect(document.activeElement).toBe(ownerView.getByRole("button", { name: "Edit" })),
    );

    const memberView = renderSection({
      spaceName: "Design Team",
      onRenameSpace,
      account: { ...account, id: "u2", role: "member", is_admin: false },
      canManage: false,
    });
    expect(memberView.queryByRole("button", { name: "Edit" })).toBeNull();
    expect(memberView.container.textContent).toContain("2 people · Member (you)");
  });

  it("names the reader's role without a (you) marker when the roster does not list them", () => {
    const view = renderSection({
      spaceName: "Design Team",
      account: { ...account, id: "u9", role: "admin", is_admin: true },
    });
    expect(view.container.textContent).toContain("2 people · Admin");
    expect(view.container.textContent).not.toContain("(you)");
    expect(view.queryByRole("button", { name: "Edit" })).toBeNull();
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
    expect(closeShortcutLayer()).toBe(true);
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
      deployment: localDeployment,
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

  it("lets an Admin remove only Members and hides Owner-only controls", async () => {
    const view = renderSection({
      account: { ...account, id: "u3", display_name: "Linus", role: "admin", is_admin: true },
      members: [owner, member, adminMember],
      canManage: true,
      spaceName: "English Team",
      onRenameSpace: async () => true,
    });

    // No row actions for the Owner, another Admin, or the reader themselves.
    expect(view.queryByRole("button", { name: "Manage Ada" })).toBeNull();
    expect(view.queryByRole("button", { name: "Manage Linus" })).toBeNull();
    expect(view.queryByRole("button", { name: "Manage Grace" })).toBeTruthy();
    expect(view.queryByRole("button", { name: "Edit" })).toBeNull();
    expect(view.queryByText("Transfer ownership")).toBeNull();
    expect(view.queryByText("Ownership")).toBeNull();
    expect(view.getByRole("button", { name: "Leave Space" })).toBeTruthy();

    await openManage(view, "Grace");
    expect(screen.getByRole("menuitem", { name: "Remove from Space Grace" })).toBeTruthy();
    expect(screen.queryByRole("menuitem", { name: /Make / })).toBeNull();
  });

  it("never offers the Owner a way to demote, remove, or leave themselves", () => {
    const view = renderSection({ members: [owner, adminMember] });
    expect(view.queryByRole("button", { name: "Manage Ada" })).toBeNull();
    expect(view.getByRole("button", { name: "Manage Linus" })).toBeTruthy();
    expect(view.queryByRole("button", { name: "Leave Space" })).toBeNull();
  });

  it("hides ownership transfer when nobody else can receive it", () => {
    const view = renderSection({ members: [owner] });
    expect(view.queryByText("Ownership")).toBeNull();
    expect(view.queryByRole("button", { name: "Transfer Space" })).toBeNull();
    expect(view.queryByRole("button", { name: "Leave Space" })).toBeNull();
  });

  it("hides the invitation entry until the Deployment is known", () => {
    const view = renderSection({
      deployment: null,
      invitationsState: createInvitationsSectionState(),
      canManageInvitations: true,
      invitations: [linkInvitation],
      invitationsStatus: "ready",
    });
    expect(view.queryByRole("button", { name: "Invite member" })).toBeNull();
    expect(view.container.querySelector('[aria-label="Invitations"]')).toBeNull();
  });

  it("offers only retry and cancel when the removal preview fails", async () => {
    let attempts = 0;
    const onRemoveImpact = vi.fn(async () => {
      attempts += 1;
      return attempts === 1 ? null : impact;
    });
    const onRemove = vi.fn(async () => "removed" as const);
    const view = renderSection({
      members: [owner, adminMember, member],
      onRemoveImpact,
      onRemove,
    });

    await openManage(view, "Grace");
    flush(() => fireEvent.click(screen.getByRole("menuitem", { name: "Remove from Space Grace" })));
    await waitFor(() =>
      expect(view.getByText(/Could not load what removing Grace will clean up/)).toBeTruthy(),
    );
    const alert = view.getByRole("alert");
    expect(alert.tagName).toBe("SPAN");
    expect(alert.closest("legend")?.getAttribute("role")).toBeNull();
    expect(view.getByRole("group", { name: /Could not load what removing Grace/ })).toBeTruthy();
    expect(view.queryByRole("button", { name: "Confirm remove" })).toBeNull();
    expect(onRemove).not.toHaveBeenCalled();
    expect(
      Array.from(view.container.querySelectorAll(".settings-members__preview-failed button")).map(
        (action) => action.textContent?.trim(),
      ),
    ).toEqual(["Cancel", "Try again"]);

    flush(() => fireEvent.click(view.getByRole("button", { name: "Try again" })));
    await waitFor(() => expect(view.getByRole("button", { name: "Confirm remove" })).toBeTruthy());
    expect(onRemoveImpact).toHaveBeenCalledTimes(2);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Confirm remove" })));
    await waitFor(() => expect(onRemove).toHaveBeenCalledWith("u2"));
  });

  it("returns focus to the row when a failed preview is cancelled", async () => {
    const view = renderSection({
      members: [owner, adminMember, member],
      onRemoveImpact: async () => null,
    });

    await openManage(view, "Grace");
    flush(() => fireEvent.click(screen.getByRole("menuitem", { name: "Remove from Space Grace" })));
    await waitFor(() => expect(view.getByRole("button", { name: "Try again" })).toBeTruthy());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Cancel" })),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Cancel" })));
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Manage Grace" })),
    );
    expect(view.queryByText(/Could not load what removing/)).toBeNull();
  });

  it("retries a failed leave preview and shows every returned impact row", async () => {
    let attempts = 0;
    const onLeaveImpact = vi.fn(async () => {
      attempts += 1;
      return attempts === 1 ? null : richImpact;
    });
    const onLeave = vi.fn(async () => "left" as const);
    const onLeaveSpace = vi.fn();
    const view = renderSection({
      account: { ...account, id: "u2", display_name: "Grace", role: "member", is_admin: false },
      members: [owner, member, adminMember],
      canManage: false,
      spaceName: "English Team",
      onLeaveImpact,
      onLeave,
      onLeaveSpace,
    });

    flush(() => fireEvent.click(view.getByRole("button", { name: "Leave Space" })));
    await waitFor(() =>
      expect(view.getByText(/Could not load what leaving will clean up/)).toBeTruthy(),
    );
    expect(view.queryByRole("button", { name: "Confirm leave" })).toBeNull();
    expect(onLeave).not.toHaveBeenCalled();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Try again" })));
    await waitFor(() => expect(view.getByRole("button", { name: "Confirm leave" })).toBeTruthy());
    expect(view.getByText(/Leave “English Team”\? You lose access to it immediately/)).toBeTruthy();
    expect(view.getByText(/Owned Bots: 2 Bots, 1 shared/)).toBeTruthy();
    expect(view.getByText(/Other Members' Automations: 1 affected/)).toBeTruthy();
    expect(view.getByText(/Shared Pages: 3 moved to read-only/)).toBeTruthy();
    expect(view.getByText(/Private Pages: 2 will be deleted/)).toBeTruthy();
    expect(view.getByText(/Groups needing a new owner: 1 Group/)).toBeTruthy();
    expect(view.getByText(/Unfinished Tasks: 4 will be canceled/)).toBeTruthy();
    expect(
      view.getByText(/This cannot be undone\. Your account and other Spaces are unaffected\./),
    ).toBeTruthy();
    for (const name of ["Cancel", "Confirm leave"]) {
      const ids =
        view.getByRole("button", { name }).getAttribute("aria-describedby")?.split(" ") ?? [];
      expect(ids).toHaveLength(2);
      expect(document.getElementById(ids[0] ?? "")?.textContent).toContain("Leave “English Team”");
      expect(document.getElementById(ids[1] ?? "")?.textContent).toContain(
        "This cannot be undone.",
      );
    }

    flush(() => fireEvent.click(view.getByRole("button", { name: "Confirm leave" })));
    await waitFor(() => expect(onLeaveSpace).toHaveBeenCalledWith("left"));
  });

  it("ignores a removal preview that settles after another target was chosen", async () => {
    const pending = new Map<string, (value: DepartureImpact) => void>();
    const onRemoveImpact = vi.fn(
      (user: string) =>
        new Promise<DepartureImpact>((resolve) => {
          pending.set(user, resolve);
        }),
    );
    const view = renderSection({
      members: [owner, member, adminMember],
      onRemoveImpact,
    });

    await openManage(view, "Grace");
    flush(() => fireEvent.click(screen.getByRole("menuitem", { name: "Remove from Space Grace" })));
    await openManage(view, "Linus");
    flush(() => fireEvent.click(screen.getByRole("menuitem", { name: "Remove from Space Linus" })));

    // The first preview lands late and must not arm Grace's confirmation.
    pending.get("u2")?.(impact);
    flush();
    expect(view.queryByRole("button", { name: "Confirm remove" })).toBeNull();
    pending.get("u3")?.(impact);
    await waitFor(() => expect(view.getByRole("button", { name: "Confirm remove" })).toBeTruthy());
    expect(view.getByText(/Remove Linus from/)).toBeTruthy();
  });

  it("closes a removal confirmation when the Member's role changes underneath it", async () => {
    const [members, setMembers] = createSignal<SpaceMember[]>([owner, member, adminMember]);
    const state = createMembersSectionState();
    const view = render(
      () => (
        <div class="dialog">
          <button type="button" class="dialog__close">
            Close
          </button>
          <MembersSection
            shown
            state={state}
            account={account}
            members={members()}
            status="ready"
            canManage
            busy={false}
            onRefresh={async () => {}}
            onSetRole={async () => true}
            onTransfer={async () => true}
            onRemoveImpact={async () => impact}
            onRemove={async () => "removed" as const}
            onLeaveImpact={async () => impact}
            onLeave={async () => "left" as const}
            onLeaveSpace={() => {}}
            onNote={() => {}}
          />
        </div>
      ),
      { baseElement: document.body },
    );

    await openManage(view, "Grace");
    flush(() => fireEvent.click(screen.getByRole("menuitem", { name: "Remove from Space Grace" })));
    await waitFor(() => expect(view.getByRole("button", { name: "Confirm remove" })).toBeTruthy());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Cancel" })),
    );

    flush(() => setMembers([owner, { ...member, role: "admin" }, adminMember]));
    await waitFor(() => expect(view.queryByRole("button", { name: "Confirm remove" })).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Manage Grace" })),
    );
  });

  it("moves focus to the dialog's Close when an armed Member disappears", async () => {
    const [members, setMembers] = createSignal<SpaceMember[]>([owner, member, adminMember]);
    const state = createMembersSectionState();
    const view = render(
      () => (
        <div class="dialog">
          <button type="button" class="dialog__close">
            Close
          </button>
          <MembersSection
            shown
            state={state}
            account={account}
            members={members()}
            status="ready"
            canManage
            busy={false}
            onRefresh={async () => {}}
            onSetRole={async () => true}
            onTransfer={async () => true}
            onRemoveImpact={async () => impact}
            onRemove={async () => "removed" as const}
            onLeaveImpact={async () => impact}
            onLeave={async () => "left" as const}
            onLeaveSpace={() => {}}
            onNote={() => {}}
          />
        </div>
      ),
      { baseElement: document.body },
    );

    await openManage(view, "Grace");
    flush(() => fireEvent.click(screen.getByRole("menuitem", { name: "Remove from Space Grace" })));
    await waitFor(() => expect(view.getByRole("button", { name: "Confirm remove" })).toBeTruthy());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Cancel" })),
    );

    flush(() => setMembers([owner, adminMember]));
    await waitFor(() => expect(view.queryByRole("button", { name: "Confirm remove" })).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Close" })),
    );
  });

  it("does not offer removal again while cleanup is still pending", async () => {
    const onNote = vi.fn();
    const onRemove = vi.fn(async () => "cleanup_pending" as const);
    const view = renderSection({ members: [owner, member], onRemove, onNote });

    await openManage(view, "Grace");
    flush(() => fireEvent.click(screen.getByRole("menuitem", { name: "Remove from Space Grace" })));
    await waitFor(() => expect(view.getByRole("button", { name: "Confirm remove" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("button", { name: "Confirm remove" })));
    await waitFor(() => expect(onRemove).toHaveBeenCalledWith("u2"));
    expect(onNote).toHaveBeenLastCalledWith("settings.members.remove.pending");
    await waitFor(() => expect(view.getByText("Left · Cleaning up")).toBeTruthy());

    await openManage(view, "Grace");
    expect(screen.queryByRole("menuitem", { name: "Remove from Space Grace" })).toBeNull();
  });
});
