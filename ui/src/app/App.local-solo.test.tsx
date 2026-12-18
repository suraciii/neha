// A one-person Local Deployment is a personal edition: the Roster, Bot panel,
// Group and Board forms, Page viewer, and Library drop their human
// collaboration controls while keeping multi-Bot Groups, Boards, and the Bot's
// Group response mode. A Local Space with another member keeps the full shell.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { api, type BoardView, type HostMe } from "@/shared/api";
import { fileOf, pageOf, space } from "@/test/fakeSpace";
import {
  button,
  drain,
  element,
  maybeButton,
  openBotPanel,
  openComputerPanel,
  record,
  renderApp,
  setViewWidth,
  useView,
  type View,
} from "@/test/view";
import { chooseWorkspace } from "@/test/workspace";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

afterEach(() => {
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
    (known) => known.textContent?.trim() === label,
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
    const view = await openLocal();
    await openBotPanel(view);
    expect(view.container.querySelector('[data-bot-tab="share"]')).toBeNull();

    // Another client adds a second Member: the People read refreshes on the
    // record event, and the Bot panel regains the collaboration surface without
    // a workspace reload.
    space.users = [
      ...space.users,
      { id: "u-grace", display_name: "Grace", role: "member", authenticator: false },
    ];
    record("neha.user.joined", { user: "u-grace" });
    await waitFor(() =>
      expect(view.container.querySelector('[data-bot-tab="share"]')).toBeTruthy(),
    );

    // That Member leaves again: the live member count returns to one and the
    // personal posture comes back.
    space.users = space.users.filter((user) => user.id !== "u-grace");
    record("neha.user.removed", { user: "u-grace" });
    await waitFor(() => expect(view.container.querySelector('[data-bot-tab="share"]')).toBeNull());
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
      expect(element(view, ".board-view__actions").textContent).toContain("Board settings"),
    );
    expect(element(view, ".board-view__actions").textContent).not.toContain("Share");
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
    expect(settings.querySelectorAll(".board-settings__choice").length).toBeGreaterThan(0);
    expect(
      [...settings.querySelectorAll("label")].some((known) =>
        known.textContent?.includes("Add a User"),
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

  it("drops Share and the access label from a Page while keeping Rename, Delete, and version", async () => {
    soloUsers();
    const shown = pageOf();
    space.pages = [shown];
    space.showPageCard({ page: shown.id, version: shown.current_version }, shown);
    const view = await openLocal();

    await waitFor(() => expect(element(view, "button.page-card")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "button.page-card")));
    await waitFor(() => expect(element(view, ".page-viewer__frame")).toBeTruthy());

    const actions = [
      ...view.container.querySelectorAll<HTMLButtonElement>(".page-viewer__actions button"),
    ].map((known) => known.textContent?.trim());
    expect(actions).toEqual(["Rename", "Delete"]);
    expect(() => button(view, "Share")).toThrow();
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
    openComputerPanel(view);
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Library" })));
    await waitFor(() => expect(element(view, '[data-library-page="own"]')).toBeTruthy());

    expect(button(view, "All")).toBeTruthy();
    expect(button(view, "Pages")).toBeTruthy();
    expect(button(view, "Files")).toBeTruthy();
    expect(maybeButton(view, "Shared")).toBeNull();
  });

  it("keeps the collaboration shell when a Local Space has another member", async () => {
    // The fake Space's default three Users make this a shared Local Space.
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
    expect(view.container.querySelector('[data-bot-tab="share"]')).toBeTruthy();
    expect(view.container.textContent).toContain("Who can use it");
  });
});

describe("a personal Local Deployment's Settings and sign-out", () => {
  useView();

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
    await waitFor(() => expect(element(view, '[name="automations_running"]')).toBeTruthy());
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
    await waitFor(() => expect(element(view, '[name="automations_running"]')).toBeTruthy());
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
