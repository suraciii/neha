import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Card, SpaceInvitation } from "@/shared/api";
import { ApiError, api } from "@/shared/http";

import { setLocale } from "@/shared/i18n";
import InvitationCard from "./InvitationCard";

const invitationId = "0190a5b0-0000-7000-8000-000000000010";
const createdBy = "0190a5b0-0000-7000-8000-000000000011";
const boardId = "0190a5b0-0000-7000-8000-000000000012";

function card(overrides: Record<string, unknown> = {}): Card {
  return {
    kind: "invitation",
    input: {
      invitation_id: invitationId,
      created_by: createdBy,
      max_uses: 1,
      expires_at: new Date(2027, 0, 1, 12).getTime() * 1_000,
      landing_kind: "board",
      landing_id: boardId,
      landing_title: "Launch Board",
      ...overrides,
    },
  };
}

function invitation(overrides: Partial<SpaceInvitation> = {}): SpaceInvitation {
  return {
    id: invitationId,
    created_at: new Date(2026, 0, 1, 12).getTime() * 1_000,
    expires_at: new Date(2027, 0, 1, 12).getTime() * 1_000,
    status: "pending",
    label: null,
    max_uses: 1,
    use_count: 0,
    kind: "link",
    can_manage: true,
    ...overrides,
  };
}

function clipboard() {
  const writeText = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText },
  });
  return writeText;
}

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
  vi.restoreAllMocks();
  Reflect.deleteProperty(navigator, "clipboard");
  Reflect.deleteProperty(window, "nehaDesktop");
});

describe("InvitationCard", () => {
  it("reads the live status and offers copy and revoke only to a pending manager", async () => {
    const status = vi.spyOn(api, "spaceInvitationStatus").mockResolvedValue(invitation());
    const view = render(() => <InvitationCard card={card()} peopleEvents={0} />);

    await waitFor(() =>
      expect(view.container.querySelector(".invitation-card__status")).toBeTruthy(),
    );
    expect(status).toHaveBeenCalledWith(invitationId);
    expect(view.container.textContent).toContain(
      "Invite to collaborate on the Board “Launch Board”",
    );
    expect(view.container.textContent).toContain("Single use");
    expect(view.container.textContent).toContain("Valid until");
    expect(view.container.textContent).toContain("Pending");
    expect(view.getByRole("button", { name: "Copy link" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Revoke" })).toBeTruthy();
  });

  it("renders a Bot landing invitation title", async () => {
    vi.spyOn(api, "spaceInvitationStatus").mockResolvedValue(invitation());
    const view = render(() => (
      <InvitationCard
        card={card({ landing_kind: "bot", landing_title: "Physics Tutor" })}
        peopleEvents={0}
      />
    ));

    await waitFor(() => expect(view.getByText("Pending")).toBeTruthy());
    expect(view.container.textContent).toContain("Invite to use Bot “Physics Tutor”");
  });

  it("keeps a pending invitation read-only for a viewer who cannot manage it", async () => {
    vi.spyOn(api, "spaceInvitationStatus").mockResolvedValue(invitation({ can_manage: false }));
    const view = render(() => <InvitationCard card={card()} peopleEvents={0} />);

    await waitFor(() => expect(view.container.textContent).toContain("Pending"));
    expect(view.queryByRole("button", { name: "Copy link" })).toBeNull();
    expect(view.queryByRole("button", { name: "Revoke" })).toBeNull();
  });

  it.each([
    ["used", "Used"],
    ["expired", "Expired"],
    ["revoked", "Revoked"],
    ["declined", "Declined"],
  ])("shows the %s status without pending actions", async (status, label) => {
    vi.spyOn(api, "spaceInvitationStatus").mockResolvedValue(invitation({ status }));
    const view = render(() => <InvitationCard card={card()} peopleEvents={0} />);

    await waitFor(() =>
      expect(view.container.querySelector(".invitation-card__status")?.textContent).toBe(label),
    );
    expect(view.queryByRole("button", { name: "Copy link" })).toBeNull();
    expect(view.queryByRole("button", { name: "Revoke" })).toBeNull();
  });

  it("shows the Chinese status labels the contract names", async () => {
    flush(() => setLocale("zh-CN"));
    const labels: [string, string][] = [
      ["pending", "待使用"],
      ["used", "已使用"],
      ["expired", "已过期"],
      ["revoked", "已撤销"],
      ["declined", "已拒绝"],
    ];
    for (const [status, label] of labels) {
      vi.spyOn(api, "spaceInvitationStatus").mockResolvedValue(invitation({ status }));
      const view = render(() => <InvitationCard card={card()} peopleEvents={0} />);
      await waitFor(() =>
        expect(view.container.querySelector(".invitation-card__status")?.textContent).toBe(label),
      );
      view.unmount();
    }
  });

  it("copies a link fetched at click time without putting the URL in the card text", async () => {
    const url = "https://neha.test/space-invite#secret-token-value";
    const status = vi.spyOn(api, "spaceInvitationStatus").mockResolvedValue(invitation());
    const getUrl = vi.spyOn(api, "spaceInvitationUrl").mockResolvedValue({ url });
    const writeText = clipboard();
    const view = render(() => <InvitationCard card={card()} peopleEvents={0} />);
    await waitFor(() => expect(view.getByRole("button", { name: "Copy link" })).toBeTruthy());

    flush(() => fireEvent.click(view.getByRole("button", { name: "Copy link" })));
    await waitFor(() => expect(getUrl).toHaveBeenCalledWith(invitationId));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(url));
    await waitFor(() => expect(view.container.textContent).toContain("Link copied"));
    expect(
      view.container.querySelector(".invitation-card__actions [role='status']")?.textContent,
    ).toBe("Link copied");
    expect(view.container.textContent).not.toContain(url);
    expect(view.container.textContent).not.toContain("secret-token-value");
    expect(status).toHaveBeenCalledTimes(1);
  });

  it("shows a quiet error when the link cannot be copied and keeps the card readable", async () => {
    vi.spyOn(api, "spaceInvitationStatus").mockResolvedValue(invitation());
    vi.spyOn(api, "spaceInvitationUrl").mockRejectedValue(
      new ApiError(409, "conflict", "not pending"),
    );
    clipboard();
    const view = render(() => <InvitationCard card={card()} peopleEvents={0} />);
    await waitFor(() => expect(view.getByRole("button", { name: "Copy link" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("button", { name: "Copy link" })));
    await waitFor(() =>
      expect(view.container.textContent).toContain("The link could not be copied"),
    );
    expect(view.container.querySelector(".invitation-card")?.textContent).toContain("Pending");
  });

  it("confirms before revoking and shows the revoked status after the write", async () => {
    let revoked = false;
    const status = vi
      .spyOn(api, "spaceInvitationStatus")
      .mockImplementation(async () =>
        revoked ? invitation({ status: "revoked", can_manage: false }) : invitation(),
      );
    const revoke = vi.spyOn(api, "revokeSpaceInvitation").mockImplementation(async () => {
      revoked = true;
    });
    const view = render(() => <InvitationCard card={card()} peopleEvents={0} />);
    await waitFor(() => expect(view.getByRole("button", { name: "Revoke" })).toBeTruthy());

    flush(() => fireEvent.click(view.getByRole("button", { name: "Revoke" })));
    await waitFor(() => expect(view.container.querySelector(".inline-confirm")).toBeTruthy());
    expect(revoke).not.toHaveBeenCalled();
    expect(view.container.textContent).toContain(
      "The invitation link stops working after it is revoked.",
    );
    const confirm = view.container.querySelector<HTMLButtonElement>(".inline-confirm .btn--danger");
    if (confirm === null) throw new Error("no confirm revoke control");
    flush(() => fireEvent.click(confirm));
    await waitFor(() => expect(revoke).toHaveBeenCalledWith(invitationId));
    await waitFor(() =>
      expect(view.container.querySelector(".invitation-card__status")?.textContent).toBe("Revoked"),
    );
    expect(view.queryByRole("button", { name: "Revoke" })).toBeNull();
    expect(view.queryByRole("button", { name: "Copy link" })).toBeNull();
    expect(status.mock.calls.length).toBeGreaterThanOrEqual(1);
  });

  it("shows a safe fallback when the status read answers 404", async () => {
    vi.spyOn(api, "spaceInvitationStatus").mockRejectedValue(
      new ApiError(404, "not_found", "no such object"),
    );
    const view = render(() => <InvitationCard card={card()} peopleEvents={0} />);
    await waitFor(() =>
      expect(view.container.textContent).toContain("This invitation is no longer available."),
    );
    expect(view.container.querySelector(".invitation-card__status")).toBeNull();
    expect(view.queryByRole("button")).toBeNull();
  });

  it("rereads the status when an invitation event arrives", async () => {
    const status = vi
      .spyOn(api, "spaceInvitationStatus")
      .mockResolvedValueOnce(invitation())
      .mockResolvedValueOnce(invitation({ status: "used", can_manage: false }));
    const [events, setEvents] = createSignal(0);
    const view = render(() => <InvitationCard card={card()} peopleEvents={events()} />);
    await waitFor(() => expect(view.container.textContent).toContain("Pending"));

    flush(() => setEvents(1));
    await waitFor(() => expect(status).toHaveBeenCalledTimes(2));
    await waitFor(() =>
      expect(view.container.querySelector(".invitation-card__status")?.textContent).toBe("Used"),
    );
    expect(view.queryByRole("button")).toBeNull();
  });

  it("shows a quiet error when the clipboard refuses the link and keeps the card readable", async () => {
    const url = "https://neha.test/space-invite#secret-token-value";
    vi.spyOn(api, "spaceInvitationStatus").mockResolvedValue(invitation());
    vi.spyOn(api, "spaceInvitationUrl").mockResolvedValue({ url });
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText: vi.fn().mockRejectedValue(new Error("clipboard refused")) },
    });
    const view = render(() => <InvitationCard card={card()} peopleEvents={0} />);
    const copy = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: "Copy link" }),
    );
    flush(() => fireEvent.click(copy));
    await waitFor(() =>
      expect(view.container.textContent).toContain("The link could not be copied"),
    );
    expect(view.container.querySelector(".invitation-card")?.textContent).toContain("Pending");
    expect(view.container.textContent).not.toContain(url);
    expect(view.container.textContent).not.toContain("secret-token-value");
    await waitFor(() => expect(copy.disabled).toBe(false));
  });

  it("keeps the pending state and reports a refused revoke", async () => {
    const status = vi.spyOn(api, "spaceInvitationStatus").mockResolvedValue(invitation());
    const revoke = vi
      .spyOn(api, "revokeSpaceInvitation")
      .mockRejectedValue(new ApiError(403, "forbidden", "cannot revoke"));
    const view = render(() => <InvitationCard card={card()} peopleEvents={0} />);
    await waitFor(() => expect(view.getByRole("button", { name: "Revoke" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("button", { name: "Revoke" })));
    await waitFor(() => expect(view.container.querySelector(".inline-confirm")).toBeTruthy());
    const confirm = view.container.querySelector<HTMLButtonElement>(".inline-confirm .btn--danger");
    if (confirm === null) throw new Error("no confirm revoke control");
    flush(() => fireEvent.click(confirm));
    await waitFor(() => expect(revoke).toHaveBeenCalledWith(invitationId));
    await waitFor(() =>
      expect(view.container.textContent).toContain("The invitation could not be revoked"),
    );
    expect(status).toHaveBeenCalledTimes(2);
    expect(view.container.querySelector(".invitation-card__status")?.textContent).toBe("Pending");
    expect(view.getByRole("button", { name: "Copy link" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Revoke" })).toBeTruthy();
  });

  it("coalesces events during an in-flight read into one follow-up", async () => {
    let resolveInitial!: (value: SpaceInvitation) => void;
    let resolveFollowUp!: (value: SpaceInvitation) => void;
    const status = vi
      .spyOn(api, "spaceInvitationStatus")
      .mockImplementationOnce(() => Promise.resolve(invitation()))
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolveInitial = resolve;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolveFollowUp = resolve;
          }),
      );
    const [events, setEvents] = createSignal(0);
    const view = render(() => <InvitationCard card={card()} peopleEvents={events()} />);
    await waitFor(() => expect(view.container.textContent).toContain("Pending"));
    expect(status).toHaveBeenCalledTimes(1);

    flush(() => setEvents(1));
    await waitFor(() => expect(status).toHaveBeenCalledTimes(2));
    flush(() => setEvents(2));
    await Promise.resolve();
    flush(() => setEvents(3));
    await Promise.resolve();
    expect(status).toHaveBeenCalledTimes(2);

    resolveInitial(invitation());
    await waitFor(() => expect(status).toHaveBeenCalledTimes(3));
    resolveFollowUp(invitation({ status: "used", can_manage: false }));
    await waitFor(() =>
      expect(view.container.querySelector(".invitation-card__status")?.textContent).toBe("Used"),
    );
    expect(status).toHaveBeenCalledTimes(3);
    expect(view.queryByRole("button", { name: "Copy link" })).toBeNull();
  });

  it("keeps revoked after a stale pending read and converges on the follow-up", async () => {
    let resolveStale!: (value: SpaceInvitation) => void;
    let resolveFollowUp!: (value: SpaceInvitation) => void;
    const status = vi
      .spyOn(api, "spaceInvitationStatus")
      .mockResolvedValueOnce(invitation())
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolveStale = resolve;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolveFollowUp = resolve;
          }),
      );
    const revoke = vi.spyOn(api, "revokeSpaceInvitation").mockResolvedValue(undefined);
    const [events, setEvents] = createSignal(0);
    const view = render(() => <InvitationCard card={card()} peopleEvents={events()} />);
    await waitFor(() => expect(view.getByRole("button", { name: "Revoke" })).toBeTruthy());
    expect(status).toHaveBeenCalledTimes(1);

    // An event starts a status read that is still pending when revoke lands.
    flush(() => setEvents(1));
    await waitFor(() => expect(status).toHaveBeenCalledTimes(2));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Revoke" })));
    await waitFor(() => expect(view.container.querySelector(".inline-confirm")).toBeTruthy());
    const confirm = view.container.querySelector<HTMLButtonElement>(".inline-confirm .btn--danger");
    if (confirm === null) throw new Error("no confirm revoke control");
    flush(() => fireEvent.click(confirm));
    await waitFor(() => expect(revoke).toHaveBeenCalledWith(invitationId));
    await waitFor(() =>
      expect(view.container.querySelector(".invitation-card__status")?.textContent).toBe("Revoked"),
    );
    expect(view.queryByRole("button", { name: "Copy link" })).toBeNull();

    // The older pending answer arrives first and must not restore pending/actions.
    resolveStale(invitation({ status: "pending", can_manage: true }));
    await waitFor(() => expect(status).toHaveBeenCalledTimes(3));
    expect(view.container.querySelector(".invitation-card__status")?.textContent).toBe("Revoked");
    expect(view.queryByRole("button", { name: "Copy link" })).toBeNull();

    resolveFollowUp(invitation({ status: "revoked", can_manage: false }));
    await Promise.resolve();
    flush();
    expect(status).toHaveBeenCalledTimes(3);
    expect(view.container.querySelector(".invitation-card__status")?.textContent).toBe("Revoked");
    expect(view.queryByRole("button", { name: "Copy link" })).toBeNull();
  });

  it("drops a queued follow-up when the Card unmounts in flight", async () => {
    let resolveFirst!: (value: SpaceInvitation) => void;
    let calls = 0;
    const status = vi.spyOn(api, "spaceInvitationStatus").mockImplementation(() => {
      calls += 1;
      if (calls === 1) return Promise.resolve(invitation());
      return new Promise((resolve) => {
        resolveFirst = resolve;
      });
    });
    const [events, setEvents] = createSignal(0);
    const view = render(() => <InvitationCard card={card()} peopleEvents={events()} />);
    await waitFor(() => expect(view.container.textContent).toContain("Pending"));
    flush(() => setEvents(1));
    await waitFor(() => expect(status).toHaveBeenCalledTimes(2));
    flush(() => setEvents(2));
    view.unmount();
    resolveFirst(invitation({ status: "pending" }));
    await Promise.resolve();
    flush();
    await Promise.resolve();
    expect(status).toHaveBeenCalledTimes(2);
  });

  it("ignores a stale status answer after the Card names another invitation", async () => {
    const otherId = "0190a5b0-0000-7000-8000-000000000020";
    let resolveFirst!: (value: SpaceInvitation) => void;
    const status = vi.spyOn(api, "spaceInvitationStatus").mockImplementation((id) => {
      if (id === invitationId) {
        return new Promise((resolve) => {
          resolveFirst = resolve;
        });
      }
      return Promise.resolve(invitation({ id: otherId, status: "used", can_manage: false }));
    });
    const [current, setCurrent] = createSignal(card());
    const view = render(() => <InvitationCard card={current()} peopleEvents={0} />);
    await waitFor(() => expect(status).toHaveBeenCalledWith(invitationId));
    flush(() => setCurrent(card({ invitation_id: otherId })));
    await waitFor(() =>
      expect(view.container.querySelector(".invitation-card__status")?.textContent).toBe("Used"),
    );
    resolveFirst(invitation({ status: "expired" }));
    await Promise.resolve();
    flush();
    expect(view.container.querySelector(".invitation-card__status")?.textContent).toBe("Used");
    expect(status).toHaveBeenCalledTimes(2);
  });

  it("falls back to the Card placeholder for malformed input without calling the Space", () => {
    const status = vi.spyOn(api, "spaceInvitationStatus");
    const view = render(() => (
      <InvitationCard card={card({ token: "never-shown" })} peopleEvents={0} />
    ));
    expect(view.container.textContent).toContain("This card cannot be shown.");
    expect(view.container.textContent).not.toContain("never-shown");
    expect(status).not.toHaveBeenCalled();

    const plainTitle = render(() => (
      <InvitationCard
        card={card({ landing_kind: undefined, landing_id: undefined, landing_title: "Launch" })}
        peopleEvents={0}
      />
    ));
    expect(plainTitle.container.textContent).toContain("This card cannot be shown.");
    expect(status).not.toHaveBeenCalled();

    const withNull = render(() => <InvitationCard card={card({ label: null })} peopleEvents={0} />);
    expect(withNull.container.textContent).toContain("This card cannot be shown.");
    expect(status).not.toHaveBeenCalled();
  });
});
