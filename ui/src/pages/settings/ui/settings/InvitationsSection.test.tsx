import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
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

describe("InvitationsSection", () => {
  it("opens the creation form from the header action and keeps drafts for the next visit", () => {
    const state = createInvitationsSectionState();
    let view = renderSection({ state });
    expect(view.queryByRole("textbox")).toBeNull();

    openForm(view);
    const input = view.getByRole("textbox", { name: /For \(optional\)/ });
    flush(() => fireEvent.input(input, { target: { value: "Grace" } }));

    flush(() => fireEvent.click(view.getByRole("button", { name: "Cancel invitation" })));
    expect(view.queryByRole("textbox")).toBeNull();

    openForm(view);
    expect(
      (view.getByRole("textbox", { name: /For \(optional\)/ }) as HTMLInputElement).value,
    ).toBe("Grace");

    // A phone's Back unmounts the pane; the dialog's state keeps the draft.
    cleanup();
    view = renderSection({ state });
    expect(
      (view.getByRole("textbox", { name: /For \(optional\)/ }) as HTMLInputElement).value,
    ).toBe("Grace");
  });

  it("shows the one-time link only from the live create answer", async () => {
    const created: CreatedSpaceInvitation = {
      url: "http://neha.test/space-invite#one-time-secret",
      invitation,
    };
    const onInvite = vi.fn(async () => created);
    const view = renderSection({ onInvite });

    expect(view.queryByText(created.url ?? "")).toBeNull();
    openForm(view);
    flush(() =>
      fireEvent.input(view.getByRole("textbox", { name: /For \(optional\)/ }), {
        target: { value: "Grace" },
      }),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Create invitation" })));

    await waitFor(() => expect(view.getByText(created.url ?? "")).toBeTruthy());
    expect(onInvite).toHaveBeenCalledWith("Grace", 1);
    expect(view.getByRole("img", { name: "Invitation QR code" })).toBeTruthy();
  });

  it("keeps the one-time link visible after moving away and back", async () => {
    const state = createInvitationsSectionState();
    const created: CreatedSpaceInvitation = {
      url: "http://neha.test/space-invite#keep-me",
      invitation,
    };
    let view = renderSection({ state, onInvite: async () => created });
    openForm(view);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Create invitation" })));
    await waitFor(() => expect(view.getByText(created.url ?? "")).toBeTruthy());

    cleanup();
    view = renderSection({ state });
    expect(view.getByText(created.url ?? "")).toBeTruthy();
    expect(view.getByRole("img", { name: "Invitation QR code" })).toBeTruthy();
  });

  it("hides a previously shown link when its invitation is no longer pending", () => {
    const state = createInvitationsSectionState();
    state.setCreated({ url: "http://neha.test/space-invite#secret", invitation });
    const view = renderSection({ state, invitations: [] });

    expect(view.queryByText("http://neha.test/space-invite#secret")).toBeNull();
  });

  it("keeps a replayed create without a link to a note instead of a dead link", async () => {
    const onNote = vi.fn();
    const onInvite = vi.fn(async () => ({ url: null, invitation }));
    const view = renderSection({ onInvite, onNote });

    openForm(view);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Create invitation" })));

    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.people.invite.again"));
    expect(view.queryByText(/space-invite#/)).toBeNull();
    expect(view.getByRole("button", { name: "Create invitation" })).toBeTruthy();
  });

  it("revokes a pending invitation after confirmation", async () => {
    const onRevokeInvitation = vi.fn(async () => true);
    const view = renderSection({ onRevokeInvitation });

    flush(() => fireEvent.click(view.getByRole("button", { name: "Revoke" })));
    expect(view.getByRole("button", { name: "Confirm revoke" })).toBeTruthy();
    expect(onRevokeInvitation).not.toHaveBeenCalled();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Confirm revoke" })));

    await waitFor(() => expect(onRevokeInvitation).toHaveBeenCalledWith("i1"));
  });

  it("creates a multi-use Space invitation and displays usage counts", async () => {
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
    const onInvite = vi.fn(async () => ({
      url: "http://neha.test/space-invite#team-secret",
      invitation: multi,
    }));
    const view = renderSection({
      invitations: [multi, unlimited],
      onInvite,
    });

    expect(view.getByText("2 / 10 used")).toBeTruthy();
    expect(view.getByText("3 used · Unlimited")).toBeTruthy();

    openForm(view);
    flush(() =>
      fireEvent.change(view.getByLabelText("Uses"), {
        target: { value: "10" },
      }),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Create invitation" })));

    await waitFor(() => expect(onInvite).toHaveBeenCalledWith("", 10));
  });

  it("submits the invitation form on Enter", async () => {
    const onInvite = vi.fn(async () => ({ url: null, invitation }));
    const view = renderSection({ onInvite });
    openForm(view);
    const input = view.getByRole("textbox", { name: /For \(optional\)/ });
    flush(() => fireEvent.input(input, { target: { value: "Design" } }));
    flush(() => fireEvent.submit(input.closest("form") as HTMLFormElement));
    await waitFor(() => expect(onInvite).toHaveBeenCalledWith("Design", 1));
  });
});
