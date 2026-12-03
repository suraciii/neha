// What the Account section of Settings shows and does: the clients signed in as
// the reader, the way to end them, and the password form. The fake Space keeps
// the sessions and the sign-out route, so a test reads what the page asked of it.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import { api, ProtocolError } from "@/shared/api";
import { locale } from "@/shared/i18n";
import {
  PASSWORD,
  SESSION_LAST_SEEN,
  SESSION_SIGNED_IN,
  serveFiles,
  space,
} from "@/test/fakeSpace";
import { button, element, openSettingsSection, panelText, renderApp, useView } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

type View = ReturnType<typeof renderApp>;

// Presses a button by what it says.
function press(view: View, text: string) {
  fireEvent.click(button(view, text));
}

// One field of the Account panel, by its name.
function field<T extends HTMLElement>(view: View, name: string): T {
  return element<T>(view, `[name="${name}"]`);
}

// The time a session row shows, as the panel renders it.
function stamp(microseconds: number): string {
  return new Date(Math.floor(microseconds / 1_000)).toLocaleString(locale());
}

// The session rows the Account panel lists.
function sessionRows(view: View): HTMLElement[] {
  return Array.from(view.container.querySelectorAll<HTMLElement>(".rows .row"));
}

// The row the test names, found by the client it shows.
function sessionRow(view: View, label: string): HTMLElement {
  const row = sessionRows(view).find((known) =>
    (known.querySelector(".row__name")?.textContent ?? "").includes(label),
  );
  if (!row) throw new Error(`no ${label} session row in the view`);
  return row;
}

// Presses the button the test names inside one row.
function rowButton(row: HTMLElement, text: string): HTMLButtonElement {
  const found = Array.from(row.querySelectorAll<HTMLButtonElement>("button")).find(
    (known) => known.textContent?.trim() === text,
  );
  if (!found) throw new Error(`no ${text} button in the row`);
  return found;
}

// Opens the Settings surface on the Account section.
async function openAccount(): Promise<View> {
  const view = renderApp();
  await openSettingsSection(view, "Account");
  // The Settings surface reads its lists first, and a write waits for it.
  await waitFor(() => expect(button(view, "Change password").disabled).toBe(false));
  return view;
}

// Types into one field, and lets the page read it.
function type(view: View, name: string, value: string) {
  flush();
  fireEvent.input(field<HTMLInputElement>(view, name), { target: { value } });
  flush();
}

// Fills the change-password form and submits it.
function changePassword(view: View, current: string, next: string, again = next) {
  type(view, "current_password", current);
  type(view, "new_password", next);
  type(view, "new_password_again", again);
  const form = field(view, "current_password").closest("form");
  if (!form) throw new Error("no password form");
  flush(() => fireEvent.submit(form));
}

describe("Settings Account", () => {
  useView();

  it("lists the sessions signed in as the reader and marks the current one", async () => {
    const view = await openAccount();

    // The panel names the signed-in account and its role.
    const panel = panelText(view, "Account");
    expect(panel).toContain("Ada · Owner");
    // Both clients are listed with the kind and the name each gave itself.
    expect(sessionRows(view)).toHaveLength(2);
    const browser = sessionRow(view, "browser (Firefox)");
    expect(browser.textContent).toContain("Current session");
    expect(() => rowButton(browser, "Sign out")).toThrow();
    const cli = sessionRow(view, "cli (laptop)");
    expect(rowButton(cli, "Sign out")).toBeTruthy();
    // When each client signed in and was last seen, in the reader's language.
    expect(panel).toContain(`Signed in ${stamp(SESSION_SIGNED_IN)}`);
    expect(panel).toContain(`Last seen ${stamp(SESSION_LAST_SEEN)}`);
    expect(space.asked).toContain("session_list");
  });

  it("signs another session out and drops it from the list", async () => {
    const view = await openAccount();

    fireEvent.click(rowButton(sessionRow(view, "cli (laptop)"), "Sign out"));
    await waitFor(() => expect(sessionRows(view)).toHaveLength(1));
    expect(space.frames).toContainEqual({ name: "session_revoke", args: { session: "s1" } });
    expect(space.sessions.map((known) => known.id)).toEqual(["s2"]);
    expect(view.container.textContent).not.toContain("laptop");
    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe("Session signed out"),
    );
  });

  it("removes a passkey only after confirmation and reads the list again", async () => {
    vi.spyOn(api, "passkeys")
      .mockResolvedValueOnce([{ id: "pk1", createdAt: 1_700_000_000_000 }])
      .mockResolvedValue([]);
    const removePasskey = vi.spyOn(api, "removePasskey").mockResolvedValue(undefined);
    const view = await openAccount();

    await waitFor(() => expect(button(view, "Remove")).toBeTruthy());
    press(view, "Remove");
    await waitFor(() => expect(button(view, "Remove passkey?")).toBeTruthy());
    expect(panelText(view, "Account")).toContain("may include this client");
    expect(removePasskey).not.toHaveBeenCalled();

    press(view, "Remove passkey?");
    await waitFor(() => expect(removePasskey).toHaveBeenCalledWith("pk1"));
    await waitFor(() => expect(panelText(view, "Account")).toContain("No passkey yet."));
    expect(panelText(view, "Account")).toContain(
      "The passkey is removed, and the sessions it signed in have ended.",
    );
  });

  it("signs out everywhere after a second press", async () => {
    serveFiles();
    const view = await openAccount();

    // The first press arms the sign-out; nothing has reached the Space yet.
    press(view, "Sign out everywhere");
    await waitFor(() => expect(button(view, "Sign out everywhere?")).toBeTruthy());
    expect(element(view, ".inline-confirm__hint").textContent).toBe(
      "This signs out every client, including this one.",
    );
    expect(space.loggedOut).toBeNull();

    press(view, "Sign out everywhere?");
    await waitFor(() => expect(view.container.querySelector(".auth")).toBeTruthy());
    // The HTTP sign-out ended every session, and the page asks for the sign-in
    // screen rather than a workspace it can no longer read.
    expect(space.loggedOut).toBe("all");
    expect(view.container.querySelector(".settings")).toBeNull();
  });

  it("signs this client out and keeps the other sessions signed in", async () => {
    serveFiles();
    const view = await openAccount();

    press(view, "Sign out this client");
    await waitFor(() => expect(view.container.querySelector(".auth")).toBeTruthy());
    expect(space.loggedOut).toBe("current");
    expect(view.container.querySelector(".settings")).toBeNull();
  });

  it("stays signed in when the Space could not be reached to sign out", async () => {
    serveFiles();
    space.logoutFails = true;
    const view = await openAccount();

    press(view, "Sign out this client");
    await waitFor(() => expect(element(view, ".banner--error")).toBeTruthy());
    expect(view.container.querySelector(".auth")).toBeNull();
    expect(view.container.querySelector(".settings__pane")).toBeTruthy();
    expect(space.loggedOut).toBeNull();
  });

  it("keeps a mismatched new password in the form, with no command sent", async () => {
    const view = await openAccount();

    changePassword(view, PASSWORD, "a much better password", "a different password");
    await waitFor(() =>
      expect(element(view, '[role="alert"]').textContent).toBe("The new passwords do not match."),
    );
    expect(space.frames.some((frame) => frame.name === "password_change")).toBe(false);
    // The fields keep what the User typed, so the form is where it is fixed.
    expect(field<HTMLInputElement>(view, "new_password").value).toBe("a much better password");
  });

  it("changes the password, clears the form, and says what happened", async () => {
    const view = await openAccount();

    changePassword(view, PASSWORD, "a much better password");
    await waitFor(() =>
      expect(space.frames).toContainEqual({
        name: "password_change",
        args: { current: PASSWORD, new: "a much better password" },
      }),
    );
    // The answer ended the other clients: the list now holds this session alone.
    await waitFor(() => expect(sessionRows(view)).toHaveLength(1));
    await waitFor(() =>
      expect(element(view, '[role="status"]').textContent).toContain(
        "Password changed. Other clients were signed out, and this one stays signed in.",
      ),
    );
    // The form starts over, so the password it held is not on screen.
    expect(field<HTMLInputElement>(view, "current_password").value).toBe("");
    expect(field<HTMLInputElement>(view, "new_password").value).toBe("");
    expect(field<HTMLInputElement>(view, "new_password_again").value).toBe("");
    expect(space.sessions.map((known) => known.id)).toEqual(["s2"]);
  });

  it("shows the sign-in screen when the Space refuses the session", async () => {
    space.refuse.session_list = new ProtocolError("unauthorized", "this session was removed");
    const view = renderApp();
    await openSettingsSection(view, "Account");
    // The refused read takes the page to sign-in instead of leaving a Settings
    // surface that cannot answer.
    await waitFor(() => expect(view.container.querySelector(".auth")).toBeTruthy());
    expect(view.container.querySelector(".settings")).toBeNull();
  });
});
