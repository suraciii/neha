// A one-person Local Deployment is a personal edition: the Roster, Bot panel,
// Group and Board forms, Page viewer, and Library drop their human
// collaboration controls while keeping multi-Bot Groups, Boards, and the Bot's
// Group response mode. A Local Space with another member keeps the full shell.

import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { type BoardView, type HostMe, ProtocolError } from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import { createPasskey, passkeySupported } from "@/shared/lib/browser";
import { fileOf, pageOf, space } from "@/test/fakeSpace";
import {
  button,
  drain,
  element,
  maybeButton,
  mobile,
  openBotPanel,
  openComputerPanel,
  openSettingsSurface,
  record,
  renderApp,
  rosterRow,
  setViewWidth,
  useView,
  type View,
} from "@/test/view";
import { chooseWorkspace } from "@/test/workspace";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

vi.mock("@/shared/lib/browser", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/lib/browser")>();
  return { ...actual, passkeySupported: vi.fn(() => true), createPasskey: vi.fn() };
});

beforeEach(() => {
  vi.mocked(createPasskey).mockReset().mockResolvedValue({ id: "credential" });
  vi.mocked(passkeySupported).mockReturnValue(true);
});

afterEach(() => {
  document.title = "";
  delete (window as { nehaDesktop?: unknown }).nehaDesktop;
});

// One Local Deployment as its deployment config answers it.
function localDeployment() {
  return {
    deployment: { deployment_mode: "local" as const, address_mode: "single_origin" as const },
  };
}

// The fake Space with the single Owner account a personal Local Space has.
function soloUsers(): void {
  space.users = space.users.filter((user) => user.id === space.account.id);
}

// Scout stays an ordinary Bot whose access the owner edits; Quill owns the
// built-in Primary Bot seat.
function ordinaryBot(): void {
  space.extraBots = [space.otherBot];
  space.primaryBot = space.otherBot.id;
}

// Stands in for the Desktop Space page's preload bridge, whose presence is
// what tells the client it runs inside the app.
function installDesktopBridge(): void {
  (window as Window).nehaDesktop = {
    openSpaces: vi.fn(),
    getSpaceLabel: vi.fn().mockResolvedValue("Local Space"),
    hostedRoot: vi.fn().mockResolvedValue(null),
    openYourSpaces: vi.fn().mockResolvedValue({ ok: true }),
    onSpaceAttention: vi.fn(() => () => {}),
  } as unknown as Window["nehaDesktop"];
}

function hostIdentity(overrides: Partial<HostMe> = {}): HostMe {
  return {
    id: space.account.id,
    email: null,
    username: "ada",
    email_verified: false,
    display_name: space.account.display_name,
    is_operator: true,
    space_quota: 1,
    status: "active",
    created_at: 0,
    has_authenticator: false,
    has_password: false,
    has_passkey: false,
    ...overrides,
  };
}

function spaceUsageCommands(): unknown[] {
  return space.frames.filter(
    (frame) =>
      frame.name === "usage_summary" &&
      (frame.args as { scope?: string } | undefined)?.scope === "space",
  );
}

// A promise a test settles after the page has had a chance to read it.
function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((done, fail) => {
    resolve = done;
    reject = fail;
  });
  return { promise, resolve, reject };
}

function accountMenu(view: View): HTMLElement {
  const menu = view.baseElement.querySelector<HTMLElement>('[role="menu"]');
  if (!menu) throw new Error("no account menu");
  return menu;
}

function menuLabels(view: View): string[] {
  return [...view.baseElement.querySelectorAll<HTMLElement>('[role="menuitem"]')].map(
    (item) => item.textContent?.trim() ?? "",
  );
}

function menuItem(view: View, label: string): HTMLElement {
  const item = [...view.baseElement.querySelectorAll<HTMLElement>('[role="menuitem"]')].find(
    (known) => known.textContent?.trim() === label,
  );
  if (!item) throw new Error(`no ${label} menu item`);
  return item;
}

async function openAccountMenu(view: View): Promise<HTMLElement> {
  flush(() => fireEvent.click(element(view, ".roster__account")));
  await waitFor(() => expect(accountMenu(view)).toBeTruthy());
  return accountMenu(view);
}

async function openAccountSettings(view: View): Promise<void> {
  await openAccountMenu(view);
  flush(() => fireEvent.click(menuItem(view, "Settings")));
  await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
  flush(() => fireEvent.click(element(view, '.settings__item[data-section="account"]')));
  await waitFor(() => expect(element(view, ".settings-account")).toBeTruthy());
}

async function closeSettings(view: View): Promise<void> {
  flush(() => fireEvent.click(element(view, ".settings .dialog__close")));
  await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
}

// Opens the quiet credential fold and then the passkey manager inside it.
async function openPasskeys(view: View): Promise<void> {
  const fold = view.baseElement.querySelector<HTMLDetailsElement>(
    "details.settings-account__login-methods",
  );
  if (!fold) throw new Error("no login methods fold");
  flush(() => fireEvent.click(fold.querySelector("summary") as HTMLElement));
  const manage = button(view, "Manage passkeys");
  await waitFor(() => expect(manage.disabled).toBe(false));
  flush(() => fireEvent.click(manage));
  await waitFor(() =>
    expect(view.baseElement.querySelector("#settings-account-passkeys")).toBeTruthy(),
  );
}

async function openPasswordForm(view: View, label: "Set password" | "Change password") {
  const fold = view.baseElement.querySelector<HTMLDetailsElement>(
    "details.settings-account__login-methods",
  );
  if (!fold) throw new Error("no login methods fold");
  flush(() => fireEvent.click(fold.querySelector("summary") as HTMLElement));
  const action = button(view, label);
  await waitFor(() => expect(action.disabled).toBe(false));
  flush(() => fireEvent.click(action));
  await waitFor(() =>
    expect(
      view.baseElement.querySelector<HTMLInputElement>('input[name="new_password"]'),
    ).toBeTruthy(),
  );
}

function typeField(view: View, name: string, value: string): void {
  const field = view.baseElement.querySelector<HTMLInputElement>(`[name="${name}"]`);
  if (!field) throw new Error(`no field ${name}`);
  flush(() => fireEvent.input(field, { target: { value } }));
}

// Opens the client on a Local Deployment and waits for its first Chat.
async function openLocal(): Promise<View> {
  const view = renderApp(localDeployment());
  await waitFor(() => expect(element(view, "form.composer")).toBeTruthy());
  await waitFor(() => expect(space.handlers).not.toBeNull());
  await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe(space.bot.name));
  await waitFor(() => expect(view.container.querySelector(".chat__loading")).toBeNull());
  flush();
  return view;
}

// The roster's plus opens the New menu; an item there starts a Bot, Group, or Board.
function chooseNew(view: View, label: string): void {
  flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".roster__new")));
  const item = [...view.baseElement.querySelectorAll<HTMLElement>('[role="menuitem"]')].find(
    (known) => known.textContent?.includes(label),
  );
  if (!item) throw new Error(`no ${label} item in the New menu`);
  flush(() => fireEvent.click(item));
}

function boardFixture(overrides: Partial<BoardView> = {}): BoardView {
  return {
    board: "board1",
    owner: "u1",
    name: "Launch Board",
    claimants: ["b2"],
    tags: ["launch"],
    created: "2026-01-01T00:00:00.000Z",
    standalone: true,
    members: [
      { member: { kind: "user", id: "u3" }, role: "read" },
      { member: { kind: "bot", id: "b2" }, added_by: "u1", role: "post" },
    ],
    archived: false,
    ...overrides,
  };
}

// Assert the Board form offers only the Board's own fields: no human members
// and no public switch.
function expectPrivateBoardForm(form: HTMLElement): void {
  expect(form.querySelector('input[name="board_name"]')).toBeTruthy();
  expect(form.textContent).not.toContain("Everyone in the Space can read");
  expect(
    [...form.querySelectorAll("label")].some((known) => known.textContent?.includes("Grace")),
  ).toBe(false);
  expect([...form.querySelectorAll("legend")].map((known) => known.textContent)).not.toContain(
    "Users",
  );
}

describe("a personal Local Deployment", () => {
  useView();

  it("drops the Bot access page while keeping Group response mode on the home", async () => {
    soloUsers();
    const view = await openLocal();
    await openBotPanel(view);

    expect(view.container.querySelector('[data-bot-tab="share"]')).toBeNull();
    expect(view.container.textContent).not.toContain("Who can use it");

    // The multi-Bot Group response mode stays configurable from the home.
    const group = element(view, 'fieldset[aria-label="Group response mode"]');
    const modes = Array.from(group.querySelectorAll<HTMLButtonElement>("button"));
    expect(modes[0]?.getAttribute("aria-pressed")).toBe("true");
    flush(() => fireEvent.click(modes[1] as HTMLButtonElement));
    await waitFor(() => expect(space.updates).toContainEqual({ bot: "b1", response_mode: "all" }));
    await waitFor(() => expect(modes[1]?.getAttribute("aria-pressed")).toBe("true"));
  });

  it("moves the App-derived posture live when a Member joins and leaves", async () => {
    soloUsers();
    ordinaryBot();
    space.refuse.bot_template_export = new ProtocolError("not_found", "No draft yet.");
    const view = await openLocal();
    await openBotPanel(view);
    flush(() => fireEvent.click(element(view, "[data-bot-share]")));
    await waitFor(() => expect(element(view, "[data-bot-copy-prepare]")).toBeTruthy());
    expect(view.baseElement.querySelector("[data-bot-share-tabs]")).toBeNull();

    // Another client adds a second Member: the People read refreshes on the
    // record event, and the Bot panel regains the collaboration surface without
    // a workspace reload.
    // Settings has never been opened: the People sync belongs to the shell,
    // not to the lazily loaded dialog.
    expect(view.baseElement.querySelector(".settings")).toBeNull();
    space.users = [
      ...space.users,
      { id: "u-grace", display_name: "Grace", role: "member", authenticator: false },
    ];
    record("neha.user.joined", { user: "u-grace" });
    await waitFor(() => expect(element(view, "[data-bot-share-tabs]")).toBeTruthy());

    // That Member leaves again: the live member count returns to one and the
    // personal posture comes back.
    space.users = space.users.filter((user) => user.id !== "u-grace");
    record("neha.user.removed", { user: "u-grace" });
    await waitFor(() => expect(view.baseElement.querySelector("[data-bot-share-tabs]")).toBeNull());
    expect(view.baseElement.querySelector("[data-bot-share-save]")).toBeNull();
    expect(space.sharings).toEqual([]);
  });

  it("keeps the New Group form to its name, description, and Bots", async () => {
    soloUsers();
    const view = await openLocal();
    chooseNew(view, "New Group");
    await waitFor(() => expect(document.querySelector(".group-sheet")).toBeTruthy());
    const sheet = document.querySelector<HTMLElement>(".group-sheet");
    if (!sheet) throw new Error("no group sheet");

    expect(
      [...sheet.querySelectorAll(".group-sheet__legend")].map((known) => known.textContent),
    ).toEqual(["Bots"]);
    expect(sheet.textContent).not.toContain("Public to Everyone");
    const name = sheet.querySelector<HTMLInputElement>('input[name="group_name"]');
    const scout = [...sheet.querySelectorAll<HTMLLabelElement>(".group-sheet__choice")].find(
      (known) => known.textContent?.includes("Scout"),
    );
    if (!name || !scout) throw new Error("no New Group fields");
    flush(() => fireEvent.input(name, { target: { value: "Local crew" } }));
    flush(() => fireEvent.click(scout.querySelector("input")!));
    const form = sheet.querySelector("form");
    if (!form) throw new Error("no New Group form");
    fireEvent.submit(form);

    await waitFor(() =>
      expect(space.groupCreates).toEqual([
        { name: "Local crew", users: [], bots: ["b1"], public: false },
      ]),
    );
  });

  it("keeps Boards and their settings under the Board settings label", async () => {
    soloUsers();
    space.boards = [boardFixture()];
    space.extraBots = [space.otherBot];
    const view = await openLocal();

    // The Roster's New Board opens the app-level form with the personal posture.
    chooseNew(view, "New Board");
    await waitFor(() => expect(document.querySelector(".board-form")).toBeTruthy());
    const appForm = document.querySelector<HTMLElement>(".board-form");
    if (!appForm) throw new Error("no app-level Board form");
    expectPrivateBoardForm(appForm);
    flush(() => fireEvent.click(element(view, ".dialog__close")));
    await waitFor(() => expect(document.querySelector(".board-form")).toBeNull());

    // The Boards surface's own New Board form drops the same fields.
    await chooseWorkspace(view, "Boards");
    await waitFor(() => expect(element(view, ".boards-page")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "New Board")));
    const form = view.baseElement.querySelector<HTMLFormElement>(".board-form form");
    if (!form) throw new Error("no Boards surface Board form");
    expectPrivateBoardForm(form);
    flush(() =>
      fireEvent.input(form.querySelector<HTMLInputElement>('input[name="board_name"]')!, {
        target: { value: "Personal board" },
      }),
    );
    flush(() => fireEvent.submit(form));
    await waitFor(() =>
      expect(space.boardCreates.at(-1)).toMatchObject({
        name: "Personal board",
        users: [],
        public: false,
      }),
    );

    // The opened Board names its settings entry for what it opens.
    await waitFor(() =>
      expect(
        element(view, ".board-view__actions").querySelector('button[aria-label="Board settings"]'),
      ).toBeTruthy(),
    );
    expect(
      element(view, ".board-view__actions").querySelector('button[aria-label="Share"]'),
    ).toBeNull();
    flush(() => fireEvent.click(button(view, "Board settings")));
    await waitFor(() => expect(document.querySelector(".board-settings")).toBeTruthy());
    const settings = document.querySelector<HTMLElement>(".board-settings");
    if (!settings) throw new Error("no Board settings");
    expect(settings.querySelector(".board-settings__grant--owner")).toBeNull();
    expect(settings.querySelector('input[name="settings_name"]')).toBeTruthy();
    expect(
      [...settings.querySelectorAll(".board-settings__grant")].every(
        (row) => !row.textContent?.includes("Everyone"),
      ),
    ).toBe(true);
    // The newly created Board carries no Bots yet, so it has no claiming
    // switches until a Bot joins it.
    expect(settings.querySelectorAll(".board-settings__choice")).toHaveLength(0);
    expect(
      [...settings.querySelectorAll("label")].some((known) =>
        known.textContent?.includes("Add a Member"),
      ),
    ).toBe(false);
    flush(() => fireEvent.click(button(view, "Close")));
    await waitFor(() => expect(document.querySelector(".board-settings")).toBeNull());

    // The narrow header's overflow menu offers the same name.
    flush(() => setViewWidth(390));
    await waitFor(() =>
      expect(element(view, ".board-view .page__actions [aria-haspopup='menu']")).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(element(view, ".board-view .page__actions [aria-haspopup='menu']")),
    );
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    const labels = [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].map((known) =>
      known.textContent?.trim(),
    );
    expect(labels).toContain("Board settings");
    expect(labels).not.toContain("Share");
  });

  it("drops Share from a Board row menu in the roster and the Boards index", async () => {
    soloUsers();
    space.boards = [boardFixture()];
    const view = await openLocal();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    const labels = () =>
      [
        ...view.baseElement.querySelectorAll<HTMLElement>(
          '[data-board-menu-panel="board1"] [role="menuitem"]',
        ),
      ].map((item) => item.textContent?.trim() ?? "");

    flush(() => fireEvent.click(element<HTMLButtonElement>(view, '[data-board-menu="board1"]')));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-board-menu-panel="board1"]')).toBeTruthy(),
    );
    expect(labels()).toEqual(["Board settings", "Mute notifications", "Archive", "Delete Board"]);
    expect(labels()).not.toContain("Share");
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-board-menu-panel]")).toBeNull(),
    );

    await chooseWorkspace(view, "Boards");
    await waitFor(() => expect(element(view, ".boards-page__row")).toBeTruthy());
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".boards-page__row-more")));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-board-menu-panel="board1"]')).toBeTruthy(),
    );
    expect(labels()).toEqual(["Board settings", "Mute notifications", "Archive", "Delete Board"]);
    expect(labels()).not.toContain("Share");
  });

  it("drops Share and the access label from a Page while keeping the exports, Rename, Delete, and version", async () => {
    soloUsers();
    const shown = pageOf();
    space.pages = [shown];
    space.showPageCard({ page: shown.id, version: shown.current_version }, shown);
    const view = await openLocal();

    await waitFor(() => expect(element(view, "button.page-card")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "button.page-card")));
    await waitFor(() => expect(element(view, ".page-viewer__frame")).toBeTruthy());

    // The one popover is named Export alone: it offers the exports and no way
    // into sharing, and Rename and Delete sit in the more menu.
    const actions = [
      ...view.container.querySelectorAll<HTMLButtonElement>(".page-viewer__actions button"),
    ].map((known) => known.getAttribute("aria-label"));
    expect(actions).toEqual(["Export", "Fullscreen", "More actions"]);
    flush(() => fireEvent.click(element(view, '[aria-label="Export"]')));
    await waitFor(() => expect(document.querySelector(".page-export")).toBeTruthy());
    const popover = document.querySelector(".page-export")?.textContent ?? "";
    expect(popover).toContain("Download HTML");
    expect(popover).not.toContain("Who can read this page");
    expect(popover).not.toContain("Public read-only link");
    const meta = element(view, ".page-viewer__meta").textContent ?? "";
    expect(meta).toContain("Page");
    expect(meta).toContain("Version 1");
    expect(meta).not.toContain("Only you");
    expect(meta.split("·")).toHaveLength(2);
  });

  it("hides the Shared Library filter in a personal Local Deployment", async () => {
    soloUsers();
    space.pages = [
      pageOf({ id: "own", title: "Own report" }),
      pageOf({ id: "shared", title: "Shared report", owner: "u2", access: { kind: "space" } }),
    ];
    space.files = [fileOf()];
    const view = await openLocal();
    await openComputerPanel(view);
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Library" })));
    await waitFor(() => expect(element(view, '[data-library-page="own"]')).toBeTruthy());

    expect(button(view, "All")).toBeTruthy();
    expect(button(view, "Pages")).toBeTruthy();
    expect(button(view, "Files")).toBeTruthy();
    expect(maybeButton(view, "Shared")).toBeNull();
  });

  it("keeps the collaboration shell when a Local Space has another member", async () => {
    // The fake Space's default three Users make this a shared Local Space.
    ordinaryBot();
    const view = await openLocal();

    chooseNew(view, "New Group");
    await waitFor(() => expect(document.querySelector(".group-sheet")).toBeTruthy());
    const sheet = document.querySelector<HTMLElement>(".group-sheet");
    if (!sheet) throw new Error("no group sheet");
    expect(sheet.textContent).toContain("Public to Everyone");
    expect(sheet.textContent).toContain("Grace");
    flush(() => fireEvent.click(element(view, ".dialog__close")));
    await waitFor(() => expect(document.querySelector(".group-sheet")).toBeNull());

    await openBotPanel(view);
    flush(() => fireEvent.click(element(view, "[data-bot-share]")));
    await waitFor(() =>
      expect(element(view, "[data-bot-share-tabs]").textContent).toContain("Use together"),
    );
    expect(element(view, "[data-bot-share-tabs]").textContent).toContain("Send a copy");
  });
});

describe("a personal Local Deployment's Settings and sign-out", () => {
  useView();

  it("renames the Local Space from Preferences and shows the new name in the title", async () => {
    soloUsers();
    const rename = vi.spyOn(api, "renameSpace").mockResolvedValue({ name: "Studio Mac" });
    history.replaceState(null, "", "/settings/preferences");
    const meta = document.createElement("meta");
    meta.name = "apple-mobile-web-app-title";
    meta.content = "DESKTOP-7K2M9Q";
    document.head.append(meta);
    try {
      const view = renderApp({
        deployment: {
          deployment_mode: "local",
          address_mode: "single_origin",
          space_name: "DESKTOP-7K2M9Q",
        },
      });
      await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
      await waitFor(() =>
        expect(element(view, ".settings__pane").textContent).toContain("DESKTOP-7K2M9Q"),
      );
      await waitFor(() => expect(document.title).toBe("DESKTOP-7K2M9Q — Neha"));
      await waitFor(() => expect(button(view, "Edit").disabled).toBe(false));

      flush(() => fireEvent.click(button(view, "Edit")));
      const input = element<HTMLInputElement>(view, '.settings__pane input[name="space_name"]');
      flush(() => fireEvent.input(input, { target: { value: "Studio Mac" } }));
      flush(() => fireEvent.submit(input.closest("form") as HTMLFormElement));

      await waitFor(() => expect(rename).toHaveBeenCalledWith("Studio Mac"));
      await waitFor(() => expect(document.title).toBe("Studio Mac — Neha"));
      expect(meta.getAttribute("content")).toBe("Studio Mac");
      expect(element(view, ".settings__pane").textContent).toContain("Studio Mac");
    } finally {
      meta.remove();
    }
  });

  it("withholds sign-out in the Desktop app until a password or passkey exists", async () => {
    soloUsers();
    installDesktopBridge();
    // A second other session so the other-session controls show as well.
    space.sessions.push({
      ...(space.sessions[1] as (typeof space.sessions)[number]),
      id: "s0",
      name: "tablet",
    });
    let me = hostIdentity();
    const hostMe = vi.spyOn(api, "hostMe").mockImplementation(async () => ({ ...me }));
    const view = await openLocal();
    await waitFor(() => expect(hostMe).toHaveBeenCalled());

    // The account menu withholds Sign out and the redundant role label.
    flush(() => fireEvent.click(element(view, ".roster__account")));
    await waitFor(() => expect(view.baseElement.querySelector('[role="menu"]')).toBeTruthy());
    const menu = view.baseElement.querySelector<HTMLElement>('[role="menu"]');
    if (!menu) throw new Error("no account menu");
    expect(
      [...menu.querySelectorAll<HTMLElement>('[role="menuitem"]')].map((item) =>
        item.textContent?.trim(),
      ),
    ).not.toContain("Sign out");
    expect(menu.querySelector(".action-menu__role")).toBeNull();

    const settingsItem = [...menu.querySelectorAll<HTMLElement>('[role="menuitem"]')].find(
      (item) => item.textContent?.trim() === "Settings",
    );
    if (!settingsItem) throw new Error("no Settings item");
    flush(() => fireEvent.click(settingsItem));
    await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
    flush(() => fireEvent.click(element(view, '.settings__item[data-section="account"]')));
    await waitFor(() => expect(maybeButton(view, "Sign out other sessions")).toBeTruthy());
    expect(maybeButton(view, "Sign out this client")).toBeNull();
    expect(maybeButton(view, "Sign out everywhere")).toBeNull();
    expect(view.baseElement.textContent).toContain(
      "Set a password or passkey under Password & sign-in before signing out this client.",
    );
    // Ending the other sessions stays available.
    expect(
      view.baseElement.querySelector('[aria-label="Session actions for laptop"]'),
    ).toBeTruthy();

    // Setting a password immediately restores both the Account buttons and the
    // account menu's Sign out.
    vi.spyOn(api, "changePassword").mockImplementation(async (_current, next) => {
      space.passwordChanges.push({ current: "", next });
      me = { ...me, has_password: true };
    });
    const fold = view.baseElement.querySelector<HTMLDetailsElement>(
      "details.settings-account__login-methods",
    );
    if (!fold) throw new Error("no login methods fold");
    flush(() => fireEvent.click(fold.querySelector("summary") as HTMLElement));
    const setPassword = button(view, "Set password");
    await waitFor(() => expect(setPassword.disabled).toBe(false));
    flush(() => fireEvent.click(setPassword));
    const newPassword = view.baseElement.querySelector<HTMLInputElement>(
      'input[name="new_password"]',
    );
    const again = view.baseElement.querySelector<HTMLInputElement>(
      'input[name="new_password_again"]',
    );
    if (!newPassword || !again) throw new Error("no password fields");
    flush(() => fireEvent.input(newPassword, { target: { value: "a much better password" } }));
    flush(() => fireEvent.input(again, { target: { value: "a much better password" } }));
    fireEvent.submit(newPassword.closest("form") as HTMLFormElement);
    await waitFor(() => expect(maybeButton(view, "Sign out this client")).toBeTruthy());
    expect(maybeButton(view, "Sign out everywhere")).toBeTruthy();

    flush(() => fireEvent.click(element(view, ".settings .dialog__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
    flush(() => fireEvent.click(element(view, ".roster__account")));
    await waitFor(() => expect(view.baseElement.querySelector('[role="menu"]')).toBeTruthy());
    expect(
      [...view.baseElement.querySelectorAll<HTMLElement>('[role="menuitem"]')].map((item) =>
        item.textContent?.trim(),
      ),
    ).toContain("Sign out");
  });

  it("keeps sign-out hidden while the identity read is pending and after it fails", async () => {
    soloUsers();
    installDesktopBridge();
    const pending = deferred<HostMe>();
    const hostMe = vi.spyOn(api, "hostMe").mockReturnValue(pending.promise);
    const view = await openLocal();
    await waitFor(() => expect(hostMe).toHaveBeenCalledOnce());

    await openAccountMenu(view);
    expect(menuLabels(view)).not.toContain("Sign out");
    flush(() => fireEvent.click(menuItem(view, "Settings")));
    await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
    flush(() => fireEvent.click(element(view, '.settings__item[data-section="account"]')));
    await waitFor(() => expect(element(view, ".settings-account")).toBeTruthy());

    expect(maybeButton(view, "Sign out this client")).toBeNull();
    expect(maybeButton(view, "Sign out everywhere")).toBeNull();
    expect(view.baseElement.textContent).toContain(
      "This Account’s password or passkey could not be confirmed yet. Reopen this page or try again before signing out this client.",
    );
    // The read is still in flight; opening the pane must not start a second one.
    expect(hostMe).toHaveBeenCalledOnce();

    pending.reject(new ApiError(500, "internal", "read failed"));
    await drain();
    flush();
    // The cold read failed while the pane was open: the pane retries once,
    // then stays fail-closed when that retry also cannot answer.
    await waitFor(() => expect(hostMe).toHaveBeenCalledTimes(2));
    expect(maybeButton(view, "Sign out this client")).toBeNull();
    expect(maybeButton(view, "Sign out everywhere")).toBeNull();

    await closeSettings(view);
    await openAccountMenu(view);
    expect(menuLabels(view)).not.toContain("Sign out");
  });

  it("retries a failed identity read when the Account pane opens", async () => {
    soloUsers();
    installDesktopBridge();
    const hostMe = vi
      .spyOn(api, "hostMe")
      .mockRejectedValueOnce(new ApiError(500, "internal", "read failed"))
      .mockResolvedValue({ ...hostIdentity({ has_password: true }) });
    const view = await openLocal();
    await waitFor(() => expect(hostMe).toHaveBeenCalledOnce());
    await drain();
    flush();

    await openAccountMenu(view);
    expect(menuLabels(view)).not.toContain("Sign out");
    flush(() => fireEvent.click(menuItem(view, "Settings")));
    await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
    flush(() => fireEvent.click(element(view, '.settings__item[data-section="account"]')));
    await waitFor(() => expect(element(view, ".settings-account")).toBeTruthy());

    await waitFor(() => expect(hostMe).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(maybeButton(view, "Sign out this client")).toBeTruthy());
    expect(maybeButton(view, "Sign out everywhere")).toBeTruthy();
    expect(view.baseElement.textContent).not.toContain(
      "Set a password or passkey under Password & sign-in before signing out this client.",
    );

    await closeSettings(view);
    await openAccountMenu(view);
    expect(menuLabels(view)).toContain("Sign out");
  });

  it("keeps the known identity when a password change's identity refresh fails", async () => {
    soloUsers();
    installDesktopBridge();
    const hostMe = vi
      .spyOn(api, "hostMe")
      .mockResolvedValueOnce({ ...hostIdentity({ has_password: true }) })
      .mockRejectedValue(new ApiError(500, "internal", "read failed"));
    const view = await openLocal();
    await waitFor(() => expect(hostMe).toHaveBeenCalledOnce());
    await drain();
    await openAccountSettings(view);
    await waitFor(() => expect(maybeButton(view, "Sign out this client")).toBeTruthy());

    await openPasswordForm(view, "Change password");
    typeField(view, "current_password", "correct horse battery");
    typeField(view, "new_password", "new password");
    typeField(view, "new_password_again", "new password");
    const form = view.baseElement.querySelector<HTMLFormElement>("#settings-account-password");
    if (!form) throw new Error("no password form");
    fireEvent.submit(form);

    await waitFor(() => expect(hostMe).toHaveBeenCalledTimes(2));
    await drain();
    flush();
    expect(maybeButton(view, "Sign out this client")).toBeTruthy();
    expect(maybeButton(view, "Sign out everywhere")).toBeTruthy();
    expect(view.baseElement.textContent).not.toContain(
      "Set a password or passkey under Password & sign-in before signing out this client.",
    );
  });

  it("ignores a slow cold-start identity read after a newer passkey change", async () => {
    soloUsers();
    installDesktopBridge();
    const cold = deferred<HostMe>();
    const hostMe = vi
      .spyOn(api, "hostMe")
      .mockReturnValueOnce(cold.promise)
      .mockResolvedValue({ ...hostIdentity({ has_passkey: true }) });
    let keys: Awaited<ReturnType<typeof api.passkeys>> = [];
    vi.spyOn(api, "passkeys").mockImplementation(async () => keys.map((key) => ({ ...key })));
    vi.spyOn(api, "passkeyRegisterStart").mockResolvedValue({
      challenge: "challenge",
      options: {},
    });
    vi.spyOn(api, "passkeyRegisterFinish").mockImplementation(async () => {
      const added = { id: "pk1", createdAt: 1_700_000_000_000, name: null };
      keys = [added];
      return added;
    });
    const view = await openLocal();
    await waitFor(() => expect(hostMe).toHaveBeenCalledOnce());

    await openAccountSettings(view);
    expect(maybeButton(view, "Sign out this client")).toBeNull();
    await openPasskeys(view);
    await waitFor(() => expect(view.baseElement.textContent).toContain("No passkey yet."));
    flush(() => fireEvent.click(button(view, "Add a passkey")));

    await waitFor(() => expect(hostMe).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(maybeButton(view, "Sign out this client")).toBeTruthy());

    // The cold-start answer predates the passkey: it must not replace the
    // identity the credential change reported.
    cold.resolve(hostIdentity());
    await drain();
    flush();
    expect(maybeButton(view, "Sign out this client")).toBeTruthy();
    expect(maybeButton(view, "Sign out everywhere")).toBeTruthy();
    expect(hostMe).toHaveBeenCalledTimes(2);
  });

  it("updates Account and the account menu live when the last passkey is added and removed", async () => {
    soloUsers();
    installDesktopBridge();
    let me = hostIdentity();
    const hostMe = vi.spyOn(api, "hostMe").mockImplementation(async () => ({ ...me }));
    let keys: Awaited<ReturnType<typeof api.passkeys>> = [];
    vi.spyOn(api, "passkeys").mockImplementation(async () => keys.map((key) => ({ ...key })));
    vi.spyOn(api, "passkeyRegisterStart").mockResolvedValue({
      challenge: "challenge",
      options: {},
    });
    const finish = vi
      .spyOn(api, "passkeyRegisterFinish")
      .mockImplementation(async (_challenge, _credential, name) => {
        const added = { id: "pk1", createdAt: 1_700_000_000_000, name: name ?? null };
        keys = [added];
        me = { ...me, has_passkey: true };
        return added;
      });
    const removePasskey = vi.spyOn(api, "removePasskey").mockImplementation(async (id) => {
      keys = keys.filter((key) => key.id !== id);
      me = { ...me, has_passkey: false };
    });
    const view = await openLocal();
    await waitFor(() => expect(hostMe).toHaveBeenCalledOnce());
    await drain();

    await openAccountSettings(view);
    expect(maybeButton(view, "Sign out this client")).toBeNull();
    await openPasskeys(view);
    await waitFor(() => expect(view.baseElement.textContent).toContain("No passkey yet."));
    typeField(view, "passkey_name", "Work key");
    flush(() => fireEvent.click(button(view, "Add a passkey")));

    await waitFor(() =>
      expect(finish).toHaveBeenCalledWith("challenge", { id: "credential" }, "Work key"),
    );
    await waitFor(() => expect(maybeButton(view, "Sign out this client")).toBeTruthy());
    expect(maybeButton(view, "Sign out everywhere")).toBeTruthy();
    expect(
      view.baseElement.textContent?.includes(
        "Set a password or passkey under Password & sign-in before signing out this client.",
      ),
    ).toBe(false);

    await closeSettings(view);
    await openAccountMenu(view);
    expect(menuLabels(view)).toContain("Sign out");
    flush(() => fireEvent.click(menuItem(view, "Settings")));
    await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
    if (!view.baseElement.querySelector(".settings-account")) {
      flush(() => fireEvent.click(element(view, '.settings__item[data-section="account"]')));
    }
    await waitFor(() => expect(element(view, ".settings-account")).toBeTruthy());
    await waitFor(() => expect(maybeButton(view, "Sign out this client")).toBeTruthy());
    await openPasskeys(view);
    await waitFor(() => expect(view.baseElement.textContent).toContain("Work key"));
    flush(() => fireEvent.click(button(view, "Remove")));
    await waitFor(() => expect(button(view, "Remove passkey?")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Remove passkey?")));

    await waitFor(() => expect(removePasskey).toHaveBeenCalledWith("pk1"));
    await waitFor(() => expect(maybeButton(view, "Sign out this client")).toBeNull());
    expect(maybeButton(view, "Sign out everywhere")).toBeNull();
    expect(view.baseElement.textContent).toContain(
      "Set a password or passkey under Password & sign-in before signing out this client.",
    );

    await closeSettings(view);
    await openAccountMenu(view);
    expect(menuLabels(view)).not.toContain("Sign out");
  });

  it("ignores an older passkey refresh that lands after a newer removal", async () => {
    soloUsers();
    installDesktopBridge();
    const me = hostIdentity();
    const stale = deferred<HostMe>();
    const latest = deferred<HostMe>();
    const hostMe = vi
      .spyOn(api, "hostMe")
      .mockResolvedValueOnce({ ...me })
      .mockReturnValueOnce(stale.promise)
      .mockReturnValueOnce(latest.promise);
    let keys: Awaited<ReturnType<typeof api.passkeys>> = [];
    vi.spyOn(api, "passkeys").mockImplementation(async () => keys.map((key) => ({ ...key })));
    vi.spyOn(api, "passkeyRegisterStart").mockResolvedValue({
      challenge: "challenge",
      options: {},
    });
    const finish = vi
      .spyOn(api, "passkeyRegisterFinish")
      .mockImplementation(async (_challenge, _credential, name) => {
        const added = { id: "pk1", createdAt: 1_700_000_000_000, name: name ?? null };
        keys = [added];
        return added;
      });
    const removePasskey = vi.spyOn(api, "removePasskey").mockImplementation(async (id) => {
      keys = keys.filter((key) => key.id !== id);
    });
    const view = await openLocal();
    await waitFor(() => expect(hostMe).toHaveBeenCalledOnce());
    await drain();

    await openAccountSettings(view);
    expect(maybeButton(view, "Sign out this client")).toBeNull();
    await openPasskeys(view);
    await waitFor(() => expect(view.baseElement.textContent).toContain("No passkey yet."));
    typeField(view, "passkey_name", "Work key");
    flush(() => fireEvent.click(button(view, "Add a passkey")));
    await waitFor(() =>
      expect(finish).toHaveBeenCalledWith("challenge", { id: "credential" }, "Work key"),
    );
    await waitFor(() => expect(hostMe).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(maybeButton(view, "Sign out this client")).toBeTruthy());
    await waitFor(() => expect(view.baseElement.textContent).toContain("Work key"));

    // The add's identity refresh is still in flight when the last passkey is
    // removed; the removal starts the newer read.
    flush(() => fireEvent.click(button(view, "Remove")));
    await waitFor(() => expect(button(view, "Remove passkey?")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Remove passkey?")));
    await waitFor(() => expect(removePasskey).toHaveBeenCalledWith("pk1"));
    await waitFor(() => expect(hostMe).toHaveBeenCalledTimes(3));
    expect(maybeButton(view, "Sign out this client")).toBeNull();

    stale.resolve({ ...me, has_passkey: true });
    await drain();
    flush();
    expect(maybeButton(view, "Sign out this client")).toBeNull();
    expect(maybeButton(view, "Sign out everywhere")).toBeNull();

    latest.resolve({ ...me, has_passkey: false });
    await drain();
    flush();
    expect(maybeButton(view, "Sign out this client")).toBeNull();
    expect(view.baseElement.textContent).toContain(
      "Set a password or passkey under Password & sign-in before signing out this client.",
    );
  });

  it("hides sign-out when the last passkey is removed but the identity refresh fails", async () => {
    soloUsers();
    installDesktopBridge();
    const me = hostIdentity({ has_passkey: true });
    const hostMe = vi
      .spyOn(api, "hostMe")
      .mockResolvedValueOnce({ ...me })
      .mockRejectedValue(new ApiError(500, "internal", "read failed"));
    let keys: Awaited<ReturnType<typeof api.passkeys>> = [
      { id: "pk1", createdAt: 1_700_000_000_000, name: "Work key" },
    ];
    vi.spyOn(api, "passkeys").mockImplementation(async () => keys.map((key) => ({ ...key })));
    const removePasskey = vi.spyOn(api, "removePasskey").mockImplementation(async (id) => {
      keys = keys.filter((key) => key.id !== id);
    });
    const view = await openLocal();
    await waitFor(() => expect(hostMe).toHaveBeenCalledOnce());
    await drain();

    await openAccountSettings(view);
    await waitFor(() => expect(maybeButton(view, "Sign out this client")).toBeTruthy());
    await openPasskeys(view);
    await waitFor(() => expect(view.baseElement.textContent).toContain("Work key"));
    flush(() => fireEvent.click(button(view, "Remove")));
    await waitFor(() => expect(button(view, "Remove passkey?")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Remove passkey?")));

    await waitFor(() => expect(removePasskey).toHaveBeenCalledWith("pk1"));
    await waitFor(() => expect(hostMe).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(maybeButton(view, "Sign out this client")).toBeNull());
    expect(maybeButton(view, "Sign out everywhere")).toBeNull();
    expect(view.baseElement.textContent).toContain(
      "Set a password or passkey under Password & sign-in before signing out this client.",
    );

    await closeSettings(view);
    await openAccountMenu(view);
    expect(menuLabels(view)).not.toContain("Sign out");
  });

  it("keeps sign-out in an external browser when the identity read fails", async () => {
    soloUsers();
    const hostMe = vi
      .spyOn(api, "hostMe")
      .mockRejectedValue(new ApiError(404, "not_found", "not found"));
    const view = await openLocal();
    await waitFor(() => expect(hostMe).toHaveBeenCalled());

    await openAccountMenu(view);
    expect(menuLabels(view)).toContain("Sign out");
    flush(() => fireEvent.click(menuItem(view, "Settings")));
    await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
    flush(() => fireEvent.click(element(view, '.settings__item[data-section="account"]')));
    await waitFor(() => expect(element(view, ".settings-account")).toBeTruthy());
    await waitFor(() => expect(maybeButton(view, "Sign out this client")).toBeTruthy());
    expect(maybeButton(view, "Sign out everywhere")).toBeTruthy();
  });

  it("keeps sign-out in a shared Local Space in the Desktop app when the identity read fails", async () => {
    installDesktopBridge();
    const hostMe = vi
      .spyOn(api, "hostMe")
      .mockRejectedValue(new ApiError(404, "not_found", "not found"));
    const view = await openLocal();
    await waitFor(() => expect(hostMe).toHaveBeenCalled());

    await openAccountMenu(view);
    expect(menuLabels(view)).toContain("Sign out");
    flush(() => fireEvent.click(menuItem(view, "Settings")));
    await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
    flush(() => fireEvent.click(element(view, '.settings__item[data-section="account"]')));
    await waitFor(() => expect(element(view, ".settings-account")).toBeTruthy());
    await waitFor(() => expect(maybeButton(view, "Sign out this client")).toBeTruthy());
    expect(maybeButton(view, "Sign out everywhere")).toBeTruthy();
  });

  it("keeps sign-out in a Hosted Space when the identity read fails", async () => {
    const hostMe = vi
      .spyOn(api, "hostMe")
      .mockRejectedValue(new ApiError(404, "not_found", "not found"));
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await waitFor(() => expect(hostMe).toHaveBeenCalled());

    await openAccountMenu(view);
    expect(menuLabels(view)).toContain("Sign out");
  });

  it("keeps the phone Settings list open from the account menu in a personal Local Space", async () => {
    soloUsers();
    history.replaceState(null, "", "/");
    mobile();
    const view = renderApp(localDeployment());
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());

    await openSettingsSurface(view);
    expect(element(view, ".settings__nav")).toBeTruthy();
    expect(view.baseElement.querySelectorAll(".settings__item").length).toBeGreaterThan(0);
    expect(view.baseElement.querySelector(".settings__pane")).toBeNull();
    expect(view.baseElement.querySelector(".settings__item.is-active")).toBeNull();
    expect(location.pathname).toBe("/");
    expect(history.state?.settings).toBe(true);
    expect(history.state?.section ?? null).toBeNull();
  });

  it("returns from a folded phone Settings deep link to the list and then the root", async () => {
    soloUsers();
    history.replaceState(null, "", "/settings/general");
    mobile();
    const view = renderApp(localDeployment());

    await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
    await waitFor(() => expect(location.pathname).toBe("/settings/preferences"));
    await waitFor(() =>
      expect(element(view, ".settings__pane").getAttribute("aria-label")).toBe("Preferences"),
    );
    expect(view.baseElement.querySelector(".settings__nav")).toBeNull();

    // The pane's Back returns to the list within the one Settings step.
    flush(() => fireEvent.click(element(view, ".settings__back")));
    await waitFor(() => expect(element(view, ".settings__nav")).toBeTruthy());
    expect(view.baseElement.querySelector(".settings__pane")).toBeNull();

    // The system Back then closes the dialog over the root the link replaced.
    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
    await waitFor(() => expect(location.pathname).toBe("/"));
    expect(history.state?.settings).toBe(false);
  });

  it.each([
    "/settings",
    "/settings/general",
    "/settings/members",
    "/settings/invitations",
    "/settings/space-usage",
    "/settings/space-computers",
  ])("folds the solo Local Settings address %s onto Preferences", async (address) => {
    soloUsers();
    history.replaceState(null, "", address);
    const view = renderApp(localDeployment());
    await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
    await waitFor(() => expect(location.pathname).toBe("/settings/preferences"));
    expect(element(view, ".settings__pane").getAttribute("aria-label")).toBe("Preferences");
    // The Automations pause lives on the Automations page now: Preferences
    // keeps only the reader's own choices.
    expect(element(view, ".settings__pane").textContent).toContain("Synced across all devices");
    expect(view.baseElement.querySelector('[name="automations_running"]')).toBeNull();
    expect(space.invitationReads).toBe(0);
    expect(space.asked).not.toContain("computer_admin_inventory");
    expect(space.asked).not.toContain("space_quota_get");
    expect(spaceUsageCommands()).toEqual([]);
  });

  it("moves a Settings deep link from Members to Preferences when the Space shrinks live", async () => {
    history.replaceState(null, "", "/settings/members");
    const view = renderApp(localDeployment());
    await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
    await waitFor(() => expect(location.pathname).toBe("/settings/members"));
    await waitFor(() =>
      expect(element(view, ".settings__pane").getAttribute("aria-label")).toContain("Members"),
    );
    await waitFor(() => expect(view.baseElement.textContent).toContain("Grace"));
    await drain();
    await waitFor(() => expect(space.invitationReads).toBeGreaterThan(0));

    const removed = space.users.find((user) => user.id !== space.account.id);
    if (!removed) throw new Error("no other member to remove");
    space.users = space.users.filter((user) => user.id === space.account.id);
    const invitesBefore = space.invitationReads;
    const preferenceReadsBefore = space.asked.filter((name) => name === "preference_list").length;
    record("neha.user.removed", { user: removed.id });

    await waitFor(() => expect(location.pathname).toBe("/settings/preferences"));
    await waitFor(() =>
      expect(element(view, ".settings__pane").getAttribute("aria-label")).toBe("Preferences"),
    );
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "preference_list").length).toBeGreaterThan(
        preferenceReadsBefore,
      ),
    );
    expect(space.invitationReads).toBe(invitesBefore);
    expect(space.asked).not.toContain("computer_admin_inventory");
    expect(space.asked).not.toContain("space_quota_get");
    expect(spaceUsageCommands()).toEqual([]);
    expect(view.baseElement.querySelector('[name="automations_running"]')).toBeNull();
  });

  it("keeps a Hosted Settings address on its own section", async () => {
    history.replaceState(null, "", "/settings/members");
    const view = renderApp();
    await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
    await waitFor(() => expect(location.pathname).toBe("/settings/members"));
    await waitFor(() =>
      expect(element(view, ".settings__pane").getAttribute("aria-label")).toContain("Members"),
    );
  });
});
