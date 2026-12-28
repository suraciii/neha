// What the Account section of Settings shows and does: the clients signed in as
// the reader, the way to end them, and the password form. The fake Space keeps
// the sessions and the sign-out route, so a test reads what the page asked of it.

import { fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { type Account, type DeploymentConfig, ProtocolError } from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import { locale, setLocale } from "@/shared/i18n";
import { clearPwaShellCache } from "@/shared/lib/browser";
import { browserLocation } from "@/shared/lib/navigation";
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
  openSettingsSurface,
  panelText,
  renderApp,
  settingsSection,
  useView,
} from "@/test/view";
import App from "./App";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

vi.mock("@/shared/lib/browser", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/lib/browser")>();
  return { ...actual, clearPwaShellCache: vi.fn(actual.clearPwaShellCache) };
});

type View = ReturnType<typeof renderApp>;

// A Local Deployment keeps the Account section inside Settings; a Hosted one
// manages it in the Console. Remote Access is on, because a loopback-only Space
// hides the public-facing credential forms this file covers.
function localApp(deployment: Partial<DeploymentConfig> = {}): View {
  return renderApp({
    deployment: {
      deployment_mode: "local",
      address_mode: "single_origin",
      require_email: false,
      connect_enabled: true,
      ...deployment,
    },
  });
}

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
async function openAccount(deployment: Partial<DeploymentConfig> = {}): Promise<View> {
  const view = localApp(deployment);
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

  it("keeps a Hosted Account out of Settings and links to the Console", async () => {
    hostSpace();
    const passkeys = vi.spyOn(api, "passkeys");
    const view = renderApp();
    await openSettingsSurface(view);

    // A Hosted Deployment manages the Account and its security in the Console.
    // The link appears once the deployment answer lands, which also proves the
    // absent Account section is the Hosted contract rather than a pending read.
    const consoleLink = await waitFor(() =>
      element<HTMLAnchorElement>(view, ".settings__nav-foot .settings__nav-link"),
    );
    expect(() => settingsSection(view, "Account")).toThrow(
      "no Account section in the Settings dialog",
    );
    expect(consoleLink.textContent?.trim()).toBe("Account & security in Console");
    expect(consoleLink.getAttribute("href")).toBe("https://neha.test/console/account");
    expect(screen.queryByRole("button", { name: "Sign out this client" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Sign out everywhere" })).toBeNull();
    const settingsText = element(view, ".settings").textContent ?? "";
    for (const absent of ["Add a passkey", "Add an Authenticator", "Current password"]) {
      expect(settingsText).not.toContain(absent);
    }
    expect(space.asked).not.toContain("session_list");
    expect(passkeys).not.toHaveBeenCalled();
  });

  it("lists the current session first and counts the other sessions", async () => {
    const view = await openAccount();

    // The panel names the signed-in account and its role.
    const panel = panelText(view, "Account");
    expect(panel).toContain("Ada · Space Owner");
    // The current session leads under its own heading and has no menu; only
    // the other client has one. A short list needs no extra step.
    expect(sessionRows(view)).toHaveLength(2);
    const current = sessionsPanel(view).querySelector<HTMLElement>(
      'section[aria-labelledby="settings-account-current-session"]',
    );
    expect(current?.querySelector("h4")?.textContent).toBe("Current session");
    expect(current?.textContent).toContain("Firefox");
    const browser = sessionRow(view, "Firefox");
    expect(browser.textContent).toContain(`Signed in ${stamp(SESSION_SIGNED_IN)}`);
    expect(within(browser).queryByRole("button")).toBeNull();
    const others = sessionsPanel(view).querySelector<HTMLElement>(
      'section[aria-labelledby="settings-account-other-sessions"]',
    );
    expect(others?.querySelector("h4")?.textContent?.trim()).toBe("Other sessions 1");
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
    expect(chinese).toContain("当前会话");
    expect(chinese).toContain("其他会话");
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

  it("folds four other sessions behind the first three and expands them on request", async () => {
    const current = space.sessions.find((session) => session.current);
    if (!current) throw new Error("missing current session");
    space.sessions = [
      current,
      ...[1, 2, 3, 4].map((index) => ({
        id: `extra-${index}`,
        kind: "browser",
        name: `Client ${index}`,
        current: false,
        createdAt: SESSION_SIGNED_IN - index * 1_000_000,
        lastSeen: SESSION_LAST_SEEN - index * 1_000_000,
      })),
    ];
    const view = await openAccount();
    const panel = sessionsPanel(view);

    // The current session plus the first three others; the fourth waits.
    expect(sessionRows(view)).toHaveLength(4);
    expect(panel.querySelector("#settings-account-other-sessions")?.textContent?.trim()).toBe(
      "Other sessions 4",
    );
    expect(within(panel).queryAllByRole("button", { name: /^Session actions for / })).toHaveLength(
      3,
    );
    flush(() => fireEvent.click(within(panel).getByRole("button", { name: "Show more (1)" })));
    expect(sessionRows(view)).toHaveLength(5);
    expect(within(panel).queryAllByRole("button", { name: /^Session actions for / })).toHaveLength(
      4,
    );
    flush(() =>
      fireEvent.click(within(panel).getByRole("button", { name: "Show fewer sessions" })),
    );
    expect(sessionRows(view)).toHaveLength(4);
  });

  it("keeps every session visible when the Space does not mark this one", async () => {
    // Without the current-session mark the page cannot tell which client is
    // this one, so it must not guess and fold the others behind it.
    space.sessionId = null;
    const view = await openAccount();

    expect(sessionRows(view)).toHaveLength(2);
    expect(sessionsPanel(view).querySelector("#settings-account-current-session")).toBeNull();
    expect(within(sessionsPanel(view)).queryByText("Current session")).toBeNull();
    expect(
      within(sessionsPanel(view)).queryByRole("button", { name: "Sign out other sessions" }),
    ).toBeNull();
    expect(
      within(sessionRow(view, "Firefox")).getByRole("button", {
        name: "Session actions for Firefox",
      }),
    ).toBeTruthy();
    expect(
      within(sessionRow(view, "laptop")).getByRole("button", {
        name: "Session actions for laptop",
      }),
    ).toBeTruthy();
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
    expect(within(sessionRow(view, "Firefox")).queryByRole("button")).toBeNull();
    expect(sessionsPanel(view).querySelector("#settings-account-current-session")).toBeTruthy();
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
    expect(within(sessionRow(view, "Firefox")).queryByRole("button")).toBeNull();
    expect(sessionsPanel(view).querySelector("#settings-account-current-session")).toBeTruthy();
    await waitFor(() =>
      expect(within(sessionsPanel(view)).getByRole("status").textContent).toBe(
        "Signed out Firefox 1",
      ),
    );
    // The success lives beside the Sessions list, not in the dialog's own note.
    expect(view.baseElement.querySelector(".dialog__note")).toBeNull();
  });

  it("moves the keyboard to the next session after a real refresh of the list", async () => {
    space.sessions = [
      ...space.sessions,
      {
        id: "tablet-1",
        kind: "browser",
        name: "tablet",
        current: false,
        createdAt: SESSION_SIGNED_IN - 2_000_000,
        lastSeen: SESSION_LAST_SEEN - 2_000_000,
      },
    ];
    const view = await openAccount();
    const release = space.holdCommand("session_list");

    fireEvent.click(screen.getByRole("button", { name: "Session actions for laptop" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Sign out laptop" }));
    await waitFor(() => expect(sessionsPanel(view).textContent).toContain("Loading sessions…"));
    expect(document.activeElement).toBe(element(view, "#settings-account-sessions"));

    release();
    await waitFor(() =>
      expect(document.activeElement).toBe(
        within(sessionsPanel(view)).getByRole("button", { name: "Session actions for tablet" }),
      ),
    );
    expect(space.sessionRevokes).toEqual(["s1"]);
    expect(within(sessionsPanel(view)).getByRole("status").textContent).toBe("Signed out laptop");
  });

  it("keeps a session and explains when its sign-out is refused", async () => {
    space.refuse.session_revoke = new ApiError(500, "internal", "could not end the session");
    const view = await openAccount();

    fireEvent.click(screen.getByRole("button", { name: "Session actions for laptop" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Sign out laptop" }));

    await waitFor(() => expect(element(view, ".banner--error")).toBeTruthy());
    // The refusal leaves the list intact, and the current session stays too.
    expect(sessionRows(view)).toHaveLength(2);
    expect(space.sessionRevokes).toEqual([]);
    expect(sessionsPanel(view).querySelector("#settings-account-current-session")).toBeTruthy();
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
    await waitFor(() => expect(button(view, "Rename Passkey").disabled).toBe(false));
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
    await waitFor(() => expect(button(view, "Rename Old name")).toBeTruthy());

    press(view, "Rename Old name");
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
    await waitFor(() => expect(button(view, "Rename Old name")).toBeTruthy());

    press(view, "Rename Old name");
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
    const clearCache = vi.mocked(clearPwaShellCache);
    clearCache.mockClear();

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
    expect(clearCache).toHaveBeenCalledOnce();
    expect(view.baseElement.querySelector(".settings")).toBeNull();
  });

  it("signs this client out and keeps the other sessions signed in", async () => {
    serveFiles();
    const meta = document.createElement("meta");
    meta.name = "apple-mobile-web-app-title";
    meta.content = "Studio & Mac";
    document.head.append(meta);
    try {
      const view = await openAccount();

      press(view, "Sign out this client");
      await waitFor(() => expect(view.baseElement.querySelector(".auth")).toBeTruthy());
      expect(meta.getAttribute("content")).toBe("Neha");
      expect(space.loggedOut).toBe("current");
      expect(space.sessionRevokes).toEqual([]);
      expect(api.revokeOtherSessions).not.toHaveBeenCalled();
      expect(space.sessions).toHaveLength(2);
      expect(view.baseElement.querySelector(".settings")).toBeNull();
    } finally {
      meta.remove();
    }
  });

  it("sends a Space subdomain's global sign-out to the root Account page without signing out", async () => {
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const clearCache = vi.mocked(clearPwaShellCache);
    const view = await openAccount({ address_mode: "subdomain", root_origin: "https://neha.test" });
    clearCache.mockClear();

    expect(button(view, "Sign out everywhere in Account")).toBeTruthy();
    expect(panelText(view, "Account")).toContain(
      "Sessions cover every Space on this account. Continue to the Account page to sign out everywhere.",
    );
    expect(() => button(view, "Sign out everywhere")).toThrow();
    expect(() => button(view, "Sign out everywhere?")).toThrow();
    press(view, "Sign out everywhere in Account");

    await waitFor(() => expect(assign).toHaveBeenCalledWith("https://neha.test/console/account"));
    expect(clearCache).not.toHaveBeenCalled();
    expect(space.loggedOut).toBeNull();
    expect(space.sessions).toHaveLength(2);
    expect(view.baseElement.querySelector(".settings__pane")).toBeTruthy();
    expect(view.baseElement.querySelector(".banner--error")).toBeNull();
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

  it("stays signed in when every session could not be signed out", async () => {
    serveFiles();
    space.logoutFails = true;
    const view = await openAccount();

    press(view, "Sign out everywhere");
    await waitFor(() => expect(button(view, "Sign out everywhere?")).toBeTruthy());
    press(view, "Sign out everywhere?");

    await waitFor(() => expect(element(view, ".banner--error")).toBeTruthy());
    expect(space.loggedOut).toBeNull();
    expect(view.baseElement.querySelector(".settings__pane")).toBeTruthy();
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
    const view = localApp();
    await openSettingsSection(view, "Account");
    // The refused read takes the page to sign-in instead of leaving a Settings
    // surface that cannot answer.
    await waitFor(() => expect(view.baseElement.querySelector(".auth")).toBeTruthy());
    expect(view.baseElement.querySelector(".settings")).toBeNull();
  });

  it("leaves the signed-in client when the Passkey read is unauthorized", async () => {
    vi.spyOn(api, "passkeys").mockRejectedValue(new ApiError(401, "unauthorized", "signed out"));
    vi.spyOn(api, "logout").mockResolvedValue({ signed_out: true });
    const view = localApp();
    await openSettingsSection(view, "Account");

    await waitFor(() => expect(button(view, "Manage passkeys").disabled).toBe(false));
    openPasskeys(view);
    await waitFor(() => expect(view.baseElement.querySelector(".auth")).toBeTruthy());
    expect(view.baseElement.querySelector(".settings")).toBeNull();
    expect(api.logout).not.toHaveBeenCalled();
  });
});

describe("the desktop Connect phone entry", () => {
  const phoneConnectConfig: DeploymentConfig = {
    initialized: true,
    ux_mode: "single",
    address_mode: "single_origin",
    require_email: false,
    email_delivery: false,
    email_otp_enabled: false,
    registration_mode: "invite_only",
    default_space_quota: 0,
    passkey_enabled: false,
    default_space_id: "s1",
    root_origin: "https://space.test",
    domain: "space.test",
    password_login: true,
    external_providers: [],
    deployment_mode: "local",
    connect_enabled: true,
    external_origin: "https://phone.space.test",
    space_name: "Work Studio",
    account: null,
  };

  const paired = {
    nonce: "nonce-1",
    connect_url: "https://phone.space.test/connect?pair=nonce-1",
    expires_in: 300,
  };

  beforeEach(() => {
    history.replaceState({}, "", "/");
    vi.spyOn(api, "spaceBootstrap").mockResolvedValue({
      ux_mode: "single",
      address_mode: "single_origin",
      deployment_mode: "local",
      root_origin: phoneConnectConfig.root_origin,
    });
    vi.spyOn(api, "deploymentConfig").mockResolvedValue(phoneConnectConfig);
    vi.spyOn(api, "connectPair").mockResolvedValue(paired);
    vi.spyOn(api, "sessions").mockResolvedValue([]);
    vi.spyOn(api, "passkeys").mockResolvedValue([]);
    vi.spyOn(api, "hostMe").mockRejectedValue(new ApiError(404, "not_found", "not found"));
    vi.spyOn(api, "identities").mockResolvedValue({ identities: [] });
    vi.spyOn(api, "spaceMembers").mockResolvedValue([]);
    vi.spyOn(api, "spaceInvitations").mockResolvedValue([]);
    vi.spyOn(api, "setMyLocale").mockImplementation(async (value) => ({ locale: value }));
  });

  afterEach(() => {
    delete (window as { nehaDesktop?: unknown }).nehaDesktop;
    history.replaceState({}, "", "/");
  });

  it("opens Settings at Account and the pairing subview from #connect-phone", async () => {
    history.replaceState({}, "", "/#connect-phone");
    vi.spyOn(api, "me").mockResolvedValue(space.account as Account);
    const view = render(() => <App />);

    await waitFor(() => expect(view.baseElement.querySelector("form.composer")).toBeTruthy());
    // The fragment is consumed at boot, so a refresh opens the plain Space.
    expect(location.hash).toBe("");
    await waitFor(() =>
      expect(screen.getByRole("img", { name: "Connection QR code" })).toBeTruthy(),
    );
    // One modal only: the pairing replaces the Account pane inside Settings
    // instead of opening a second dialog over it.
    expect(screen.getAllByRole("dialog")).toHaveLength(1);
    expect(screen.getByRole("dialog", { name: "Settings" })).toBeTruthy();
    expect(view.baseElement.querySelector(".settings__heading")?.textContent).toBe("Connect phone");
    flush(() => fireEvent.click(element(view, ".settings__back")));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-phone-connect-open]")).toBeTruthy(),
    );
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.baseElement.querySelector("[data-phone-connect-open]"),
      ),
    );
    expect(screen.getAllByRole("dialog")).toHaveLength(1);
    expect(view.baseElement.textContent).toContain("Sessions");
  });

  it("opens the same dialog from the shell's menu event on an open Space", async () => {
    let request: (() => void) | undefined;
    (window as Window).nehaDesktop = {
      openSpaces: vi.fn(),
      getSpaceLabel: vi.fn().mockResolvedValue("Local Space"),
      hostedRoot: vi.fn().mockResolvedValue(null),
      openYourSpaces: vi.fn().mockResolvedValue({ ok: true }),
      onSpaceAttention: vi.fn(() => () => {}),
      onOpenPhoneConnect: vi.fn((callback: () => void) => {
        request = callback;
        return () => {};
      }),
    };
    vi.spyOn(api, "me").mockResolvedValue(space.account as Account);
    const view = render(() => <App />);

    await waitFor(() => expect(view.baseElement.querySelector("form.composer")).toBeTruthy());
    await waitFor(() => expect(request).toBeTruthy());
    request?.();

    await waitFor(() =>
      expect(screen.getByRole("img", { name: "Connection QR code" })).toBeTruthy(),
    );
    expect(screen.getAllByRole("dialog")).toHaveLength(1);
    expect(screen.getByRole("dialog", { name: "Settings" })).toBeTruthy();
    expect(view.baseElement.querySelector(".settings__heading")?.textContent).toBe("Connect phone");
  });

  it("ignores the deep link on a signed-out page", async () => {
    history.replaceState({}, "", "/#connect-phone");
    vi.spyOn(api, "me").mockRejectedValue(new ApiError(401, "unauthorized", "signed out"));
    const view = render(() => <App />);

    await waitFor(() => expect(view.baseElement.querySelector(".auth")).toBeTruthy());
    expect(location.hash).toBe("");
    expect(screen.queryByRole("dialog")).toBeNull();
  });
});
