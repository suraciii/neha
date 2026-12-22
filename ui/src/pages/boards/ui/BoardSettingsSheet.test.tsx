// One Board's management sheet grants and revokes Bots by ID. Two Bots named
// alike must read apart wherever the sheet lets the User act on one.
import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, BoardView, Bot, Commands, Computer, User } from "@/shared/api";
import { api, ProtocolError } from "@/shared/api";
import { t } from "@/shared/i18n";
import { dateTimeLabel } from "@/shared/lib/format";
import { closeShortcutLayer } from "@/shared/lib/interaction";
import { botUsageOf } from "@/test/fakeSpace";
import BoardSettingsSheet from "./BoardSettingsSheet";

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };
const twins = [botOf("bot-1", "Scout"), botOf("bot-2", "Scout")];

const localComputer: Computer = {
  id: "p1",
  owner: "u1",
  kind: "local",
  online: true,
  workspace: "/work",
  name: "Workstation",
  sharing: "shared",
  space: false,
  screen: false,
  app_control: false,
  permissions: [],
  asleep: false,
  starting: false,
  supports_grants: true,
  supports_full_access: true,
  supports_cwd: true,
  path_style: "posix",
};

const hostedComputer: Computer = {
  ...localComputer,
  id: "p5",
  kind: "hosted",
  name: "Space Computer",
};

function botOf(id: string, name: string): Bot {
  return {
    id,
    owner: "u1",
    name,
    computer: "p1",
    chat: `h-${id}`,
    created: "2026-01-01T00:00:00.000Z",
    access: { kind: "owner_only" },
    computer_access: {},
    manage_bots: false,
    full_access: false,
    grants: [],
    read_grants: [],
    thinking: null,
    model: null,
    response_mode: "mentions",
    usage: botUsageOf(),
    skills: [],
    mcps: [],
  };
}

function boardOf(overrides: Partial<BoardView> = {}): BoardView {
  return {
    board: "board1",
    owner: "u1",
    name: "Launch Board",
    claimants: [],
    tags: [],
    created: "2026-01-01T00:00:00.000Z",
    standalone: true,
    members: [],
    archived: false,
    ...overrides,
  };
}

function renderSheet(
  board: BoardView,
  options: {
    computers?: Computer[];
    bots?: Bot[];
    users?: User[];
    soloLocal?: boolean;
    account?: Account;
    initialTab?: "settings" | "share";
    onOpenBotMemory?: (botId: string) => void;
    onOpenBotModel?: (botId: string) => void;
  } = {},
) {
  const command = vi.fn(async (_name: string, ..._args: unknown[]): Promise<unknown> => ({}));
  const onRefresh = vi.fn(async () => {});
  const view = render(() => (
    <BoardSettingsSheet
      board={() => board}
      account={options.account ?? account}
      users={options.users ?? []}
      soloLocal={options.soloLocal}
      bots={options.bots ?? twins}
      computers={options.computers ?? [localComputer]}
      commands={{ command } as unknown as Commands}
      initialTab={options.initialTab}
      onRefresh={onRefresh}
      onOpenBotMemory={options.onOpenBotMemory}
      onOpenBotModel={options.onOpenBotModel}
      onClose={() => {}}
    />
  ));
  return { command, onRefresh, view };
}

function renderLiveSheet(initial: BoardView, options: { users?: User[]; bots?: Bot[] } = {}) {
  const [board, setBoard] = createSignal(initial);
  const command = vi.fn(async (_name: string, ..._args: unknown[]): Promise<unknown> => ({}));
  const onRefresh = vi.fn(async () => {});
  const view = render(() => (
    <BoardSettingsSheet
      board={board}
      account={account}
      users={options.users ?? []}
      bots={options.bots ?? twins}
      computers={[localComputer]}
      commands={{ command } as unknown as Commands}
      initialTab="share"
      onRefresh={onRefresh}
      onClose={() => {}}
    />
  ));
  return { board, setBoard, command, onRefresh, view };
}

function deferred<T>() {
  let resolve: (value: T) => void = () => {};
  let reject: (reason: unknown) => void = () => {};
  const promise = new Promise<T>((done, fail) => {
    resolve = done;
    reject = fail;
  });
  return { promise, resolve, reject };
}

// Lets the sheet's one deferred focus return run before a focus assertion.
function nextFrame(): Promise<void> {
  return new Promise((resolve) => {
    if (typeof requestAnimationFrame === "function") requestAnimationFrame(() => resolve());
    else setTimeout(resolve, 0);
  });
}

const grace: User = { id: "u2", display_name: "Grace" } as User;
const linus: User = { id: "u3", display_name: "Linus" } as User;

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  vi.restoreAllMocks();
  Reflect.deleteProperty(navigator, "clipboard");
});

describe("BoardSettingsSheet", () => {
  it("creates a one-use board invitation, copies its link, and never shows the URL", async () => {
    const url = "https://neha.test/space-invite#board-secret";
    const create = vi.spyOn(api, "createSpaceInvitation").mockResolvedValue({
      url,
      invitation: {
        id: "inv1",
        created_at: 1,
        expires_at: 2,
        status: "pending",
        label: "Launch Board",
        max_uses: 1,
        use_count: 0,
        kind: "link",
      },
    });
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    renderSheet(boardOf(), { initialTab: "share" });
    const copy = await waitFor(() =>
      within(document.body).getByRole<HTMLButtonElement>("button", {
        name: t("settings.invite.copy"),
      }),
    );
    flush(() => fireEvent.click(copy));

    await waitFor(() =>
      expect(create).toHaveBeenCalledWith("Launch Board", expect.any(String), 1, undefined, {
        kind: "board",
        id: "board1",
      }),
    );
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(url));
    await waitFor(() => expect(document.body.textContent).toContain(t("settings.people.copied")));
    expect(document.querySelector(".board-settings__invite [role='status']")?.textContent).toBe(
      t("settings.people.copied"),
    );
    expect(document.body.textContent).not.toContain("board-secret");
    expect(document.body.textContent).not.toContain(url);
  });

  it("hides the copy-invite entry in a solo Local Space and for a non-manager", () => {
    renderSheet(boardOf(), { soloLocal: true, initialTab: "share" });
    expect(
      [...document.querySelectorAll<HTMLButtonElement>("button")].some((known) =>
        known.textContent?.includes(t("settings.invite.copy")),
      ),
    ).toBe(false);
    cleanup();
    document.body.replaceChildren();

    const memberManager: Account = {
      id: "u1",
      display_name: "Ada",
      is_admin: false,
      role: "member",
    };
    const memberSheet = renderSheet(boardOf({ owner: "u1" }), {
      account: memberManager,
      initialTab: "share",
    });
    expect(document.body.textContent).not.toContain(t("settings.invite.copy"));
    memberSheet.view.unmount();
    document.body.replaceChildren();

    const nonManager: Account = {
      id: "u9",
      display_name: "Guest",
      is_admin: false,
      role: "member",
    };
    const outsiderSheet = renderSheet(boardOf(), { account: nonManager, initialTab: "share" });
    expect(document.body.textContent).not.toContain(t("settings.invite.copy"));
    outsiderSheet.view.unmount();
    document.body.replaceChildren();

    // An archived Board still opens its management sheet for an Admin manager,
    // but the Host refuses an invitation landing on it.
    const archivedSheet = renderSheet(boardOf({ archived: true }), { initialTab: "share" });
    expect(document.body.textContent).not.toContain(t("settings.invite.copy"));
    archivedSheet.view.unmount();
  });

  it("keeps an archived Board free of new access and role changes while revoking survives", async () => {
    const { command } = renderSheet(
      boardOf({
        archived: true,
        everyone: "post",
        members: [{ member: { kind: "user", id: "u2" }, role: "read" }],
      }),
      {
        users: [grace],
        initialTab: "share",
      },
    );
    expect(document.body.textContent).not.toContain(t("boards.grants.addUser"));
    expect(document.body.textContent).not.toContain(t("boards.grants.addBot"));
    const everyone = within(document.body).getByRole<HTMLButtonElement>("button", {
      name: t("boards.grants.removeEveryone"),
    });
    flush(() => fireEvent.click(everyone));
    await waitFor(() =>
      expect(document.querySelector(".inline-confirm")?.textContent).toContain(
        t("grants.removeEveryone.hint", { container: t("grants.container.board") }),
      ),
    );
    flush(() =>
      fireEvent.click(document.querySelector<HTMLButtonElement>(".inline-confirm .btn--danger")!),
    );
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("board_grant_revoke", {
        board: "board1",
        principal: { kind: "everyone" },
      }),
    );
    expect(
      command.mock.calls.some(
        ([name, payload]) => name === "board_grant_set" && JSON.stringify(payload).includes("read"),
      ),
    ).toBe(false);

    // The User's role menu opens read-only, while its remove action stays live.
    const role = within(document.body).getByRole<HTMLButtonElement>("button", {
      name: t("boards.grants.roleFor", { name: "Grace" }),
    });
    await waitFor(() => expect(role.disabled).toBe(false));
    flush(() => fireEvent.click(role));
    const management = await waitFor(() =>
      within(document.body).getByRole("menuitemradio", {
        name: new RegExp(`^${t("group.role.manage")}`),
      }),
    );
    expect(management.getAttribute("aria-disabled")).toBe("true");
    const remove = within(document.body).getByRole("menuitem", {
      name: t("grants.roleMenu.remove"),
    });
    flush(() => fireEvent.click(remove));
    flush(() =>
      fireEvent.click(document.querySelector<HTMLButtonElement>(".inline-confirm .btn--danger")!),
    );
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("board_grant_revoke", {
        board: "board1",
        principal: { kind: "user", id: "u2" },
      }),
    );
    expect(command.mock.calls.map(([name]) => name)).toEqual([
      "board_grant_revoke",
      "board_grant_revoke",
    ]);
  });

  it("states the Board and Owner once in the sharing header", () => {
    renderSheet(
      boardOf({
        name: "Launch Board",
        owner: "u1",
        members: [{ member: { kind: "user", id: "u2" }, role: "read" }],
      }),
      { initialTab: "share", users: [{ id: "u1", display_name: "Ada" } as User, grace] },
    );
    expect(
      within(document.body).getByRole("heading", { name: t("boards.share.title") }),
    ).toBeTruthy();
    const text = document.querySelector(".board-settings")?.textContent ?? "";
    expect(text.split("Launch Board")).toHaveLength(2);
    expect(text.split("Ada").length - 1).toBe(1);
  });

  it("shows the effective role while the role menu marks the personal grant", async () => {
    const { command } = renderSheet(
      boardOf({
        everyone: "post",
        members: [{ member: { kind: "user", id: "u2" }, role: "read" }],
      }),
      { initialTab: "share", users: [grace] },
    );
    const row = [...document.querySelectorAll<HTMLElement>(".board-settings__grant")].find(
      (known) => known.textContent?.includes("Grace"),
    );
    if (!row) throw new Error("no Grace row");
    expect(row.textContent).toContain(
      t("grants.source.everyone", {
        personal: t("group.role.read"),
        everyone: t("group.role.post"),
      }),
    );

    const trigger = within(row).getByRole<HTMLButtonElement>("button", {
      name: t("boards.grants.roleFor", { name: "Grace" }),
    });
    expect(trigger.textContent).toContain(t("group.role.post"));
    flush(() => fireEvent.click(trigger));
    const menu = await waitFor(() => document.querySelector<HTMLElement>("[role='menu']"));
    expect(menu?.textContent).toContain(
      t("grants.roleMenu.everyoneNote", { role: t("group.role.post") }),
    );
    const read = within(menu!).getByRole("menuitemradio", {
      name: new RegExp(`^${t("group.role.read")}`),
    });
    const post = within(menu!).getByRole("menuitemradio", {
      name: new RegExp(`^${t("group.role.post")}`),
    });
    const manage = within(menu!).getByRole("menuitemradio", {
      name: new RegExp(`^${t("group.role.manage")}`),
    });
    expect(read.querySelector("svg use")?.getAttribute("href")).toBe("/sprite.svg#i-check");
    expect(manage.querySelector("svg use")).toBeNull();
    const radios = within(menu!).getAllByRole("menuitemradio");
    expect(radios).toHaveLength(3);
    expect(radios.filter((radio) => radio.getAttribute("aria-checked") === "true")).toHaveLength(1);
    expect(read.getAttribute("aria-checked")).toBe("true");
    expect(post.getAttribute("aria-checked")).toBe("false");
    expect(manage.getAttribute("aria-checked")).toBe("false");
    expect(within(menu!).getByRole("menuitem", { name: t("grants.roleMenu.remove") })).toBeTruthy();

    flush(() => fireEvent.click(manage));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("board_grant_set", {
        board: "board1",
        principal: { kind: "user", id: "u2" },
        role: "manage",
      }),
    );
  });

  it("marks every role option unchecked without a personal Grant and keeps removal a menuitem", async () => {
    renderSheet(
      boardOf({
        everyone: "read",
        members: [{ member: { kind: "user", id: "u2" } }],
      }),
      { initialTab: "share", users: [grace] },
    );
    const row = [...document.querySelectorAll<HTMLElement>(".board-settings__grant")].find(
      (known) => known.textContent?.includes("Grace"),
    );
    if (!row) throw new Error("no Grace row");
    flush(() =>
      fireEvent.click(
        within(row).getByRole("button", {
          name: t("boards.grants.roleFor", { name: "Grace" }),
        }),
      ),
    );
    const menu = await waitFor(() => document.querySelector<HTMLElement>("[role='menu']"));
    if (!menu) throw new Error("no role menu");
    const radios = within(menu).getAllByRole("menuitemradio");
    expect(radios).toHaveLength(3);
    expect(radios.every((radio) => radio.getAttribute("aria-checked") === "false")).toBe(true);
    const remove = within(menu).getByRole("menuitem", { name: t("grants.roleMenu.remove") });
    expect(remove.getAttribute("role")).toBe("menuitem");
    expect(remove.hasAttribute("aria-checked")).toBe(false);
  });

  it("confirms removal with the remaining Everyone role, or that access is lost", async () => {
    const { command } = renderSheet(
      boardOf({
        everyone: "post",
        members: [{ member: { kind: "user", id: "u2" }, role: "read" }],
      }),
      { initialTab: "share", users: [grace] },
    );
    const row = [...document.querySelectorAll<HTMLElement>(".board-settings__grant")].find(
      (known) => known.textContent?.includes("Grace"),
    )!;
    flush(() =>
      fireEvent.click(
        within(row).getByRole("button", { name: t("boards.grants.roleFor", { name: "Grace" }) }),
      ),
    );
    const remove = await waitFor(() =>
      within(document.body).getByRole("menuitem", { name: t("grants.roleMenu.remove") }),
    );
    flush(() => fireEvent.click(remove));
    await waitFor(() =>
      expect(row.querySelector(".inline-confirm")?.textContent).toContain(
        t("grants.remove.stillEveryone", { name: "Grace", role: t("group.role.post") }),
      ),
    );
    expect(command).not.toHaveBeenCalled();
    flush(() =>
      fireEvent.click(row.querySelector<HTMLButtonElement>(".inline-confirm .btn--danger")!),
    );
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("board_grant_revoke", {
        board: "board1",
        principal: { kind: "user", id: "u2" },
      }),
    );
    expect(command.mock.calls).toHaveLength(1);
    cleanup();
    document.body.replaceChildren();

    const solo = renderSheet(
      boardOf({ members: [{ member: { kind: "user", id: "u2" }, role: "post" }] }),
      {
        initialTab: "share",
        users: [grace],
      },
    );
    const lone = [...document.querySelectorAll<HTMLElement>(".board-settings__grant")].find(
      (known) => known.textContent?.includes("Grace"),
    )!;
    flush(() =>
      fireEvent.click(
        within(lone).getByRole("button", {
          name: t("boards.grants.roleFor", { name: "Grace" }),
        }),
      ),
    );
    const loneRemove = await waitFor(() =>
      within(document.body).getByRole("menuitem", { name: t("grants.roleMenu.remove") }),
    );
    flush(() => fireEvent.click(loneRemove));
    await waitFor(() =>
      expect(lone.querySelector(".inline-confirm")?.textContent).toContain(
        t("grants.remove.loses", { name: "Grace", container: t("grants.container.board") }),
      ),
    );
    solo.view.unmount();
  });

  it("asks before removing Everyone and keeps individual grants in place", async () => {
    const { command } = renderSheet(
      boardOf({
        everyone: "post",
        members: [{ member: { kind: "user", id: "u2" }, role: "read" }],
      }),
      { initialTab: "share", users: [grace] },
    );
    const everyone = within(document.body).getByRole<HTMLSelectElement>("combobox", {
      name: t("boards.grants.roleFor", { name: t("boards.grants.everyone") }),
    });
    flush(() => fireEvent.change(everyone, { target: { value: "none" } }));
    await waitFor(() =>
      expect(document.querySelector(".inline-confirm")?.textContent).toContain(
        t("grants.removeEveryone.hint", { container: t("grants.container.board") }),
      ),
    );
    expect(command).not.toHaveBeenCalled();
    flush(() =>
      fireEvent.click(document.querySelector<HTMLButtonElement>(".inline-confirm .btn--danger")!),
    );
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("board_grant_revoke", {
        board: "board1",
        principal: { kind: "everyone" },
      }),
    );
    expect(command.mock.calls).toHaveLength(1);
  });

  it("previews the new member and default Post before adding a User or Bot", async () => {
    const { command } = renderSheet(boardOf(), {
      initialTab: "share",
      users: [grace, linus],
      bots: [botOf("bot-1", "Scout")],
    });
    const addUser = within(document.body).getByRole<HTMLSelectElement>("combobox", {
      name: t("boards.grants.addUser"),
    });
    flush(() => fireEvent.change(addUser, { target: { value: "u2" } }));
    expect(document.body.textContent).toContain(
      t("grants.add.userPreview", { name: "Grace", container: t("grants.container.board") }),
    );
    expect(command).not.toHaveBeenCalled();
    const add = within(document.body).getByRole<HTMLButtonElement>("button", {
      name: t("boards.grants.addUser"),
    });
    flush(() => fireEvent.click(add));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("board_grant_set", {
        board: "board1",
        principal: { kind: "user", id: "u2" },
        role: "post",
      }),
    );

    const addBot = within(document.body).getByRole<HTMLSelectElement>("combobox", {
      name: t("boards.grants.addBot"),
    });
    await waitFor(() => expect(addBot.disabled).toBe(false));
    flush(() => fireEvent.change(addBot, { target: { value: "bot-1" } }));
    expect(document.body.textContent).toContain(
      t("grants.add.botPreview", { name: "Scout", container: t("grants.container.board") }),
    );
    flush(() =>
      fireEvent.click(
        within(document.body).getByRole<HTMLButtonElement>("button", {
          name: t("boards.grants.addBot"),
        }),
      ),
    );
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("board_grant_set", {
        board: "board1",
        principal: { kind: "bot", id: "bot-1" },
        role: "post",
      }),
    );
  });

  it("keeps Bots on Post and hides every control from a non-manager", () => {
    renderSheet(
      boardOf({
        everyone: "read",
        members: [
          { member: { kind: "user", id: "u2" }, role: "post" },
          { member: { kind: "bot", id: "bot-1" }, role: "post" },
        ],
      }),
      { initialTab: "share", users: [grace] },
    );
    expect(
      within(document.body).queryByRole("button", {
        name: t("boards.grants.roleFor", { name: "Scout" }),
      }),
    ).toBeNull();
    expect(
      within(document.body).getByRole("heading", { name: t("boards.share.title") }),
    ).toBeTruthy();
    cleanup();
    document.body.replaceChildren();

    const member: Account = { id: "u9", display_name: "Guest", is_admin: false, role: "member" };
    renderSheet(
      boardOf({
        everyone: "read",
        members: [
          { member: { kind: "user", id: "u2" }, role: "post" },
          { member: { kind: "bot", id: "bot-1" }, role: "post" },
        ],
      }),
      { initialTab: "share", users: [grace], account: member },
    );
    expect(document.body.textContent).toContain(t("boards.grants.readOnly"));
    expect(
      within(document.body).queryByRole("button", {
        name: t("boards.grants.roleFor", { name: "Grace" }),
      }),
    ).toBeNull();
    expect(
      within(document.body).queryByRole("button", { name: t("boards.grants.removeShort") }),
    ).toBeNull();
    expect(document.body.textContent).not.toContain(t("boards.grants.addUser"));
  });

  it("keeps a late Add answer from clearing a newer target and writes once", async () => {
    const pending = deferred<unknown>();
    const { command, view } = renderLiveSheet(boardOf(), { users: [grace, linus] });
    command.mockImplementation(async () => pending.promise);
    const select = within(document.body).getByRole<HTMLSelectElement>("combobox", {
      name: t("boards.grants.addUser"),
    });
    flush(() => fireEvent.change(select, { target: { value: "u2" } }));
    const add = within(document.body).getByRole<HTMLButtonElement>("button", {
      name: t("boards.grants.addUser"),
    });
    flush(() => fireEvent.click(add));
    expect(command).toHaveBeenCalledTimes(1);
    flush(() => fireEvent.click(add));
    expect(command).toHaveBeenCalledTimes(1);
    // A newer target chosen while the first write is in flight stays chosen.
    flush(() => fireEvent.change(select, { target: { value: "u3" } }));
    pending.resolve({});
    await waitFor(() => expect(select.disabled).toBe(false));
    expect(select.value).toBe("u3");
    expect(document.body.textContent).toContain(
      t("grants.add.userPreview", { name: "Linus", container: t("grants.container.board") }),
    );
    view.unmount();
  });

  it("moves focus to a remaining row after a revoke removes the armed row", async () => {
    const { command, setBoard, view } = renderLiveSheet(
      boardOf({
        members: [
          { member: { kind: "user", id: "u2" }, role: "read" },
          { member: { kind: "user", id: "u3" }, role: "post" },
        ],
      }),
      { users: [grace, linus] },
    );
    const refresh = vi.fn(async () => {
      setBoard((known) => ({
        ...known,
        members: known.members.filter(
          (member) => !(member.member.kind === "user" && member.member.id === "u2"),
        ),
      }));
    });
    // The command publishes the Board without Grace before the write settles.
    command.mockImplementation(async (name: string) => {
      if (name === "board_grant_revoke") await refresh();
      return {};
    });
    const graceRow = [...document.querySelectorAll<HTMLElement>(".board-settings__grant")].find(
      (known) => known.textContent?.includes("Grace"),
    )!;
    flush(() =>
      fireEvent.click(
        within(graceRow).getByRole("button", {
          name: t("boards.grants.roleFor", { name: "Grace" }),
        }),
      ),
    );
    const remove = await waitFor(() =>
      within(document.body).getByRole("menuitem", { name: t("grants.roleMenu.remove") }),
    );
    flush(() => fireEvent.click(remove));
    flush(() =>
      fireEvent.click(graceRow.querySelector<HTMLButtonElement>(".inline-confirm .btn--danger")!),
    );
    await waitFor(() =>
      expect(
        within(document.body).queryByRole("button", {
          name: t("boards.grants.roleFor", { name: "Grace" }),
        }),
      ).toBeNull(),
    );
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("aria-label")).toBe(
        t("boards.grants.roleFor", { name: "Linus" }),
      ),
    );
    view.unmount();
  });

  it("returns focus to the refreshed role trigger after a successful role change", async () => {
    const { command, onRefresh, setBoard, view } = renderLiveSheet(
      boardOf({ members: [{ member: { kind: "user", id: "u2" }, role: "read" }] }),
      { users: [grace] },
    );
    onRefresh.mockImplementation(async () => {
      setBoard((known) => ({
        ...known,
        members: [{ member: { kind: "user", id: "u2" }, role: "manage" }],
      }));
    });
    command.mockImplementation(async () => ({}));
    const before = within(document.body).getByRole<HTMLButtonElement>("button", {
      name: t("boards.grants.roleFor", { name: "Grace" }),
    });
    expect(before.textContent).toContain(t("group.role.read"));
    before.focus();
    flush(() => fireEvent.click(before));
    const manage = await waitFor(() =>
      within(document.body).getByRole("menuitemradio", {
        name: new RegExp(`^${t("group.role.manage")}`),
      }),
    );
    flush(() => fireEvent.click(manage));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("board_grant_set", {
        board: "board1",
        principal: { kind: "user", id: "u2" },
        role: "manage",
      }),
    );
    await waitFor(() => expect(onRefresh).toHaveBeenCalled());
    let after: HTMLButtonElement | undefined;
    await waitFor(() => {
      after = within(document.body).getByRole<HTMLButtonElement>("button", {
        name: t("boards.grants.roleFor", { name: "Grace" }),
      });
      expect(after).not.toBe(before);
      expect(after.textContent).toContain(t("group.role.manage"));
    });
    await waitFor(() => expect(document.activeElement).toBe(after));
    expect(before.isConnected).toBe(false);
    view.unmount();
  });

  it("keeps an old Board test's Everyone role select and Remove hooks", () => {
    renderSheet(boardOf({ everyone: "read" }), { initialTab: "share", users: [grace] });
    expect(
      within(document.body).getByRole<HTMLSelectElement>("combobox", {
        name: t("boards.grants.roleFor", { name: t("boards.grants.everyone") }),
      }).value,
    ).toBe("read");
  });

  it("lets an archived Board remove Everyone access without granting new access", async () => {
    const { command } = renderSheet(boardOf({ archived: true, everyone: "post" }), {
      initialTab: "share",
    });
    const removeEveryone = within(document.body).getByRole<HTMLButtonElement>("button", {
      name: t("boards.grants.removeEveryone"),
    });
    flush(() => fireEvent.click(removeEveryone));
    flush(() =>
      fireEvent.click(document.querySelector<HTMLButtonElement>(".inline-confirm .btn--danger")!),
    );
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("board_grant_revoke", {
        board: "board1",
        principal: { kind: "everyone" },
      }),
    );
  });

  it("shows the Board Owner and creation time inside the settings", () => {
    const board = boardOf();
    renderSheet(board);
    expect(document.body.textContent).toContain(t("boards.owner"));
    expect(document.body.textContent).toContain(
      t("boards.created", { when: dateTimeLabel(board.created) }),
    );
  });

  it("reports a quiet server refusal when creating the invitation fails", async () => {
    const create = vi
      .spyOn(api, "createSpaceInvitation")
      .mockRejectedValue(
        new ProtocolError("forbidden", "only the Space Owner or an Admin invites a User"),
      );
    renderSheet(boardOf(), { initialTab: "share" });
    const copy = await waitFor(() =>
      within(document.body).getByRole<HTMLButtonElement>("button", {
        name: t("settings.invite.copy"),
      }),
    );
    flush(() => fireEvent.click(copy));
    await waitFor(() =>
      expect(document.body.textContent).toContain(t("settings.invite.createFailed")),
    );
    expect(create).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(copy.disabled).toBe(false));
  });

  it("reports a clipboard refusal and never renders the link", async () => {
    const url = "https://neha.test/space-invite#board-secret";
    const create = vi.spyOn(api, "createSpaceInvitation").mockResolvedValue({
      url,
      invitation: {
        id: "inv1",
        created_at: 1,
        expires_at: 2,
        status: "pending",
        label: "Launch Board",
        max_uses: 1,
        use_count: 0,
        kind: "link",
      },
    });
    const writeText = vi
      .fn()
      .mockRejectedValueOnce(new Error("clipboard refused"))
      .mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    renderSheet(boardOf(), { initialTab: "share" });
    const copy = await waitFor(() =>
      within(document.body).getByRole<HTMLButtonElement>("button", {
        name: t("settings.invite.copy"),
      }),
    );
    flush(() => fireEvent.click(copy));
    await waitFor(() =>
      expect(document.body.textContent).toContain(t("settings.invite.copyFailed")),
    );
    expect(document.body.textContent).not.toContain("board-secret");
    expect(document.body.textContent).not.toContain(url);
    await waitFor(() => expect(copy.disabled).toBe(false));
    // Retrying copies the invitation already created rather than minting a new one.
    flush(() => fireEvent.click(copy));
    await waitFor(() => expect(writeText).toHaveBeenCalledTimes(2));
    expect(create).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(document.body.textContent).toContain(t("settings.people.copied")));
  });

  it("turns claiming off per Bot in Advanced and names same-named Bots apart", async () => {
    const { command } = renderSheet(
      boardOf({
        members: [
          { member: { kind: "bot", id: "bot-1" }, role: "post" },
          { member: { kind: "bot", id: "bot-2" }, role: "post" },
        ],
        claimants: ["bot-1", "bot-2"],
      }),
    );

    // Every Bot on the Board can claim by default, and the two same-named
    // Bots stay distinguishable by their row text.
    const choices = [...document.querySelectorAll<HTMLElement>(".board-settings__choice")];
    const labels = choices.map((choice) => choice.textContent?.trim() ?? "");
    expect(labels).toHaveLength(2);
    expect(labels.every((label) => label.includes("Scout"))).toBe(true);
    expect(new Set(labels).size).toBe(2);

    // The claiming switches live under Advanced.
    const summary = document.querySelector<HTMLElement>(".board-settings__advanced summary");
    if (!summary) throw new Error("no Advanced disclosure");
    expect(summary.textContent?.trim()).toBe(t("boards.advanced.title"));
    flush(() => fireEvent.click(summary));
    const switches = choices.map(
      (choice) => choice.querySelector<HTMLInputElement>('input[role="switch"]')!,
    );
    expect(switches.every((input) => input.checked)).toBe(true);
    // The same-named Bots get distinct accessible names, each naming its claim
    // switch.
    const names = switches.map((input) => input.getAttribute("aria-label") ?? "");
    expect(
      names.every((name) => name.includes("Scout") && name.includes("claims ready Tasks")),
    ).toBe(true);
    expect(new Set(names).size).toBe(2);
    flush(() => fireEvent.click(switches[1]!));
    // Flipping a switch only changes the draft. No Grant is written.
    expect(command).not.toHaveBeenCalled();
    const form = document.querySelector<HTMLFormElement>(".board-settings__form");
    if (!form) throw new Error("no Board settings form");
    flush(() => fireEvent.submit(form));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith(
        "board_update",
        expect.objectContaining({ claimants: ["bot-1"] }),
      ),
    );
    expect(command.mock.calls.map(([name]) => name)).toEqual(["board_update"]);
  });

  it("names same-named Bot grants apart, including their remove controls", async () => {
    renderSheet(
      boardOf({
        members: [
          { member: { kind: "bot", id: "bot-1" }, role: "post" },
          { member: { kind: "bot", id: "bot-2" }, role: "post" },
        ],
      }),
      { initialTab: "share" },
    );

    const removals = [...document.querySelectorAll<HTMLButtonElement>(".board-settings__remove")];
    const names = removals.map(
      (button) =>
        button
          .closest(".board-settings__grant")
          ?.querySelector(".board-settings__who")
          ?.textContent?.trim() ?? "",
    );
    expect(names).toHaveLength(2);
    expect(names.every((name) => name.includes("Scout"))).toBe(true);
    expect(new Set(names).size).toBe(2);
    // A shared Space keeps the Bot's Post role Badge.
    const grants = [...document.querySelectorAll<HTMLElement>(".board-settings__grant")];
    expect(
      grants
        .filter((row) => !row.classList.contains("board-settings__grant--owner"))
        .every((row) => row.textContent?.includes(t("group.role.post"))),
    ).toBe(true);

    const labels = removals.map((button) => button.getAttribute("aria-label"));
    expect(labels.every((label) => label?.includes("Scout"))).toBe(true);
    expect(new Set(labels).size).toBe(2);
  });

  it("asks before revoking a Grant and keeps it when the confirmation is cancelled", async () => {
    const { command } = renderSheet(
      boardOf({
        members: [{ member: { kind: "bot", id: "bot-1" }, role: "post" }],
      }),
      { initialTab: "share" },
    );

    const trigger = document.querySelector<HTMLButtonElement>(".board-settings__remove");
    if (!trigger) throw new Error("no Grant remove trigger");
    expect(trigger.getAttribute("aria-label")).toContain("Scout");
    flush(() => fireEvent.click(trigger));

    await waitFor(() => expect(document.querySelector(".inline-confirm")).toBeTruthy());
    expect(command).not.toHaveBeenCalled();
    const buttons = [
      ...document.querySelectorAll<HTMLButtonElement>(".inline-confirm__actions button"),
    ];
    expect(buttons.map((button) => button.textContent?.trim())).toEqual(["Cancel", "Remove"]);

    // Cancel keeps the Grant and returns to the row's trigger.
    flush(() => fireEvent.click(buttons[0]!));
    await waitFor(() => expect(document.querySelector(".inline-confirm")).toBeNull());
    expect(command).not.toHaveBeenCalled();

    // Only the confirm control writes the revoke.
    flush(() =>
      fireEvent.click(document.querySelector<HTMLButtonElement>(".board-settings__remove")!),
    );
    await waitFor(() =>
      expect(document.querySelector(".inline-confirm .btn--danger")).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(document.querySelector<HTMLButtonElement>(".inline-confirm .btn--danger")!),
    );
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("board_grant_revoke", {
        board: "board1",
        principal: { kind: "bot", id: "bot-1" },
      }),
    );
  });

  it("saves a new description and clears it when the field is emptied", async () => {
    const { command } = renderSheet(boardOf({ description: "Old line" }));
    const field = document.querySelector<HTMLInputElement>('[name="settings_description"]');
    const form = document.querySelector<HTMLFormElement>(".board-settings__form");
    if (!field || !form) throw new Error("no Board description field");
    expect(field.value).toBe("Old line");

    flush(() => fireEvent.input(field, { target: { value: "New line" } }));
    fireEvent.submit(form);
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith(
        "board_update",
        expect.objectContaining({ description: "New line" }),
      ),
    );
    await waitFor(() => expect(field.disabled).toBe(false));

    flush(() => fireEvent.input(field, { target: { value: "" } }));
    fireEvent.submit(form);
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith(
        "board_update",
        expect.objectContaining({ clear_description: true }),
      ),
    );
  });

  it("warns gently when a Local Bot is chosen for a shared Board", () => {
    renderSheet(boardOf({ everyone: "read" }), { initialTab: "share" });
    expect(document.querySelector("[data-local-bot-note]")).toBeNull();

    const add = within(document.body).getByRole<HTMLSelectElement>("combobox", {
      name: t("boards.grants.addBot"),
    });
    flush(() => fireEvent.change(add, { target: { value: "bot-1" } }));
    expect(document.querySelector("[data-local-bot-note]")?.textContent).toBe(
      t("collaboration.localBotNote"),
    );
  });

  it("notes shared memory and a Personal Model when a Bot is chosen for a shared Board", () => {
    const saved: Bot = {
      ...botOf("bot-1", "Scout"),
      owner_memory_count: 3,
      uses_personal_model: true,
    };
    const onOpenBotMemory = vi.fn();
    const onOpenBotModel = vi.fn();
    renderSheet(boardOf({ everyone: "read" }), {
      initialTab: "share",
      bots: [saved],
      onOpenBotMemory,
      onOpenBotModel,
    });
    expect(document.querySelector("[data-shared-memory-note]")).toBeNull();
    const add = within(document.body).getByRole<HTMLSelectElement>("combobox", {
      name: t("boards.grants.addBot"),
    });
    flush(() => fireEvent.change(add, { target: { value: "bot-1" } }));
    const note = document.querySelector("[data-shared-memory-note]");
    expect(note?.textContent).toContain(t("bot.share.memoryNote", { count: 3 }));
    const personal = document.querySelector("[data-shared-personal-model-note]");
    expect(personal?.textContent).toContain(t("bot.share.personalModelNote"));

    const memoryAction = [...(note?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find(
      (button) => button.textContent?.trim() === t("bot.share.memoryAction"),
    );
    if (!memoryAction) throw new Error("no memory action");
    flush(() => fireEvent.click(memoryAction));
    expect(onOpenBotMemory).toHaveBeenCalledWith("bot-1");

    const switchModel = [...(personal?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find(
      (button) => button.textContent?.trim() === t("bot.share.switchModel"),
    );
    if (!switchModel) throw new Error("no switch model action");
    flush(() => fireEvent.click(switchModel));
    expect(onOpenBotModel).toHaveBeenCalledWith("bot-1");
  });

  it("keeps the Local Bot note off a solo private Board and off a Hosted Bot", () => {
    const solo = renderSheet(
      boardOf({
        members: [{ member: { kind: "bot", id: "bot-1" }, role: "post" }],
      }),
    );
    expect(document.querySelector("[data-local-bot-note]")).toBeNull();
    solo.view.unmount();

    const hostedBot = { ...botOf("bot-2", "Quill"), computer: "p5" };
    renderSheet(
      boardOf({
        everyone: "post",
        members: [{ member: { kind: "bot", id: "bot-2" }, role: "post" }],
      }),
      { bots: [hostedBot], computers: [localComputer, hostedComputer] },
    );
    expect(document.querySelector("[data-local-bot-note]")).toBeNull();
  });

  it("drops human grants in a personal Local Deployment while keeping Bots and claimants", () => {
    renderSheet(
      boardOf({
        everyone: "read",
        members: [
          { member: { kind: "user", id: "u3" }, role: "read" },
          { member: { kind: "bot", id: "bot-1" }, role: "post" },
        ],
      }),
      {
        users: [{ id: "u3", display_name: "Linus" } as User],
        soloLocal: true,
      },
    );

    // The owner, Everyone, and human member rows are gone, with the User picker.
    expect(document.querySelector(".board-settings__grant--owner")).toBeNull();
    expect(document.body.textContent).not.toContain("No individual members yet");
    expect(document.body.textContent).toContain(t("group.members.bots"));
    const grants = [...document.querySelectorAll<HTMLElement>(".board-settings__grant")];
    expect(grants).toHaveLength(1);
    expect(grants[0]?.textContent).toContain("Scout");
    // A personal Local Deployment drops the Bot's redundant Post role Badge.
    expect(grants[0]?.textContent).not.toContain(t("group.role.post"));
    expect(document.body.textContent).not.toContain("Everyone");
    expect(document.body.textContent).not.toContain("Linus");
    expect(
      within(document.body).queryByRole<HTMLSelectElement>("combobox", {
        name: t("boards.grants.addUser"),
      }),
    ).toBeNull();

    // The Board's own controls and its Bots stay.
    expect(document.querySelector('input[name="settings_name"]')).toBeTruthy();
    expect(document.querySelector("[data-local-bot-note]")).toBeNull();
    const choices = [...document.querySelectorAll<HTMLElement>(".board-settings__choice")];
    expect(choices).toHaveLength(1);
    expect(
      within(document.body).getByRole<HTMLSelectElement>("combobox", {
        name: t("boards.grants.addBot"),
      }),
    ).toBeTruthy();
  });

  it("keeps the solo Bots section free of the human-members empty copy", () => {
    renderSheet(boardOf(), { soloLocal: true });
    expect(document.body.textContent).toContain(t("group.members.bots"));
    expect(document.body.textContent).not.toContain(t("boards.grants.none"));
    expect(
      within(document.body).getByRole<HTMLSelectElement>("combobox", {
        name: t("boards.grants.addBot"),
      }),
    ).toBeTruthy();
  });

  it("keeps a legacy claimant grant visible when saving the Board fails and can revoke it", async () => {
    const { command } = renderSheet(boardOf({ claimants: ["bot-1"] }));
    command.mockImplementation(async (name: string) => {
      if (name === "board_update") throw new Error("save failed");
      return {};
    });
    const claimant = document.querySelector<HTMLInputElement>(".board-settings__choice input");
    if (!claimant) throw new Error("no claimant switch");
    const form = document.querySelector<HTMLFormElement>(".board-settings__form");
    if (!form) throw new Error("no Board settings form");
    flush(() => fireEvent.submit(form));
    await waitFor(() =>
      expect(document.body.textContent).toContain(t("boards.settings.partialTitle")),
    );
    expect(command.mock.calls.map(([name]) => name)).toEqual(["board_grant_set", "board_update"]);
    expect(claimant.disabled).toBe(true);

    const revoke = within(document.body).getByRole<HTMLButtonElement>("button", {
      name: t("boards.settings.revokeGranted"),
    });
    flush(() => fireEvent.click(revoke));
    await waitFor(() =>
      expect(document.querySelector(".board-settings__partial-confirm")).toBeTruthy(),
    );
    const confirm = document.querySelector<HTMLButtonElement>(
      ".board-settings__partial-confirm .btn--danger",
    );
    if (!confirm) throw new Error("no revoke confirmation");
    flush(() => fireEvent.click(confirm));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("board_grant_revoke", {
        board: "board1",
        principal: { kind: "bot", id: "bot-1" },
      }),
    );
    await waitFor(() =>
      expect(document.body.textContent).not.toContain(t("boards.settings.partialTitle")),
    );
  });

  it("retries only the Board update after a permission was already granted", async () => {
    const { command } = renderSheet(boardOf({ claimants: ["bot-1"] }));
    let failed = true;
    command.mockImplementation(async (name: string) => {
      if (name === "board_update" && failed) {
        failed = false;
        throw new Error("save failed");
      }
      return {};
    });
    const form = document.querySelector<HTMLFormElement>(".board-settings__form");
    if (!form) throw new Error("no Board settings form");
    flush(() => fireEvent.submit(form));
    await waitFor(() =>
      expect(document.body.textContent).toContain(t("boards.settings.partialTitle")),
    );
    const retry = within(document.body).getByRole<HTMLButtonElement>("button", {
      name: t("boards.settings.retrySave"),
    });
    flush(() => fireEvent.click(retry));
    await waitFor(() =>
      expect(document.body.textContent).not.toContain(t("boards.settings.partialTitle")),
    );
    expect(command.mock.calls.map(([name]) => name)).toEqual([
      "board_grant_set",
      "board_update",
      "board_update",
    ]);
  });

  it("asks before discarding an unsaved Board draft", () => {
    renderSheet(boardOf());
    const field = document.querySelector<HTMLInputElement>('[name="settings_name"]');
    if (!field) throw new Error("no Board name");
    flush(() => fireEvent.input(field, { target: { value: "Changed" } }));
    const close = document.querySelector<HTMLButtonElement>(".dialog__foot .btn");
    if (!close) throw new Error("no Close button");
    flush(() => fireEvent.click(close));
    expect(document.body.textContent).toContain(t("boards.settings.closeDirtyTitle"));
  });

  it("keeps a higher personal Grant without a source note and still reads through Everyone", async () => {
    const { command } = renderSheet(
      boardOf({
        everyone: "read",
        members: [{ member: { kind: "user", id: "u2" }, role: "post" }],
      }),
      { initialTab: "share", users: [grace] },
    );
    const row = [...document.querySelectorAll<HTMLElement>(".board-settings__grant")].find(
      (known) => known.textContent?.includes("Grace"),
    )!;
    for (const role of ["read", "post", "manage"] as const) {
      expect(row.textContent).not.toContain(
        t("grants.source.everyone", { personal: t(`group.role.${role}`) }),
      );
    }
    const trigger = within(row).getByRole<HTMLButtonElement>("button", {
      name: t("boards.grants.roleFor", { name: "Grace" }),
    });
    expect(trigger.textContent).toContain(t("group.role.post"));
    flush(() => fireEvent.click(trigger));
    const remove = await waitFor(() =>
      within(document.body).getByRole("menuitem", { name: t("grants.roleMenu.remove") }),
    );
    flush(() => fireEvent.click(remove));
    await waitFor(() =>
      expect(row.querySelector(".inline-confirm")?.textContent).toContain(
        t("grants.remove.stillEveryone", { name: "Grace", role: t("group.role.read") }),
      ),
    );
    flush(() =>
      fireEvent.click(row.querySelector<HTMLButtonElement>(".inline-confirm .btn--danger")!),
    );
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("board_grant_revoke", {
        board: "board1",
        principal: { kind: "user", id: "u2" },
      }),
    );
    expect(command.mock.calls).toHaveLength(1);
  });

  it("shows the held Everyone role again after cancelling a removal", async () => {
    renderSheet(boardOf({ everyone: "post" }), { initialTab: "share" });
    const everyone = within(document.body).getByRole<HTMLSelectElement>("combobox", {
      name: t("boards.grants.roleFor", { name: t("boards.grants.everyone") }),
    });
    flush(() => fireEvent.change(everyone, { target: { value: "none" } }));
    await waitFor(() => expect(document.querySelector(".inline-confirm")).toBeTruthy());
    expect(everyone.value).toBe("post");
    const cancel = [...document.querySelectorAll<HTMLButtonElement>(".inline-confirm button")].find(
      (button) => button.textContent?.trim() === t("common.cancel"),
    )!;
    flush(() => fireEvent.click(cancel));
    await waitFor(() => expect(document.querySelector(".inline-confirm")).toBeNull());
    expect(everyone.value).toBe("post");
  });

  it("returns focus to the third row's role trigger after cancelling or escaping its removal", async () => {
    const muse: User = { id: "u4", display_name: "Muse" } as User;
    renderSheet(
      boardOf({
        members: [
          { member: { kind: "user", id: "u2" }, role: "read" },
          { member: { kind: "user", id: "u3" }, role: "post" },
          { member: { kind: "user", id: "u4" }, role: "manage" },
        ],
      }),
      {
        initialTab: "share",
        users: [{ id: "u1", display_name: "Ada" } as User, grace, linus, muse],
      },
    );
    const row = [...document.querySelectorAll<HTMLElement>(".board-settings__grant")].find(
      (known) => known.textContent?.includes("Muse"),
    )!;
    const trigger = within(row).getByRole<HTMLButtonElement>("button", {
      name: t("boards.grants.roleFor", { name: "Muse" }),
    });
    const openRemoval = async () => {
      flush(() => fireEvent.click(trigger));
      const remove = await waitFor(() =>
        within(document.body).getByRole("menuitem", { name: t("grants.roleMenu.remove") }),
      );
      flush(() => fireEvent.click(remove));
      await waitFor(() => expect(row.querySelector(".inline-confirm")).toBeTruthy());
    };
    await openRemoval();
    const cancel = [...row.querySelectorAll<HTMLButtonElement>(".inline-confirm button")].find(
      (button) => button.textContent?.trim() === t("common.cancel"),
    )!;
    flush(() => fireEvent.click(cancel));
    await waitFor(() => expect(row.querySelector(".inline-confirm")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(trigger));
    expect(row.textContent).toContain(t("group.role.manage"));

    await openRemoval();
    const cancelButton = row.querySelector<HTMLButtonElement>(".inline-confirm button")!;
    await waitFor(() => expect(document.activeElement).toBe(cancelButton));
    expect(closeShortcutLayer()).toBe(true);
    await waitFor(() => expect(row.querySelector(".inline-confirm")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("shows no access for Everyone on an archived Board without an Everyone Grant", () => {
    renderSheet(boardOf({ archived: true }), { initialTab: "share" });
    const row = [...document.querySelectorAll<HTMLElement>(".board-settings__grant")].find(
      (known) => known.textContent?.includes(t("boards.grants.everyone")),
    );
    if (!row) throw new Error("no Everyone row");
    expect(row.textContent).toContain(t("boards.grants.noneRole"));
    expect(row.querySelector(".board-settings__remove")).toBeNull();
    expect(within(row).queryByRole("combobox")).toBeNull();
  });

  it("keeps the row and shows the refusal when a role write is rejected", async () => {
    const { command } = renderSheet(
      boardOf({ members: [{ member: { kind: "user", id: "u2" }, role: "read" }] }),
      { initialTab: "share", users: [grace] },
    );
    command.mockImplementation(async (name: string) => {
      if (name === "board_grant_set") {
        throw new ProtocolError("forbidden", "only a Board manager may change the Board");
      }
      return {};
    });
    const row = [...document.querySelectorAll<HTMLElement>(".board-settings__grant")].find(
      (known) => known.textContent?.includes("Grace"),
    )!;
    const trigger = within(row).getByRole<HTMLButtonElement>("button", {
      name: t("boards.grants.roleFor", { name: "Grace" }),
    });
    flush(() => fireEvent.click(trigger));
    const manage = await waitFor(() =>
      within(document.body).getByRole("menuitemradio", {
        name: new RegExp(`^${t("group.role.manage")}`),
      }),
    );
    flush(() => fireEvent.click(manage));
    await waitFor(() =>
      expect(document.querySelector(".board-settings [role=alert]")?.textContent).toContain(
        t("boards.error.forbidden"),
      ),
    );
    expect(row.isConnected).toBe(true);
    expect(row.textContent).toContain(t("group.role.read"));
    expect(trigger.isConnected).toBe(true);
    await waitFor(() => expect(trigger.disabled).toBe(false));
    expect(command).toHaveBeenCalledTimes(1);
  });

  it("keeps the keyboard where it moved on a refused role write and returns it to Everyone after success", async () => {
    const refused = deferred<unknown>();
    const everyoneWrite = deferred<unknown>();
    const { command, onRefresh, setBoard, view } = renderLiveSheet(
      boardOf({
        everyone: "read",
        members: [{ member: { kind: "user", id: "u2" }, role: "read" }],
      }),
      { users: [grace] },
    );
    onRefresh.mockImplementation(async () => {
      setBoard((known) => ({ ...known, everyone: "post" }));
    });
    command.mockImplementation(async (name: string) => {
      if (name === "board_grant_set") return refused.promise;
      return {};
    });
    const trigger = within(document.body).getByRole<HTMLButtonElement>("button", {
      name: t("boards.grants.roleFor", { name: "Grace" }),
    });
    trigger.focus();
    flush(() => fireEvent.click(trigger));
    const manage = await waitFor(() =>
      within(document.body).getByRole("menuitemradio", {
        name: new RegExp(`^${t("group.role.manage")}`),
      }),
    );
    flush(() => fireEvent.click(manage));
    await waitFor(() => expect(trigger.disabled).toBe(true));
    const settingsTab = within(document.body).getByRole<HTMLButtonElement>("tab", {
      name: t("boards.settings.tabSettings"),
    });
    settingsTab.focus();
    expect(document.activeElement).toBe(settingsTab);
    refused.reject(new ProtocolError("forbidden", "only a Board manager may change the Board"));
    await waitFor(() =>
      expect(document.querySelector(".board-settings [role=alert]")?.textContent).toContain(
        t("boards.error.forbidden"),
      ),
    );
    await waitFor(() => expect(trigger.disabled).toBe(false));
    await nextFrame();
    expect(document.activeElement).toBe(settingsTab);
    expect(trigger.textContent).toContain(t("group.role.read"));
    expect(onRefresh).not.toHaveBeenCalled();

    // A successful Everyone change returns the keyboard to its select even
    // when the reader moved on while the write was in flight.
    const everyone = within(document.body).getByRole<HTMLSelectElement>("combobox", {
      name: t("boards.grants.roleFor", { name: t("boards.grants.everyone") }),
    });
    command.mockImplementation(async (name: string) => {
      if (name === "board_grant_set") return everyoneWrite.promise;
      return {};
    });
    everyone.focus();
    flush(() => fireEvent.change(everyone, { target: { value: "post" } }));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("board_grant_set", {
        board: "board1",
        principal: { kind: "everyone" },
        role: "post",
      }),
    );
    await waitFor(() => expect(everyone.disabled).toBe(true));
    settingsTab.focus();
    expect(document.activeElement).toBe(settingsTab);
    everyoneWrite.resolve({});
    await waitFor(() => expect(onRefresh).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(document.activeElement).toBe(everyone));
    expect(everyone.value).toBe("post");
    expect(everyone.disabled).toBe(false);
    view.unmount();
  });
});
