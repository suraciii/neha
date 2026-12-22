// What a test needs to render the client against the fake Space and read the view.
import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeAll, beforeEach, expect, vi } from "vitest";

import App from "@/app/App";
import type {
  Account,
  Author,
  Commands,
  DeploymentConfig,
  EventKind,
  RecordEvent,
  SpaceBootstrap,
  SpaceInvitation,
} from "@/shared/api";
import { ApiError, api, ProtocolError } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { setTheme, THEME_MEDIA_QUERY, THEME_STORAGE_KEY } from "@/shared/lib/interaction";
import { FakeCommands, space } from "./fakeSpace";
import { chooseWorkspace } from "./workspace";

export type View = ReturnType<typeof render>;

export function element<T extends Element>(view: View, selector: string): T {
  const found =
    view.container.querySelector<T>(selector) ?? view.baseElement.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} in the view`);
  return found;
}

// The button the test names, found by what it says or its accessible label.
export function button(view: View, text: string): HTMLButtonElement {
  const match = (root: ParentNode) =>
    Array.from(root.querySelectorAll<HTMLButtonElement>("button")).find(
      (known) =>
        known.textContent?.trim() === text || known.getAttribute("aria-label")?.trim() === text,
    );
  const found = match(view.container) ?? match(view.baseElement);
  if (!found) throw new Error(`no ${text} button in the view`);
  return found;
}

// The headings one section is known by. The Settings navigation and the pane's
// own title can name the same section differently, so a test names the section
// and the harness accepts either heading.
const SECTION_HEADINGS: Record<string, string[]> = {
  Account: ["Account", "Account & security"],
  账号: ["账号", "账号与安全"],
};

function headings(name: string): string[] {
  return SECTION_HEADINGS[name] ?? [name];
}

// What one section says, found by its own heading: a Settings section, a Bot
// settings section, or one of the raised panels the library views still use.
export function panelText(view: View, heading: string): string {
  const match = (root: ParentNode) =>
    Array.from(
      root.querySelectorAll<HTMLElement>(".panel, .settings-section, .bot-panel .bot-section"),
    ).find((known) => headings(heading).includes(known.querySelector("h2")?.textContent ?? ""));
  const panel = match(view.container) ?? match(view.baseElement);
  if (!panel) throw new Error(`no ${heading} panel in the view`);
  return panel.textContent ?? "";
}

// What one section says anywhere in the view, including a Bot tab the panel
// keeps hidden. A test that writes through one control and reads another still
// names every pane the client holds; the tab switch itself is not part of what
// it checks.
export function anyPanelText(view: View, heading: string): string {
  const match = (root: ParentNode) =>
    Array.from(root.querySelectorAll<HTMLElement>(".panel, .settings-section, .bot-section")).find(
      (known) => known.querySelector("h2")?.textContent === heading,
    );
  const panel = match(view.container) ?? match(view.baseElement);
  if (!panel) throw new Error(`no ${heading} panel in the view`);
  return panel.textContent ?? "";
}

// Renders the client, signed in to the fake Space. A test that needs the
// deployment to answer differently from the harness's own passes the fields it
// changes, such as the identity providers the Account page offers.
export function renderApp(
  options: {
    deployment?: Partial<DeploymentConfig>;
    // Fields the Space's own bootstrap answers beyond the harness's own.
    bootstrap?: Partial<SpaceBootstrap>;
  } = {},
): View {
  const fake = new FakeCommands() as unknown as Commands;
  vi.spyOn(api, "me").mockResolvedValue(space.account as Account);
  const hosted = space.hosted;
  const deploymentMode =
    options.deployment?.deployment_mode ?? options.bootstrap?.deployment_mode ?? "standalone";
  space.deploymentMode = deploymentMode;
  const subdomain = hosted && space.yourSpacesUrl !== location.origin;
  const rootOrigin = subdomain
    ? (space.yourSpacesUrl ?? "https://neha.test")
    : window.location.origin;
  vi.spyOn(api, "spaceBootstrap").mockResolvedValue({
    ux_mode: subdomain ? "multi" : "single",
    address_mode: subdomain ? "subdomain" : "single_origin",
    deployment_mode: "standalone",
    root_origin: rootOrigin,
    ...options.bootstrap,
  });
  vi.spyOn(api, "deploymentConfig").mockResolvedValue({
    initialized: true,
    ux_mode: subdomain ? "multi" : "single",
    address_mode: subdomain ? "subdomain" : "single_origin",
    require_email: hosted,
    email_delivery: false,
    email_otp_enabled: false,
    registration_mode: "invite_only",
    default_space_quota: 0,
    passkey_enabled: false,
    default_space_id: subdomain ? null : "s1",
    root_origin: rootOrigin,
    domain: "neha.test",
    password_login: true,
    external_providers: [],
    account: {
      id: space.account.id,
      email: null,
      username: "ada",
      email_verified: false,
      display_name: space.account.display_name,
      is_operator: true,
      space_quota: 1,
      status: "active",
      created_at: 0,
    },
    ...options.deployment,
  });
  // No WeChat channel is connected in the fake Space unless a test says so.
  vi.spyOn(api, "channels").mockResolvedValue({ enabled: true, channels: [] });
  if (!vi.isMockFunction(api.setMyLocale)) {
    vi.spyOn(api, "setMyLocale").mockImplementation(async (value) => ({ locale: value }));
  }
  if (!vi.isMockFunction(api.hostMe)) {
    vi.spyOn(api, "hostMe").mockRejectedValue(new ApiError(404, "not_found", "not found"));
  }
  if (!vi.isMockFunction(api.identities)) {
    vi.spyOn(api, "identities").mockResolvedValue({ identities: [] });
  }
  if (!vi.isMockFunction(globalThis.fetch)) {
    const baseFetch = globalThis.fetch;
    vi.spyOn(globalThis, "fetch").mockImplementation((input, init) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
      if (url === "/api/space/invitations/received-count") {
        return Promise.resolve(
          new Response(JSON.stringify({ pending_count: 0 }), {
            status: 200,
            headers: { "content-type": "application/json" },
          }),
        );
      }
      return baseFetch(input, init);
    });
  }
  vi.spyOn(api, "spaceMembers").mockImplementation(async () => {
    const users = await fake.command("user_list");
    return users.map((user, index) => ({
      local_user_id: user.id,
      account_id: `a${index + 1}`,
      email: null,
      username: user.display_name.toLowerCase(),
      display_name: user.display_name,
      role: user.role,
      joined_at: 0,
      is_owner: user.role === "owner",
      is_operator: user.role === "owner",
      has_authenticator: user.authenticator,
    }));
  });
  vi.spyOn(api, "spaceInvitations").mockImplementation(async () => {
    space.invitationReads += 1;
    const gate = space.holds.invitation_list?.shift();
    if (gate) await gate;
    if (space.refuse.invitation_list) throw space.refuse.invitation_list;
    return space.invitations.map((row) => ({ ...row }));
  });
  vi.spyOn(api, "createSpaceInvitation").mockImplementation(
    async (label, _requestId, _maxUses, recipient) => {
      const direct = recipient !== undefined && recipient.trim() !== "";
      const name = label === "" ? "invitation_create" : "invitation_create_labeled";
      const gate = space.holds[name]?.shift();
      if (gate) await gate;
      if (space.refuse[name]) throw space.refuse[name];
      if (!space.account.is_admin) {
        throw new ProtocolError("forbidden", "only the Space Owner or an Admin invites a User");
      }
      space.invitationSeq += 1;
      const secret = `secret${space.invitationSeq}`;
      const invitation: SpaceInvitation = {
        id: `inv${space.invitationSeq}`,
        label,
        created_at: new Date(2026, 0, 1, 12).getTime() * 1_000,
        expires_at: new Date(2026, 0, 8, 12).getTime() * 1_000,
        status: "pending",
        max_uses: direct ? 1 : 0,
        use_count: 0,
        kind: direct ? "direct" : "link",
        ...(direct ? { recipient: recipient.trim() } : {}),
      };
      space.invitations = [invitation, ...space.invitations];
      space.invitationCreates.push(
        direct ? { label, secret, recipient: recipient.trim() } : { label, secret },
      );
      return {
        url: direct || space.redactInvitation ? null : `${location.origin}/space-invite#${secret}`,
        invitation,
      };
    },
  );
  vi.spyOn(api, "revokeSpaceInvitation").mockImplementation(async (id) => {
    if (space.refuse.invitation_revoke) throw space.refuse.invitation_revoke;
    if (!space.account.is_admin) {
      throw new ProtocolError(
        "forbidden",
        "only the Space Owner or an Admin revokes an invitation",
      );
    }
    if (!space.invitations.some((invitation) => invitation.id === id)) {
      throw new ProtocolError("not_found", "no such invitation");
    }
    space.invitationRevokes.push(id);
    // The Space keeps the revoked link in its history; only pending rows reach
    // the member page, and an unnamed link's number stays stable.
    space.invitations = space.invitations.map((invitation) =>
      invitation.id === id ? { ...invitation, status: "revoked" } : invitation,
    );
  });
  vi.spyOn(api, "sessions").mockImplementation(async () => {
    space.asked.push("session_list");
    const gate = space.holds.session_list?.shift();
    if (gate) await gate;
    if (space.refuse.session_list) throw space.refuse.session_list;
    return space.sessions.map((known) => ({ ...known, current: known.id === space.sessionId }));
  });
  vi.spyOn(api, "revokeSession").mockImplementation(async (id) => {
    if (space.refuse.session_revoke) throw space.refuse.session_revoke;
    if (!space.sessions.some((known) => known.id === id)) {
      throw new ProtocolError("not_found", "no such session");
    }
    space.sessionRevokes.push(id);
    space.sessions = space.sessions.filter((known) => known.id !== id);
  });
  vi.spyOn(api, "revokeOtherSessions").mockImplementation(async () => {
    space.sessions = space.sessions.filter((known) => known.id === space.sessionId);
  });
  vi.spyOn(api, "changePassword").mockImplementation(async (current, next) => {
    if (space.refuse.password_change) throw space.refuse.password_change;
    if (current !== "correct horse battery") {
      throw new ProtocolError("invalid_current_password", "the current password is not correct");
    }
    if (next.trim().length < 8) {
      throw new ProtocolError("password_too_short", "the new password is too short");
    }
    space.passwordChanges.push({ current, next });
    space.sessions = space.sessions.filter((known) => known.id === space.sessionId);
  });
  vi.spyOn(api, "authenticatorStart").mockImplementation(async () => {
    if (space.refuse.authenticator_start) throw space.refuse.authenticator_start;
    if (space.users.find((user) => user.id === space.account.id)?.authenticator) {
      throw new ProtocolError("conflict", "an Authenticator is already on");
    }
    space.sent.push({});
    return {
      uri: `otpauth://totp/Neha:${encodeURIComponent(space.account.display_name)}?secret=JBSWY3DPEHPK3PXP&issuer=Neha&algorithm=SHA1&digits=6&period=30`,
      secret: "JBSWY3DPEHPK3PXP",
      algorithm: "SHA1" as const,
      digits: 6 as const,
      period: 30 as const,
    };
  });
  vi.spyOn(api, "authenticatorConfirm").mockImplementation(async (code) => {
    if (space.refuse.authenticator_confirm) throw space.refuse.authenticator_confirm;
    space.sent.push({ code });
    if (code !== "123456") throw new ProtocolError("unauthorized", "invalid code");
    space.users = space.users.map((user) =>
      user.id === space.account.id ? { ...user, authenticator: true } : user,
    );
  });
  vi.spyOn(api, "authenticatorRemove").mockImplementation(async (code) => {
    if (space.refuse.authenticator_remove) throw space.refuse.authenticator_remove;
    space.sent.push({ code });
    if (code !== "123456") throw new ProtocolError("unauthorized", "invalid code");
    space.users = space.users.map((user) =>
      user.id === space.account.id ? { ...user, authenticator: false } : user,
    );
  });
  vi.spyOn(api, "devicePreview").mockImplementation(async (_code) => {
    space.asked.push("device_preview");
    return { client: space.deviceClient, expires_in: 900 };
  });
  vi.spyOn(api, "deviceApprove").mockImplementation(async (code) => {
    space.asked.push("device_approve");
    space.deviceApprovals.push(code);
    return { account: hostAccountFor(space.account), already_bound: false };
  });
  vi.spyOn(api, "deviceDeny").mockImplementation(async (code) => {
    space.asked.push("device_deny");
    space.deviceDenials.push(code);
  });
  vi.spyOn(api, "logout").mockImplementation(async (all) => {
    if (space.logoutFails) throw new TypeError("Failed to fetch");
    space.loggedOut = all ? "all" : "current";
    return { signed_out: true };
  });
  return render(() => <App />);
}

function hostAccountFor(account: Account) {
  return {
    id: account.id,
    email: null,
    username: account.display_name.toLowerCase(),
    email_verified: false,
    display_name: account.display_name,
    is_operator: account.role === "owner",
    space_quota: 1,
    status: "active",
    created_at: 0,
  };
}

// Renders the client and waits until its first Chat is open, loaded, and followed.
export async function openChat(
  options: { settled?: boolean; bootstrap?: Partial<SpaceBootstrap> } = {},
): Promise<View> {
  const view = renderApp({ bootstrap: options.bootstrap });
  await waitFor(() => expect(view.container.querySelector("form.composer")).toBeTruthy());
  await waitFor(() => expect(space.handlers).not.toBeNull());
  // The header names the Bot only once the Chat's reads have landed.
  await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe(space.bot.name));
  // The first stream is published only after its Run card is ready, so tests
  // observe the same settled surface a reader sees rather than its loading state.
  if (options.settled !== false) {
    await waitFor(() => expect(view.container.querySelector(".chat__loading")).toBeNull());
  }
  flush();
  return view;
}

// Every Bot the roster lists, in the order the record keeps them.
export function rosterRows(view: View): HTMLElement[] {
  return Array.from(view.container.querySelectorAll<HTMLElement>(".roster__row"));
}

// The roster row the test names, by the Bot's name.
export function rosterRow(view: View, name: string): HTMLElement {
  const found = rosterRows(view).find(
    (row) => row.querySelector(".roster__name")?.textContent === name,
  );
  if (!found) throw new Error(`no ${name} row in the roster`);
  return found;
}

// The button the test names, found by what it says or its accessible label, or
// none when the view holds none.
export function maybeButton(view: View, text: string): HTMLButtonElement | null {
  const match = (root: ParentNode) =>
    Array.from(root.querySelectorAll<HTMLButtonElement>("button")).find(
      (known) =>
        known.textContent?.trim() === text || known.getAttribute("aria-label")?.trim() === text,
    );
  return match(view.container) ?? match(view.baseElement) ?? null;
}

// Opens the account menu and chooses Settings: the shell's only way into the
// Space's settings. A Hosted Space names the entry "Space settings" because its
// Account lives in the Console; a Local one says "Settings". The dialog opens on
// the list of sections beside the first one.
export async function openSettingsSurface(view: View): Promise<void> {
  await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
  flush(() => fireEvent.click(element(view, ".roster__account")));
  const settingsItem = maybeButton(view, "Settings") ?? button(view, "Space settings");
  flush(() => fireEvent.click(settingsItem));
  await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
}

// Callers name the section by its heading. The navigation also names the
// additional work available there (invitations only for an administrator).
export function settingsSection(view: View, name: string, id?: string): HTMLButtonElement {
  const label = name === "Members" && space.account.is_admin ? "Members & invitations" : name;
  const found = Array.from(
    view.baseElement.querySelectorAll<HTMLButtonElement>(".settings__item"),
  ).find(
    (known) =>
      (id === undefined || known.dataset.section === id) &&
      headings(label).includes(known.textContent?.trim() ?? ""),
  );
  if (!found) throw new Error(`no ${name} section in the Settings dialog`);
  return found;
}

// Opens one Settings section from the dialog's own list of sections.
export async function openSettingsSection(view: View, section: string, id?: string): Promise<void> {
  await openSettingsSurface(view);
  // A section whose availability depends on the deployment answer appears once
  // that read lands. A section already on the list opens at once, as it always
  // has, so a test can still observe the pane's first paint.
  let target: HTMLButtonElement | null = null;
  try {
    target = settingsSection(view, section, id);
  } catch {
    target = null;
  }
  if (target === null) {
    target = await waitFor(() => {
      const found = settingsSection(view, section, id);
      expect(found).toBeTruthy();
      return found;
    });
  }
  flush(() => fireEvent.click(target));
  await waitFor(() => expect(panelText(view, section)).toBeTruthy());
}

// The scope switch at the top of the unified Computers and Usage pages: pick
// one of its buttons by the label it shows.
export function chooseSettingsScope(view: View, name: string): void {
  const group = view.baseElement.querySelector<HTMLElement>(".settings-workbench__scope");
  if (!group) throw new Error("no Settings scope switch in the view");
  const found = Array.from(group.querySelectorAll<HTMLButtonElement>("button")).find(
    (known) => known.textContent?.trim() === name,
  );
  if (!found) throw new Error(`no ${name} scope in the Settings dialog`);
  flush(() => fireEvent.click(found));
}

export function openComputerPanel(view: View) {
  if (!view.container.querySelector(".computer")) {
    flush(() => fireEvent.click(element(view, ".chat__name")));
  }
  return element<HTMLElement>(view, ".computer");
}

export async function openBotPanel(view: View): Promise<void> {
  if (!view.baseElement.querySelector(".computer__settings")) {
    await waitFor(() => expect(element(view, ".chat__name")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".chat__name")));
    await waitFor(() => expect(element(view, ".computer__settings")).toBeTruthy());
  }
  const gear = element(view, ".computer__settings");
  flush(() => fireEvent.click(gear));
  await waitFor(() => expect(element(view, "[data-bot-home]")).toBeTruthy());
}

// Open a section from the settings home, disclosing advanced controls only
// when the target is not among the everyday choices.
export async function openBotTab(view: View, tab: string): Promise<void> {
  const current = () => element<HTMLElement>(view, ".bot-panel").dataset.botSection;
  if (current() === tab) return;
  if (current() !== "info") {
    flush(() => fireEvent.click(element(view, "[data-bot-back]")));
    await waitFor(() => expect(current()).toBe("info"));
  }
  if (tab === "info") return;
  const selector = `[data-bot-tab="${tab}"]`;
  const target = view.container.querySelector(selector);
  if (!target || target.closest("[hidden]")) {
    flush(() => fireEvent.click(element(view, "[data-bot-advanced]")));
  }
  flush(() => fireEvent.click(element(view, selector)));
  await waitFor(() => expect(current()).toBe(tab));
}

// Opens the unified Plugins page on Discover.
export async function openPlugins(view: View): Promise<void> {
  await waitFor(() => expect(element(view, ".roster__apps")).toBeTruthy());
  await chooseWorkspace(view, "Plugins");
  await waitFor(() => expect(element(view, ".library__head h1").textContent).toBe("Plugins"));
}

// One event the page follows from the record. A test can name who wrote it,
// which is how a File event says whose File it is.
export function record(kind: EventKind, data: Record<string, unknown>, author?: Author) {
  space.seq += 1;
  space.handlers?.onEvent?.({
    seq: String(space.seq),
    kind,
    version: 1,
    at: "2026-01-01T00:00:00.000Z",
    author: author ?? { kind: "bot", id: "b1" },
    acting: "u1",
    data,
  } as unknown as RecordEvent);
}

// Lets the microtask chains a settled answer starts run before a test reads the view.
export async function drain() {
  for (let turn = 0; turn < 4; turn += 1) await Promise.resolve();
}

// The viewport the client reads. jsdom answers no media query by what it says,
// so this harness answers the client's queries from one width. A test moves the
// width with `setViewWidth`, and the listeners the client registered hear the
// change as a real window's do.
let viewWidth = 1024;
// The device colour preference the client's theme query hears, as the harness
// answers it. `setSystemTheme` moves it and tells the listeners.
let systemTheme: "light" | "dark" = "light";
const viewportListeners = new Map<string, Set<(event: MediaQueryListEvent) => void>>();

// Whether one of the client's queries matches the harness's width. A query the
// harness does not know answers no, as jsdom did.
function matchesViewport(query: string): boolean {
  if (query === THEME_MEDIA_QUERY) return systemTheme === "dark";
  if (query.includes("max-width: 900px")) return viewWidth <= 900;
  if (query.includes("min-width: 1080px")) return viewWidth >= 1080;
  if (query.includes("min-width: 1280px")) return viewWidth >= 1280;
  return false;
}

// Moves the device's colour preference and tells the client's theme query, as a
// real device change does.
export function setSystemTheme(theme: "light" | "dark") {
  if (theme === systemTheme) return;
  systemTheme = theme;
  const event = {
    matches: theme === "dark",
    media: THEME_MEDIA_QUERY,
  } as MediaQueryListEvent;
  for (const listener of [...(viewportListeners.get(THEME_MEDIA_QUERY) ?? [])]) listener(event);
}

// One MediaQueryList the harness answers from its width, with the listeners the
// client registers on it held here so a test can dispatch them.
function viewportQuery(query: string): MediaQueryList {
  const listeners = (): Set<(event: MediaQueryListEvent) => void> => {
    let known = viewportListeners.get(query);
    if (!known) {
      known = new Set();
      viewportListeners.set(query, known);
    }
    return known;
  };
  return {
    get matches() {
      return matchesViewport(query);
    },
    get media() {
      return query;
    },
    onchange: null,
    addEventListener: (_type: string, listener: (event: MediaQueryListEvent) => void) => {
      listeners().add(listener);
    },
    removeEventListener: (_type: string, listener: (event: MediaQueryListEvent) => void) => {
      listeners().delete(listener);
    },
    addListener: (listener: (event: MediaQueryListEvent) => void) => listeners().add(listener),
    removeListener: (listener: (event: MediaQueryListEvent) => void) =>
      listeners().delete(listener),
    dispatchEvent: () => true,
  } as unknown as MediaQueryList;
}

// Moves the viewport to `width` CSS pixels and tells the client's queries that
// changed, as a real window resize does.
export function setViewWidth(width: number) {
  const before = new Map<string, boolean>();
  for (const query of viewportListeners.keys()) before.set(query, matchesViewport(query));
  viewWidth = width;
  Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: width });
  window.dispatchEvent(new Event("resize"));
  for (const [query, listeners] of viewportListeners) {
    const matches = matchesViewport(query);
    if (before.get(query) === matches) continue;
    const event = { matches, media: query } as MediaQueryListEvent;
    for (const listener of [...listeners]) listener(event);
  }
}

// The client at a phone width.
export function mobile() {
  setViewWidth(390);
}

// The client on a viewport wide enough for the Chat's Computer panel: the three
// columns the panel needs. The narrow query answers no, so only the panel's own
// breakpoint moves.
export function desktop() {
  setViewWidth(1440);
}

// Starts the fake Space clean before each test and cleans the view after it.
export function useView() {
  beforeAll(() => {
    Object.defineProperty(window, "matchMedia", { writable: true, value: viewportQuery });
  });

  beforeEach(() => {
    viewWidth = 1024;
    Object.defineProperty(window, "innerWidth", {
      configurable: true,
      writable: true,
      value: 1024,
    });
    systemTheme = "light";
    space.reset();
  });

  afterEach(async () => {
    cleanup();
    // jsdom dispatches a queued history traversal a couple of macrotask turns
    // after history.back(). Left pending, a previous test's Back reaches this
    // window while a lazy page is still evaluating and closes the surface the
    // next test just opened. Drain it before resetting the address bar.
    for (let turn = 0; turn < 3; turn += 1) {
      await new Promise<void>((resolve) => setImmediate(resolve));
    }
    vi.restoreAllMocks();
    flush(() => setLocale("en-US"));
    viewWidth = 1024;
    Object.defineProperty(window, "innerWidth", {
      configurable: true,
      writable: true,
      value: 1024,
    });
    systemTheme = "light";
    // A test that chose a theme leaves the document and the stored choice as
    // the next test would find a fresh browser.
    flush(() => setTheme("system"));
    localStorage.removeItem(THEME_STORAGE_KEY);
    // A test that stored a client preference starts the next test clean.
    localStorage.clear();
    history.replaceState(null, "", "/");
    viewportListeners.clear();
    Object.defineProperty(window, "matchMedia", { writable: true, value: viewportQuery });
  });
}
