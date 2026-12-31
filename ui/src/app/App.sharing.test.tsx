// Sharing a Bot and the Settings split it rides with: the roster lists a Bot
// another User shares, the owner edits who may use it, and the User it is shared
// with reads the same panel without the owner's controls.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import { type Chat, type Group, type Message, ProtocolError } from "@/shared/api";
import { space } from "@/test/fakeSpace";
import {
  anyPanelText,
  button,
  element,
  mobile,
  openBotPanel,
  openBotTab,
  openChat,
  openSettingsSurface,
  panelText,
  record,
  renderApp,
  rosterRow,
  settingsSection,
  useView,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

type View = ReturnType<typeof renderApp>;

// The client signed in as a Member, with a Bot another User shares with them.
function memberSpace() {
  space.account.role = "member";
  space.account.is_admin = false;
  space.users = [
    { id: "u1", display_name: "Ada", role: "member", authenticator: false },
    { id: "u2", display_name: "Grace", role: "owner", authenticator: false },
    { id: "u3", display_name: "Linus", role: "member", authenticator: false },
  ];
  space.sharedBot.access = { kind: "named", users: ["u1"] };
  space.sharedBot.picture = { engine: "grokbot", shape: "cloud", gaze: "up", colour: "cyan" };
  space.extraBots = [space.sharedBot];
}

// The caller's own Chat with the shared Bot, as `chat_list` would answer it.
function sharedChat(): Chat {
  return {
    id: "h4",
    owner: "u1",
    bot: "b4",
    bot_name: "Aria",
    bot_picture: space.sharedBot.picture ?? null,
    bot_usable: true,
  } as Chat;
}

// Keeps the built-in Primary Bot beside Scout so Scout stays an ordinary Bot
// whose owner edits sharing and access.
function ordinaryBot(): void {
  space.extraBots = [space.otherBot];
  space.primaryBot = space.otherBot.id;
}

// Presses a button by what it says.
function press(view: View, text: string) {
  flush(() => fireEvent.click(button(view, text)));
}

function click(view: View, selector: string): void {
  flush(() => fireEvent.click(element(view, selector)));
}

async function openShare(view: View) {
  click(view, "[data-bot-share]");
  await waitFor(() => expect(element(view, "[data-bot-share-sheet]")).toBeTruthy());
}

function member(view: View, id: string): HTMLButtonElement {
  return element(view, `[data-bot-share-avatar="${id}"]`);
}

function saveAccessButton(view: View): HTMLButtonElement {
  return element<HTMLButtonElement>(view, "[data-bot-share-save]");
}

describe("a shared Bot", () => {
  useView();

  it("lists it with its owner's name and opens the caller's Chat on first open", async () => {
    memberSpace();
    const view = await openChat();

    // The row names the owner, and the Bot the caller owns names no owner.
    const row = rosterRow(view, "Aria");
    expect(row.querySelector(".roster__badge")?.textContent).toBe("Grace");
    // A screen reader hears whose Bot it is, not a bare name.
    expect(row.querySelector(".roster__badge")?.getAttribute("aria-label")).toBe("Shared by Grace");
    expect(
      rosterRow(view, "Scout").querySelector(".roster__badge:not([data-primary-bot])"),
    ).toBeNull();
    // The row offers to start the caller's own Chat, not to open the owner's.
    expect(row.querySelector(".roster__preview")?.textContent).toBe("Start a Chat");

    flush(() => fireEvent.click(rosterRow(view, "Aria")));
    // The Space creates the caller's Chat, and that Chat is what opens.
    await waitFor(() => expect(space.chatOpens).toEqual(["b4"]));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Aria"));
    expect(space.asked).toContain("chat_open");
    // The roster holds the Chat now, so the row no longer offers to start it.
    await waitFor(() =>
      expect(rosterRow(view, "Aria").querySelector(".roster__preview")?.textContent).toBe(
        "Start a Chat with Aria",
      ),
    );
    // The Bot's own `chat` is the owner's; the page never opens it by that id.
    expect(space.chats.some((known) => known.id === space.sharedBot.chat)).toBe(false);
  });

  it("keeps a revoked Chat readable without a menu or composer, then restores it", async () => {
    memberSpace();
    const group: Group = {
      id: "g1",
      owner: "u2",
      name: "Launch",
      created: "2026-01-01T00:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }, { member: { kind: "user", id: "u2" } }],
      status: "idle",
      active_runs: [],
    };
    space.groups = [group];
    const earlier: Message = {
      id: "m4",
      chat: "h4",
      author: { kind: "bot", id: "b4" },
      acting: "u1",
      text: "Earlier reply",
      file: null,
      at: "2026-01-01T00:00:00.000Z",
      seq: "4",
      run: null,
    };
    space.otherMessages = [earlier];
    const view = await openChat();
    await waitFor(() => expect(rosterRow(view, "Aria")).toBeTruthy());
    // The member is reading the shared Bot's Chat when the owner revokes it.
    flush(() => fireEvent.click(rosterRow(view, "Aria")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Aria"));

    // The record says so, and the roster reads the Bots the caller may use.
    space.sharedBot.access = { kind: "owner_only" };
    record("neha.bot.access.changed", { bot: space.sharedBot.id, access: { kind: "owner_only" } });
    await waitFor(() =>
      expect(rosterRow(view, "Aria").querySelector(".roster__state")?.textContent).toBe(
        "No longer available",
      ),
    );
    const retained = rosterRow(view, "Aria");
    expect(retained.querySelector(".roster__state")?.textContent).toBe("No longer available");
    expect(retained.parentElement?.querySelector(".roster__row-more")).toBeNull();
    expect(retained.getAttribute("aria-keyshortcuts")).toBeNull();
    expect(retained.querySelector(".bav")?.classList.contains("bav-c--cyan")).toBe(true);
    expect(
      Array.from(view.container.querySelectorAll(".roster__name")).map((name) => name.textContent),
    ).toEqual(["Scout", "Aria", "Launch"]);
    flush(() => fireEvent.contextMenu(retained));
    expect(view.container.querySelector(".roster__row-menu-panel")).toBeNull();

    flush(() => fireEvent.click(retained));
    await waitFor(() =>
      expect(element(view, ".chat__unavailable").textContent).toBe(
        "This Bot is no longer available to you.",
      ),
    );
    expect(element(view, ".chat__titles h1").textContent).toBe("Aria");
    expect(view.container.querySelector(".chat__name")).toBeNull();
    expect(view.container.querySelector("form.composer")).toBeNull();
    expect(view.container.querySelector(".chat__screen")).toBeNull();
    expect(view.container.querySelector(".chat__stop")).toBeNull();
    await waitFor(() =>
      expect(view.container.querySelector(".chat-row")?.textContent).toContain("Earlier reply"),
    );

    space.sharedBot.name = "Nova";
    space.sharedBot.picture = { engine: "grokbot", shape: "hex", gaze: "left", colour: "red" };
    record("neha.bot.renamed", { bot: space.sharedBot.id, name: "Nova" });
    record("neha.bot.updated", {
      bot: space.sharedBot.id,
      picture: space.sharedBot.picture,
    });
    await waitFor(() =>
      expect(element(view, '[data-chat-row="h-b4-u1"] .roster__name').textContent).toBe("Nova"),
    );
    expect(element(view, '[data-chat-row="h-b4-u1"] .bav').classList.contains("bav-c--red")).toBe(
      true,
    );
    await waitFor(() =>
      expect(
        element(view, '[data-chat-row="h-b4-u1"] svg[data-grokbot-shape]').getAttribute(
          "data-grokbot-shape",
        ),
      ).toBe("hex"),
    );
    expect(element(view, ".chat__titles h1").textContent).toBe("Nova");
    expect(element(view, ".chat__identity .bav").classList.contains("bav-c--red")).toBe(true);

    space.sharedBot.access = { kind: "named", users: ["u1"] };
    record("neha.bot.access.changed", {
      bot: space.sharedBot.id,
      access: { kind: "named", users: ["u1"] },
    });
    await waitFor(() =>
      expect(
        rosterRow(view, "Nova").parentElement?.querySelector(".roster__row-more"),
      ).not.toBeNull(),
    );
    await waitFor(() => expect(view.container.querySelector(".chat__unavailable")).toBeNull());
    await waitFor(() => expect(view.container.querySelector("form.composer")).not.toBeNull());
    expect(rosterRow(view, "Nova").textContent).not.toContain("No longer available");
    expect(space.chats.find((known) => known.id === "h-b4-u1")?.bot).toBe("b4");
  });

  it("keeps the badge on a phone row", async () => {
    memberSpace();
    mobile();
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__row")).toBeTruthy());
    await waitFor(() => expect(rosterRow(view, "Aria")).toBeTruthy());
    expect(rosterRow(view, "Aria").querySelector(".roster__badge")?.textContent).toBe("Grace");
  });
});

describe("who may use a Bot", () => {
  useView();

  it("refreshes an open sharing editor when a named Member leaves", async () => {
    ordinaryBot();
    space.bot.access = { kind: "named", users: ["u2", "u3"] };
    const view = await openChat();
    await openBotPanel(view);
    await openShare(view);
    await waitFor(() => expect(member(view, "u3").getAttribute("aria-pressed")).toBe("true"));
    expect(saveAccessButton(view).disabled).toBe(true);

    space.users = space.users.filter((known) => known.id !== "u3");
    record("neha.user.removed", { user: "u3" });

    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-bot-share-avatar="u3"]')).toBeNull(),
    );
    expect(member(view, "u2").getAttribute("aria-pressed")).toBe("true");
    // The server may still list the departed id. Refreshing is not a new grant.
    expect(space.bot.access).toEqual({ kind: "named", users: ["u2", "u3"] });
    expect(saveAccessButton(view).disabled).toBe(true);
    click(view, "[data-bot-share-find]");
    await waitFor(() => expect(element(view, 'input[name="share_user_u2"]')).toBeTruthy());
    expect(view.baseElement.querySelector('input[name="share_user_u3"]')).toBeNull();
    expect(space.sharings).toEqual([]);
  });

  it("states the same machine risk for an SSH Home Computer", async () => {
    ordinaryBot();
    const previous = {
      kind: space.computer.kind,
      ssh: space.computer.ssh,
      ssh_status: space.computer.ssh_status,
    };
    space.computer.kind = "ssh";
    space.computer.ssh = {
      host: "build.example.com",
      port: 2222,
      username: "deploy",
      host_key_fingerprint: "SHA256:abc",
      auth_kind: "private_key",
      read_only: false,
    };
    space.computer.ssh_status = "ready";
    try {
      const view = await openChat();
      await openBotPanel(view);
      await openShare(view);
      await waitFor(() => expect(member(view, "u2")).toBeTruthy());
      flush(() => fireEvent.click(member(view, "u2")));
      const risk = element(view, "[data-sharing-risk-note]");
      expect(risk.textContent).toContain(
        "Members can approve Bot actions on Ada's computer themselves.",
      );
    } finally {
      space.computer.kind = previous.kind;
      space.computer.ssh = previous.ssh;
      space.computer.ssh_status = previous.ssh_status;
    }
  });

  it("shares only with the people picked, even when every current Member is selected", async () => {
    ordinaryBot();
    const view = await openChat();
    await openBotPanel(view);
    await openShare(view);
    await waitFor(() => expect(member(view, "u2")).toBeTruthy());
    expect(view.baseElement.querySelector("[data-sharing-risk-note]")).toBeNull();
    flush(() => fireEvent.click(member(view, "u2")));
    expect(element(view, "[data-sharing-risk-note]").textContent).toContain(
      "Members can approve Bot actions",
    );
    click(view, "[data-bot-share-find]");
    const search = element<HTMLInputElement>(view, 'input[name="share_member_search"]');
    flush(() => fireEvent.input(search, { target: { value: "Linus" } }));
    click(view, 'input[name="share_user_u3"]');
    click(view, "[data-bot-share-directory-back]");
    expect(member(view, "u2").getAttribute("aria-pressed")).toBe("true");
    expect(space.sharings).toEqual([]);
    click(view, "[data-bot-share-save]");
    await waitFor(() =>
      expect(space.sharings).toEqual([
        { bot: "b1", access: { kind: "named", users: ["u2", "u3"] } },
      ]),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-bot-share-sheet]")).toBeNull(),
    );
    await openShare(view);
    await waitFor(() => expect(member(view, "u3").getAttribute("aria-pressed")).toBe("true"));
    expect(member(view, "u2").getAttribute("aria-pressed")).toBe("true");
    expect(saveAccessButton(view).disabled).toBe(true);
  });

  it("lets the owner take back an earlier share on the Primary Bot in one press", async () => {
    space.primaryBot = space.bot.id;
    space.bot.access = { kind: "named", users: ["u2"] };
    const view = await openChat();
    await openBotPanel(view);

    // The Primary Bot exposes no share page, only the gentle reclaim prompt.
    expect(view.baseElement.querySelector("[data-bot-share]")).toBeNull();
    expect(view.container.querySelector("[data-bot-primary-shared]")).toBeTruthy();
    press(view, "Make it private");
    await waitFor(() =>
      expect(space.sharings).toEqual([{ bot: "b1", access: { kind: "owner_only" } }]),
    );
    await waitFor(() =>
      expect(view.container.querySelector("[data-bot-primary-shared]")).toBeNull(),
    );
  });

  it("keeps a refused Primary Bot withdrawal inline through the real App path", async () => {
    space.primaryBot = space.bot.id;
    space.bot.access = { kind: "named", users: ["u2"] };
    space.refuse.bot_sharing = new ProtocolError("forbidden", "only the owner changes sharing");
    const view = await openChat();
    await openBotPanel(view);

    press(view, "Make it private");
    const error = await waitFor(() => element(view, "[data-bot-access-error]"));
    expect(error.getAttribute("role")).toBe("alert");
    expect(error.textContent).toBe(
      "This Space does not allow that change. Your selection is kept. Currently: Specific members: Grace.",
    );
    expect(view.container.querySelector(".bot-panel .page__error")).toBeNull();
    expect(space.bot.access).toEqual({ kind: "named", users: ["u2"] });
    expect(space.sharings).toEqual([]);
  });

  it("asks before preparing a copy and leaves an existing Chat draft untouched", async () => {
    ordinaryBot();
    space.refuse.bot_template_export = new ProtocolError("not_found", "No draft yet.");
    const view = await openChat();
    flush(() =>
      fireEvent.input(element(view, ".composer__input"), {
        target: { value: "My unfinished message" },
      }),
    );
    await openBotPanel(view);
    await openShare(view);
    expect(space.asked).not.toContain("bot_template_export");
    click(view, '[data-bot-share-tabs] [data-value="copy"]');
    await waitFor(() => expect(element(view, "[data-bot-copy-prepare]")).toBeTruthy());
    expect(space.frames.filter((frame) => frame.name === "bot_template_export")).toEqual([
      { name: "bot_template_export", args: { bot: "b1", raw: false } },
      { name: "bot_template_export", args: { bot: "b1", raw: true } },
    ]);
    expect(space.sent).toEqual([]);
    click(view, "[data-bot-copy-prepare]");
    await waitFor(() => expect(element(view, "[data-template-share-hint]")).toBeTruthy());
    expect(element<HTMLTextAreaElement>(view, ".composer__input").value).toBe(
      "My unfinished message",
    );
    expect(space.sharings).toEqual([]);
    expect(space.sent).toEqual([]);
  });

  it("reads a Bot shared with a Member as read-only and sends no owner command", async () => {
    memberSpace();
    space.sharedBot.instructions = "Answer in short paragraphs.";
    space.chats = [space.chat, sharedChat()];
    const view = await openChat();

    // Open the caller's Chat with the shared Bot, then the Bot's panel from its
    // header.
    flush(() => fireEvent.click(rosterRow(view, "Aria")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Aria"));
    await openBotPanel(view);

    // The name is text, not a form, and the access is the owner's answer.
    expect(view.container.querySelector('input[name="bot_name"]')).toBeNull();
    expect(element(view, ".bot-settings__name-text").textContent).toBe("Aria");
    expect(view.container.querySelector("[data-bot-identity-edit]")).toBeNull();
    expect(view.container.querySelector('input[name="bot_manage_bots"]')).toBeNull();
    expect(element(view, ".bot-settings").textContent).not.toContain("Primary Bot");
    expect(element(view, ".bot-settings").textContent).not.toContain("Manage Bots & Groups");
    // The reader opens the instructions row to read the same words the owner
    // edits, and the row holds no editor for them.
    flush(() => fireEvent.click(element(view, "[data-bot-instructions]")));
    expect(element(view, ".bot-settings").textContent).toContain("Answer in short paragraphs.");
    expect(view.container.querySelector('textarea[name="bot_instructions"]')).toBeNull();
    expect(() => button(view, "Save instructions")).toThrow();
    // The Model and thinking level are read-only: the rows state what the Bot
    // uses and no chooser opens from them.
    expect(view.container.querySelector(".bot-model__trigger")).toBeNull();
    const model = element(view, '[data-bot-row="model"]');
    expect(model.textContent).toContain("Atlas");
    expect(model.textContent).toContain("Follow default · runs at");
    expect(view.baseElement.querySelector("[data-bot-share]")).toBeNull();

    // The reader can still toggle their own per-Bot notifications without
    // writing to the Bot itself.
    const notifySwitch = element<HTMLInputElement>(view, 'input[name="bot_notifications"]');
    expect(notifySwitch.disabled).toBe(false);
    expect(notifySwitch.checked).toBe(true);
    flush(() => fireEvent.click(notifySwitch));
    await waitFor(() => expect(space.asked).toContain("notification_mute"));
    expect(notifySwitch.checked).toBe(false);

    // The access the owner chose is on the page that explains who may use the
    // Bot, read-only here.
    await openBotTab(view, "share");
    expect(panelText(view, "Who can use it")).toContain("Specific members");
    expect(panelText(view, "Who can use it")).toContain("Ada (you)");
    expect(view.baseElement.querySelector("[data-bot-share]")).toBeNull();

    // The Computer tab keeps what the Bot says and drops the owner's controls:
    // no move, no grants, no full access, and no local path.
    await openBotTab(view, "computer");
    expect(view.container.querySelector('select[name="move_target"]')).toBeNull();
    expect(view.container.querySelector('input[name="full_access"]')).toBeNull();
    expect(panelText(view, "Computer")).not.toContain("/w");
    expect(panelText(view, "Computer")).not.toContain("Folders");
    expect(panelText(view, "Computer")).not.toContain("Read & write folders");

    // Memory keeps the reader's own entries and offers no approval rules.
    await openBotTab(view, "memory");
    expect(() => anyPanelText(view, "Approval rules")).toThrow();
    await waitFor(() => expect(panelText(view, "Memory")).toBeTruthy());

    // A shared Bot's page never asks for the owner-only reads or writes.
    expect(space.asked).not.toContain("bot_update");
    expect(space.asked).not.toContain("user_primary_bot_set");
    expect(space.asked).not.toContain("bot_sharing");
    expect(space.asked).not.toContain("bot_template_export");
    expect(space.asked).not.toContain("rule_list");
    expect(space.asked).not.toContain("skill_list");
    expect(space.asked).not.toContain("mcp_list");
    expect(space.asked).not.toContain("computer_list");
  });

  it("names a shared Bot's Model without calling it unavailable", async () => {
    memberSpace();
    // The reader may not list the Space's Models. The name the Bot carries is
    // all the panel can say; it must not turn that into "No longer available".
    space.sharedBot.model = "m-gone";
    space.sharedBot.model_name = "Atlas";
    space.chats = [space.chat, sharedChat()];
    const view = await openChat();

    flush(() => fireEvent.click(rosterRow(view, "Aria")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Aria"));
    await openBotPanel(view);
    flush(() => fireEvent.click(element(view, "[data-bot-instructions]")));
    expect(element(view, ".bot-settings").textContent).toContain("No instructions.");
    expect(view.container.querySelector('textarea[name="bot_instructions"]')).toBeNull();
    expect(element(view, '[data-bot-row="model"]').textContent).toContain("Atlas");
    expect(element(view, '[data-bot-row="model"]').textContent).not.toContain(
      "No longer available",
    );
  });

  it("keeps a refused invitation in the sheet and retries the same selection once", async () => {
    ordinaryBot();
    const view = await openChat();
    await openBotPanel(view);
    await openShare(view);
    await waitFor(() => expect(member(view, "u2")).toBeTruthy());
    flush(() => fireEvent.click(member(view, "u2")));

    // The Space refuses the share: the sheet stays with the selection and
    // names the reason and the range the Space still holds. Nothing is shown
    // as shared yet.
    space.refuse.bot_sharing = new ProtocolError("forbidden", "only the owner changes sharing");
    click(view, "[data-bot-share-save]");
    const error = await waitFor(() => element(view, "[data-bot-access-error]"));
    expect(error.getAttribute("role")).toBe("alert");
    expect(error.textContent).toBe(
      "This Space does not allow that change. Your selection is kept. Currently: Only you.",
    );
    expect(view.container.querySelector(".bot-panel .page__error")).toBeNull();
    expect(member(view, "u2").getAttribute("aria-pressed")).toBe("true");
    expect(space.bot.access).toEqual({ kind: "owner_only" });
    expect(space.sharings).toEqual([]);

    // Once the Space accepts it, the retry saves the same selection and the
    // sheet closes.
    delete space.refuse.bot_sharing;
    press(view, "Save again");
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-bot-share-sheet]")).toBeNull(),
    );
    expect(space.sharings).toEqual([{ bot: "b1", access: { kind: "named", users: ["u2"] } }]);
    expect(space.bot.access).toEqual({ kind: "named", users: ["u2"] });
  });
});

describe("the Settings split", () => {
  useView();

  it("hides Invitations from a Member when their role drops from Admin", async () => {
    space.account.role = "admin";
    space.account.is_admin = true;
    space.users = [
      { id: "u1", display_name: "Ada", role: "admin", authenticator: false },
      { id: "u2", display_name: "Grace", role: "owner", authenticator: false },
    ];
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);

    // An Admin sees both Members and the embedded Invitations block.
    flush(() => fireEvent.click(settingsSection(view, "Members")));
    await waitFor(() => expect(panelText(view, "Members")).toContain("Ada"));
    flush(() => fireEvent.click(button(view, "Invite member")));
    await waitFor(() => expect(button(view, "Create invitation")).toBeTruthy());

    // The Owner makes the reader a Member: the Invitations block disappears
    // in place while Members stays readable without management controls.
    space.users = [
      { id: "u1", display_name: "Ada", role: "member", authenticator: false },
      { id: "u2", display_name: "Grace", role: "owner", authenticator: false },
    ];
    record("neha.user.updated", { user: "u1", role: "member" });
    await waitFor(() => expect(() => button(view, "Create invitation")).toThrow());
    expect(() => button(view, "Invite member")).toThrow();
    expect(panelText(view, "Members")).toContain("Grace");
    expect(() => button(view, "Make Admin")).toThrow();
    expect(() => button(view, "Transfer Space")).toThrow();
  });
});
