// What a test needs to render the client against the fake Space and read the view.

import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, expect, onTestFinished, vi } from "vitest";
import App from "@/app/App";
import { spaceEndpoints } from "@/generated/endpoints";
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
import { ProtocolError } from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import { setLocale } from "@/shared/i18n";
import { clearQuotaDismissals, clearStoredDrafts } from "@/shared/lib/browser";
import { setTheme, THEME_STORAGE_KEY } from "@/shared/lib/interaction";
import { type MatchMediaStub, stubMatchMedia } from "./browserEnv";
import { deploymentConfigOf, hostAccountOf } from "./builders";
import { FakeCommands, type FakeSpace, space } from "./fakeSpace";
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

export interface StubApiOptions {
  deployment?: Partial<DeploymentConfig>;
  // Fields the Space's own bootstrap answers beyond the harness's own.
  bootstrap?: Partial<SpaceBootstrap>;
  // Optional isolated fake Space; defaults to the shared `space` singleton.
  space?: FakeSpace;
}

// Wires the HTTP `api` client spies to a fake Space (defaulting to the
// singleton `space`), so slice tests and `renderApp` share one boundary stub.
export function stubApi(options: StubApiOptions = {}): void {
  const target = options.space ?? space;
  const fake = new FakeCommands(target, { trackCurrent: false }) as unknown as Commands;
  vi.spyOn(api, "me").mockResolvedValue(target.account as Account);
  const hosted = target.hosted;
  const deploymentMode =
    options.deployment?.deployment_mode ?? options.bootstrap?.deployment_mode ?? "standalone";
  target.deploymentMode = deploymentMode;
  const subdomain = hosted && target.yourSpacesUrl !== location.origin;
  const rootOrigin = subdomain
    ? (target.yourSpacesUrl ?? "https://neha.test")
    : window.location.origin;
  vi.spyOn(api, "spaceBootstrap").mockResolvedValue({
    ux_mode: subdomain ? "multi" : "single",
    address_mode: subdomain ? "subdomain" : "single_origin",
    deployment_mode: "standalone",
    root_origin: rootOrigin,
    ...options.bootstrap,
  });
  vi.spyOn(api, "deploymentConfig").mockResolvedValue(
    deploymentConfigOf({
      ux_mode: subdomain ? "multi" : "single",
      address_mode: subdomain ? "subdomain" : "single_origin",
      require_email: hosted,
      default_space_id: subdomain ? null : "s1",
      root_origin: rootOrigin,
      account: hostAccountOf({
        id: target.account.id,
        display_name: target.account.display_name,
      }),
      ...options.deployment,
    }),
  );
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
      if (url === spaceEndpoints.spaceInvitationsReceivedCount) {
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
    target.invitationReads += 1;
    const gate = target.holds.invitation_list?.shift();
    if (gate) await gate;
    if (target.refuse.invitation_list) throw target.refuse.invitation_list;
    return target.invitations.map((row) => ({ ...row }));
  });
  vi.spyOn(api, "createSpaceInvitation").mockImplementation(
    async (label, _requestId, _maxUses, recipient) => {
      const direct = recipient !== undefined && recipient.trim() !== "";
      const name = label === "" ? "invitation_create" : "invitation_create_labeled";
      const gate = target.holds[name]?.shift();
      if (gate) await gate;
      if (target.refuse[name]) throw target.refuse[name];
      if (!target.account.is_admin) {
        throw new ProtocolError("forbidden", "only the Space Owner or an Admin invites a User");
      }
      target.invitationSeq += 1;
      const secret = `secret${target.invitationSeq}`;
      const invitation: SpaceInvitation = {
        id: `inv${target.invitationSeq}`,
        label,
        created_at: new Date(2026, 0, 1, 12).getTime() * 1_000,
        expires_at: new Date(2026, 0, 8, 12).getTime() * 1_000,
        status: "pending",
        max_uses: direct ? 1 : 0,
        use_count: 0,
        kind: direct ? "direct" : "link",
        ...(direct ? { recipient: recipient.trim() } : {}),
      };
      target.invitations = [invitation, ...target.invitations];
      target.invitationCreates.push(
        direct ? { label, secret, recipient: recipient.trim() } : { label, secret },
      );
      return {
        url: direct || target.redactInvitation ? null : `${location.origin}/space-invite#${secret}`,
        invitation,
      };
    },
  );
  vi.spyOn(api, "revokeSpaceInvitation").mockImplementation(async (id) => {
    if (target.refuse.invitation_revoke) throw target.refuse.invitation_revoke;
    if (!target.account.is_admin) {
      throw new ProtocolError(
        "forbidden",
        "only the Space Owner or an Admin revokes an invitation",
      );
    }
    if (!target.invitations.some((invitation) => invitation.id === id)) {
      throw new ProtocolError("not_found", "no such invitation");
    }
    target.invitationRevokes.push(id);
    // The Space keeps the revoked link in its history; only pending rows reach
    // the member page, and an unnamed link's number stays stable.
    target.invitations = target.invitations.map((invitation) =>
      invitation.id === id ? { ...invitation, status: "revoked" } : invitation,
    );
  });
  vi.spyOn(api, "sessions").mockImplementation(async () => {
    target.asked.push("session_list");
    const gate = target.holds.session_list?.shift();
    if (gate) await gate;
    if (target.refuse.session_list) throw target.refuse.session_list;
    return target.sessions.map((known) => ({ ...known, current: known.id === target.sessionId }));
  });
  vi.spyOn(api, "revokeSession").mockImplementation(async (id) => {
    if (target.refuse.session_revoke) throw target.refuse.session_revoke;
    if (!target.sessions.some((known) => known.id === id)) {
      throw new ProtocolError("not_found", "no such session");
    }
    target.sessionRevokes.push(id);
    target.sessions = target.sessions.filter((known) => known.id !== id);
  });
  vi.spyOn(api, "revokeOtherSessions").mockImplementation(async () => {
    target.sessions = target.sessions.filter((known) => known.id === target.sessionId);
  });
  vi.spyOn(api, "changePassword").mockImplementation(async (current, next) => {
    if (target.refuse.password_change) throw target.refuse.password_change;
    if (current !== "correct horse battery") {
      throw new ProtocolError("invalid_current_password", "the current password is not correct");
    }
    if (next.trim().length < 8) {
      throw new ProtocolError("password_too_short", "the new password is too short");
    }
    target.passwordChanges.push({ current, next });
    target.sessions = target.sessions.filter((known) => known.id === target.sessionId);
  });
  vi.spyOn(api, "authenticatorStart").mockImplementation(async () => {
    if (target.refuse.authenticator_start) throw target.refuse.authenticator_start;
    if (target.users.find((user) => user.id === target.account.id)?.authenticator) {
      throw new ProtocolError("conflict", "an Authenticator is already on");
    }
    target.sent.push({});
    return {
      uri: `otpauth://totp/Neha:${encodeURIComponent(target.account.display_name)}?secret=JBSWY3DPEHPK3PXP&issuer=Neha&algorithm=SHA1&digits=6&period=30`,
      secret: "JBSWY3DPEHPK3PXP",
      algorithm: "SHA1" as const,
      digits: 6 as const,
      period: 30 as const,
    };
  });
  vi.spyOn(api, "authenticatorConfirm").mockImplementation(async (code) => {
    if (target.refuse.authenticator_confirm) throw target.refuse.authenticator_confirm;
    target.sent.push({ code });
    if (code !== "123456") throw new ProtocolError("unauthorized", "invalid code");
    target.users = target.users.map((user) =>
      user.id === target.account.id ? { ...user, authenticator: true } : user,
    );
  });
  vi.spyOn(api, "authenticatorRemove").mockImplementation(async (code) => {
    if (target.refuse.authenticator_remove) throw target.refuse.authenticator_remove;
    target.sent.push({ code });
    if (code !== "123456") throw new ProtocolError("unauthorized", "invalid code");
    target.users = target.users.map((user) =>
      user.id === target.account.id ? { ...user, authenticator: false } : user,
    );
  });
  vi.spyOn(api, "devicePreview").mockImplementation(async (_code) => {
    target.asked.push("device_preview");
    return { client: target.deviceClient, expires_in: 900 };
  });
  vi.spyOn(api, "deviceApprove").mockImplementation(async (code) => {
    target.asked.push("device_approve");
    target.deviceApprovals.push(code);
    return { account: hostAccountFor(target.account), already_bound: false };
  });
  vi.spyOn(api, "deviceDeny").mockImplementation(async (code) => {
    target.asked.push("device_deny");
    target.deviceDenials.push(code);
  });
  vi.spyOn(api, "logout").mockImplementation(async (all) => {
    if (target.logoutFails) throw new TypeError("Failed to fetch");
    target.loggedOut = all ? "all" : "current";
    return { signed_out: true };
  });
}

// Renders the client, signed in to the fake Space. A test that needs the
// deployment to answer differently from the harness's own passes the fields it
// changes, such as the identity providers the Account page offers.
export function renderApp(options: StubApiOptions = {}): View {
  stubApi(options);
  return render(() => <App />);
}

function hostAccountFor(account: Account) {
  return hostAccountOf({
    id: account.id,
    username: account.display_name.toLowerCase(),
    display_name: account.display_name,
    is_operator: account.role === "owner",
  });
}

// Renders the client and waits until its first Chat is open, loaded, and followed.
export async function openChat(
  options: { settled?: boolean; bootstrap?: Partial<SpaceBootstrap>; space?: FakeSpace } = {},
): Promise<View> {
  const target = options.space ?? space;
  const view = renderApp({ bootstrap: options.bootstrap, space: target });
  await waitFor(() => expect(view.container.querySelector("form.composer")).toBeTruthy(), {
    interval: 5,
  });
  await waitFor(() => expect(target.handlers).not.toBeNull(), { interval: 5 });
  // The header names the Bot only once the Chat's reads have landed.
  await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe(target.bot.name), {
    interval: 5,
  });
  // The first stream is published only after its Run card is ready, so tests
  // observe the same settled surface a reader sees rather than its loading state.
  if (options.settled !== false) {
    await waitFor(
      () => {
        const stream = view.container.querySelector(".chat__stream");
        expect(stream).toBeTruthy();
        expect(stream?.classList.contains("chat__stream--loading")).toBe(false);
      },
      { interval: 5 },
    );
    // The auxiliary reads and Run restore that follow the core read settle on
    // the next microtasks; let the tests see that settled surface too.
    await drain();
    await drain();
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
  await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy(), { interval: 5 });
  flush(() => fireEvent.click(element(view, ".roster__account")));
  const settingsItem = maybeButton(view, "Settings") ?? button(view, "Space settings");
  flush(() => fireEvent.click(settingsItem));
  await waitFor(() => expect(element(view, ".settings")).toBeTruthy(), { interval: 5 });
}

// Callers name the section by its heading. The navigation also names the
// additional work available there (invitations only for an administrator).
export function settingsSection(
  view: View,
  name: string,
  id?: string,
  targetSpace: FakeSpace = space,
): HTMLButtonElement {
  const label = name === "Members" && targetSpace.account.is_admin ? "Members & invitations" : name;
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
export async function openSettingsSection(
  view: View,
  section: string,
  id?: string,
  targetSpace: FakeSpace = space,
): Promise<void> {
  await openSettingsSurface(view);
  // A section whose availability depends on the deployment answer appears once
  // that read lands. A section already on the list opens at once, as it always
  // has, so a test can still observe the pane's first paint.
  let target: HTMLButtonElement | null = null;
  try {
    target = settingsSection(view, section, id, targetSpace);
  } catch {
    target = null;
  }
  if (target === null) {
    target = await waitFor(
      () => {
        const found = settingsSection(view, section, id, targetSpace);
        expect(found).toBeTruthy();
        return found;
      },
      { interval: 5 },
    );
  }
  flush(() => fireEvent.click(target));
  await waitFor(() => expect(panelText(view, section)).toBeTruthy(), { interval: 5 });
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

export async function openComputerPanel(view: View): Promise<HTMLElement> {
  if (!view.container.querySelector(".computer")) {
    flush(() => fireEvent.click(element(view, ".chat__name")));
  }
  return waitFor(() => element<HTMLElement>(view, ".computer"), { interval: 5 });
}

export async function openBotPanel(view: View): Promise<void> {
  if (!view.baseElement.querySelector(".computer__settings")) {
    await waitFor(() => expect(element(view, ".chat__name")).toBeTruthy(), { interval: 5 });
    flush(() => fireEvent.click(element(view, ".chat__name")));
    await waitFor(() => expect(element(view, ".computer__settings")).toBeTruthy(), { interval: 5 });
  }
  const gear = element(view, ".computer__settings");
  flush(() => fireEvent.click(gear));
  await waitFor(() => expect(element(view, "[data-bot-home]")).toBeTruthy(), { interval: 5 });
}

// Open a section from the settings home, disclosing advanced controls only
// when the target is not among the everyday choices.
export async function openBotTab(view: View, tab: string): Promise<void> {
  const current = () => element<HTMLElement>(view, ".bot-panel").dataset.botSection;
  if (current() === tab) return;
  if (current() !== "info") {
    flush(() => fireEvent.click(element(view, "[data-bot-back]")));
    await waitFor(() => expect(current()).toBe("info"), { interval: 5 });
  }
  if (tab === "info") return;
  const selector = `[data-bot-tab="${tab}"]`;
  const target = view.container.querySelector(selector);
  if (!target || target.closest("[hidden]")) {
    flush(() => fireEvent.click(element(view, "[data-bot-advanced]")));
  }
  flush(() => fireEvent.click(element(view, selector)));
  await waitFor(() => expect(current()).toBe(tab), { interval: 5 });
}

// Opens the unified Plugins page on Discover.
export async function openPlugins(view: View): Promise<void> {
  await waitFor(() => expect(element(view, ".roster__apps")).toBeTruthy(), { interval: 5 });
  await chooseWorkspace(view, "Plugins");
  await waitFor(() => expect(element(view, ".library__head h1").textContent).toBe("Plugins"), {
    interval: 5,
  });
}

// One event the page follows from the record. A test can name who wrote it,
// which is how a File event says whose File it is.
export function record(
  kind: EventKind,
  data: Record<string, unknown>,
  author?: Author,
  targetSpace: FakeSpace = space,
) {
  targetSpace.seq += 1;
  targetSpace.handlers?.onEvent?.({
    seq: String(targetSpace.seq),
    kind,
    version: 1,
    at: "2026-01-01T00:00:00.000Z",
    author: author ?? { kind: "bot", id: targetSpace.bot.id },
    acting: targetSpace.account.id,
    data,
  } as unknown as RecordEvent);
}

// Lets the microtask chains a settled answer starts run before a test reads the view.
export async function drain() {
  for (let turn = 0; turn < 4; turn += 1) await Promise.resolve();
}

// The viewport the client reads, backed by the shared `stubMatchMedia` helper
// so `view.tsx` and standalone tests keep one authoritative `matchMedia` /
// `innerWidth` implementation.
let activeViewport: MatchMediaStub | null = null;

function ensureViewport(): MatchMediaStub {
  if (!activeViewport) {
    const viewport = stubMatchMedia({ width: 1024, theme: "light" });
    activeViewport = viewport;
    try {
      onTestFinished(() => {
        if (activeViewport === viewport) activeViewport = null;
      });
    } catch {
      // Outside a running test; caller manages lifecycle.
    }
  }
  return activeViewport;
}

// Moves the device's colour preference and tells the client's theme query, as a
// real device change does.
export function setSystemTheme(theme: "light" | "dark") {
  ensureViewport().setTheme(theme);
}

// Moves the viewport to `width` CSS pixels and tells the client's queries that
// changed, as a real window resize does.
export function setViewWidth(width: number) {
  ensureViewport().setWidth(width);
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
export function useView(targetSpace: FakeSpace = space) {
  beforeEach(() => {
    const viewport = stubMatchMedia({ width: 1024, theme: "light" });
    activeViewport = viewport;
    onTestFinished(() => {
      if (activeViewport === viewport) activeViewport = null;
    });
    targetSpace.reset();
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
    activeViewport?.reset({ width: 1024, theme: "light" });
    // A test that chose a theme leaves the document and the stored choice as
    // the next test would find a fresh browser.
    flush(() => setTheme("system"));
    localStorage.removeItem(THEME_STORAGE_KEY);
    // A test that stored a client preference starts the next test clean.
    localStorage.clear();
    sessionStorage.clear();
    clearStoredDrafts();
    clearQuotaDismissals();
    history.replaceState(null, "", "/");
    activeViewport?.clearListeners();
  });
}
