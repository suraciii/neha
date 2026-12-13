import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CreatedSpaceInvitation, SpaceInvitation } from "@/shared/api";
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
    expect(view.container.querySelector(".row.settings-invite button")?.textContent?.trim()).toBe(
      "Revoke",
    );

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

  it("keeps the one-time link after a phone's Back and clears it only with Done", async () => {
    const state = createInvitationsSectionState();
    let view = renderSection({ state, onInvite: async () => submittedAnswer() });
    openForm(view);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Create invitation" })));
    await waitFor(() => expect(view.getByText(/one-time-secret/)).toBeTruthy());

    cleanup();
    view = renderSection({ state });
    expect(view.getByText(/one-time-secret/)).toBeTruthy();
    expect(view.getByRole("img", { name: "Invitation QR code" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Done" })).toBeTruthy();
    expect(view.queryByRole("button", { name: "Invite member" })).toBeNull();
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
  });

  it("folds the answer when another client revokes or uses the link", () => {
    const [invitations, setInvitations] = createSignal<SpaceInvitation[]>([invitation]);
    const state = createInvitationsSectionState();
    state.setCreated(submittedAnswer());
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
    flush(() => setInvitations([]));
    expect(view.queryByText(/one-time-secret/)).toBeNull();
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
});
