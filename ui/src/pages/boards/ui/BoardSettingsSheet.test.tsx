// One Board's management sheet grants and revokes Bots by ID. Two Bots named
// alike must read apart wherever the sheet lets the User act on one.
import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, BoardView, Bot, Commands, Computer, User } from "@/shared/api";
import { api, ProtocolError } from "@/shared/api";
import { t } from "@/shared/i18n";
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
  } = {},
) {
  const command = vi.fn(async () => ({}));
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
      onRefresh={onRefresh}
      onClose={() => {}}
    />
  ));
  return { command, onRefresh, view };
}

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
    renderSheet(boardOf());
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
    renderSheet(boardOf(), { soloLocal: true });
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
    const memberSheet = renderSheet(boardOf({ owner: "u1" }), { account: memberManager });
    expect(document.body.textContent).not.toContain(t("settings.invite.copy"));
    memberSheet.view.unmount();
    document.body.replaceChildren();

    const nonManager: Account = {
      id: "u9",
      display_name: "Guest",
      is_admin: false,
      role: "member",
    };
    const outsiderSheet = renderSheet(boardOf(), { account: nonManager });
    expect(document.body.textContent).not.toContain(t("settings.invite.copy"));
    outsiderSheet.view.unmount();
    document.body.replaceChildren();

    // An archived Board still opens its management sheet for an Admin manager,
    // but the Host refuses an invitation landing on it.
    const archivedSheet = renderSheet(boardOf({ archived: true }));
    expect(document.body.textContent).not.toContain(t("settings.invite.copy"));
    archivedSheet.view.unmount();
  });

  it("reports a quiet server refusal when creating the invitation fails", async () => {
    const create = vi
      .spyOn(api, "createSpaceInvitation")
      .mockRejectedValue(
        new ProtocolError("forbidden", "only the Space Owner or an Admin invites a User"),
      );
    renderSheet(boardOf());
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
    vi.spyOn(api, "createSpaceInvitation").mockResolvedValue({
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
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText: vi.fn().mockRejectedValue(new Error("clipboard refused")) },
    });
    renderSheet(boardOf());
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
  });

  it("grants the Bot whose ID the User chose, not one sharing its name", async () => {
    const { command } = renderSheet(boardOf());

    const choices = [...document.querySelectorAll<HTMLLabelElement>(".board-settings__choice")];
    const labels = choices.map((choice) => choice.textContent?.trim() ?? "");
    expect(labels).toHaveLength(2);
    expect(labels.every((label) => label.includes("Scout"))).toBe(true);
    expect(new Set(labels).size).toBe(2);

    const add = within(document.body).getByRole<HTMLSelectElement>("combobox", {
      name: t("boards.grants.addBot"),
    });
    const options = [...add.options]
      .filter((option) => option.value !== "")
      .map((option) => option.value);
    expect(options).toEqual(["bot-1", "bot-2"]);

    const claimant = choices[1]?.querySelector<HTMLInputElement>("input");
    if (!claimant) throw new Error("no claimant checkbox");
    flush(() => fireEvent.click(claimant));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("board_grant_set", {
        board: "board1",
        principal: { kind: "bot", id: "bot-2" },
        role: "post",
      }),
    );

    await waitFor(() => expect(claimant.disabled).toBe(false));
    const form = document.querySelector("form");
    if (!form) throw new Error("no Board settings form");
    fireEvent.submit(form);
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith(
        "board_update",
        expect.objectContaining({ claimants: ["bot-2"] }),
      ),
    );
  });

  it("names same-named Bot grants apart, including their remove controls", async () => {
    renderSheet(
      boardOf({
        members: [
          { member: { kind: "bot", id: "bot-1" }, role: "post" },
          { member: { kind: "bot", id: "bot-2" }, role: "post" },
        ],
      }),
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
    renderSheet(boardOf({ everyone: "read" }));
    expect(document.querySelector("[data-local-bot-note]")).toBeNull();

    const add = within(document.body).getByRole<HTMLSelectElement>("combobox", {
      name: t("boards.grants.addBot"),
    });
    flush(() => fireEvent.change(add, { target: { value: "bot-1" } }));
    expect(document.querySelector("[data-local-bot-note]")?.textContent).toBe(
      t("collaboration.localBotNote"),
    );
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
    const choices = [...document.querySelectorAll<HTMLLabelElement>(".board-settings__choice")];
    expect(choices).toHaveLength(2);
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
});
