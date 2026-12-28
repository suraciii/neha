// The Group members sheet takes the keyboard when it opens, holds a stray
// focus, and gives the keyboard back to the control that opened it.

import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, Bot, Computer, Group, GroupPrincipal, GroupRole, User } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { api } from "@/shared/http";
import { t } from "@/shared/i18n";
import { closeShortcutLayer } from "@/shared/lib/interaction";
import { botUsageOf } from "@/test/fakeSpace";
import GroupMembers from "./GroupMembers";

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };

const group: Group = {
  id: "g1",
  owner: "u1",
  name: "Design",
  created: "2026-01-01T00:00:00.000Z",
  members: [{ member: { kind: "user", id: "u1" }, role: "manage" }],
  status: "idle",
  active_runs: [],
} as Group;

const users: User[] = [{ id: "u1", display_name: "Ada" } as User];
const bots: Bot[] = [];

const localComputer: Computer = {
  id: "p1",
  owner: "u1",
  kind: "local",
  online: true,
  working_dir: "/work",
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

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  vi.restoreAllMocks();
  Reflect.deleteProperty(navigator, "clipboard");
});

function renderMembers(viewer: Account = account, soloLocal = false) {
  return render(() => (
    <GroupMembers
      account={viewer}
      group={group}
      users={users}
      bots={bots}
      computers={[]}
      soloLocal={soloLocal}
      onChange={async () => null}
      onChangeGrant={async () => null}
      onChangeSubscription={async () => null}
      onOpenThreads={() => undefined}
      onClose={() => {}}
    />
  ));
}

const grace: User = { id: "u2", display_name: "Grace" } as User;
const linus: User = { id: "u3", display_name: "Linus" } as User;

function renderLiveMembers(
  initial: Group,
  options: {
    viewer?: Account;
    users?: User[];
    bots?: Bot[];
    soloLocal?: boolean;
    onChange?: (member: Group["members"][number]["member"], add: boolean) => Promise<string | null>;
    onChangeGrant?: (principal: GroupPrincipal, role: GroupRole | null) => Promise<string | null>;
    onChangeSubscription?: (
      bot: string,
      subscription: "mentions" | "new_threads",
    ) => Promise<string | null>;
  } = {},
) {
  const [group, setGroup] = createSignal(initial);
  const onChange = vi.fn(
    async (_member: Group["members"][number]["member"], _add: boolean) => null as string | null,
  );
  if (options.onChange) onChange.mockImplementation(options.onChange);
  const onChangeGrant = vi.fn(
    async (_principal: GroupPrincipal, _role: GroupRole | null) => null as string | null,
  );
  if (options.onChangeGrant) onChangeGrant.mockImplementation(options.onChangeGrant);
  const onChangeSubscription = vi.fn(
    async (_bot: string, _subscription: "mentions" | "new_threads") => null as string | null,
  );
  if (options.onChangeSubscription) {
    onChangeSubscription.mockImplementation(options.onChangeSubscription);
  }
  const view = render(() => (
    <GroupMembers
      account={options.viewer ?? account}
      group={group()}
      users={options.users ?? users}
      bots={options.bots ?? bots}
      computers={[]}
      soloLocal={options.soloLocal}
      onChange={onChange}
      onChangeGrant={onChangeGrant}
      onChangeSubscription={onChangeSubscription}
      onOpenThreads={() => undefined}
      onClose={() => {}}
    />
  ));
  return { group, setGroup, onChange, onChangeGrant, onChangeSubscription, view };
}

function deferred<T>() {
  let resolve: (value: T) => void = () => {};
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

// Lets the sheet's one deferred focus return run before a focus assertion.
function nextFrame(): Promise<void> {
  return new Promise((resolve) => {
    if (typeof requestAnimationFrame === "function") requestAnimationFrame(() => resolve());
    else setTimeout(resolve, 0);
  });
}

describe("GroupMembers", () => {
  it("creates a one-use group invitation, copies its link, and hides it without manage", async () => {
    const url = "https://neha.test/space-invite#group-secret";
    const create = vi.spyOn(api, "createSpaceInvitation").mockResolvedValue({
      url,
      invitation: {
        id: "inv2",
        created_at: 1,
        expires_at: 2,
        status: "pending",
        label: "Design",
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
    const view = renderMembers();
    const copy = await waitFor(() =>
      within(document.body).getByRole<HTMLButtonElement>("button", {
        name: t("settings.invite.copy"),
      }),
    );
    flush(() => fireEvent.click(copy));
    await waitFor(() =>
      expect(create).toHaveBeenCalledWith("Design", expect.any(String), 1, undefined, {
        kind: "group",
        id: "g1",
      }),
    );
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(url));
    await waitFor(() => expect(document.body.textContent).toContain(t("settings.people.copied")));
    expect(document.querySelector(".group-members__invite [role='status']")?.textContent).toBe(
      t("settings.people.copied"),
    );
    expect(document.body.textContent).not.toContain("group-secret");
    view.unmount();
    document.body.replaceChildren();

    // A one-person Local Deployment hides the entry.
    const solo = renderMembers(account, true);
    expect(document.body.textContent).not.toContain(t("settings.invite.copy"));
    solo.unmount();
    document.body.replaceChildren();

    // A Member who cannot manage the Group never sees the entry.
    const outsider: Account = { id: "u9", display_name: "Guest", is_admin: false, role: "member" };
    const readOnly = renderMembers(outsider);
    expect(document.body.textContent).not.toContain(t("settings.invite.copy"));
    readOnly.unmount();
    document.body.replaceChildren();

    // A Member who manages the Group still lacks the Space Owner/Admin
    // authority the Host invitation write needs.
    const memberManager: Account = {
      id: "u1",
      display_name: "Ada",
      is_admin: false,
      role: "member",
    };
    const memberView = renderMembers(memberManager);
    expect(document.body.textContent).not.toContain(t("settings.invite.copy"));
    memberView.unmount();
  });

  it("reports creation and clipboard refusals without leaking the link", async () => {
    const create = vi
      .spyOn(api, "createSpaceInvitation")
      .mockRejectedValueOnce(
        new ProtocolError("forbidden", "only the Space Owner or an Admin invites a User"),
      );
    const view = renderMembers();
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

    const url = "https://neha.test/space-invite#group-secret";
    create.mockResolvedValueOnce({
      url,
      invitation: {
        id: "inv2",
        created_at: 1,
        expires_at: 2,
        status: "pending",
        label: "Design",
        max_uses: 1,
        use_count: 0,
        kind: "link",
      },
    });
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText: vi.fn().mockRejectedValue(new Error("clipboard refused")) },
    });
    flush(() => fireEvent.click(copy));
    await waitFor(() =>
      expect(document.body.textContent).toContain(t("settings.invite.copyFailed")),
    );
    expect(document.body.textContent).not.toContain("group-secret");
    expect(document.body.textContent).not.toContain(url);
    await waitFor(() => expect(copy.disabled).toBe(false));
    view.unmount();
  });

  it("focuses inside the sheet, holds a stray focus, and restores the opener", async () => {
    const opener = document.createElement("button");
    opener.textContent = "Members";
    document.body.append(opener);
    opener.focus();
    const onClose = vi.fn();
    const view = render(() => (
      <GroupMembers
        account={account}
        group={group}
        users={users}
        bots={bots}
        computers={[]}
        onChange={async () => null}
        onChangeGrant={async () => null}
        onChangeSubscription={async () => null}
        onOpenThreads={() => undefined}
        onClose={onClose}
      />
    ));
    const sheet = document.querySelector<HTMLElement>(".group-sheet");
    if (!sheet) throw new Error("no members sheet");
    await waitFor(() => expect(sheet.contains(document.activeElement)).toBe(true));

    const outside = document.createElement("button");
    document.body.append(outside);
    outside.focus();
    await waitFor(() => expect(sheet.contains(document.activeElement)).toBe(true));

    fireEvent.keyDown(document, { key: "Escape" });
    flush();
    closeShortcutLayer();
    expect(onClose).toHaveBeenCalled();
    view.unmount();
    expect(document.activeElement).toBe(opener);
  });

  it("tells same-named Bots apart in the roster and the add picker", async () => {
    const twins = [botOf("bot-1", "Scout"), botOf("bot-2", "Scout")];
    const withBots: Group = {
      ...group,
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "bot", id: "bot-1" }, role: "post" },
      ],
    } as Group;
    const onChange = vi.fn(async () => null);
    const view = render(() => (
      <GroupMembers
        account={account}
        group={withBots}
        users={users}
        bots={twins}
        computers={[]}
        onChange={onChange}
        onChangeGrant={async () => null}
        onChangeSubscription={async () => null}
        onOpenThreads={() => undefined}
        onClose={() => {}}
      />
    ));

    const members = document.getElementById("group-members-bots")?.closest("section");
    const memberName = members?.querySelector(".group-members__name")?.textContent?.trim();
    expect(memberName).toContain("Scout");
    expect(memberName).not.toBe("Scout");

    const add = document.querySelector<HTMLSelectElement>(
      `select[aria-label="${t("group.members.chooseBot")}"]`,
    );
    if (!add) throw new Error("no Bot add picker");
    const labels = [...add.options]
      .filter((option) => option.value !== "")
      .map((option) => option.textContent?.trim() ?? "");
    expect(labels).toHaveLength(1);
    expect(labels[0]).toContain("Scout");
    expect(labels[0]).not.toBe(memberName);

    const addButton = [...document.querySelectorAll<HTMLButtonElement>("button")].find(
      (button) => button.textContent?.trim() === t("common.add"),
    );
    if (!addButton) throw new Error("no Add button");
    flush(() => fireEvent.change(add, { target: { value: "bot-2" } }));
    flush(() => fireEvent.click(addButton));
    await waitFor(() => expect(onChange).toHaveBeenCalledWith({ kind: "bot", id: "bot-2" }, true));
    view.unmount();
  });

  it("names unlisted Bot members apart and puts each action on its own Bot", async () => {
    const unlisted: Group = {
      ...group,
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "bot", id: "bot-a1" }, role: "post" },
        { member: { kind: "bot", id: "bot-b2" }, role: "post" },
      ],
    } as Group;
    const onChangeGrant = vi.fn(async () => null);
    render(() => (
      <GroupMembers
        account={account}
        group={unlisted}
        users={users}
        bots={[]}
        computers={[]}
        onChange={async () => null}
        onChangeGrant={onChangeGrant}
        onChangeSubscription={async () => null}
        onOpenThreads={() => undefined}
        onClose={() => {}}
      />
    ));

    const section = document.getElementById("group-members-bots")?.closest("section");
    if (!section) throw new Error("no Bot members section");
    const names = [...section.querySelectorAll(".group-members__name")].map(
      (element) => element.textContent?.trim() ?? "",
    );
    // Shared "Member" labels would leave the rows and their actions ambiguous;
    // the numbered labels stay readable and carry no identifier fragment.
    expect(names).toEqual([t("bot.unlisted", { number: 1 }), t("bot.unlisted", { number: 2 })]);
    const [first, second] = names;
    if (first === undefined || second === undefined) throw new Error("expected two Bot names");

    const subscriptions = [...section.querySelectorAll<HTMLSelectElement>("select")].map((select) =>
      select.getAttribute("aria-label"),
    );
    expect(subscriptions).toEqual([
      t("group.members.subscriptionFor", { name: first }),
      t("group.members.subscriptionFor", { name: second }),
    ]);

    const revoke = section.querySelector<HTMLButtonElement>(
      `button[aria-label="${t("group.members.revokeBot", { name: second })}"]`,
    );
    if (!revoke) throw new Error("no Revoke control for the second unlisted Bot");
    const row = revoke.closest(".group-members__row");
    flush(() => fireEvent.click(revoke));
    const confirm = await waitFor(() => {
      const button = row?.querySelector<HTMLButtonElement>(".inline-confirm .btn--danger");
      if (!button) throw new Error("no revoke confirmation");
      return button;
    });
    flush(() => fireEvent.click(confirm));
    await waitFor(() =>
      expect(onChangeGrant).toHaveBeenCalledWith({ kind: "bot", id: "bot-b2" }, null),
    );
  });

  it("warns gently when a Local Bot is about to join a shared Group", () => {
    const shared: Group = {
      ...group,
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "user", id: "u2" }, role: "read" },
      ],
    } as Group;
    const localBot = botOf("bot-1", "Scout");
    const view = render(() => (
      <GroupMembers
        account={account}
        group={shared}
        users={[...users, { id: "u2", display_name: "Grace" } as User]}
        bots={[localBot]}
        computers={[localComputer]}
        onChange={async () => null}
        onChangeGrant={async () => null}
        onChangeSubscription={async () => null}
        onOpenThreads={() => undefined}
        onClose={() => {}}
      />
    ));

    // Before the Bot is chosen, no note appears.
    expect(document.querySelector("[data-local-bot-note]")).toBeNull();
    const add = document.querySelector<HTMLSelectElement>(
      `select[aria-label="${t("group.members.chooseBot")}"]`,
    );
    if (!add) throw new Error("no Bot add picker");
    flush(() => fireEvent.change(add, { target: { value: "bot-1" } }));
    expect(document.querySelector("[data-local-bot-note]")?.textContent).toBe(
      t("collaboration.localBotNote"),
    );
    view.unmount();
  });

  it("warns about shared memory and a Personal Model only once the Group is shared", () => {
    const saved: Bot = {
      ...botOf("bot-1", "Scout"),
      owner_memory_count: 2,
      uses_personal_model: true,
    };
    const onOpenBotMemory = vi.fn();
    const onOpenBotModel = vi.fn();
    const view = render(() => (
      <GroupMembers
        account={account}
        group={group}
        users={[...users, { id: "u2", display_name: "Grace" } as User]}
        bots={[saved]}
        computers={[]}
        onChange={async () => null}
        onChangeGrant={async () => null}
        onChangeSubscription={async () => null}
        onOpenThreads={() => undefined}
        onOpenBotMemory={onOpenBotMemory}
        onOpenBotModel={onOpenBotModel}
        onClose={() => {}}
      />
    ));

    const botPicker = {
      select: document.querySelector<HTMLSelectElement>(
        `select[aria-label="${t("group.members.chooseBot")}"]`,
      ),
    };
    if (!botPicker.select) throw new Error("no Bot add picker");
    flush(() => fireEvent.change(botPicker.select!, { target: { value: "bot-1" } }));
    // Adding a Bot to the owner's solo Group shares nothing yet.
    expect(document.querySelector("[data-shared-memory-note]")).toBeNull();
    expect(document.querySelector("[data-shared-personal-model-note]")).toBeNull();

    const userPicker = document.querySelector<HTMLSelectElement>(
      `select[aria-label="${t("group.members.chooseUser")}"]`,
    );
    if (!userPicker) throw new Error("no User add picker");
    flush(() => fireEvent.change(userPicker, { target: { value: "u2" } }));

    const note = document.querySelector("[data-shared-memory-note]");
    expect(note?.textContent).toContain(t("bot.share.memoryNote", { count: 2 }));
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
    view.unmount();
  });

  it("keeps the Local Bot note off a private solo Group and off a Hosted Bot", () => {
    const solo: Group = {
      ...group,
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "bot", id: "bot-1" }, role: "post" },
      ],
    } as Group;
    const soloView = render(() => (
      <GroupMembers
        account={account}
        group={solo}
        users={users}
        bots={[botOf("bot-1", "Scout")]}
        computers={[localComputer]}
        onChange={async () => null}
        onChangeGrant={async () => null}
        onChangeSubscription={async () => null}
        onOpenThreads={() => undefined}
        onClose={() => {}}
      />
    ));
    expect(document.querySelector("[data-local-bot-note]")).toBeNull();
    soloView.unmount();

    const shared: Group = {
      ...group,
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "user", id: "u2" }, role: "read" },
        { member: { kind: "bot", id: "bot-2" }, role: "post" },
      ],
    } as Group;
    const hostedView = render(() => (
      <GroupMembers
        account={account}
        group={shared}
        users={[...users, { id: "u2", display_name: "Grace" } as User]}
        bots={[{ ...botOf("bot-2", "Scout"), computer: "p5" }]}
        computers={[localComputer, hostedComputer]}
        onChange={async () => null}
        onChangeGrant={async () => null}
        onChangeSubscription={async () => null}
        onOpenThreads={() => undefined}
        onClose={() => {}}
      />
    ));
    expect(document.querySelector("[data-local-bot-note]")).toBeNull();
    hostedView.unmount();
  });

  it("drops the human membership controls in a personal Local Deployment and keeps Bots", async () => {
    const shared: Group = {
      ...group,
      everyone: "read",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "user", id: "u3" }, role: "read" },
        { member: { kind: "bot", id: "bot-1" }, role: "post" },
      ],
    } as Group;
    const people: User[] = [
      { id: "u1", display_name: "Ada" } as User,
      { id: "u3", display_name: "Linus" } as User,
    ];
    const bots = [botOf("bot-1", "Scout"), botOf("bot-2", "Scout")];
    const onChange = vi.fn(async () => null);

    const solo = render(() => (
      <GroupMembers
        account={account}
        soloLocal
        group={shared}
        users={people}
        bots={bots}
        computers={[]}
        onChange={onChange}
        onChangeGrant={async () => null}
        onChangeSubscription={async () => null}
        onOpenThreads={() => undefined}
        onClose={() => {}}
      />
    ));
    expect(document.getElementById("group-members-users")).toBeNull();
    expect(document.getElementById("group-members-everyone")).toBeNull();
    expect(
      [...document.querySelectorAll<HTMLButtonElement>("button")].some(
        (known) => known.textContent?.trim() === t("group.members.makePublic"),
      ),
    ).toBe(false);
    expect(document.querySelector("[data-local-bot-note]")).toBeNull();

    // The Threads link and the Bots section, with their add picker, remain.
    expect(
      [...document.querySelectorAll<HTMLButtonElement>("button")].some(
        (known) => known.textContent?.trim() === t("group.threads.label"),
      ),
    ).toBe(true);
    const members = document.getElementById("group-members-bots")?.closest("section");
    expect(members?.textContent).toContain("Scout");
    const add = members?.querySelector<HTMLSelectElement>(
      `select[aria-label="${t("group.members.chooseBot")}"]`,
    );
    if (!add) throw new Error("no Bot add picker");
    flush(() => fireEvent.change(add, { target: { value: "bot-2" } }));
    const addButton = [...(members?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find(
      (known) => known.textContent?.trim() === t("common.add"),
    );
    if (!addButton) throw new Error("no Add button");
    flush(() => fireEvent.click(addButton));
    await waitFor(() => expect(onChange).toHaveBeenCalledWith({ kind: "bot", id: "bot-2" }, true));
    solo.unmount();

    // A Hosted or multi-member Space keeps its human controls.
    const full = render(() => (
      <GroupMembers
        account={account}
        group={shared}
        users={people}
        bots={bots}
        computers={[]}
        onChange={async () => null}
        onChangeGrant={async () => null}
        onChangeSubscription={async () => null}
        onOpenThreads={() => undefined}
        onClose={() => {}}
      />
    ));
    expect(document.getElementById("group-members-users")).toBeTruthy();
    expect(document.getElementById("group-members-everyone")).toBeTruthy();
    full.unmount();
  });

  it("hides the owner note and Post badge and says Remove in a personal Local Deployment", () => {
    const withBot: Group = {
      ...group,
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        {
          member: { kind: "bot", id: "bot-1" },
          role: "post",
          added_by: "u1",
        } as Group["members"][number],
      ],
    } as Group;
    const bots = [botOf("bot-1", "Scout")];
    const renderMembers = (soloLocal?: boolean) =>
      render(() => (
        <GroupMembers
          account={account}
          soloLocal={soloLocal}
          group={withBot}
          users={users}
          bots={bots}
          computers={[localComputer]}
          onChange={async () => null}
          onChangeGrant={async () => null}
          onChangeSubscription={async () => null}
          onOpenThreads={() => undefined}
          onClose={() => {}}
        />
      ));

    const solo = renderMembers(true);
    const soloSection = document.getElementById("group-members-bots")?.closest("section");
    expect(soloSection?.textContent).not.toContain(t("group.members.addedBy", { name: "Ada" }));
    expect(soloSection?.textContent).not.toContain(t("group.role.post"));
    // The owner is the Bot's manager, yet the personal edition offers Remove.
    expect(soloSection?.textContent).toContain(t("common.remove"));
    expect(soloSection?.textContent).not.toContain(t("group.members.revoke"));
    solo.unmount();

    const shared = renderMembers();
    const sharedSection = document.getElementById("group-members-bots")?.closest("section");
    expect(sharedSection?.textContent).toContain(t("group.members.addedBy", { name: "Ada" }));
    expect(sharedSection?.textContent).toContain(
      t("group.members.addedBy", { name: t("grants.you", { name: "Ada" }) }),
    );
    expect(sharedSection?.textContent).toContain(t("group.role.post"));
    expect(sharedSection?.textContent).toContain(t("group.members.revoke"));
    expect(sharedSection?.textContent).not.toContain(t("common.remove"));
    shared.unmount();
  });

  it("shows the Group name, Owner, and Threads once and explains the invite", () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Design",
      created: "2026-01-01T00:00:00.000Z",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "user", id: "u2" }, role: "read" },
      ],
      status: "idle",
      active_runs: [],
    } as Group;
    renderLiveMembers(group, { users: [users[0]!, grace] });
    expect(
      within(document.body).getByRole("heading", { name: t("group.members.heading") }),
    ).toBeTruthy();
    const text = document.querySelector(".group-sheet")?.textContent ?? "";
    expect(text.split("Design")).toHaveLength(2);
    expect(text.split("Ada").length - 1).toBe(1);
    expect(
      within(document.body).getByRole("button", { name: t("group.threads.label") }),
    ).toBeTruthy();
    expect(text).toContain(t("group.members.inviteNote"));
    expect(
      within(document.body).getByRole("button", { name: t("settings.invite.copy") }),
    ).toBeTruthy();
  });

  it("shows the effective role while the menu marks the personal grant", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Design",
      created: "2026-01-01T00:00:00.000Z",
      everyone: "post",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "user", id: "u2" }, role: "read" },
      ],
      status: "idle",
      active_runs: [],
    } as Group;
    const { onChangeGrant } = renderLiveMembers(group, { users: [users[0]!, grace] });
    const row = [...document.querySelectorAll<HTMLElement>(".group-members__row")].find((known) =>
      known.textContent?.includes("Grace"),
    );
    if (!row) throw new Error("no Grace row");
    expect(row.textContent).toContain(
      t("grants.source.everyone", {
        personal: t("group.role.read"),
        everyone: t("group.role.post"),
      }),
    );
    const trigger = within(row).getByRole<HTMLButtonElement>("button", {
      name: t("group.members.roleFor", { name: "Grace" }),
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
    expect(read.querySelector("svg use")?.getAttribute("href")).toBe("/sprite.svg#i-check");
    const post = within(menu!).getByRole("menuitemradio", {
      name: new RegExp(`^${t("group.role.post")}`),
    });
    const manage = within(menu!).getByRole("menuitemradio", {
      name: new RegExp(`^${t("group.role.manage")}`),
    });
    const radios = within(menu!).getAllByRole("menuitemradio");
    expect(radios).toHaveLength(3);
    expect(radios.filter((radio) => radio.getAttribute("aria-checked") === "true")).toHaveLength(1);
    expect(read.getAttribute("aria-checked")).toBe("true");
    expect(post.getAttribute("aria-checked")).toBe("false");
    expect(manage.getAttribute("aria-checked")).toBe("false");
    expect(within(menu!).getByRole("menuitem", { name: t("grants.roleMenu.remove") })).toBeTruthy();
    flush(() => fireEvent.click(manage));
    await waitFor(() =>
      expect(onChangeGrant).toHaveBeenCalledWith({ kind: "user", id: "u2" }, "manage"),
    );
    await waitFor(() => expect(trigger.disabled).toBe(false));

    // Removing the personal Grant while Everyone grants Post keeps access.
    flush(() => fireEvent.click(trigger));
    const remove = await waitFor(() =>
      within(document.body).getByRole("menuitem", { name: t("grants.roleMenu.remove") }),
    );
    flush(() => fireEvent.click(remove));
    await waitFor(() =>
      expect(row.querySelector(".inline-confirm")?.textContent).toContain(
        t("grants.remove.stillEveryone", { name: "Grace", role: t("group.role.post") }),
      ),
    );
  });

  it("marks every role option unchecked without a personal Grant and keeps removal a menuitem", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Design",
      created: "2026-01-01T00:00:00.000Z",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "user", id: "u2" } },
      ],
      status: "idle",
      active_runs: [],
    } as Group;
    renderLiveMembers(group, { users: [users[0]!, grace] });
    const row = [...document.querySelectorAll<HTMLElement>(".group-members__row")].find((known) =>
      known.textContent?.includes("Grace"),
    );
    if (!row) throw new Error("no Grace row");
    flush(() =>
      fireEvent.click(
        within(row).getByRole("button", {
          name: t("group.members.roleFor", { name: "Grace" }),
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

  it("warns when removing the last source and limits Owner and self removal", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Design",
      created: "2026-01-01T00:00:00.000Z",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "user", id: "u2" }, role: "post" },
        { member: { kind: "user", id: "u3" }, role: "manage" },
      ],
      status: "idle",
      active_runs: [],
    } as Group;
    const viewer: Account = { id: "u3", display_name: "Linus", is_admin: true, role: "member" };
    const { onChangeGrant } = renderLiveMembers(group, {
      viewer,
      users: [users[0]!, grace, linus],
    });
    // The Owner is named once in the summary, not listed as an individual Grant.
    expect(
      [...document.querySelectorAll<HTMLElement>(".group-members__row")].filter((known) =>
        known.textContent?.includes("Ada"),
      ),
    ).toHaveLength(1);
    const roleNames = [...document.querySelectorAll<HTMLButtonElement>("button")]
      .map((button) => button.getAttribute("aria-label"))
      .filter(
        (label): label is string =>
          label?.startsWith(t("group.members.roleFor", { name: "" }).trim()) ?? false,
      );
    expect(roleNames).not.toContain(t("group.members.roleFor", { name: "Ada" }));

    const graceRow = [...document.querySelectorAll<HTMLElement>(".group-members__row")].find(
      (known) => known.textContent?.includes("Grace"),
    )!;
    flush(() =>
      fireEvent.click(
        within(graceRow).getByRole("button", {
          name: t("group.members.roleFor", { name: "Grace" }),
        }),
      ),
    );
    const remove = await waitFor(() =>
      within(document.body).getByRole("menuitem", { name: t("grants.roleMenu.remove") }),
    );
    flush(() => fireEvent.click(remove));
    await waitFor(() =>
      expect(graceRow.querySelector(".inline-confirm")?.textContent).toContain(
        t("grants.remove.loses", { name: "Grace", container: t("grants.container.group") }),
      ),
    );
    flush(() =>
      fireEvent.click(graceRow.querySelector<HTMLButtonElement>(".inline-confirm .btn--danger")!),
    );
    await waitFor(() =>
      expect(onChangeGrant).toHaveBeenCalledWith({ kind: "user", id: "u2" }, null),
    );

    // The current manager may remove themselves only while Everyone still
    // keeps them in the Group.
    const linusRow = () =>
      [...document.querySelectorAll<HTMLElement>(".group-members__row")].find((known) =>
        known.textContent?.includes("Linus"),
      )!;
    const linusTrigger = within(linusRow()).getByRole<HTMLButtonElement>("button", {
      name: t("group.members.roleFor", { name: t("grants.you", { name: "Linus" }) }),
    });
    await waitFor(() => expect(linusTrigger.disabled).toBe(false));
    flush(() => fireEvent.click(linusTrigger));
    expect(
      await waitFor(() =>
        within(document.body).getByRole("menuitem", { name: t("grants.roleMenu.remove") }),
      ),
    ).toBeTruthy();
    fireEvent.click(document.body);
    cleanup();
    document.body.replaceChildren();

    const publicGroup: Group = { ...group, everyone: "read" } as Group;
    renderLiveMembers(publicGroup, {
      viewer,
      users: [users[0]!, grace, linus],
    });
    const selfTrigger = [...document.querySelectorAll<HTMLButtonElement>("button")].find(
      (button) =>
        button.getAttribute("aria-label") ===
        t("group.members.roleFor", { name: t("grants.you", { name: "Linus" }) }),
    );
    if (!selfTrigger) throw new Error("no self role trigger");
    flush(() => fireEvent.click(selfTrigger));
    await waitFor(() => expect(document.querySelector("[role='menu']")).toBeTruthy());
    expect(
      within(document.querySelector<HTMLElement>("[role='menu']")!).queryByRole("menuitem", {
        name: t("grants.roleMenu.remove"),
      }),
    ).toBeNull();
  });

  it("marks the manager's own row and controls with (you) while other rows stay plain", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Design",
      created: "2026-01-01T00:00:00.000Z",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "user", id: "u2" }, role: "read" },
        { member: { kind: "user", id: "u3" }, role: "manage" },
      ],
      status: "idle",
      active_runs: [],
    } as Group;
    const viewer: Account = { id: "u3", display_name: "Linus", is_admin: true, role: "member" };
    renderLiveMembers(group, { viewer, users: [users[0]!, grace, linus] });
    const selfName = t("grants.you", { name: "Linus" });
    const selfRow = [...document.querySelectorAll<HTMLElement>(".group-members__row")].find(
      (known) => known.textContent?.includes("Linus"),
    );
    if (!selfRow) throw new Error("no self row");
    expect(selfRow.textContent).toContain(selfName);
    const selfTrigger = within(selfRow).getByRole<HTMLButtonElement>("button", {
      name: t("group.members.roleFor", { name: selfName }),
    });
    expect(
      selfRow.querySelector(
        `button[aria-label="${t("group.members.revokeUser", { name: selfName })}"]`,
      ),
    ).toBeTruthy();
    const graceRow = [...document.querySelectorAll<HTMLElement>(".group-members__row")].find(
      (known) => known.textContent?.includes("Grace"),
    );
    if (!graceRow) throw new Error("no Grace row");
    expect(
      within(graceRow).getByRole("button", {
        name: t("group.members.roleFor", { name: "Grace" }),
      }),
    ).toBeTruthy();

    flush(() => fireEvent.click(selfTrigger));
    const menu = await waitFor(() => document.querySelector<HTMLElement>("[role='menu']"));
    expect(menu?.textContent).toContain(selfName);
    const remove = within(menu!).getByRole("menuitem", { name: t("grants.roleMenu.remove") });
    flush(() => fireEvent.click(remove));
    await waitFor(() =>
      expect(selfRow.querySelector(".inline-confirm")?.textContent).toContain(
        t("grants.remove.loses", { name: selfName, container: t("grants.container.group") }),
      ),
    );
  });

  it("previews the target and Post before adding, then lets a new human change role", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Design",
      created: "2026-01-01T00:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" }, role: "manage" }],
      status: "idle",
      active_runs: [],
    } as Group;
    const scout = botOf("bot-1", "Scout");
    const { onChange, onChangeGrant } = renderLiveMembers(group, {
      users: [users[0]!, grace, linus],
      bots: [scout],
      onChange: async (member, add) => {
        if (member.kind === "user" && add) {
          // The parent records the new member with the server's default Post.
          const next = document.querySelector<HTMLElement>(".group-sheet");
          expect(next).toBeTruthy();
        }
        return null;
      },
    });
    expect(
      [...document.querySelectorAll<HTMLButtonElement>("button")].some(
        (button) =>
          button.getAttribute("aria-label") === t("group.members.roleFor", { name: "Grace" }),
      ),
    ).toBe(false);
    const userSelect = within(document.body).getByRole<HTMLSelectElement>("combobox", {
      name: t("group.members.chooseUser"),
    });
    flush(() => fireEvent.change(userSelect, { target: { value: "u2" } }));
    expect(document.body.textContent).toContain(
      t("grants.add.userPreview", { name: "Grace", container: t("grants.container.group") }),
    );
    expect(onChange).not.toHaveBeenCalled();
    const addUser = [...document.querySelectorAll<HTMLButtonElement>("button")].find(
      (button) => button.textContent?.trim() === t("common.add"),
    );
    if (!addUser) throw new Error("no Add User button");
    flush(() => fireEvent.click(addUser));
    await waitFor(() => expect(onChange).toHaveBeenCalledWith({ kind: "user", id: "u2" }, true));

    const botSelect = within(document.body).getByRole<HTMLSelectElement>("combobox", {
      name: t("group.members.chooseBot"),
    });
    await waitFor(() => expect(botSelect.disabled).toBe(false));
    flush(() => fireEvent.change(botSelect, { target: { value: "bot-1" } }));
    expect(document.body.textContent).toContain(
      t("grants.add.botPreview", { name: "Scout", container: t("grants.container.group") }),
    );
    const botSection = document.getElementById("group-members-bots")?.closest("section");
    const addBot = [...(botSection?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find(
      (button) => button.textContent?.trim() === t("common.add"),
    )!;
    flush(() => fireEvent.click(addBot));
    await waitFor(() => expect(onChange).toHaveBeenCalledWith({ kind: "bot", id: "bot-1" }, true));
  });

  it("keeps a newly added human role editable only after the add lands", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Design",
      created: "2026-01-01T00:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" }, role: "manage" }],
      status: "idle",
      active_runs: [],
    } as Group;
    const { setGroup, onChangeGrant } = renderLiveMembers(group, {
      users: [users[0]!, grace],
      onChange: async (member, add) => {
        if (add) {
          setGroup((known) => ({
            ...known,
            members: [...known.members, { member, role: "post" }],
          }));
        }
        return null;
      },
    });
    const userSelect = within(document.body).getByRole<HTMLSelectElement>("combobox", {
      name: t("group.members.chooseUser"),
    });
    flush(() => fireEvent.change(userSelect, { target: { value: "u2" } }));
    const add = [...document.querySelectorAll<HTMLButtonElement>("button")].find(
      (button) => button.textContent?.trim() === t("common.add"),
    )!;
    flush(() => fireEvent.click(add));
    const trigger = await waitFor(() =>
      within(document.body).getByRole<HTMLButtonElement>("button", {
        name: t("group.members.roleFor", { name: "Grace" }),
      }),
    );
    await waitFor(() => expect(trigger.disabled).toBe(false));
    flush(() => fireEvent.click(trigger));
    const manage = await waitFor(() =>
      within(document.body).getByRole("menuitemradio", {
        name: new RegExp(`^${t("group.role.manage")}`),
      }),
    );
    flush(() => fireEvent.click(manage));
    await waitFor(() =>
      expect(onChangeGrant).toHaveBeenCalledWith({ kind: "user", id: "u2" }, "manage"),
    );
  });

  it("fixes Bots on Post and lets ordinary members remove only their own or added Bots", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Design",
      created: "2026-01-01T00:00:00.000Z",
      everyone: "post",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "user", id: "u4" }, role: "read" },
        { member: { kind: "bot", id: "b-own" }, role: "manage", added_by: "u1" },
        { member: { kind: "bot", id: "b-added" }, role: "read", added_by: "u4" },
        { member: { kind: "bot", id: "b-other" }, role: "post", added_by: "u1" },
      ],
      status: "idle",
      active_runs: [],
    } as Group;
    const viewer: Account = { id: "u4", display_name: "Guest", is_admin: true, role: "member" };
    const bots = [
      { ...botOf("b-own", "Mine"), owner: "u4" },
      { ...botOf("b-added", "Second"), owner: "u1" },
      { ...botOf("b-other", "Other"), owner: "u1" },
    ];
    const { onChange } = renderLiveMembers(group, {
      viewer,
      users: [users[0]!, { id: "u4", display_name: "Guest" } as User],
      bots,
    });
    const row = (name: string) =>
      [...document.querySelectorAll<HTMLElement>(".group-members__row")].find((known) =>
        known.textContent?.includes(name),
      )!;
    expect(row("Mine").textContent).toContain(t("group.role.post"));
    expect(row("Mine").textContent).not.toContain(t("group.role.manage"));
    expect(row("Other").textContent).toContain(t("group.role.post"));
    expect(row("Mine").querySelector("select")).toBeNull();
    expect(
      [...document.querySelectorAll<HTMLButtonElement>("button")].some((button) =>
        button.getAttribute("aria-label")?.startsWith("Role for"),
      ),
    ).toBe(false);
    // An ordinary member sees the Everyone role read-only.
    expect(row("Everyone").querySelector("select")).toBeNull();
    expect(row("Everyone").textContent).toContain(t("group.role.post"));

    const mine = row("Mine").querySelector<HTMLButtonElement>(
      `button[aria-label="${t("group.members.removeBot", { name: "Mine" })}"]`,
    );
    const added = row("Second").querySelector<HTMLButtonElement>(
      `button[aria-label="${t("group.members.removeBot", { name: "Second" })}"]`,
    );
    const other = row("Other").querySelector<HTMLButtonElement>(
      `button[aria-label="${t("group.members.removeBot", { name: "Other" })}"]`,
    );
    expect(mine).toBeTruthy();
    expect(added).toBeTruthy();
    expect(other).toBeNull();

    flush(() => fireEvent.click(mine!));
    await waitFor(() =>
      expect(row("Mine").querySelector(".inline-confirm")?.textContent).toContain(
        t("group.members.removeBotHint", { name: "Mine" }),
      ),
    );
    flush(() =>
      fireEvent.click(
        row("Mine").querySelector<HTMLButtonElement>(".inline-confirm .btn--danger")!,
      ),
    );
    await waitFor(() => expect(onChange).toHaveBeenCalledWith({ kind: "bot", id: "b-own" }, false));
  });

  it("asks before revoking a Bot and writes once for a repeated confirm", async () => {
    const pending = deferred<null>();
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Design",
      created: "2026-01-01T00:00:00.000Z",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "bot", id: "bot-1" }, role: "post", added_by: "u1" },
      ],
      status: "idle",
      active_runs: [],
    } as Group;
    const { onChangeGrant } = renderLiveMembers(group, {
      users: [users[0]!],
      bots: [botOf("bot-1", "Scout")],
      onChangeGrant: async () => pending.promise,
    });
    const trigger = within(document.body).getByRole<HTMLButtonElement>("button", {
      name: t("group.members.revokeBot", { name: "Scout" }),
    });
    flush(() => fireEvent.click(trigger));
    await waitFor(() =>
      expect(document.querySelector(".inline-confirm")?.textContent).toContain(
        t("group.members.revokeBotHint", { name: "Scout" }),
      ),
    );
    expect(onChangeGrant).not.toHaveBeenCalled();
    const confirm = document.querySelector<HTMLButtonElement>(".inline-confirm .btn--danger")!;
    flush(() => fireEvent.click(confirm));
    expect(onChangeGrant).toHaveBeenCalledTimes(1);
    flush(() => fireEvent.click(confirm));
    expect(onChangeGrant).toHaveBeenCalledTimes(1);
    pending.resolve(null);
    await waitFor(() =>
      expect(onChangeGrant).toHaveBeenCalledWith({ kind: "bot", id: "bot-1" }, null),
    );
  });

  it("asks before removing Everyone and keeps individual grants", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Design",
      created: "2026-01-01T00:00:00.000Z",
      everyone: "post",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "user", id: "u2" }, role: "read" },
      ],
      status: "idle",
      active_runs: [],
    } as Group;
    const { onChangeGrant } = renderLiveMembers(group, { users: [users[0]!, grace] });
    flush(() =>
      fireEvent.click(
        within(document.body).getByRole("button", { name: t("group.members.revokeEveryone") }),
      ),
    );
    await waitFor(() =>
      expect(document.querySelector(".inline-confirm")?.textContent).toContain(
        t("grants.removeEveryone.hint", { container: t("grants.container.group") }),
      ),
    );
    expect(onChangeGrant).not.toHaveBeenCalled();
    flush(() =>
      fireEvent.click(document.querySelector<HTMLButtonElement>(".inline-confirm .btn--danger")!),
    );
    await waitFor(() => expect(onChangeGrant).toHaveBeenCalledWith({ kind: "everyone" }, null));
    expect(onChangeGrant).toHaveBeenCalledTimes(1);
  });

  it("opens Everyone as Read first and confirms removing a member row restores focus", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Design",
      created: "2026-01-01T00:00:00.000Z",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "user", id: "u2" }, role: "read" },
        { member: { kind: "user", id: "u3" }, role: "post" },
      ],
      status: "idle",
      active_runs: [],
    } as Group;
    const { setGroup, onChangeGrant } = renderLiveMembers(group, {
      users: [users[0]!, grace, linus],
      onChangeGrant: async (_principal, role) => {
        if (role === null) {
          setGroup((known) => ({
            ...known,
            members: known.members.filter(
              (member) => !(member.member.kind === "user" && member.member.id === "u2"),
            ),
          }));
        }
        return null;
      },
    });
    flush(() =>
      fireEvent.click(
        within(document.body).getByRole("button", { name: t("group.members.makePublic") }),
      ),
    );
    await waitFor(() => expect(onChangeGrant).toHaveBeenCalledWith({ kind: "everyone" }, "read"));
    const graceTrigger = await waitFor(() =>
      within(document.body).getByRole<HTMLButtonElement>("button", {
        name: t("group.members.roleFor", { name: "Grace" }),
      }),
    );
    await waitFor(() => expect(graceTrigger.disabled).toBe(false));
    const graceRow = [...document.querySelectorAll<HTMLElement>(".group-members__row")].find(
      (known) => known.textContent?.includes("Grace"),
    )!;
    flush(() => fireEvent.click(graceTrigger));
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
          name: t("group.members.roleFor", { name: "Grace" }),
        }),
      ).toBeNull(),
    );
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("aria-label")).toBe(
        t("group.members.roleFor", { name: "Linus" }),
      ),
    );
  });

  it("keeps a late Add answer from clearing a newer target and writes once", async () => {
    const pending = deferred<null>();
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Design",
      created: "2026-01-01T00:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" }, role: "manage" }],
      status: "idle",
      active_runs: [],
    } as Group;
    const { onChange } = renderLiveMembers(group, {
      users: [users[0]!, grace, linus],
      onChange: async () => pending.promise,
    });
    const select = within(document.body).getByRole<HTMLSelectElement>("combobox", {
      name: t("group.members.chooseUser"),
    });
    flush(() => fireEvent.change(select, { target: { value: "u2" } }));
    const add = [...document.querySelectorAll<HTMLButtonElement>("button")].find(
      (button) => button.textContent?.trim() === t("common.add"),
    )!;
    flush(() => fireEvent.click(add));
    expect(onChange).toHaveBeenCalledTimes(1);
    flush(() => fireEvent.click(add));
    expect(onChange).toHaveBeenCalledTimes(1);
    flush(() => fireEvent.change(select, { target: { value: "u3" } }));
    pending.resolve(null);
    await waitFor(() => expect(select.disabled).toBe(false));
    expect(select.value).toBe("u3");
    expect(document.body.textContent).toContain(
      t("grants.add.userPreview", { name: "Linus", container: t("grants.container.group") }),
    );
  });

  it("returns focus to the third row's role trigger after cancelling its removal", async () => {
    const muse: User = { id: "u4", display_name: "Muse" } as User;
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Design",
      created: "2026-01-01T00:00:00.000Z",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "user", id: "u2" }, role: "read" },
        { member: { kind: "user", id: "u3" }, role: "post" },
        { member: { kind: "user", id: "u4" }, role: "manage" },
      ],
      status: "idle",
      active_runs: [],
    } as Group;
    renderLiveMembers(group, { users: [users[0]!, grace, linus, muse] });
    const row = [...document.querySelectorAll<HTMLElement>(".group-members__row")].find((known) =>
      known.textContent?.includes("Muse"),
    )!;
    const trigger = within(row).getByRole<HTMLButtonElement>("button", {
      name: t("group.members.roleFor", { name: "Muse" }),
    });
    flush(() => fireEvent.click(trigger));
    const remove = await waitFor(() =>
      within(document.body).getByRole("menuitem", { name: t("grants.roleMenu.remove") }),
    );
    flush(() => fireEvent.click(remove));
    await waitFor(() => expect(row.querySelector(".inline-confirm")).toBeTruthy());
    const cancel = [...row.querySelectorAll<HTMLButtonElement>(".inline-confirm button")].find(
      (button) => button.textContent?.trim() === t("common.cancel"),
    )!;
    flush(() => fireEvent.click(cancel));
    await waitFor(() => expect(row.querySelector(".inline-confirm")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(trigger));
    expect(row.textContent).toContain(t("group.role.manage"));
  });

  it("keeps the row and shows a refused role change", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Design",
      created: "2026-01-01T00:00:00.000Z",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "user", id: "u2" }, role: "read" },
      ],
      status: "idle",
      active_runs: [],
    } as Group;
    const { onChangeGrant } = renderLiveMembers(group, {
      users: [users[0]!, grace],
      onChangeGrant: async () => "Only a Group manager sets a role.",
    });
    const row = [...document.querySelectorAll<HTMLElement>(".group-members__row")].find((known) =>
      known.textContent?.includes("Grace"),
    )!;
    const trigger = within(row).getByRole<HTMLButtonElement>("button", {
      name: t("group.members.roleFor", { name: "Grace" }),
    });
    flush(() => fireEvent.click(trigger));
    const manage = await waitFor(() =>
      within(document.body).getByRole("menuitemradio", {
        name: new RegExp(`^${t("group.role.manage")}`),
      }),
    );
    flush(() => fireEvent.click(manage));
    await waitFor(() =>
      expect(document.querySelector(".group-sheet [role=alert]")?.textContent).toBe(
        "Only a Group manager sets a role.",
      ),
    );
    expect(row.isConnected).toBe(true);
    expect(row.textContent).toContain(t("group.role.read"));
    expect(trigger.isConnected).toBe(true);
    await waitFor(() => expect(trigger.disabled).toBe(false));
    expect(onChangeGrant).toHaveBeenCalledTimes(1);
  });

  it("returns focus to the refreshed role trigger after a successful role change", async () => {
    const initial: Group = {
      id: "g1",
      owner: "u1",
      name: "Design",
      created: "2026-01-01T00:00:00.000Z",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "user", id: "u2" }, role: "read" },
      ],
      status: "idle",
      active_runs: [],
    } as Group;
    const { setGroup, onChangeGrant, view } = renderLiveMembers(initial, {
      users: [users[0]!, grace],
      onChangeGrant: async (principal, role) => {
        if (principal.kind === "user" && principal.id === "u2" && role === "manage") {
          setGroup((known) => ({
            ...known,
            members: known.members.map((member) =>
              member.member.kind === "user" && member.member.id === "u2"
                ? { ...member, role: "manage" }
                : member,
            ),
          }));
        }
        return null;
      },
    });
    const before = within(document.body).getByRole<HTMLButtonElement>("button", {
      name: t("group.members.roleFor", { name: "Grace" }),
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
      expect(onChangeGrant).toHaveBeenCalledWith({ kind: "user", id: "u2" }, "manage"),
    );
    let after: HTMLButtonElement | undefined;
    await waitFor(() => {
      after = within(document.body).getByRole<HTMLButtonElement>("button", {
        name: t("group.members.roleFor", { name: "Grace" }),
      });
      expect(after).not.toBe(before);
      expect(after.textContent).toContain(t("group.role.manage"));
    });
    await waitFor(() => expect(document.activeElement).toBe(after));
    expect(before.isConnected).toBe(false);
    view.unmount();
  });

  it("returns focus to the refreshed Bot subscription select after a successful change", async () => {
    const scout = botOf("bot-1", "Scout");
    const initial: Group = {
      id: "g1",
      owner: "u1",
      name: "Design",
      created: "2026-01-01T00:00:00.000Z",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        {
          member: { kind: "bot", id: "bot-1" },
          role: "post",
          added_by: "u1",
          subscription: "mentions",
        },
      ],
      status: "idle",
      active_runs: [],
    } as Group;
    const { setGroup, onChangeSubscription, view } = renderLiveMembers(initial, {
      users: [users[0]!],
      bots: [scout],
      onChangeSubscription: async (bot, subscription) => {
        if (bot === "bot-1" && subscription === "new_threads") {
          setGroup((known) => ({
            ...known,
            members: known.members.map((member) =>
              member.member.kind === "bot" && member.member.id === "bot-1"
                ? { ...member, subscription: "new_threads" }
                : member,
            ),
          }));
        }
        return null;
      },
    });
    const before = within(document.body).getByRole<HTMLSelectElement>("combobox", {
      name: t("group.members.subscriptionFor", { name: "Scout" }),
    });
    expect(before.value).toBe("mentions");
    before.focus();
    flush(() => fireEvent.change(before, { target: { value: "new_threads" } }));
    await waitFor(() => expect(onChangeSubscription).toHaveBeenCalledWith("bot-1", "new_threads"));
    let after: HTMLSelectElement | undefined;
    await waitFor(() => {
      after = within(document.body).getByRole<HTMLSelectElement>("combobox", {
        name: t("group.members.subscriptionFor", { name: "Scout" }),
      });
      expect(after).not.toBe(before);
      expect(after.value).toBe("new_threads");
    });
    await waitFor(() => expect(document.activeElement).toBe(after));
    expect(before.isConnected).toBe(false);
    view.unmount();
  });

  it("returns focus to the remaining Bot subscription select after revoking a Bot", async () => {
    const scout = botOf("bot-1", "Scout");
    const helper = botOf("bot-2", "Helper");
    const initial: Group = {
      id: "g1",
      owner: "u1",
      name: "Design",
      created: "2026-01-01T00:00:00.000Z",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        {
          member: { kind: "bot", id: "bot-1" },
          role: "post",
          added_by: "u1",
          subscription: "mentions",
        },
        {
          member: { kind: "bot", id: "bot-2" },
          role: "post",
          added_by: "u1",
          subscription: "mentions",
        },
      ],
      status: "idle",
      active_runs: [],
    } as Group;
    const { setGroup, onChangeGrant } = renderLiveMembers(initial, {
      users: [users[0]!],
      bots: [scout, helper],
      onChangeGrant: async (principal, role) => {
        if (principal.kind === "bot" && principal.id === "bot-1" && role === null) {
          setGroup((known) => ({
            ...known,
            members: known.members.filter(
              (member) => !(member.member.kind === "bot" && member.member.id === "bot-1"),
            ),
          }));
        }
        return null;
      },
    });
    const scoutRow = [...document.querySelectorAll<HTMLElement>(".group-members__row")].find(
      (known) => known.textContent?.includes("Scout"),
    );
    if (!scoutRow) throw new Error("no Scout row");
    const revoke = within(scoutRow).getByRole<HTMLButtonElement>("button", {
      name: t("group.members.revokeBot", { name: "Scout" }),
    });
    flush(() => fireEvent.click(revoke));
    const confirm = await waitFor(() => {
      const button = scoutRow.querySelector<HTMLButtonElement>(".inline-confirm .btn--danger");
      if (!button) throw new Error("no Bot revocation confirmation");
      return button;
    });
    flush(() => fireEvent.click(confirm));
    await waitFor(() =>
      expect(onChangeGrant).toHaveBeenCalledWith({ kind: "bot", id: "bot-1" }, null),
    );
    const remaining = within(document.body).getByRole<HTMLSelectElement>("combobox", {
      name: t("group.members.subscriptionFor", { name: "Helper" }),
    });
    await waitFor(() => expect(document.activeElement).toBe(remaining));
  });

  it("does not pull focus back when a subscription or role change is refused", async () => {
    const subscription = deferred<string | null>();
    const role = deferred<string | null>();
    const scout = botOf("bot-1", "Scout");
    const initial: Group = {
      id: "g1",
      owner: "u1",
      name: "Design",
      created: "2026-01-01T00:00:00.000Z",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "user", id: "u2" }, role: "read" },
        {
          member: { kind: "bot", id: "bot-1" },
          role: "post",
          added_by: "u1",
          subscription: "mentions",
        },
      ],
      status: "idle",
      active_runs: [],
    } as Group;
    const { onChangeGrant, onChangeSubscription, view } = renderLiveMembers(initial, {
      users: [users[0]!, grace],
      bots: [scout],
      onChangeGrant: async () => role.promise,
      onChangeSubscription: async () => subscription.promise,
    });
    const threads = within(document.body).getByRole<HTMLButtonElement>("button", {
      name: t("group.threads.label"),
    });

    // A refused Bot subscription keeps the reader's moved keyboard.
    const select = within(document.body).getByRole<HTMLSelectElement>("combobox", {
      name: t("group.members.subscriptionFor", { name: "Scout" }),
    });
    select.focus();
    flush(() => fireEvent.change(select, { target: { value: "new_threads" } }));
    await waitFor(() => expect(onChangeSubscription).toHaveBeenCalledWith("bot-1", "new_threads"));
    await waitFor(() => expect(select.disabled).toBe(true));
    threads.focus();
    expect(document.activeElement).toBe(threads);
    subscription.resolve("Only a Group manager sets a subscription.");
    await waitFor(() =>
      expect(document.querySelector(".group-sheet [role=alert]")?.textContent).toBe(
        "Only a Group manager sets a subscription.",
      ),
    );
    await waitFor(() => expect(select.disabled).toBe(false));
    await nextFrame();
    expect(document.activeElement).toBe(threads);
    expect(select.value).toBe("mentions");

    // A refused role change from the menu likewise leaves the keyboard there.
    const trigger = within(document.body).getByRole<HTMLButtonElement>("button", {
      name: t("group.members.roleFor", { name: "Grace" }),
    });
    trigger.focus();
    flush(() => fireEvent.click(trigger));
    const manage = await waitFor(() =>
      within(document.body).getByRole("menuitemradio", {
        name: new RegExp(`^${t("group.role.manage")}`),
      }),
    );
    flush(() => fireEvent.click(manage));
    await waitFor(() =>
      expect(onChangeGrant).toHaveBeenCalledWith({ kind: "user", id: "u2" }, "manage"),
    );
    await waitFor(() => expect(trigger.disabled).toBe(true));
    threads.focus();
    expect(document.activeElement).toBe(threads);
    role.resolve("Only a Group manager sets a role.");
    await waitFor(() =>
      expect(document.querySelector(".group-sheet [role=alert]")?.textContent).toBe(
        "Only a Group manager sets a role.",
      ),
    );
    await waitFor(() => expect(trigger.disabled).toBe(false));
    await nextFrame();
    expect(document.activeElement).toBe(threads);
    expect(trigger.textContent).toContain(t("group.role.read"));
    view.unmount();
  });
});
