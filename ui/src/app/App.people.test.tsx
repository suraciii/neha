import { fireEvent, waitFor } from "@solidjs/testing-library";
import qrcode from "qrcode-generator";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Invitation } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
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
function pendingInvitation(id = "inv7", label = ""): Invitation {
  return {
    id,
    label,
    created_at: new Date(2026, 0, 1, 12).toISOString(),
    expires_at: new Date(2026, 0, 8, 12).toISOString(),
  };
}

// The invitation label field in the Invitations section's action row.
function inviteLabel(view: View): HTMLInputElement {
  const input = view.container.querySelector<HTMLInputElement>(".panel__foot input");
  if (!input) throw new Error("no invitation label field");
  return input;
}

// Presses a button by what it says.
function press(view: View, text: string) {
  fireEvent.click(button(view, text));
}

// The row one User's name labels.
function userRow(view: View, name: string): HTMLElement {
  const row = Array.from(view.container.querySelectorAll<HTMLElement>(".row")).find((known) =>
    (known.querySelector(".row__name")?.textContent ?? "").includes(name),
  );
  if (!row) throw new Error(`no ${name} row in the view`);
  return row;
}

// The First Bot checkbox the General section shows an Admin.
function firstBot(view: View): HTMLInputElement {
  const input = view.container.querySelector<HTMLInputElement>('input[name="welcome_bot"]');
  if (!input) throw new Error("no First Bot checkbox in the view");
  return input;
}

function automationPaused(view: View): HTMLInputElement {
  const input = view.container.querySelector<HTMLInputElement>('input[name="automation_paused"]');
  if (!input) throw new Error("no Automation pause checkbox in the view");
  return input;
}

// The button the test names inside one row.
function rowButton(row: HTMLElement, text: string): HTMLButtonElement {
  const found = Array.from(row.querySelectorAll<HTMLButtonElement>("button")).find(
    (known) => known.textContent?.trim() === text,
  );
  if (!found) throw new Error(`no ${text} button in the row`);
  return found;
}

// Opens the Settings surface on the section the test names: Providers, Models,
// Computers, Members, Invitations, or the catalog.
async function openSettings(section = "Providers"): Promise<View> {
  const view = renderApp();
  await openSettingsSection(view, section);
  await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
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
  });

  it("turns the first Bot off for joining Users", async () => {
    const view = await openSettings("General");

    // Every Admin reads the setting with the Space's answer, and it starts on.
    expect(space.asked).toContain("space_settings");
    expect(firstBot(view).checked).toBe(true);
    expect(panelText(view, "General")).toContain("First Bot");

    fireEvent.click(firstBot(view));
    await waitFor(() =>
      expect(space.frames).toContainEqual({
        name: "space_update",
        args: { welcome_bot: false, automation_paused: false },
      }),
    );
    await waitFor(() => expect(firstBot(view).checked).toBe(false));
  });

  it("pauses all Automations for an Admin without changing First Bot", async () => {
    const view = await openSettings("General");
    expect(automationPaused(view).checked).toBe(false);

    fireEvent.click(automationPaused(view));
    await waitFor(() =>
      expect(space.frames).toContainEqual({
        name: "space_update",
        args: { welcome_bot: true, automation_paused: true },
      }),
    );
    await waitFor(() => expect(automationPaused(view).checked).toBe(true));
    expect(firstBot(view).checked).toBe(true);
  });

  it("reads the First Bot setting again when another Admin changes it", async () => {
    const view = await openSettings("General");
    expect(firstBot(view).checked).toBe(true);

    space.welcomeBot = false;
    record("neha.space.updated", { welcome_bot: false });

    await waitFor(() => expect(firstBot(view).checked).toBe(false));
  });

  it("shows a loading state until the Space policies arrive", async () => {
    const view = renderApp();
    // The client reads the Space's identity at startup; let that read finish
    // so the held call is the General section's own.
    await waitFor(() => expect(space.asked).toContain("space_settings"));
    const release = space.holdCommand("space_settings");
    await openSettingsSection(view, "General");

    expect(panelText(view, "General")).toContain("Loading");
    expect(view.container.querySelector('input[name="welcome_bot"]')).toBeNull();
    release();
    await waitFor(() => expect(firstBot(view).checked).toBe(true));
  });

  it("shows a local read error instead of unconfirmed defaults when policies fail", async () => {
    space.account.is_admin = false;
    space.account.role = "member";
    space.refuse.space_settings = new Error("the Space could not read its policies");
    const view = await openSettings("General");

    await waitFor(() => expect(panelText(view, "General")).toContain("This could not be read."));
    expect(view.container.querySelector('input[name="welcome_bot"]')).toBeNull();
    expect(view.container.querySelector('input[name="automation_paused"]')).toBeNull();
  });

  it("lists labelled and unlabelled invitations and creates a labelled link", async () => {
    space.invitations = [pendingInvitation("inv7", "Alice"), pendingInvitation("inv8")];
    const view = await openSettings("Invitations");

    expect(userRow(view, "Alice").textContent).toMatch(/Expires .+ · 12:00/);
    expect(userRow(view, "Pending Space invitation").textContent).toMatch(/Expires .+ · 12:00/);
    expect(panelText(view, "Invitations")).toContain("For (optional)");
    const input = inviteLabel(view);

    flush(() => fireEvent.input(input, { target: { value: " Alice " } }));
    press(view, "Create Space invitation");

    await waitFor(() =>
      expect(space.frames).toContainEqual({
        name: "invitation_create_labeled",
        args: { label: "Alice" },
      }),
    );
    await waitFor(() => expect(space.invitations).toHaveLength(3));
    expect(userRow(view, "Alice").textContent).toBeTruthy();
    expect(panelText(view, "Invitations")).toContain(
      "Each Space invitation link admits one new User.",
    );
    expect(space.invitations.map((known) => known.id)).toEqual(["inv1", "inv7", "inv8"]);
    await waitFor(() => expect(input.value).toBe(""));

    // The Space judges the label: a label of exactly its bound goes out as
    // typed, and the field caps nothing a wide character would shorten.
    const widest = "😀".repeat(64);
    flush(() => fireEvent.input(input, { target: { value: widest } }));
    press(view, "Create Space invitation");
    await waitFor(() =>
      expect(space.frames).toContainEqual({
        name: "invitation_create_labeled",
        args: { label: widest },
      }),
    );

    // An empty label stays on the command every Space speaks.
    await waitFor(() => expect(input.value).toBe(""));
    press(view, "Create Space invitation");
    await waitFor(() => expect(space.frames).toContainEqual({ name: "invitation_create" }));
  });

  it("makes an invitation and shows its link and QR code once", async () => {
    const view = await openSettings("Invitations");
    press(view, "Create Space invitation");

    await waitFor(() => expect(space.invitationSeq).toBe(1));
    // The link is this Space's invitation page carrying the one-time secret.
    await waitFor(() =>
      expect(view.container.querySelector(".invite__link")?.textContent).toBe(
        `${location.origin}/invite#secret1`,
      ),
    );
    // The QR code is an inline SVG drawing the code's own modules.
    const qr = view.container.querySelector('svg[role="img"]');
    expect(qr?.getAttribute("aria-label")).toBe("Space invitation QR code");
    expect(qr?.querySelector("path")?.getAttribute("d")).not.toBe("");
    // The answer says the link is one-time and admits a Member.
    const panel = panelText(view, "Invitations");
    expect(panel).toContain("shown only once");
    expect(panel).toContain("one new User as a Member");
    // The invitation now pending is listed with its expiry and the way back.
    expect(panel).toContain("Pending Space invitation");
    expect(panel).toMatch(/Expires .+ · 12:00/);
    expect(() => button(view, "Revoke")).not.toThrow();
    // One create answers with one panel.
    expect(view.container.querySelectorAll(".invite")).toHaveLength(1);
  });

  it("uses the common working label while an invitation is being created", async () => {
    const view = await openSettings("Invitations");
    const release = space.holdCommand("invitation_create");
    press(view, "Create Space invitation");

    await waitFor(() => expect(button(view, "Working…").disabled).toBe(true));
    release();
    await waitFor(() => expect(button(view, "Create Space invitation")).toBeTruthy());
  });

  it("replaces the one-time panel when another invitation is made without revoking the first", async () => {
    const view = await openSettings("Invitations");
    press(view, "Create Space invitation");
    await waitFor(() =>
      expect(view.container.querySelector(".invite__link")?.textContent).toBe(
        `${location.origin}/invite#secret1`,
      ),
    );

    press(view, "Create Space invitation");
    await waitFor(() =>
      expect(view.container.querySelector(".invite__link")?.textContent).toBe(
        `${location.origin}/invite#secret2`,
      ),
    );
    // The first answer left with the second create, while both links remain
    // pending.
    expect(view.container.querySelectorAll(".invite")).toHaveLength(1);
    expect(view.container.querySelectorAll(".invite__qr")).toHaveLength(1);
    expect(panelText(view, "Invitations")).not.toContain("secret1");
    expect(space.invitations).toHaveLength(2);
  });

  it("copies the one-time link", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    try {
      const view = await openSettings("Invitations");
      press(view, "Create Space invitation");
      await waitFor(() => expect(view.container.querySelector(".invite__link")).toBeTruthy());

      press(view, "Copy link");
      await waitFor(() =>
        expect(writeText).toHaveBeenCalledWith(`${location.origin}/invite#secret1`),
      );
      await waitFor(() => expect(button(view, "Link copied")).toBeTruthy());
    } finally {
      Reflect.deleteProperty(navigator, "clipboard");
    }
  });

  it("shows how to get a link when the answer carries no secret", async () => {
    space.redactInvitation = true;
    const view = await openSettings("Invitations");
    press(view, "Create Space invitation");

    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "That Space invitation link was already shown and cannot be shown again.",
      ),
    );
    expect(view.container.querySelector(".invite__link")).toBeNull();
    expect(view.container.querySelector('svg[role="img"]')).toBeNull();
  });

  it("draws the QR code the link makes, with a quiet zone", async () => {
    const view = await openSettings("Invitations");
    press(view, "Create Space invitation");
    await waitFor(() => expect(view.container.querySelector(".invite__link")).toBeTruthy());

    const link = `${location.origin}/invite#secret1`;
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
    const svg = view.container.querySelector('svg[role="img"]');
    expect(svg?.getAttribute("viewBox")).toBe(`0 0 ${count + quiet * 2} ${count + quiet * 2}`);
    expect(svg?.querySelector("path")?.getAttribute("d")).toBe(modules.join(""));
  });

  it("drops the one-time panel when another Admin revokes its invitation", async () => {
    const view = await openSettings("Invitations");
    press(view, "Create Space invitation");
    await waitFor(() => expect(view.container.querySelector(".invite__link")).toBeTruthy());

    // Another Admin revokes the invitation this page created while leaving a
    // different one pending; the event makes this client read People again.
    space.invitations = [pendingInvitation("inv8")];
    record("neha.space_invitation.changed", {});
    await waitFor(() => expect(view.container.querySelector(".invite__link")).toBeNull());
    expect(panelText(view, "Invitations")).toContain("Pending Space invitation");
  });

  it("drops the one-time panel when another Admin revokes the invitation", async () => {
    const view = await openSettings("Invitations");
    press(view, "Create Space invitation");
    await waitFor(() => expect(view.container.querySelector(".invite__link")).toBeTruthy());

    space.invitations = [];
    record("neha.space_invitation.changed", {});
    await waitFor(() => expect(view.container.querySelector(".invite__link")).toBeNull());
    await waitFor(() =>
      expect(view.container.textContent).not.toContain("Pending Space invitation"),
    );
  });

  it("warns that a Local Space's link reaches only nearby devices", async () => {
    const view = await openSettings("Invitations");

    expect(panelText(view, "Invitations")).toContain(
      "A Space invitation link for a Local Space works only from a device that can reach this machine.",
    );
  });

  it("hides the one-time panel when its invitation is revoked", async () => {
    const view = await openSettings("Invitations");
    press(view, "Create Space invitation");
    await waitFor(() => expect(view.container.querySelector(".invite__link")).toBeTruthy());

    await waitFor(() => expect(button(view, "Revoke")).toBeTruthy());
    press(view, "Revoke");
    await waitFor(() => expect(button(view, "Confirm revoke")).toBeTruthy());
    press(view, "Confirm revoke");
    await waitFor(() => expect(space.invitationRevokes).toHaveLength(1));
    await waitFor(() => expect(view.container.querySelector(".invite__link")).toBeNull());
  });

  it("shows each pending invitation's expiry and revokes only the named one", async () => {
    space.invitations = [pendingInvitation("inv7", "Alice"), pendingInvitation("inv8")];
    const view = await openSettings("Invitations");

    await waitFor(() =>
      expect(panelText(view, "Invitations")).toContain("Pending Space invitation"),
    );
    expect(panelText(view, "Invitations")).toMatch(/Expires .+ · 12:00/);

    // The first press arms the revoke; the second takes the invitation away.
    fireEvent.click(rowButton(userRow(view, "Alice"), "Revoke"));
    await waitFor(() => expect(button(view, "Confirm revoke")).toBeTruthy());
    expect(userRow(view, "Alice").textContent).toContain(
      "This cancels the Space invitation. The link no longer admits anyone.",
    );
    expect(space.invitationRevokes).toHaveLength(0);

    fireEvent.click(rowButton(userRow(view, "Alice"), "Confirm revoke"));
    await waitFor(() => expect(space.invitationRevokes).toEqual(["inv7"]));
    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe("Space invitation revoked"),
    );
    expect(() => userRow(view, "Alice")).toThrow();
    expect(userRow(view, "Pending Space invitation").textContent).toMatch(/Expires .+ · 12:00/);
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".dialog__close")));
  });

  it("changes a Member's role and lists the answer", async () => {
    const view = await openSettings("Members");

    press(view, "Make Admin");
    await waitFor(() => expect(space.roleChanges).toEqual([{ user: "u3", role: "admin" }]));
    // The answer's list moves the row to its new role, with the way back.
    await waitFor(() => expect(userRow(view, "Linus").textContent).toContain("Admin"));
    expect(rowButton(userRow(view, "Linus"), "Make Member")).toBeTruthy();
    await waitFor(() => expect(element(view, ".dialog__note").textContent).toBe("Role saved"));
  });

  it("transfers the Space after a confirmation that names the User", async () => {
    const view = await openSettings("Members");

    press(view, "Transfer Space");
    // The first press names the User the Space would move to; nothing happens.
    await waitFor(() =>
      expect(rowButton(userRow(view, "Grace"), "Transfer to Grace?")).toBeTruthy(),
    );
    expect(userRow(view, "Grace").textContent).toContain(
      "This makes Grace the Space Owner. You become an Admin and keep access.",
    );
    expect(space.transfers).toHaveLength(0);

    fireEvent.click(rowButton(userRow(view, "Grace"), "Transfer to Grace?"));
    await waitFor(() => expect(space.transfers).toEqual(["u2"]));
    // The answer moves both roles: Grace owns the Space, and Ada is an Admin.
    await waitFor(() => expect(userRow(view, "Grace").textContent).toContain("Owner"));
    expect(userRow(view, "Ada").textContent).toContain("(you)");
    expect(userRow(view, "Ada").textContent).toContain("Admin");
    // Only the Owner changes roles, and Ada is not the Owner any more.
    await waitFor(() => expect(() => button(view, "Transfer Space")).toThrow());
    expect(() => button(view, "Make Admin")).toThrow();
    // The Admins still invite, from the Invitations section of their own.
    flush(() => fireEvent.click(settingsSection(view, "Invitations")));
    await waitFor(() => expect(button(view, "Create Space invitation")).toBeTruthy());
    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe("Space transferred"),
    );
  });

  it("keeps the last note while a transfer is armed and cancelled", async () => {
    const view = await openSettings("Members");

    press(view, "Make Admin");
    await waitFor(() => expect(element(view, ".dialog__note").textContent).toBe("Role saved"));
    press(view, "Transfer Space");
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
    expect(() => button(view, "Make Admin")).toThrow();
    expect(() => button(view, "Make Member")).toThrow();
    expect(() => button(view, "Transfer Space")).toThrow();
    // The Admin may invite and revoke, from the Invitations section.
    flush(() => fireEvent.click(settingsSection(view, "Invitations")));
    await waitFor(() => expect(button(view, "Revoke")).toBeTruthy());
    expect(button(view, "Create Space invitation")).toBeTruthy();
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
    expect(view.container.querySelector(".dialog__error")).toBeNull();
    // A Member neither sees nor asks for the invitation controls: their
    // Settings lists no Invitations section at all.
    expect(() => settingsSection(view, "Invitations")).toThrow();
    expect(() => button(view, "Create Space invitation")).toThrow();
    expect(() => button(view, "Revoke")).toThrow();
    expect(space.asked).toContain("user_list");
    // A Member reads the setting but is offered no control for it.
    expect(space.asked).toContain("space_settings");
    flush(() => fireEvent.click(settingsSection(view, "General")));
    await waitFor(() => expect(panelText(view, "General")).toContain("First Bot"));
    expect(view.container.querySelector('input[name="welcome_bot"]')).toBeNull();
    expect(view.container.querySelector('input[name="automation_paused"]')).toBeNull();
    expect(space.asked).not.toContain("invitation_list");
    expect(space.asked).not.toContain("invitation_create");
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

    // The reader may now invite, and the list says so.
    await waitFor(() => expect(settingsSection(view, "Invitations")).toBeTruthy());
    flush(() => fireEvent.click(settingsSection(view, "Invitations")));
    await waitFor(() => expect(button(view, "Create Space invitation")).toBeTruthy());
  });

  it("says which role a refused role change needs", async () => {
    const view = await openSettings("Members");
    space.refuse.user_set_role = new ProtocolError(
      "forbidden",
      "only the Space Owner changes a role",
    );
    press(view, "Make Admin");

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
    press(view, "Create Space invitation");

    await waitFor(() =>
      expect(element(view, ".dialog__error").textContent).toContain(
        "Only the Space Owner or an Admin can manage Space invitations.",
      ),
    );
  });

  it("keeps the page's inline error for an invitation that is gone", async () => {
    space.invitations = [pendingInvitation()];
    const view = await openSettings("Invitations");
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
});
