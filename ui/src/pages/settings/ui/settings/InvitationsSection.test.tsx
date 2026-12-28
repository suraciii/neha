import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CreatedSpaceInvitation, DeploymentConfig, SpaceInvitation } from "@/shared/api";
import { api } from "@/shared/http";
import { setLocale } from "@/shared/i18n";
import InvitationsSection from "./InvitationsSection";
import { createInvitationsSectionState } from "./sectionState";

const invitation: SpaceInvitation = {
  id: "i1",
  label: "Grace",
  created_at: 1_700_000_000_000_000,
  expires_at: 1_700_086_400_000_000,
  status: "pending",
  max_uses: 0,
  use_count: 0,
};

const directInvitation: SpaceInvitation = {
  ...invitation,
  id: "d1",
  kind: "direct",
  recipient: "grace@example.com",
  label: "",
  max_uses: 1,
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

const hostedDeployment: TestDeployment = {
  ...localDeployment,
  ux_mode: "multi",
  deployment_mode: "standalone",
  require_email: true,
  direct_invitations: true,
};

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

function renderSection(overrides: Partial<Parameters<typeof InvitationsSection>[0]> = {}) {
  return render(() => (
    <InvitationsSection
      shown
      state={createInvitationsSectionState()}
      invitations={[invitation]}
      status="ready"
      busy={false}
      onRefresh={async () => {}}
      onInvite={async () => null}
      onRevokeInvitation={async () => true}
      onNote={() => {}}
      {...overrides}
    />
  ));
}

function openForm(view: ReturnType<typeof renderSection>) {
  flush(() => fireEvent.click(view.getByRole("button", { name: "Invite member" })));
}

function submittedAnswer(overrides: Partial<SpaceInvitation> = {}): CreatedSpaceInvitation {
  const created = { ...invitation, ...overrides };
  return {
    url: "http://neha.test/space-invite#one-time-secret",
    invitation: created,
  };
}

function invitationRow(view: ReturnType<typeof renderSection>, text: string): HTMLElement {
  const row = Array.from(view.container.querySelectorAll<HTMLElement>(".row.settings-invite")).find(
    (known) => known.textContent?.includes(text),
  );
  if (!row) throw new Error(`no invitation row naming ${text}`);
  return row;
}

describe("InvitationsSection", () => {
  it("opens the creation form from the header action and keeps drafts for the next visit", () => {
    const state = createInvitationsSectionState();
    let view = renderSection({ state });
    expect(view.queryByRole("textbox")).toBeNull();

    openForm(view);
    const input = view.getByRole("textbox", { name: "Note (optional)" });
    flush(() => fireEvent.input(input, { target: { value: "Grace" } }));

    flush(() => fireEvent.click(view.getByRole("button", { name: "Cancel invitation" })));
    expect(view.queryByRole("textbox")).toBeNull();

    openForm(view);
    expect(view.getByRole("textbox", { name: "Note (optional)" })).toBeTruthy();
    expect((view.getByRole("textbox", { name: "Note (optional)" }) as HTMLInputElement).value).toBe(
      "Grace",
    );

    // A phone's Back unmounts the pane; the dialog's state keeps the draft.
    cleanup();
    view = renderSection({ state });
    expect((view.getByRole("textbox", { name: "Note (optional)" }) as HTMLInputElement).value).toBe(
      "Grace",
    );
  });

  it("starts every form visit at one person instead of carrying a previous limit", () => {
    const state = createInvitationsSectionState();
    let view = renderSection({ state });

    openForm(view);
    const uses = () => view.getByLabelText("Uses") as HTMLSelectElement;
    flush(() => fireEvent.change(uses(), { target: { value: "0" } }));
    expect(uses().value).toBe("0");

    flush(() => fireEvent.click(view.getByRole("button", { name: "Cancel invitation" })));
    openForm(view);
    expect(uses().value).toBe("1");

    // The form reopened by a phone's Back also starts at one person.
    flush(() => fireEvent.change(uses(), { target: { value: "10" } }));
    cleanup();
    view = renderSection({ state });
    expect(uses().value).toBe("1");
  });

  it("keeps the form to its fields and leaves the generic validity explanation out", () => {
    const view = renderSection();

    expect(view.container.querySelector(".row.settings-invite")).toBeTruthy();
    expect(
      view.container.querySelector(".row.settings-invite .settings-invites__row-icon"),
    ).toBeTruthy();
    expect(view.getByRole("button", { name: "Copy link for Grace" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Revoke Grace" })).toBeTruthy();

    openForm(view);
    expect(view.queryByText(/Pending links stay active/)).toBeNull();
    expect(view.getByRole("textbox", { name: "Note (optional)" })).toBeTruthy();
    expect(view.getByLabelText("Uses")).toBeTruthy();
    expect(view.getByRole("button", { name: "Create invitation" })).toBeTruthy();
  });

  it("lists only pending links and draws no empty invitation segment", () => {
    const used: SpaceInvitation = { ...invitation, id: "i2", label: "Old", status: "used" };
    const expired: SpaceInvitation = {
      ...invitation,
      id: "i3",
      label: "Gone",
      status: "expired",
    };
    const revoked: SpaceInvitation = {
      ...invitation,
      id: "i4",
      label: "Withdrawn",
      status: "revoked",
    };
    const view = renderSection({ invitations: [invitation, used, expired, revoked] });

    expect(view.getByText("Grace")).toBeTruthy();
    for (const name of ["Old", "Gone", "Withdrawn", "Used", "Expired", "Revoked"]) {
      expect(view.queryByText(name)).toBeNull();
    }

    cleanup();
    const empty = renderSection({ invitations: [] });
    expect(empty.queryByText("Active invitations")).toBeNull();
    expect(empty.queryByText("No pending invitations.")).toBeNull();
    expect(empty.getByRole("button", { name: "Invite member" })).toBeTruthy();
  });

  it("names unnamed links by creation order without showing their ids", () => {
    const old: SpaceInvitation = {
      ...invitation,
      id: "secret-old-id",
      label: null,
      status: "used",
      created_at: 1,
    };
    const first: SpaceInvitation = {
      ...invitation,
      id: "secret-first-id",
      label: null,
      created_at: 2,
    };
    const second: SpaceInvitation = {
      ...invitation,
      id: "secret-second-id",
      label: "  ",
      created_at: 3,
    };
    const view = renderSection({ invitations: [second, first, old] });

    expect(view.getByText("Invitation link 02")).toBeTruthy();
    expect(view.getByText("Invitation link 03")).toBeTruthy();
    const text = view.baseElement.textContent ?? "";
    expect(text).not.toContain("secret-old-id");
    expect(text).not.toContain("secret-first-id");
    expect(text).not.toContain("secret-second-id");
  });

  it("tells apart notes that differ only by case or full-width characters", () => {
    const first: SpaceInvitation = { ...invitation, id: "i1", label: "Grace", created_at: 1 };
    const second: SpaceInvitation = { ...invitation, id: "i2", label: "grace", created_at: 2 };
    const third: SpaceInvitation = {
      ...invitation,
      id: "i3",
      label: "Ｇrace",
      created_at: 3,
    };
    const view = renderSection({ invitations: [third, second, first] });

    expect(view.getByText("Grace · 01")).toBeTruthy();
    expect(view.getByText("grace · 02")).toBeTruthy();
    expect(view.getByText("Ｇrace · 03")).toBeTruthy();
  });

  it("keeps an unnamed link's number when a newer link joins the history", () => {
    const used: SpaceInvitation = {
      ...invitation,
      id: "older",
      label: null,
      status: "used",
      created_at: 1,
    };
    const kept: SpaceInvitation = { ...invitation, id: "kept", label: null, created_at: 2 };
    const [invitations, setInvitations] = createSignal<SpaceInvitation[]>([used, kept]);
    const view = render(() => (
      <InvitationsSection
        shown
        state={createInvitationsSectionState()}
        invitations={invitations()}
        status="ready"
        busy={false}
        onRefresh={async () => {}}
        onInvite={async () => null}
        onRevokeInvitation={async () => true}
        onNote={() => {}}
      />
    ));

    expect(view.getByText("Invitation link 02")).toBeTruthy();
    flush(() =>
      setInvitations([
        ...invitations(),
        { ...invitation, id: "newer", label: null, created_at: 3 },
      ]),
    );
    expect(view.getByText("Invitation link 02")).toBeTruthy();
    expect(view.getByText("Invitation link 03")).toBeTruthy();
  });

  it("confirms a revoke against the named link and the invitation the page read", async () => {
    const onRevokeInvitation = vi.fn(async () => true);
    const onNote = vi.fn();
    const view = renderSection({ onRevokeInvitation, onNote });

    flush(() => fireEvent.click(view.getByRole("button", { name: "Revoke Grace" })));
    expect(view.getByRole("button", { name: "Confirm revoke" })).toBeTruthy();
    expect(view.getByText(/Revoke “Grace”\?/)).toBeTruthy();
    expect(onRevokeInvitation).not.toHaveBeenCalled();
    expect(view.baseElement.textContent).not.toContain("i1");

    flush(() => fireEvent.click(view.getByRole("button", { name: "Confirm revoke" })));
    await waitFor(() => expect(onRevokeInvitation).toHaveBeenCalledWith("i1"));
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.people.revoke.done"));
  });

  it("moves focus to the next revoke trigger, then the invitation entry after the last", async () => {
    const second: SpaceInvitation = { ...invitation, id: "i2", label: "Team" };
    const [invitations, setInvitations] = createSignal<SpaceInvitation[]>([invitation, second]);
    const onRevokeInvitation = vi.fn(async (id: string) => {
      setInvitations((current) => current.filter((known) => known.id !== id));
      return true;
    });
    const view = render(() => (
      <InvitationsSection
        shown
        state={createInvitationsSectionState()}
        invitations={invitations()}
        status="ready"
        busy={false}
        onRefresh={async () => {}}
        onInvite={async () => null}
        onRevokeInvitation={onRevokeInvitation}
        onNote={() => {}}
      />
    ));

    flush(() => fireEvent.click(view.getByRole("button", { name: "Revoke Grace" })));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Confirm revoke" })));
    await waitFor(() => expect(view.queryByRole("button", { name: "Revoke Grace" })).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Revoke Team" })),
    );

    flush(() => fireEvent.click(view.getByRole("button", { name: "Revoke Team" })));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Confirm revoke" })));
    await waitFor(() => expect(view.queryByRole("button", { name: "Revoke Team" })).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Invite member" })),
    );
    expect(onRevokeInvitation.mock.calls).toEqual([["i1"], ["i2"]]);
  });

  it("shows the one-time link and QR from the live answer, then clears both with Done", async () => {
    const created = submittedAnswer();
    const onInvite = vi.fn(async () => created);
    const view = renderSection({ onInvite });

    expect(view.queryByText(created.url ?? "")).toBeNull();
    openForm(view);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Create invitation" })));

    await waitFor(() => expect(view.getByText(created.url ?? "")).toBeTruthy());
    expect(onInvite).toHaveBeenCalledWith("", 1);
    expect(view.getByRole("img", { name: "Invitation QR code" })).toBeTruthy();
    // One create, one answer: the form is gone and no second create is offered
    // over the secret before Done.
    expect(view.queryByRole("textbox")).toBeNull();
    expect(view.queryByRole("button", { name: "Invite member" })).toBeNull();
    expect(view.getByRole("button", { name: "Done" })).toBeTruthy();
    expect(view.getByText("Grace")).toBeTruthy();
    expect(view.getByText(/0 used · Unlimited/)).toBeTruthy();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Done" })));
    expect(view.queryByText(created.url ?? "")).toBeNull();
    expect(view.queryByRole("img", { name: "Invitation QR code" })).toBeNull();
    expect(view.getByRole("button", { name: "Invite member" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Revoke Grace" })).toBeTruthy();
  });

  it("retires the one-time answer when the section is left and keeps only the pending list", async () => {
    const state = createInvitationsSectionState();
    const [shown, setShown] = createSignal(true);
    const view = render(() => (
      <InvitationsSection
        shown={shown()}
        state={state}
        invitations={[invitation]}
        status="ready"
        busy={false}
        onRefresh={async () => {}}
        onInvite={async () => submittedAnswer()}
        onRevokeInvitation={async () => true}
        onNote={() => {}}
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Invite member" })));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Create invitation" })));
    await waitFor(() => expect(view.getByText(/one-time-secret/)).toBeTruthy());

    flush(() => setShown(false));
    flush(() => setShown(true));
    expect(view.queryByText(/one-time-secret/)).toBeNull();
    expect(view.queryByRole("img", { name: "Invitation QR code" })).toBeNull();
    expect(view.queryByRole("button", { name: "Done" })).toBeNull();
    expect(view.getByRole("button", { name: "Invite member" })).toBeTruthy();
    expect(view.getByText("Grace")).toBeTruthy();
  });

  it("clears the answer when its link is revoked from the result", async () => {
    const state = createInvitationsSectionState();
    const created = submittedAnswer();
    state.setCreated(created);
    const onRevokeInvitation = vi.fn(async () => true);
    const view = renderSection({ state, onRevokeInvitation });

    flush(() => fireEvent.click(view.getByRole("button", { name: "Revoke Grace" })));
    expect(view.getByRole("button", { name: "Confirm revoke" })).toBeTruthy();
    const confirmation = view
      .getByRole("button", { name: "Confirm revoke" })
      .closest(".inline-confirm") as HTMLElement;
    expect(confirmation.textContent).not.toContain("one-time-secret");
    expect(confirmation.textContent).not.toContain("i1");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Confirm revoke" })));

    await waitFor(() => expect(onRevokeInvitation).toHaveBeenCalledWith("i1"));
    await waitFor(() => expect(view.queryByText(created.url ?? "")).toBeNull());
    expect(view.queryByRole("img", { name: "Invitation QR code" })).toBeNull();
    expect(view.getByRole("button", { name: "Invite member" })).toBeTruthy();
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Invite member" })),
    );
  });

  it("returns focus to the invitation entry when an external update folds the focused answer", async () => {
    const [invitations, setInvitations] = createSignal<SpaceInvitation[]>([invitation]);
    const state = createInvitationsSectionState();
    flush(() => state.setCreated(submittedAnswer()));
    const view = render(() => (
      <InvitationsSection
        shown
        state={state}
        invitations={invitations()}
        status="ready"
        busy={false}
        onRefresh={async () => {}}
        onInvite={async () => null}
        onRevokeInvitation={async () => true}
        onNote={() => {}}
      />
    ));

    expect(view.getByText(/one-time-secret/)).toBeTruthy();
    view.getByRole("button", { name: "Done" }).focus();
    flush(() => setInvitations([]));
    expect(view.queryByText(/one-time-secret/)).toBeNull();
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Invite member" })),
    );
  });

  it("restores focus from the result content but never steals it from elsewhere", async () => {
    const [invitations, setInvitations] = createSignal<SpaceInvitation[]>([invitation]);
    const state = createInvitationsSectionState();
    const view = render(() => (
      <InvitationsSection
        shown
        state={state}
        invitations={invitations()}
        status="ready"
        busy={false}
        onRefresh={async () => {}}
        onInvite={async () => null}
        onRevokeInvitation={async () => true}
        onNote={() => {}}
      />
    ));
    flush(() => state.setCreated(submittedAnswer()));
    const link = view.container.querySelector<HTMLElement>(".invite__link");
    expect(link).toBeTruthy();
    link?.focus();
    flush(() => setInvitations([]));
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Invite member" })),
    );

    flush(() => setInvitations([invitation]));
    flush(() => state.setCreated(submittedAnswer()));
    const outside = document.createElement("button");
    document.body.appendChild(outside);
    outside.focus();
    flush(() => setInvitations([]));
    expect(view.queryByText(/one-time-secret/)).toBeNull();
    expect(document.activeElement).toBe(outside);
    outside.remove();
  });

  it("disables the note while an invitation write owns the form", () => {
    const [busy, setBusy] = createSignal(false);
    const view = render(() => (
      <InvitationsSection
        shown
        state={createInvitationsSectionState()}
        invitations={[]}
        status="ready"
        busy={busy()}
        onRefresh={async () => {}}
        onInvite={async () => null}
        onRevokeInvitation={async () => true}
        onNote={() => {}}
      />
    ));
    openForm(view);
    const note = view.getByRole("textbox", { name: "Note (optional)" }) as HTMLInputElement;
    expect(note.disabled).toBe(false);

    flush(() => setBusy(true));
    expect(note.disabled).toBe(true);
  });

  it("keeps a create answer without a URL on the form as a note", async () => {
    const onNote = vi.fn();
    const onInvite = vi.fn(async () => ({ url: null, invitation }));
    const view = renderSection({ onInvite, onNote });

    openForm(view);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Create invitation" })));

    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.people.invite.again"));
    expect(view.queryByText(/space-invite#/)).toBeNull();
    expect(view.getByRole("button", { name: "Create invitation" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Cancel invitation" })).toBeTruthy();
  });

  it("creates a multi-use link and shows each link's own usage and expiry", async () => {
    const multi: SpaceInvitation = {
      ...invitation,
      id: "i2",
      label: "Team",
      max_uses: 10,
      use_count: 2,
    };
    const unlimited: SpaceInvitation = {
      ...invitation,
      id: "i3",
      label: "Open",
      max_uses: 0,
      use_count: 3,
    };
    const onInvite = vi.fn(async () => submittedAnswer({ max_uses: 10, use_count: 0 }));
    const view = renderSection({ invitations: [multi, unlimited], onInvite });

    expect(view.getByText(/2 \/ 10 used · Expires/)).toBeTruthy();
    expect(view.getByText(/3 used · Unlimited · Expires/)).toBeTruthy();

    openForm(view);
    flush(() => fireEvent.change(view.getByLabelText("Uses"), { target: { value: "10" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Create invitation" })));

    await waitFor(() => expect(onInvite).toHaveBeenCalledWith("", 10));
  });

  it("submits the invitation form on Enter", async () => {
    const onInvite = vi.fn(async () => ({ url: null, invitation }));
    const view = renderSection({ onInvite });
    openForm(view);
    const input = view.getByRole("textbox", { name: "Note (optional)" });
    flush(() => fireEvent.input(input, { target: { value: "Design" } }));
    flush(() => fireEvent.submit(input.closest("form") as HTMLFormElement));
    await waitFor(() => expect(onInvite).toHaveBeenCalledWith("Design", 1));
  });

  it("sends a direct invitation by email and shows the sent answer without a link", async () => {
    const onInvite = vi.fn(async () => ({ url: null, invitation: directInvitation }));
    const view = renderSection({
      deployment: hostedDeployment,
      invitations: [directInvitation],
      onInvite,
    });

    openForm(view);
    expect(view.getByRole("button", { name: "Shareable link" }).getAttribute("aria-pressed")).toBe(
      "true",
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "By email" })));
    expect(view.queryByLabelText("Uses")).toBeNull();

    const recipient = view.getByRole("textbox", { name: "Email address" }) as HTMLInputElement;
    expect(recipient.type).toBe("email");
    expect(recipient.autocomplete).toBe("off");
    flush(() => fireEvent.input(recipient, { target: { value: " grace@example.com " } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Create invitation" })));

    await waitFor(() => expect(onInvite).toHaveBeenCalledWith("", undefined, "grace@example.com"));
    await waitFor(() =>
      expect(view.getByText("Invitation created for grace@example.com")).toBeTruthy(),
    );
    expect(view.getByText(/No email was sent/)).toBeTruthy();
    // A direct invitation carries no secret: no link, no QR, no copy action.
    expect(view.container.querySelector(".invite__link")).toBeNull();
    expect(view.queryByRole("img", { name: "Invitation QR code" })).toBeNull();
    expect(view.queryByRole("button", { name: "Copy link" })).toBeNull();
    expect(view.getByRole("button", { name: "Done" })).toBeTruthy();
  });

  it("offers only the shareable link when an N-1 Deployment omits the direct capability", () => {
    const onNote = vi.fn();
    const onInvite = vi.fn(async () => null);
    const legacyDeployment: TestDeployment = {
      ...localDeployment,
      direct_invitations: undefined,
    };
    const view = renderSection({ deployment: legacyDeployment, onInvite, onNote });

    openForm(view);
    expect(view.queryByText("Invitation kind")).toBeNull();
    expect(view.queryByRole("button", { name: "By username" })).toBeNull();
    expect(view.queryByRole("button", { name: "By email" })).toBeNull();
    expect(view.getByLabelText("Uses")).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Create invitation" })));
    expect(onInvite).toHaveBeenCalledWith("", 1);
  });

  it("offers only a shareable link on a Deployment without direct invitations", async () => {
    const onInvite = vi.fn(async () => submittedAnswer());
    const view = renderSection({ deployment: localDeployment, onInvite });

    openForm(view);
    expect(view.queryByText("Invitation kind")).toBeNull();
    expect(view.queryByRole("button", { name: "Shareable link" })).toBeNull();
    expect(view.queryByRole("button", { name: "By email" })).toBeNull();
    expect(view.queryByRole("button", { name: "By username" })).toBeNull();
    expect(view.getByLabelText("Uses")).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Create invitation" })));

    await waitFor(() => expect(onInvite).toHaveBeenCalledWith("", 1));
  });

  it("lists direct invitations with recipient and status and revokes only pending ones", () => {
    const pendingDirect: SpaceInvitation = { ...directInvitation, label: "Design" };
    const declinedDirect: SpaceInvitation = {
      ...directInvitation,
      id: "d2",
      recipient: "linus@example.com",
      status: "declined",
    };
    // Declined rows stay below every pending row regardless of the list order.
    const view = renderSection({ invitations: [declinedDirect, pendingDirect] });
    const rows = Array.from(view.container.querySelectorAll<HTMLElement>(".row.settings-invite"));
    expect(rows.map((row) => row.textContent)).toEqual([
      expect.stringContaining("grace@example.com"),
      expect.stringContaining("linus@example.com"),
    ]);

    const pendingRow = invitationRow(view, "grace@example.com");
    expect(pendingRow.textContent).toContain("Pending");
    expect(pendingRow.textContent).toContain("Design");
    expect(pendingRow.textContent).not.toMatch(/Single use|used/);
    expect(pendingRow.querySelector(".settings-invites__row-icon")).toBeTruthy();
    expect(pendingRow.querySelector(".invite__link")).toBeNull();
    expect(pendingRow.querySelector("svg[role='img']")).toBeNull();
    expect(pendingRow.querySelector<HTMLButtonElement>("button")?.getAttribute("aria-label")).toBe(
      "Revoke grace@example.com",
    );

    const declinedRow = invitationRow(view, "linus@example.com");
    expect(declinedRow.textContent).toContain("Declined");
    expect(declinedRow.querySelector("button")).toBeNull();
    expect(view.getByRole("button", { name: "Revoke grace@example.com" })).toBeTruthy();
    expect(view.queryByRole("button", { name: "Revoke linus@example.com" })).toBeNull();
    expect(view.queryByRole("img", { name: "Invitation QR code" })).toBeNull();
    expect(view.queryByRole("button", { name: "Copy link" })).toBeNull();
  });

  it("names the Space and what joining means on the invitation form", () => {
    const view = renderSection({ spaceName: "English Team" });
    openForm(view);

    expect(view.getByText("English Team")).toBeTruthy();
    expect(view.getByText("The invitee joins this Space as a Member.")).toBeTruthy();
    expect(view.container.querySelector(".settings-invites__space")).toBeTruthy();
  });

  it("clears the other mode's fields when switching invitation kinds", () => {
    const view = renderSection({ deployment: hostedDeployment });
    openForm(view);

    flush(() => fireEvent.change(view.getByLabelText("Uses"), { target: { value: "10" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "By email" })));
    const recipient = view.getByRole("textbox", { name: "Email address" }) as HTMLInputElement;
    flush(() => fireEvent.input(recipient, { target: { value: "grace@example.com" } }));
    expect(view.queryByLabelText("Uses")).toBeNull();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Shareable link" })));
    expect(view.queryByRole("textbox", { name: "Email address" })).toBeNull();
    expect((view.getByLabelText("Uses") as HTMLSelectElement).value).toBe("1");

    flush(() => fireEvent.change(view.getByLabelText("Uses"), { target: { value: "50" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "By email" })));
    expect((view.getByRole("textbox", { name: "Email address" }) as HTMLInputElement).value).toBe(
      "",
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Shareable link" })));
    expect((view.getByLabelText("Uses") as HTMLSelectElement).value).toBe("1");
  });

  it("asks for a username when the Deployment admits direct invitations without email", () => {
    const view = renderSection({
      deployment: { ...hostedDeployment, require_email: false },
    });
    openForm(view);

    expect(view.getByRole("button", { name: "By username" })).toBeTruthy();
    expect(view.queryByRole("button", { name: "By email" })).toBeNull();
    flush(() => fireEvent.click(view.getByRole("button", { name: "By username" })));
    const recipient = view.getByRole("textbox", { name: "Username" }) as HTMLInputElement;
    expect(recipient.type).toBe("text");
  });

  it("keeps the selectable link when copying fails", async () => {
    const writeText = vi.fn().mockRejectedValue(new Error("clipboard refused"));
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    try {
      const onNote = vi.fn();
      const view = renderSection({ onNote, onInvite: async () => submittedAnswer() });
      openForm(view);
      flush(() => fireEvent.click(view.getByRole("button", { name: "Create invitation" })));
      await waitFor(() => expect(view.getByText(/one-time-secret/)).toBeTruthy());

      const code = view.container.querySelector<HTMLElement>(".invite__link");
      flush(() => fireEvent.click(view.getByRole("button", { name: "Copy link" })));
      await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.people.copy.failed"));
      expect(code?.textContent).toContain("one-time-secret");
      expect(code?.getAttribute("tabindex")).toBe("0");
      expect(document.activeElement).toBe(code);
    } finally {
      Reflect.deleteProperty(navigator, "clipboard");
    }
  });

  it("copies a pending link invitation on demand without showing the URL inline", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const fetchUrl = vi
      .spyOn(api, "spaceInvitationUrl")
      .mockResolvedValue({ url: "https://neha.test/space-invite#re-derived" });
    try {
      const view = renderSection();
      expect(view.queryByText(/re-derived/)).toBeNull();
      const copy = view.getByRole("button", { name: "Copy link for Grace" });
      flush(() => fireEvent.click(copy));
      await waitFor(() => expect(fetchUrl).toHaveBeenCalledWith("i1"));
      await waitFor(() =>
        expect(writeText).toHaveBeenCalledWith("https://neha.test/space-invite#re-derived"),
      );
      expect(view.queryByText(/re-derived/)).toBeNull();

      // Arming revoke folds away the copy trigger so confirmation owns the row.
      flush(() => fireEvent.click(view.getByRole("button", { name: "Revoke Grace" })));
      expect(view.queryByRole("button", { name: "Copy link for Grace" })).toBeNull();
    } finally {
      Reflect.deleteProperty(navigator, "clipboard");
    }
  });

  it("reports copy failures on pending links without exposing a URL", async () => {
    const onNote = vi.fn();
    vi.spyOn(api, "spaceInvitationUrl").mockRejectedValue(new Error("unavailable"));
    const view = renderSection({ onNote });

    flush(() => fireEvent.click(view.getByRole("button", { name: "Copy link for Grace" })));
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.people.copy.pendingFailed"));
    expect(view.container.querySelector(".invite__link")).toBeNull();
  });
});
