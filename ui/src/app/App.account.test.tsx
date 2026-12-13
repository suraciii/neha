// What the Account section of Settings shows and does: the clients signed in as
// the reader, the way to end them, and the password form. The fake Space keeps
// the sessions and the sign-out route, so a test reads what the page asked of it.
import { fireEvent, screen, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError, api, ProtocolError } from "@/shared/api";
import { locale, setLocale } from "@/shared/i18n";
import {
  PASSWORD,
  SESSION_LAST_SEEN,
  SESSION_SIGNED_IN,
  serveFiles,
  space,
} from "@/test/fakeSpace";
import {
  button,
  drain,
  element,
  openSettingsSection,
  panelText,
  renderApp,
  useView,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

type View = ReturnType<typeof renderApp>;

// The shared fake predates Hosted deployment fields. This wrapper changes only
// the Settings read so the real App still exercises every other command path.
function hostSpace(yourSpacesUrl: string | null = "https://neha.test") {
  space.hosted = true;
  space.yourSpacesUrl = yourSpacesUrl;
}

afterEach(() => {
  delete (window as { nehaDesktop?: unknown }).nehaDesktop;
});

// Presses a button by what it says.
function press(view: View, text: string) {
  fireEvent.click(button(view, text));
}

// One field of the Account panel, by its name.
function field<T extends HTMLElement>(view: View, name: string): T {
  return element<T>(view, `[name="${name}"]`);
}

// The time a session row shows: the client's full date and 24-hour time without
// seconds. The expected shape comes from the date-format contract.
function stamp(microseconds: number): string {
  const date = new Date(Math.floor(microseconds / 1_000));
  const time = `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
  if (locale() === "zh-CN") {
    return `${date.getFullYear()} 年 ${date.getMonth() + 1} 月 ${date.getDate()} 日 ${time}`;
  }
  const day = date.toLocaleDateString("en-US", { month: "short", day: "numeric", year: "numeric" });
  return `${day}, ${time}`;
}

// The session rows the Account panel lists.
function sessionRows(view: View): HTMLElement[] {
  return Array.from(view.baseElement.querySelectorAll<HTMLElement>(".rows .row"));
}

// The row the test names, found by the client it shows.
function sessionRow(view: View, label: string): HTMLElement {
  const row = sessionRows(view).find((known) =>
    (known.querySelector(".row__name")?.textContent ?? "").includes(label),
  );
  if (!row) throw new Error(`no ${label} session row in the view`);
  return row;
}

// The Sessions block, without the passkeys or terminal form beside it.
function sessionsPanel(view: View): HTMLElement {
  const heading = Array.from(view.baseElement.querySelectorAll<HTMLElement>("h3")).find(
    (known) => known.textContent === "Sessions",
  );
  const panel = heading?.closest<HTMLElement>(".settings-account__group");
  if (!panel) throw new Error("no Sessions panel in the view");
  return panel;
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
  if (!view.baseElement.querySelector('[name="current_password"]')) {
    flush(() => fireEvent.click(button(view, "Change password")));
  }
  type(view, "current_password", current);
  type(view, "new_password", next);
  type(view, "new_password_again", again);
  const form = field(view, "current_password").closest("form");
  if (!form) throw new Error("no password form");
  flush(() => fireEvent.submit(form));
}

// Opens the passkey manager from its own row in the Account pane.
function openPasskeys(view: View) {
  flush(() => fireEvent.click(button(view, "Manage passkeys")));
}

describe("Settings Account", () => {
  useView();

  it("links a Hosted Account to root security without rendering local forms", async () => {
    hostSpace();
    const passkeys = vi.spyOn(api, "passkeys");
    const view = renderApp();
    await openSettingsSection(view, "Account");

    await waitFor(() => expect(panelText(view, "Account")).toContain("Your Spaces"));
    expect(panelText(view, "Account")).toContain("Ada · Owner");
    expect(screen.queryByRole("button", { name: "Sign out this client" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Sign out everywhere" })).toBeNull();
    expect(screen.getByRole("link", { name: "Manage Account" }).getAttribute("href")).toBe(
      "https://neha.test/account",
    );
    expect(screen.getByRole("link", { name: "Open Your Spaces" }).getAttribute("href")).toBe(
      "https://neha.test/your-spaces",
    );
    for (const absent of [
      "Add a passkey",
      "Add an Authenticator",
      "IP addresses aren't recorded.",
      "Run this command",
      "Current password",
    ]) {
      expect(panelText(view, "Account")).not.toContain(absent);
    }
    expect(space.asked).not.toContain("session_list");
    expect(passkeys).not.toHaveBeenCalled();
  });

  it("opens Your Spaces through the desktop bridge", async () => {
    hostSpace(null);
    const hostedRoot = vi.fn().mockResolvedValue("https://neha.test");
    const openYourSpaces = vi.fn().mockResolvedValue({ ok: true });
    (window as Window).nehaDesktop = {
      openSpaces: vi.fn(),
      getSpaceLabel: vi.fn().mockResolvedValue("Acme Studio"),
      onSpaceAttention: vi.fn(() => () => {}),
      hostedRoot,
      openYourSpaces,
    };
    const view = renderApp();
    await openSettingsSection(view, "Account");

    await waitFor(() => expect(button(view, "Open Your Spaces")).toBeTruthy());
    await waitFor(() => expect(button(view, "Open Your Spaces").disabled).toBe(false));
    expect(hostedRoot).toHaveBeenCalledOnce();
    press(view, "Open Your Spaces");
    await waitFor(() => expect(openYourSpaces).toHaveBeenCalledOnce());
  });

  it("lists the sessions signed in as the reader and marks the current one", async () => {
    const view = await openAccount();

    // The panel names the signed-in account and its role.
    const panel = panelText(view, "Account");
    expect(panel).toContain("Ada · Owner");
    // A short list needs no extra step. Only the other client has a menu.
    expect(sessionRows(view)).toHaveLength(2);
    const browser = sessionRow(view, "Firefox");
    expect(browser.textContent).toContain("Current session");
    expect(within(browser).queryByRole("button")).toBeNull();
    const cli = sessionRow(view, "laptop");
    expect(within(cli).getByRole("button", { name: "Session actions for laptop" })).toBeTruthy();
    // When each client signed in and was last seen, in the reader's language.
    expect(panel).toContain(`Signed in ${stamp(SESSION_SIGNED_IN)}`);
    expect(panel).toContain(`Last seen ${stamp(SESSION_LAST_SEEN)}`);
    expect(space.asked).toContain("session_list");

    flush(() => setLocale("zh-CN"));
    const chinese = panelText(view, "账号");
    expect(chinese).toContain(`登录于 ${stamp(SESSION_SIGNED_IN)}`);
    expect(chinese).toContain(`上次使用 ${stamp(SESSION_LAST_SEEN)}`);
  });

  it("shows Sessions loading until their read answers", async () => {
    const release = space.holdCommand("session_list");
    const view = await openAccount();

    expect(sessionsPanel(view).textContent).toContain("Loading sessions…");
    expect(sessionRows(view)).toHaveLength(0);

    release();
    await waitFor(() => expect(sessionRows(view)).toHaveLength(2));
    expect(sessionsPanel(view).textContent).not.toContain("Loading sessions…");
  });

  it("says when the account has no other sessions", async () => {
    space.sessions = [];
    const view = await openAccount();

    await waitFor(() => expect(sessionsPanel(view).textContent).toContain("No other sessions."));
    expect(sessionRows(view)).toHaveLength(0);
  });

  it("keeps every session visible when the Space does not mark this one", async () => {
    // Without the current-session mark the page cannot tell which client is
    // this one, so it must not guess and fold the others behind it.
    space.sessionId = null;
    const view = await openAccount();

    expect(sessionRows(view)).toHaveLength(2);
    expect(panelText(view, "Account")).not.toContain("other session");
  });

  it("keeps a failed Sessions read recoverable with Retry", async () => {
    space.refuse.session_list = new Error("sessions unavailable");
    const view = await openAccount();

    await waitFor(() =>
      expect(sessionsPanel(view).textContent).toContain("Sessions could not be read."),
    );
    const retry = within(sessionsPanel(view)).getByRole("button", { name: "Try again" });
    expect(retry).toBeTruthy();
    expect(element(view, ".banner--error")).toBeTruthy();

    space.refuse.session_list = undefined;
    fireEvent.click(retry);
    await waitFor(() => expect(sessionRows(view)).toHaveLength(2));
    expect(sessionsPanel(view).textContent).not.toContain("Sessions could not be read.");
    expect(view.baseElement.querySelector(".banner--error")).toBeNull();
  });

  it("ignores a Sessions answer that arrived after a newer read", async () => {
    const releaseFirst = space.holdCommand("session_list");
    const view = await openAccount();
    const original = space.sessions.map((known) => ({ ...known }));

    fireEvent.click(element(view, '.settings__item[data-section="preferences"]'));
    flush();
    space.sessions = [];
    const releaseSecond = space.holdCommand("session_list");
    fireEvent.click(element(view, '.settings__item[data-section="account"]'));
    flush();

    releaseSecond();
    await waitFor(() => expect(sessionsPanel(view).textContent).toContain("No other sessions."));

    // The older command now answers with rows, but it no longer owns the list.
    space.sessions = original;
    releaseFirst();
    await drain();
    flush();
    expect(sessionsPanel(view).textContent).toContain("No other sessions.");
    expect(sessionRows(view)).toHaveLength(0);
  });

  it("distinguishes identical sessions and only ends other sessions after confirmation", async () => {
    const client = space.sessions.find((session) => !session.current);
    if (!client) throw new Error("missing test client");
    space.sessions.push(
      { ...client, id: "duplicate" },
      { ...client, name: "laptop 1", id: "literal" },
    );
    const view = await openAccount();
    const rows = within(sessionsPanel(view));
    for (const suffix of [1, 2, 3]) {
      expect(
        rows.getByRole("button", { name: `Session actions for laptop ${suffix}` }),
      ).toBeTruthy();
    }
    fireEvent.click(rows.getByRole("button", { name: "Sign out other sessions" }));
    fireEvent.click(await rows.findByRole("button", { name: "Cancel" }));
    expect(api.revokeOtherSessions).not.toHaveBeenCalled();
    fireEvent.click(await rows.findByRole("button", { name: "Sign out other sessions" }));
    fireEvent.click(await rows.findByRole("button", { name: "Sign out others" }));
    await waitFor(() => expect(sessionRows(view)).toHaveLength(1));
    expect(api.revokeOtherSessions).toHaveBeenCalledOnce();
    expect(space.sessionRevokes).toEqual([]);
    expect(sessionRow(view, "Firefox").textContent).toContain("Current session");
    expect(rows.queryByRole("button", { name: "Sign out other sessions" })).toBeNull();
  });

  it("signs out the other client with the current session's name", async () => {
    space.sessions = space.sessions.map((session) => ({ ...session, name: "Firefox" }));
    const view = await openAccount();

    fireEvent.click(screen.getByRole("button", { name: "Session actions for Firefox 1" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Sign out Firefox 1" }));
    await waitFor(() => expect(sessionRows(view)).toHaveLength(1));
    expect(space.sessionRevokes).toEqual(["s1"]);
    expect(space.sessions.map((known) => known.id)).toEqual(["s2"]);
    expect(sessionRow(view, "Firefox").textContent).toContain("Current session");
    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe("Session signed out"),
    );
  });

  it("removes a passkey only after confirmation and reads the list again", async () => {
    vi.spyOn(api, "passkeys")
      .mockResolvedValueOnce([{ id: "pk1", createdAt: 1_700_000_000_000 }])
      .mockResolvedValueOnce([{ id: "pk1", createdAt: 1_700_000_000_000 }])
      .mockResolvedValue([]);
    const removePasskey = vi.spyOn(api, "removePasskey").mockResolvedValue(undefined);
    const view = await openAccount();

    openPasskeys(view);
    await waitFor(() => expect(button(view, "Remove")).toBeTruthy());
    press(view, "Remove");
    await waitFor(() => expect(button(view, "Remove passkey?")).toBeTruthy());
    expect(panelText(view, "Account")).toContain(
      "This ends the sessions that signed in with this passkey, which may include this device. Your password still works.",
    );
    expect(removePasskey).not.toHaveBeenCalled();

    // Folding the manager cancels a destructive choice, even when the same
    // key is still present after a fresh read.
    flush(() => press(view, "Manage passkeys"));
    openPasskeys(view);
    await waitFor(() => expect(button(view, "Rename").disabled).toBe(false));
    expect(() => button(view, "Remove passkey?")).toThrow();
    flush(() => press(view, "Remove"));
    press(view, "Remove passkey?");
    await waitFor(() => expect(removePasskey).toHaveBeenCalledWith("pk1"));
    await waitFor(() => expect(panelText(view, "Account")).toContain("No passkey yet."));
    expect(panelText(view, "Account")).toContain(
      "The passkey is removed, and the sessions it signed in have ended.",
    );
  });

  it("renames a passkey in place through its row editor", async () => {
    vi.spyOn(api, "passkeys").mockResolvedValue([
      { id: "pk1", createdAt: 1_700_000_000_000, name: "Old name" },
    ]);
    const renamePasskey = vi.spyOn(api, "renamePasskey").mockResolvedValue(undefined);
    const view = await openAccount();
    openPasskeys(view);
    await waitFor(() => expect(button(view, "Rename")).toBeTruthy());

    press(view, "Rename");
    type(view, "passkey_rename", "  Work laptop  ");
    flush(() =>
      fireEvent.keyDown(field<HTMLInputElement>(view, "passkey_rename"), { key: "Enter" }),
    );

    await waitFor(() => expect(renamePasskey).toHaveBeenCalledWith("pk1", "Work laptop"));
    await waitFor(() => expect(panelText(view, "Account")).toContain("Work laptop"));
    expect(panelText(view, "Account")).not.toContain("Old name");
    expect(panelText(view, "Account")).toContain("Passkey renamed");
  });

  it("keeps Settings open while an IME composition handles Escape", async () => {
    vi.spyOn(api, "passkeys").mockResolvedValue([
      { id: "pk1", createdAt: 1_700_000_000_000, name: "Old name" },
    ]);
    const view = await openAccount();
    openPasskeys(view);
    await waitFor(() => expect(button(view, "Rename")).toBeTruthy());

    press(view, "Rename");
    flush();
    const input = field<HTMLInputElement>(view, "passkey_rename");
    fireEvent.compositionStart(input);
    fireEvent.keyDown(input, { key: "Escape", isComposing: true });
    flush();

    expect(view.baseElement.querySelector(".settings")).toBeTruthy();
    expect(field(view, "passkey_rename")).toBe(input);
    fireEvent.compositionEnd(input);
    fireEvent.keyDown(input, { key: "Escape" });
    await waitFor(() =>
      expect(view.baseElement.querySelector('[name="passkey_rename"]')).toBeNull(),
    );
    expect(view.baseElement.querySelector(".settings")).toBeTruthy();
  });

  it("leaves the signed-in client when removing its current-session passkey is unauthorized", async () => {
    vi.spyOn(api, "passkeys").mockResolvedValue([
      {
        id: "pk1",
        createdAt: 1_700_000_000_000,
        name: "This device",
        currentSession: true,
        sessionCount: 1,
      },
    ]);
    const removePasskey = vi
      .spyOn(api, "removePasskey")
      .mockRejectedValue(new ApiError(401, "unauthorized", "signed out"));
    const view = await openAccount();
    openPasskeys(view);
    await waitFor(() => expect(button(view, "Remove")).toBeTruthy());

    press(view, "Remove");
    await waitFor(() => expect(button(view, "Remove passkey?")).toBeTruthy());
    expect(panelText(view, "Account")).toContain("this device signs out immediately");
    press(view, "Remove passkey?");

    await waitFor(() => expect(removePasskey).toHaveBeenCalledWith("pk1"));
    await waitFor(() => expect(view.baseElement.querySelector(".auth")).toBeTruthy());
    expect(view.baseElement.querySelector(".settings")).toBeNull();
  });

  it("leaves immediately after a current-session passkey removal succeeds without rereading", async () => {
    const passkeys = vi.spyOn(api, "passkeys").mockResolvedValue([
      {
        id: "pk1",
        createdAt: 1_700_000_000_000,
        name: "This device",
        currentSession: true,
        sessionCount: 1,
      },
    ]);
    const removePasskey = vi.spyOn(api, "removePasskey").mockResolvedValue(undefined);
    const view = await openAccount();
    openPasskeys(view);
    await waitFor(() => expect(button(view, "Remove")).toBeTruthy());

    press(view, "Remove");
    await waitFor(() => expect(button(view, "Remove passkey?")).toBeTruthy());
    press(view, "Remove passkey?");

    await waitFor(() => expect(removePasskey).toHaveBeenCalledWith("pk1"));
    await waitFor(() => expect(view.baseElement.querySelector(".auth")).toBeTruthy());
    expect(passkeys).toHaveBeenCalledTimes(1);
    expect(view.baseElement.querySelector(".settings")).toBeNull();
  });

  it("formats a passkey's added time in the reader's language", async () => {
    const createdAt = 1_700_000_000_000;
    vi.spyOn(api, "passkeys").mockResolvedValue([{ id: "pk1", createdAt }]);
    const view = await openAccount();

    openPasskeys(view);
    await waitFor(() => expect(panelText(view, "Account")).toContain(`Added ${stamp(createdAt)}`));
    flush(() => setLocale("zh-CN"));
    expect(panelText(view, "账号")).toContain(`添加于 ${stamp(createdAt)}`);
  });

  it("signs out everywhere after a second press", async () => {
    serveFiles();
    const view = await openAccount();

    // The first press arms the sign-out; nothing has reached the Space yet.
    press(view, "Sign out everywhere");
    await waitFor(() => expect(button(view, "Sign out everywhere?")).toBeTruthy());
    expect(element(view, ".inline-confirm__hint").textContent).toBe(
      "This signs out every client in every Space, including this one.",
    );
    expect(space.loggedOut).toBeNull();

    press(view, "Sign out everywhere?");
    await waitFor(() => expect(view.baseElement.querySelector(".auth")).toBeTruthy());
    // The HTTP sign-out ended every session, and the page asks for the sign-in
    // screen rather than a workspace it can no longer read.
    expect(space.loggedOut).toBe("all");
    expect(view.baseElement.querySelector(".settings")).toBeNull();
  });

  it("signs this client out and keeps the other sessions signed in", async () => {
    serveFiles();
    const view = await openAccount();

    press(view, "Sign out this client");
    await waitFor(() => expect(view.baseElement.querySelector(".auth")).toBeTruthy());
    expect(space.loggedOut).toBe("current");
    expect(view.baseElement.querySelector(".settings")).toBeNull();
  });

  it("stays signed in when the Space could not be reached to sign out", async () => {
    serveFiles();
    space.logoutFails = true;
    const view = await openAccount();

    press(view, "Sign out this client");
    await waitFor(() => expect(element(view, ".banner--error")).toBeTruthy());
    expect(view.baseElement.querySelector(".auth")).toBeNull();
    expect(view.baseElement.querySelector(".settings__pane")).toBeTruthy();
    expect(space.loggedOut).toBeNull();
  });

  it("keeps a mismatched new password in the form, with no command sent", async () => {
    const view = await openAccount();

    changePassword(view, PASSWORD, "a much better password", "a different password");
    await waitFor(() =>
      expect(element(view, '[role="alert"]').textContent).toBe("The new passwords do not match."),
    );
    expect(space.passwordChanges).toHaveLength(0);
    // The fields keep what the User typed, so the form is where it is fixed.
    expect(field<HTMLInputElement>(view, "new_password").value).toBe("a much better password");
  });

  it("names a wrong current password instead of a short new one", async () => {
    const view = await openAccount();
    space.refuse.password_change = new ProtocolError(
      "invalid_current_password",
      "the current password is not correct",
    );

    changePassword(view, "wrong password", "a much better password");
    await waitFor(() =>
      expect(element(view, '[role="alert"]').textContent).toBe(
        "The current password is not correct.",
      ),
    );
    expect(space.passwordChanges).toHaveLength(0);
  });

  it("changes the password, clears the form, and says what happened", async () => {
    const view = await openAccount();

    changePassword(view, PASSWORD, "a much better password");
    await waitFor(() =>
      expect(space.passwordChanges).toContainEqual({
        current: PASSWORD,
        next: "a much better password",
      }),
    );
    // The answer ended the other clients: the list now holds this session alone.
    await waitFor(() => expect(sessionRows(view)).toHaveLength(1));
    await waitFor(() =>
      expect(element(view, '.settings [role="status"]').textContent).toContain(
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
    await waitFor(() => expect(view.baseElement.querySelector(".auth")).toBeTruthy());
    expect(view.baseElement.querySelector(".settings")).toBeNull();
  });

  it("leaves the signed-in client when the Passkey read is unauthorized", async () => {
    vi.spyOn(api, "passkeys").mockRejectedValue(new ApiError(401, "unauthorized", "signed out"));
    vi.spyOn(api, "logout").mockResolvedValue({ signed_out: true });
    const view = renderApp();
    await openSettingsSection(view, "Account");

    await waitFor(() => expect(button(view, "Manage passkeys").disabled).toBe(false));
    openPasskeys(view);
    await waitFor(() => expect(view.baseElement.querySelector(".auth")).toBeTruthy());
    expect(view.baseElement.querySelector(".settings")).toBeNull();
    expect(api.logout).not.toHaveBeenCalled();
  });
});
