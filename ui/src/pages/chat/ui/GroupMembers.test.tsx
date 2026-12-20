// The Group members sheet takes the keyboard when it opens, holds a stray
// focus, and gives the keyboard back to the control that opened it.
import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, Bot, Computer, Group, User } from "@/shared/api";
import { api, ProtocolError } from "@/shared/api";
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
    flush(() => fireEvent.click(revoke));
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
    expect(sharedSection?.textContent).toContain(t("group.role.post"));
    expect(sharedSection?.textContent).toContain(t("group.members.revoke"));
    expect(sharedSection?.textContent).not.toContain(t("common.remove"));
    shared.unmount();
  });
});
