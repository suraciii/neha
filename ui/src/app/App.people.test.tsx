import { fireEvent, waitFor, within } from "@solidjs/testing-library";
import qrcode from "qrcode-generator";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { SpaceInvitation } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import { closeShortcutLayer } from "@/shared/lib/interaction";
import { browserLocation } from "@/shared/lib/navigation";
import { space } from "@/test/fakeSpace";
import {
  button,
  element,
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

// The invitation the fake Space holds, with the dates its creates use.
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

// The invitation label field in the Members section's Invitations form.
function inviteLabel(view: View): HTMLInputElement {
  const input = view.baseElement.querySelector<HTMLInputElement>(".settings-invite-form input");
  if (!input) throw new Error("no invitation label field");
  return input;
}

// Presses a button by what it says.
function press(view: View, text: string) {
  fireEvent.click(button(view, text));
}

// The row one User's name labels.
function userRow(view: View, name: string): HTMLElement {
  const row = Array.from(view.baseElement.querySelectorAll<HTMLElement>(".row")).find((known) =>
    (known.querySelector(".row__name")?.textContent ?? "").includes(name),
  );
  if (!row) throw new Error(`no ${name} row in the view`);
  return row;
}

// The button the test names inside one row.
function rowButton(row: HTMLElement, text: string): HTMLButtonElement {
  const found = Array.from(row.querySelectorAll<HTMLButtonElement>("button")).find(
    (known) => known.textContent?.trim() === text,
  );
  if (!found) throw new Error(`no ${text} button in the row`);
  return found;
}

function chooseRole(view: View, name: string, action: string) {
  const page = within(view.baseElement);
  flush(() => fireEvent.click(page.getByRole("button", { name: `Manage ${name}` })));
  flush(() => fireEvent.click(page.getByRole("menuitem", { name: `${action} ${name}` })));
}

function startTransfer(view: View) {
  flush(() => fireEvent.click(element(view, ".settings-members__transfer summary")));
  press(view, "Transfer Space");
}

// Opens the Settings surface on the section the test names: Providers, Models,
// Computers, Members (which holds Invitations for Admins), or the catalog.
async function openSettings(section = "Providers"): Promise<View> {
  const view = renderApp();
  await openSettingsSection(view, section === "Invitations" ? "Members" : section);
  await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
  if (section === "Invitations") flush(() => press(view, "Invite member"));
  return view;
}

describe("Settings Members and Invitations", () => {
  useView();

  it("lists every User with the role each holds and marks the reader", async () => {
    const view = await openSettings("Members");

    // The signed-in User is marked, and every role reads in the User's words.
    expect(userRow(view, "Ada").textContent).toContain("(you)");
    expect(userRow(view, "Ada").textContent).toContain("Owner");
    expect(userRow(view, "Grace").textContent).toContain("Admin");
    expect(userRow(view, "Linus").textContent).toContain("Member");
    // Every signed-in User reads the list.
    expect(space.asked).toContain("user_list");
    // The Owner cannot remove or leave themselves; they transfer ownership instead.
    expect(() => button(view, "Leave Space")).toThrow();
    expect(() =>
      within(userRow(view, "Ada")).getByRole("button", { name: "Manage Ada" }),
    ).toThrow();
  });

  it("offers no switch that turns off a new Member's Primary Bot", async () => {
    const view = await openSettings("Models");

    // Every Member keeps a built-in Primary Bot, so the Space's model policies
    // list no such switch for an Admin to turn off: the one policy here is
    // whether Members may connect their own Providers.
    expect(space.asked).toContain("space_settings");
    expect(view.baseElement.querySelector('input[name="welcome_bot"]')).toBeNull();
    expect(panelText(view, "Models")).not.toContain("Create a Bot for new Members");
    expect(view.baseElement.querySelector('input[name="allow_personal_providers"]')).toBeTruthy();
  });

  it("shows a loading state until the Space policies arrive", async () => {
    const view = renderApp();
    // Let the workspace boot finish so the held call is the policy row's
    // own read.
    await waitFor(() => expect(space.asked.length).toBeGreaterThan(0));
    const release = space.holdCommand("space_settings");
    await openSettingsSection(view, "Models");

    expect(panelText(view, "Models")).toContain("Loading");
    expect(view.baseElement.querySelector('input[name="allow_personal_providers"]')).toBeNull();
    release();
    await waitFor(() =>
      expect(
        view.baseElement.querySelector<HTMLInputElement>('input[name="allow_personal_providers"]')
          ?.checked,
      ).toBe(true),
    );
  });

  it("shows a local read error instead of unconfirmed defaults when policies fail", async () => {
    space.account.is_admin = false;
    space.account.role = "member";
    space.refuse.space_settings = new Error("the Space could not read its policies");
    const view = await openSettings("Models");

    await waitFor(() => expect(panelText(view, "Models")).toContain("This could not be read."));
    expect(view.baseElement.querySelector('input[name="allow_personal_providers"]')).toBeNull();
  });

  it("lists only pending links under readable names and creates a labelled link", async () => {
    space.invitations = [
      pendingInvitation("inv7", "Alice"),
      { ...pendingInvitation("inv8"), max_uses: 1 },
    ];
    const view = await openSettings("Members");

    // An unnamed link gets a readable number, and every pending row names its
    // own use and expiry instead of a status pill.
    expect(userRow(view, "Alice").textContent).toMatch(/0 used · Unlimited · Expires .+ · 12:00/);
    expect(userRow(view, "Invitation link 02").textContent).toMatch(
      /Single use · Expires .+ · 12:00/,
    );

    flush(() => press(view, "Invite member"));
    expect(panelText(view, "Members")).toContain("Note (optional)");
    const input = inviteLabel(view);

    flush(() => fireEvent.input(input, { target: { value: " Alice " } }));
    press(view, "Create invitation");

    await waitFor(() =>
      expect(space.invitationCreates).toContainEqual({ label: "Alice", secret: "secret1" }),
    );
    await waitFor(() => expect(space.invitations).toHaveLength(3));
    expect(space.invitations.map((known) => known.id)).toEqual(["inv1", "inv7", "inv8"]);
    // The answer owns the page until Done; the next form starts empty.
    await waitFor(() => expect(button(view, "Done")).toBeTruthy());
    flush(() => press(view, "Done"));
    expect(panelText(view, "Members")).toContain("Alice");
    flush(() => press(view, "Invite member"));
    expect(inviteLabel(view).value).toBe("");

    // The Space judges the label: a label of exactly its bound goes out as
    // typed, and the field caps nothing a wide character would shorten.
    const widest = "😀".repeat(64);
    flush(() => fireEvent.input(inviteLabel(view), { target: { value: widest } }));
    press(view, "Create invitation");
    await waitFor(() =>
      expect(space.invitationCreates).toContainEqual({ label: widest, secret: "secret2" }),
    );
    await waitFor(() => expect(button(view, "Done")).toBeTruthy());
    flush(() => press(view, "Done"));
    flush(() => press(view, "Invite member"));

    // An empty label stays on the command every Space speaks.
    expect(inviteLabel(view).value).toBe("");
    press(view, "Create invitation");
    await waitFor(() =>
      expect(space.invitationCreates).toContainEqual({ label: "", secret: "secret3" }),
    );
  });

  it("makes an invitation and shows its link and QR code once", async () => {
    const view = await openSettings("Invitations");
    press(view, "Create invitation");

    await waitFor(() => expect(space.invitationSeq).toBe(1));
    // The link is this Space's invitation page carrying the one-time secret.
    await waitFor(() =>
      expect(view.baseElement.querySelector(".invite__link")?.textContent).toBe(
        `${location.origin}/space-invite#secret1`,
      ),
    );
    // The QR code is an inline SVG drawing the code's own modules.
    const qr = view.baseElement.querySelector('svg[role="img"]');
    expect(qr?.getAttribute("aria-label")).toBe("Invitation QR code");
    expect(qr?.querySelector("path")?.getAttribute("d")).not.toBe("");
    // The creation screen shows the link and QR code and explains that the
    // link can still be copied from the pending list while active.
    const panel = panelText(view, "Members");
    expect(panel).toContain("copy the link again from the list");
    expect(panel).toContain("Invitation link 01");
    expect(panel).toContain("0 used · Unlimited");
    expect(panel).toMatch(/Expires .+ · 12:00/);
    expect(() => button(view, "Revoke link")).not.toThrow();
    // One create answers with one panel.
    expect(view.baseElement.querySelectorAll(".invite")).toHaveLength(1);

    // Done puts the answer away; the pending link stays in the list without
    // its secret.
    flush(() => press(view, "Done"));
    expect(view.baseElement.querySelector(".invite")).toBeNull();
    expect(userRow(view, "Invitation link 01").textContent).toMatch(/Expires .+ · 12:00/);
    expect(view.baseElement.textContent).not.toContain("secret1");
  });

  it("keeps Escape on the invitation page during and after creation", async () => {
    const view = await openSettings("Invitations");
    const release = space.holdCommand("invitation_create");
    press(view, "Create invitation");

    await waitFor(() => expect(button(view, "Working…").disabled).toBe(true));
    flush(() => closeShortcutLayer());
    expect(view.baseElement.querySelector(".settings-invite-form")).toBeTruthy();
    release();
    await waitFor(() => expect(button(view, "Done")).toBeTruthy());
    expect(view.baseElement.querySelector(".invite__link")).toBeTruthy();
    flush(() => closeShortcutLayer());
    await waitFor(() => expect(button(view, "Invite member")).toBeTruthy());
    expect(view.baseElement.querySelector(".invite__link")).toBeNull();
  });

  it("offers no direct username mode when the Deployment does not enable direct invitations", async () => {
    const view = await openSettings("Invitations");
    expect(() => button(view, "By username")).toThrow();
    expect(panelText(view, "Members")).not.toContain("Invitation kind");
    press(view, "Create invitation");
    await waitFor(() =>
      expect(space.invitationCreates).toContainEqual({ label: "", secret: "secret1" }),
    );
  });

  it("keeps the one-time link until Done instead of replacing it from the header", async () => {
    const view = await openSettings("Invitations");
    press(view, "Create invitation");
    await waitFor(() =>
      expect(view.baseElement.querySelector(".invite__link")?.textContent).toBe(
        `${location.origin}/space-invite#secret1`,
      ),
    );

    // While the answer is on screen the header action is Done: no second
    // create can take the link away without the reader first dismissing it.
    expect(button(view, "Done")).toBeTruthy();
    expect(() => button(view, "Invite member")).toThrow();
    expect(() => button(view, "Create invitation")).toThrow();

    flush(() => press(view, "Done"));
    await waitFor(() => expect(view.baseElement.querySelector(".invite__link")).toBeNull());
    expect(space.invitations).toHaveLength(1);

    flush(() => press(view, "Invite member"));
    press(view, "Create invitation");
    await waitFor(() =>
      expect(view.baseElement.querySelector(".invite__link")?.textContent).toBe(
        `${location.origin}/space-invite#secret2`,
      ),
    );
    expect(space.invitations).toHaveLength(2);
    expect(space.invitations.every((known) => known.status === "pending")).toBe(true);
  });

  it("copies the one-time link", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    try {
      const view = await openSettings("Invitations");
      press(view, "Create invitation");
      await waitFor(() => expect(view.baseElement.querySelector(".invite__link")).toBeTruthy());

      flush(() =>
        fireEvent.click(within(view.baseElement).getByRole("button", { name: "Copy link" })),
      );
      await waitFor(() =>
        expect(writeText).toHaveBeenCalledWith(`${location.origin}/space-invite#secret1`),
      );
      await waitFor(() =>
        expect(within(view.baseElement).getByRole("button", { name: "Link copied" })).toBeTruthy(),
      );
    } finally {
      Reflect.deleteProperty(navigator, "clipboard");
    }
  });

  it("shows how to get a link when the answer carries no secret", async () => {
    space.redactInvitation = true;
    const view = await openSettings("Invitations");
    press(view, "Create invitation");

    await waitFor(() =>
      expect(view.baseElement.textContent).toContain(
        "That link was already shown and cannot be shown again.",
      ),
    );
    expect(view.baseElement.querySelector(".invite__link")).toBeNull();
    expect(view.baseElement.querySelector('svg[role="img"]')).toBeNull();
  });

  it("draws the QR code the link makes, with a quiet zone", async () => {
    const view = await openSettings("Invitations");
    press(view, "Create invitation");
    await waitFor(() => expect(view.baseElement.querySelector(".invite__link")).toBeTruthy());

    const link = `${location.origin}/space-invite#secret1`;
    const expected = qrcode(0, "M");
    expected.addData(link);
    expected.make();
    const count = expected.getModuleCount();
    const quiet = 4;
    const modules: string[] = [];
    for (let row = 0; row < count; row += 1) {
      for (let col = 0; col < count; col += 1) {
        if (expected.isDark(row, col)) modules.push(`M${col + quiet} ${row + quiet}h1v1h-1z`);
      }
    }
    const svg = view.baseElement.querySelector('svg[role="img"]');
    expect(svg?.getAttribute("viewBox")).toBe(`0 0 ${count + quiet * 2} ${count + quiet * 2}`);
    expect(svg?.querySelector("path")?.getAttribute("d")).toBe(modules.join(""));
  });

  it("drops the one-time panel when another Admin revokes its invitation", async () => {
    const view = await openSettings("Invitations");
    press(view, "Create invitation");
    await waitFor(() => expect(view.baseElement.querySelector(".invite__link")).toBeTruthy());

    // Another Admin revokes the invitation this page created while leaving a
    // different one pending; the event makes this client read People again.
    button(view, "Done").focus();
    space.invitations = [pendingInvitation("inv8")];
    record("neha.invitation.changed", {});
    await waitFor(() => expect(view.baseElement.querySelector(".invite__link")).toBeNull());
    expect(panelText(view, "Members")).toContain("Invitation link 01");
    await waitFor(() => expect(document.activeElement).toBe(button(view, "Invite member")));
  });

  it("warns that a Local Space's link reaches only nearby devices", async () => {
    const view = await openSettings("Invitations");

    expect(panelText(view, "Members")).toContain(
      "A Local Space's link works only from a device that can reach this machine.",
    );
  });

  it("clears the one-time panel when its invitation is revoked from the answer", async () => {
    const view = await openSettings("Invitations");
    press(view, "Create invitation");
    await waitFor(() => expect(view.baseElement.querySelector(".invite__link")).toBeTruthy());

    press(view, "Revoke link");
    await waitFor(() => expect(button(view, "Confirm revoke")).toBeTruthy());
    press(view, "Confirm revoke");
    await waitFor(() => expect(space.invitationRevokes).toHaveLength(1));
    await waitFor(() => expect(view.baseElement.querySelector(".invite__link")).toBeNull());
    expect(space.invitations[0]?.status).toBe("revoked");
    expect(button(view, "Invite member")).toBeTruthy();
    expect(() => button(view, "Done")).toThrow();
    await waitFor(() => expect(document.activeElement).toBe(button(view, "Invite member")));
  });

  it("shows each pending invitation's expiry and revokes only the named one", async () => {
    space.invitations = [pendingInvitation("inv7", "Alice"), pendingInvitation("inv8")];
    const view = await openSettings("Members");

    await waitFor(() => expect(panelText(view, "Members")).toContain("Invitation link 02"));
    expect(panelText(view, "Members")).toMatch(/Expires .+ · 12:00/);

    // The first press arms the revoke; the second takes the invitation away.
    fireEvent.click(rowButton(userRow(view, "Alice"), "Revoke"));
    await waitFor(() => expect(button(view, "Confirm revoke")).toBeTruthy());
    expect(userRow(view, "Alice").textContent).toContain("Revoke “Alice”?");
    expect(space.invitationRevokes).toHaveLength(0);

    fireEvent.click(rowButton(userRow(view, "Alice"), "Confirm revoke"));
    await waitFor(() => expect(space.invitationRevokes).toEqual(["inv7"]));
    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe("Invitation revoked"),
    );
    expect(() => userRow(view, "Alice")).toThrow();
    // The Space keeps the revoked link, so the unnamed pending link keeps its
    // number while the used-up row leaves the page.
    await waitFor(() => expect(userRow(view, "Invitation link 02")).toBeTruthy());
    expect(space.invitations.find((known) => known.id === "inv7")?.status).toBe("revoked");
    await waitFor(() => expect(document.activeElement).toBe(button(view, "Revoke")));
  });

  it("keeps Escape on an armed confirmation when focus is outside it", async () => {
    const view = await openSettings("Members");
    chooseRole(view, "Linus", "Make Admin");
    await waitFor(() => expect(button(view, "Confirm change")).toBeTruthy());
    const outside = settingsSection(view, "Models");
    outside.focus();

    fireEvent.keyDown(outside, { key: "Escape" });

    await waitFor(() => expect(() => button(view, "Confirm change")).toThrow());
    expect(element(view, ".settings")).toBeTruthy();
    expect(space.roleChanges).toHaveLength(0);
  });

  it("changes a Member's role and lists the answer", async () => {
    const view = await openSettings("Members");

    chooseRole(view, "Linus", "Make Admin");
    expect(space.roleChanges).toHaveLength(0);
    press(view, "Confirm change");
    await waitFor(() => expect(space.roleChanges).toEqual([{ user: "u3", role: "admin" }]));
    // The answer's list moves the row to its new role, with the way back.
    await waitFor(() => expect(userRow(view, "Linus").textContent).toContain("Admin"));
    await waitFor(() => expect(element(view, ".dialog__note").textContent).toBe("Role saved"));
    chooseRole(view, "Linus", "Make Member");
    press(view, "Cancel");
    expect(space.roleChanges).toHaveLength(1);
  });

  it("transfers the Space after a confirmation that names the User", async () => {
    const view = await openSettings("Members");

    startTransfer(view);
    // The footer names the User the Space would move to; nothing happens yet.
    await waitFor(() => expect(button(view, "Transfer to Grace?")).toBeTruthy());
    expect(element(view, ".settings-members__transfer .inline-confirm").textContent).toContain(
      "This makes Grace the Space Owner. You become an Admin and keep access.",
    );
    expect(space.transfers).toHaveLength(0);

    fireEvent.click(button(view, "Transfer to Grace?"));
    await waitFor(() => expect(space.transfers).toEqual(["u2"]));
    // The answer moves both roles: Grace owns the Space, and Ada is an Admin.
    await waitFor(() => expect(userRow(view, "Grace").textContent).toContain("Owner"));
    expect(userRow(view, "Ada").textContent).toContain("(you)");
    expect(userRow(view, "Ada").textContent).toContain("Admin");
    // Only the Owner changes roles, and Ada is not the Owner any more.
    await waitFor(() => expect(() => button(view, "Transfer Space")).toThrow());
    expect(() => button(view, "Make Admin")).toThrow();
    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe("Space transferred"),
    );
    await waitFor(() =>
      expect(document.activeElement).toBe(
        element(view, ".settings-members__head .panel__subtitle"),
      ),
    );
    // The Admins still invite right inside Members; switching sections clears
    // the previous section's note.
    await waitFor(() => expect(button(view, "Invite member")).toBeTruthy());
    flush(() => fireEvent.click(settingsSection(view, "Models")));
    await waitFor(() => expect(view.baseElement.querySelector(".dialog__note")).toBeNull());
  });

  it("keeps the last note while a transfer is armed and cancelled", async () => {
    const view = await openSettings("Members");

    chooseRole(view, "Linus", "Make Admin");
    press(view, "Confirm change");
    await waitFor(() => expect(element(view, ".dialog__note").textContent).toBe("Role saved"));
    startTransfer(view);
    await waitFor(() => expect(button(view, "Transfer to Grace?")).toBeTruthy());
    expect(element(view, ".dialog__note").textContent).toBe("Role saved");

    press(view, "Cancel");
    await waitFor(() => expect(button(view, "Transfer Space")).toBeTruthy());
    expect(element(view, ".dialog__note").textContent).toBe("Role saved");
    expect(space.transfers).toHaveLength(0);
  });

  it("lets an Admin invite without offering role changes", async () => {
    space.account.role = "admin";
    space.users = [
      { id: "u1", display_name: "Ada", role: "admin", authenticator: false },
      { id: "u2", display_name: "Grace", role: "owner", authenticator: false },
      { id: "u3", display_name: "Linus", role: "member", authenticator: false },
    ];
    space.invitations = [pendingInvitation()];
    const view = await openSettings("Members");

    expect(userRow(view, "Ada").textContent).toContain("Admin");
    // The Owner's row carries its role, and the Admin changes no role.
    flush(() =>
      fireEvent.click(within(view.baseElement).getByRole("button", { name: "Manage Linus" })),
    );
    expect(within(view.baseElement).queryByRole("menuitem", { name: /^Make / })).toBeNull();
    expect(
      within(view.baseElement).getByRole("menuitem", { name: "Remove from Space Linus" }),
    ).toBeTruthy();
    expect(within(view.baseElement).queryByRole("button", { name: "Manage Ada" })).toBeNull();
    expect(within(view.baseElement).queryByRole("button", { name: "Manage Grace" })).toBeNull();
    expect(() => button(view, "Transfer Space")).toThrow();
    // The Admin may invite and revoke right inside Members.
    await waitFor(() => expect(button(view, "Revoke")).toBeTruthy());
    expect(button(view, "Invite member")).toBeTruthy();
  });

  it("shows a Member the list alone", async () => {
    space.account.role = "member";
    space.account.is_admin = false;
    space.users = [
      { id: "u1", display_name: "Ada", role: "member", authenticator: false },
      { id: "u2", display_name: "Grace", role: "owner", authenticator: false },
      { id: "u3", display_name: "Linus", role: "member", authenticator: false },
    ];
    const view = await openSettings("Members");

    expect(userRow(view, "Ada").textContent).toContain("(you)");
    expect(userRow(view, "Grace").textContent).toContain("Owner");
    expect(view.baseElement.querySelector(".dialog__error")).toBeNull();
    // A Member neither sees nor asks for the invitation controls: their
    // Settings lists no Invitations section at all.
    expect(() => settingsSection(view, "Invitations")).toThrow();
    expect(() => button(view, "Invite member")).toThrow();
    expect(() => button(view, "Create invitation")).toThrow();
    expect(() => button(view, "Revoke")).toThrow();
    expect(() => button(view, "Transfer Space")).toThrow();
    expect(() => button(view, "Edit")).toThrow();
    expect(within(view.baseElement).queryByRole("button", { name: "Manage Ada" })).toBeNull();
    expect(within(view.baseElement).queryByRole("button", { name: "Manage Grace" })).toBeNull();
    expect(space.asked).toContain("user_list");
    // A Member reads the policies but is offered no control for them.
    expect(space.asked).toContain("space_settings");
    flush(() => fireEvent.click(settingsSection(view, "Models")));
    await waitFor(() => expect(panelText(view, "Models")).toContain("For every Member"));
    expect(view.baseElement.querySelector('input[name="welcome_bot"]')).toBeNull();
    expect(view.baseElement.querySelector('input[name="allow_personal_providers"]')).toBeNull();
    expect(space.invitationReads).toBe(0);
    expect(space.invitationCreates).toHaveLength(0);
  });

  it("reads the Users again when another client moves a role", async () => {
    const view = await openSettings("Members");
    expect(userRow(view, "Linus").textContent).toContain("Member");

    // Another client made Linus an Admin: the record says so, and the page
    // reads the list the record now gives.
    space.users = space.users.map((known) =>
      known.id === "u3" ? { ...known, role: "admin" } : known,
    );
    record("neha.user.updated", { user: "u3", role: "admin" });

    await waitFor(() => expect(userRow(view, "Linus").textContent).toContain("Admin"));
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

    // The Space's Owner made the reader an Admin, which the record reports.
    space.account.role = "admin";
    space.account.is_admin = true;
    space.users = space.users.map((known) =>
      known.id === "u1" ? { ...known, role: "admin" } : known,
    );
    record("neha.user.updated", { user: "u1", role: "admin" });

    // The reader may now invite right inside Members without switching tabs.
    await waitFor(() => expect(button(view, "Invite member")).toBeTruthy());
  });

  it("says which role a refused role change needs", async () => {
    const view = await openSettings("Members");
    space.refuse.user_set_role = new ProtocolError(
      "forbidden",
      "only the Space Owner changes a role",
    );
    chooseRole(view, "Linus", "Make Admin");
    press(view, "Confirm change");

    await waitFor(() =>
      expect(element(view, ".dialog__error").textContent).toContain(
        "Only the Space Owner can change roles.",
      ),
    );
  });

  it("says which role a refused invitation needs", async () => {
    const view = await openSettings("Invitations");
    space.refuse.invitation_create = new ProtocolError(
      "forbidden",
      "only the Space Owner or an Admin invites a User",
    );
    press(view, "Create invitation");

    await waitFor(() =>
      expect(element(view, ".dialog__error").textContent).toContain(
        "Only the Space Owner or an Admin can manage invitations.",
      ),
    );
  });

  it("keeps the page's inline error for an invitation that is gone", async () => {
    space.invitations = [pendingInvitation()];
    const view = await openSettings("Members");
    space.refuse.invitation_revoke = new ProtocolError("not_found", "no such invitation");

    await waitFor(() => expect(button(view, "Revoke")).toBeTruthy());
    press(view, "Revoke");
    await waitFor(() => expect(button(view, "Confirm revoke")).toBeTruthy());
    press(view, "Confirm revoke");

    await waitFor(() =>
      expect(element(view, ".dialog__error").textContent).toContain(
        "That record is no longer available.",
      ),
    );
  });

  it("previews what removing a Member cleans up, then removes them", async () => {
    const impact = {
      owned_bots: 2,
      shared_bots: 1,
      affected_other_automations: 1,
      shared_pages_to_archive: 3,
      private_pages_deleted: 2,
      groups_needing_successor: 1,
      open_tasks_to_cancel: 2,
    };
    const preview = vi.spyOn(api, "memberRemoveImpact").mockResolvedValue(impact);
    const remove = vi.spyOn(api, "removeMember").mockImplementation(async (id) => {
      space.users = space.users.filter((known) => known.id !== id);
    });
    const view = await openSettings("Members");

    flush(() =>
      fireEvent.click(within(userRow(view, "Linus")).getByRole("button", { name: "Manage Linus" })),
    );
    flush(() =>
      fireEvent.click(
        within(view.baseElement).getByRole("menuitem", { name: "Remove from Space Linus" }),
      ),
    );
    await waitFor(() => expect(button(view, "Confirm remove")).toBeTruthy());
    expect(preview).toHaveBeenCalledWith("u3");
    expect(remove).not.toHaveBeenCalled();
    const confirmation = element(view, ".settings-members__confirm");
    expect(confirmation.textContent).toContain("Remove Linus from");
    expect(confirmation.textContent).toContain("Owned Bots: 2 Bots, 1 shared");
    expect(confirmation.textContent).toContain("Other Members' Automations: 1 affected");
    expect(confirmation.textContent).toContain("Shared Pages: 3 moved to read-only");
    expect(confirmation.textContent).toContain("Private Pages: 2 will be deleted");
    expect(confirmation.textContent).toContain("Groups needing a new owner: 1 Group");
    expect(confirmation.textContent).toContain("Unfinished Tasks: 2 will be canceled");
    expect(confirmation.textContent).toContain("Their account and other Spaces are unaffected.");

    press(view, "Confirm remove");
    await waitFor(() => expect(remove).toHaveBeenCalledWith("u3"));
    await waitFor(() => expect(() => userRow(view, "Linus")).toThrow());
    await waitFor(() => expect(element(view, ".dialog__note").textContent).toBe("Member removed"));
  });

  it("offers only retry and cancel when the removal preview cannot be read", async () => {
    const impact = {
      owned_bots: 1,
      shared_bots: 0,
      affected_other_automations: 0,
      shared_pages_to_archive: 0,
      private_pages_deleted: 0,
      groups_needing_successor: 0,
      open_tasks_to_cancel: 0,
    };
    const preview = vi
      .spyOn(api, "memberRemoveImpact")
      .mockRejectedValueOnce(new Error("no impact"))
      .mockResolvedValueOnce(impact);
    const remove = vi.spyOn(api, "removeMember").mockResolvedValue(undefined);
    const view = await openSettings("Members");

    flush(() =>
      fireEvent.click(within(userRow(view, "Linus")).getByRole("button", { name: "Manage Linus" })),
    );
    flush(() =>
      fireEvent.click(
        within(view.baseElement).getByRole("menuitem", { name: "Remove from Space Linus" }),
      ),
    );
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain(
        "Could not load what removing Linus will clean up. Linus is still in this Space.",
      ),
    );
    expect(() => button(view, "Confirm remove")).toThrow();
    expect(remove).not.toHaveBeenCalled();
    expect(preview).toHaveBeenCalledTimes(1);
    expect(within(view.baseElement).getAllByRole("alert")).toHaveLength(1);
    expect(view.baseElement.querySelector(".dialog__error")).toBeNull();

    press(view, "Try again");
    await waitFor(() => expect(button(view, "Confirm remove")).toBeTruthy());
    expect(preview).toHaveBeenCalledTimes(2);
    press(view, "Cancel");
    await waitFor(() => expect(() => button(view, "Confirm remove")).toThrow());
    expect(remove).not.toHaveBeenCalled();
    expect(view.baseElement.querySelector(".dialog__error")).toBeNull();
  });

  it("treats a cleanup-pending removal as done and does not offer it again", async () => {
    vi.spyOn(api, "memberRemoveImpact").mockResolvedValue({
      owned_bots: 0,
      shared_bots: 0,
      affected_other_automations: 0,
      shared_pages_to_archive: 0,
      private_pages_deleted: 0,
      groups_needing_successor: 0,
      open_tasks_to_cancel: 0,
    });
    const remove = vi
      .spyOn(api, "removeMember")
      .mockRejectedValue(new ApiError(503, "cleanup_pending", "cleanup continues"));
    const view = await openSettings("Members");

    flush(() =>
      fireEvent.click(within(userRow(view, "Linus")).getByRole("button", { name: "Manage Linus" })),
    );
    flush(() =>
      fireEvent.click(
        within(view.baseElement).getByRole("menuitem", { name: "Remove from Space Linus" }),
      ),
    );
    await waitFor(() => expect(button(view, "Confirm remove")).toBeTruthy());
    press(view, "Confirm remove");
    await waitFor(() => expect(remove).toHaveBeenCalledWith("u3"));
    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe(
        "Member removed; cleanup will finish in the background.",
      ),
    );

    // The roster read lags behind the departure; the row must not offer removal again.
    const row = userRow(view, "Linus");
    expect(row.textContent).toContain("Left · Cleaning up");
    flush(() => fireEvent.click(within(row).getByRole("button", { name: "Manage Linus" })));
    expect(
      within(view.baseElement).queryByRole("menuitem", { name: "Remove from Space Linus" }),
    ).toBeNull();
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
      expect(element(view, ".settings-members__leave").textContent).toContain("Leave “Work”?");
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

  it("does not re-show a one-time invitation link after leaving the Members section", async () => {
    const view = await openSettings("Invitations");
    press(view, "Create invitation");
    await waitFor(() => expect(view.baseElement.querySelector(".invite__link")).toBeTruthy());
    expect(view.baseElement.querySelector(".invite__qr")).toBeTruthy();

    flush(() => fireEvent.click(settingsSection(view, "Models")));
    await waitFor(() => expect(panelText(view, "Models")).toBeTruthy());
    flush(() => fireEvent.click(settingsSection(view, "Members")));
    await waitFor(() => expect(panelText(view, "Members")).toBeTruthy());

    expect(view.baseElement.querySelector(".invite__link")).toBeNull();
    expect(view.baseElement.querySelector(".invite__qr")).toBeNull();
    expect(button(view, "Invite member")).toBeTruthy();
    expect(view.baseElement.textContent).not.toContain("secret1");
    expect(space.invitations).toHaveLength(1);
  });

  it("sends a direct invitation by email without showing a link", async () => {
    const view = renderApp({
      deployment: { require_email: true, direct_invitations: true },
    });
    await openSettingsSection(view, "Members");
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    flush(() => press(view, "Invite member"));
    flush(() => press(view, "By email"));
    const recipient = view.baseElement.querySelector<HTMLInputElement>(
      'input[name="invite_recipient"]',
    );
    if (!recipient) throw new Error("no direct invitation recipient field");
    flush(() => fireEvent.input(recipient, { target: { value: "grace@example.com" } }));
    press(view, "Create invitation");

    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("Invitation created for grace@example.com"),
    );
    expect(view.baseElement.textContent).toContain("No email was sent");
    expect(space.invitationCreates).toContainEqual({
      label: "",
      secret: "secret1",
      recipient: "grace@example.com",
    });
    expect(view.baseElement.querySelector(".invite__link")).toBeNull();
    expect(view.baseElement.querySelector(".invite__qr")).toBeNull();
    press(view, "Done");
    await waitFor(() => expect(() => button(view, "Done")).toThrow());
    expect(userRow(view, "grace@example.com").textContent).toContain("Pending");
    expect(userRow(view, "grace@example.com").textContent).not.toContain("secret1");
  });
});
