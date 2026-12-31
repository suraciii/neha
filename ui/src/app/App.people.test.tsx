// Cross-surface People & Space departure coordination: live record events for
// invitations and role changes flowing through the App shell into Settings,
// and leaving a subdomain Space (service-worker cache purge + host redirect).
import { fireEvent, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { SpaceInvitation } from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import { browserLocation } from "@/shared/lib/navigation";
import { space } from "@/test/fakeSpace";
import {
  button,
  openSettingsSection,
  panelText,
  record,
  renderApp,
  settingsSection,
  useView,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

type View = ReturnType<typeof renderApp>;

function pendingInvitation(id = "inv7", label = ""): SpaceInvitation {
  return {
    id,
    label,
    created_at: new Date(2026, 0, 1, 12).getTime() * 1_000,
    expires_at: new Date(2026, 0, 8, 12).getTime() * 1_000,
    status: "pending",
    max_uses: 0,
    use_count: 0,
  };
}

function getDialog(view: View): HTMLElement {
  return within(view.baseElement).getByRole("dialog");
}

function press(view: View, text: string) {
  fireEvent.click(button(view, text));
}

function listRow(view: View, name: string): HTMLElement {
  const membersHeading = within(getDialog(view)).getByRole("heading", {
    level: 3,
    name: "Members",
  });
  const list = membersHeading.parentElement?.nextElementSibling;
  const rows = list ? Array.from(list.children) : [];
  const row = rows.find((known) => (known.textContent ?? "").includes(name)) as
    | HTMLElement
    | undefined;
  if (!row) throw new Error(`no ${name} row in the view`);
  return row;
}

async function openSettings(section = "Members"): Promise<View> {
  const view = renderApp();
  await openSettingsSection(view, section === "Invitations" ? "Members" : section);
  await waitFor(() => expect(getDialog(view).getAttribute("aria-busy")).toBe("false"));
  if (section === "Invitations") flush(() => press(view, "Invite member"));
  return view;
}

describe("Settings Members and Invitations", () => {
  useView();

  it("drops the one-time panel when another Admin revokes its invitation", async () => {
    const view = await openSettings("Invitations");
    press(view, "Create invitation");
    await waitFor(() =>
      expect(
        within(getDialog(view)).getByRole("region", { name: "Invitation created" }),
      ).toBeTruthy(),
    );

    // Another Admin revokes the invitation this page created while leaving a
    // different one pending; the event makes this client read People again.
    button(view, "Done").focus();
    space.invitations = [pendingInvitation("inv8")];
    record("neha.invitation.changed", {});
    await waitFor(() =>
      expect(
        within(getDialog(view)).queryByRole("region", { name: "Invitation created" }),
      ).toBeNull(),
    );
    expect(panelText(view, "Members")).toContain("Invitation link 01");
    await waitFor(() => expect(document.activeElement).toBe(button(view, "Invite member")));
  });

  it("reads the Users again when another client moves a role", async () => {
    const view = await openSettings("Members");
    expect(listRow(view, "Linus").textContent).toContain("Member");

    space.users = space.users.map((known) =>
      known.id === "u3" ? { ...known, role: "admin" } : known,
    );
    record("neha.user.updated", { user: "u3", role: "admin" });

    await waitFor(() => expect(listRow(view, "Linus").textContent).toContain("Admin"));
  });

  it("follows the reader's own role when another client changes it", async () => {
    space.account.role = "member";
    space.account.is_admin = false;
    space.users = [
      { id: "u1", display_name: "Ada", role: "member", authenticator: false },
      { id: "u2", display_name: "Grace", role: "owner", authenticator: false },
    ];
    const view = await openSettings("Members");
    expect(() => settingsSection(view, "Invitations")).toThrow();

    space.account.role = "admin";
    space.account.is_admin = true;
    space.users = space.users.map((known) =>
      known.id === "u1" ? { ...known, role: "admin" } : known,
    );
    record("neha.user.updated", { user: "u1", role: "admin" });

    await waitFor(() => expect(button(view, "Invite member")).toBeTruthy());
  });

  it("leaves a subdomain Space for the root Space list with the cleanup notice", async () => {
    space.hosted = true;
    space.yourSpacesUrl = "https://neha.test";
    space.spaceName = "Work";
    space.account.role = "member";
    space.account.is_admin = false;
    space.users = [
      { id: "u1", display_name: "Ada", role: "member", authenticator: false },
      { id: "u2", display_name: "Grace", role: "owner", authenticator: false },
      { id: "u3", display_name: "Linus", role: "member", authenticator: false },
    ];
    vi.spyOn(api, "leaveImpact").mockResolvedValue({
      owned_bots: 0,
      shared_bots: 0,
      affected_other_automations: 0,
      shared_pages_to_archive: 0,
      private_pages_deleted: 0,
      groups_needing_successor: 0,
      open_tasks_to_cancel: 0,
    });
    const leave = vi
      .spyOn(api, "leaveSpace")
      .mockRejectedValue(new ApiError(503, "cleanup_pending", "cleanup continues"));
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    let releaseCache = () => {};
    const cacheDelete = new Promise<void>((resolve) => {
      releaseCache = resolve;
    });
    const deleted: string[] = [];
    vi.stubGlobal("caches", {
      keys: async () => ["neha-shell-v10"],
      open: async () => ({
        delete: async (key: string) => {
          deleted.push(key);
          await cacheDelete;
          return true;
        },
      }),
    });
    try {
      const view = await openSettings("Members");

      flush(() => fireEvent.click(button(view, "Leave Space")));
      await waitFor(() => expect(button(view, "Confirm leave")).toBeTruthy());
      expect(panelText(view, "Members")).toContain("Leave “Work”?");
      press(view, "Confirm leave");
      await waitFor(() => expect(leave).toHaveBeenCalledOnce());
      // The navigation must not cancel the in-flight cache delete that keeps
      // the departed Space's name out of the next visit.
      expect(assign).not.toHaveBeenCalled();
      releaseCache();
      await waitFor(() =>
        expect(assign).toHaveBeenCalledWith(
          "https://neha.test/console/spaces?notice=leave_pending",
        ),
      );
      expect(deleted).toContain("/");
      expect(deleted).toContain("/manifest.webmanifest");
    } finally {
      releaseCache();
      vi.unstubAllGlobals();
    }
  });
});
