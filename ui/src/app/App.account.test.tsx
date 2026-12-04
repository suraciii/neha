// What the Account section of Settings shows and does: the clients signed in as
// the reader, the way to end them, and the password form. The fake Space keeps
// the sessions and the sign-out route, so a test reads what the page asked of it.
import { fireEvent, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError, api, type CommandCall, ProtocolError } from "@/shared/api";
import { locale, setLocale } from "@/shared/i18n";
import {
  FakeCommands,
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
  const original = FakeCommands.prototype.command;
  const implementation = async function (
    this: FakeCommands,
    name: CommandCall["name"],
    args?: unknown,
    timeoutMs?: number,
  ) {
    if (name === "space_settings") {
      return {
        hosted: true,
        your_spaces_url: yourSpacesUrl,
        welcome_bot: space.welcomeBot,
        standing_work_paused: space.standingWorkPaused,
      } as never;
    }
    return original.call(this, name, args, timeoutMs) as never;
  } as FakeCommands["command"];
  vi.spyOn(FakeCommands.prototype, "command").mockImplementation(implementation);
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

// The Sessions block, without the passkeys or terminal form beside it.
function sessionsPanel(view: View): HTMLElement {
  const heading = Array.from(view.container.querySelectorAll<HTMLElement>("h3")).find(
    (known) => known.textContent === "Sessions",
  );
  const panel = heading?.closest<HTMLElement>(".panel__form");
  if (!panel) throw new Error("no Sessions panel in the view");
  return panel;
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

  it("keeps a Hosted Account free of Local-only controls and links to Your Spaces", async () => {
    hostSpace();
    const passkeys = vi.spyOn(api, "passkeys");
    const view = renderApp();
    await openSettingsSection(view, "Account");

    await waitFor(() => expect(panelText(view, "Account")).toContain("Your Spaces"));
    expect(panelText(view, "Account")).toContain("Ada · Owner");
    expect(button(view, "Sign out this client")).toBeTruthy();
    expect(button(view, "Sign out everywhere")).toBeTruthy();
    expect(view.getByRole("link", { name: "Open Your Spaces" }).getAttribute("href")).toBe(
      "https://neha.test",
    );
    for (const absent of [
      "Passkeys",
      "Authenticator",
      "Sessions",
      "Terminal sign-in",
      "Change password",
    ]) {
      expect(panelText(view, "Account")).not.toContain(absent);
    }
    expect(space.asked).not.toContain("invitation_list");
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

  it("signs a Hosted client out everywhere through delegated logout", async () => {
    serveFiles();
    hostSpace();
    const view = renderApp();
    await openSettingsSection(view, "Account");
    await waitFor(() => expect(panelText(view, "Account")).toContain("Your Spaces"));
    await waitFor(() => expect(button(view, "Sign out everywhere").disabled).toBe(false));

    press(view, "Sign out everywhere");
    await waitFor(() => expect(button(view, "Sign out everywhere?")).toBeTruthy());
    press(view, "Sign out everywhere?");
    await waitFor(() => expect(view.container.querySelector(".auth")).toBeTruthy());
    expect(space.loggedOut).toBe("all");
    expect(space.asked).not.toContain("session_list");
  });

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

    flush(() => setLocale("zh-CN"));
    const chinese = panelText(view, "账户");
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
    expect(view.container.querySelector(".banner--error")).toBeNull();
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
    expect(panelText(view, "Account")).toContain(
      "This ends the sessions that signed in with this passkey, which may include this device. Your password still works.",
    );
    expect(removePasskey).not.toHaveBeenCalled();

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
    await waitFor(() => expect(button(view, "Rename")).toBeTruthy());

    press(view, "Rename");
    flush();
    const input = field<HTMLInputElement>(view, "passkey_rename");
    fireEvent.compositionStart(input);
    fireEvent.keyDown(input, { key: "Escape", isComposing: true });
    flush();

    expect(view.container.querySelector(".settings")).toBeTruthy();
    expect(field(view, "passkey_rename")).toBe(input);
    fireEvent.compositionEnd(input);
    fireEvent.keyDown(input, { key: "Escape" });
    await waitFor(() => expect(view.container.querySelector('[name="passkey_rename"]')).toBeNull());
    expect(view.container.querySelector(".settings")).toBeTruthy();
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
    await waitFor(() => expect(button(view, "Remove")).toBeTruthy());

    press(view, "Remove");
    await waitFor(() => expect(button(view, "Remove passkey?")).toBeTruthy());
    expect(panelText(view, "Account")).toContain("this device signs out immediately");
    press(view, "Remove passkey?");

    await waitFor(() => expect(removePasskey).toHaveBeenCalledWith("pk1"));
    await waitFor(() => expect(view.container.querySelector(".auth")).toBeTruthy());
    expect(view.container.querySelector(".settings")).toBeNull();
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
    await waitFor(() => expect(button(view, "Remove")).toBeTruthy());

    press(view, "Remove");
    await waitFor(() => expect(button(view, "Remove passkey?")).toBeTruthy());
    press(view, "Remove passkey?");

    await waitFor(() => expect(removePasskey).toHaveBeenCalledWith("pk1"));
    await waitFor(() => expect(view.container.querySelector(".auth")).toBeTruthy());
    expect(passkeys).toHaveBeenCalledTimes(1);
    expect(view.container.querySelector(".settings")).toBeNull();
  });

  it("formats a passkey's added time in the reader's language", async () => {
    const createdAt = 1_700_000_000_000;
    vi.spyOn(api, "passkeys").mockResolvedValue([{ id: "pk1", createdAt }]);
    const view = await openAccount();

    await waitFor(() => expect(panelText(view, "Account")).toContain(`Added ${stamp(createdAt)}`));
    flush(() => setLocale("zh-CN"));
    expect(panelText(view, "账户")).toContain(`添加于 ${stamp(createdAt)}`);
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

  it("leaves the signed-in client when the Passkey read is unauthorized", async () => {
    vi.spyOn(api, "passkeys").mockRejectedValue(new ApiError(401, "unauthorized", "signed out"));
    vi.spyOn(api, "logout").mockResolvedValue({ signed_out: true });
    const view = renderApp();
    await openSettingsSection(view, "Account");

    await waitFor(() => expect(view.container.querySelector(".auth")).toBeTruthy());
    expect(view.container.querySelector(".settings")).toBeNull();
    expect(api.logout).not.toHaveBeenCalled();
  });
});
