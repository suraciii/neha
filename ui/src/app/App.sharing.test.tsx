// Sharing a Bot and the Settings split it rides with: the roster lists a Bot
// another User shares, the owner edits who may use it, and the User it is shared
// with reads the same panel without the owner's controls.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Chat } from "@/shared/api";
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
  space.extraBots = [space.sharedBot];
}

// The caller's own Chat with the shared Bot, as `chat_list` would answer it.
function sharedChat(): Chat {
  return { id: "h4", owner: "u1", bot: "b4" } as unknown as Chat;
}

// Presses a button by what it says.
function press(view: View, text: string) {
  flush(() => fireEvent.click(button(view, text)));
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

  it("takes a revoked Bot and its open Chat off the view at once", async () => {
    memberSpace();
    const view = await openChat();
    await waitFor(() => expect(rosterRow(view, "Aria")).toBeTruthy());
    // The member is reading the shared Bot's Chat when the owner revokes it.
    flush(() => fireEvent.click(rosterRow(view, "Aria")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Aria"));

    // The record says so, and the roster reads the Bots the caller may use.
    space.sharedBot.access = { kind: "owner_only" };
    record("neha.bot.access.changed", { bot: space.sharedBot.id, access: { kind: "owner_only" } });
    await waitFor(() =>
      expect(
        Array.from(view.container.querySelectorAll(".roster__name")).map(
          (name) => name.textContent,
        ),
      ).not.toContain("Aria"),
    );
    // The Chat leaves with the Bot instead of keeping a composer the Space
    // would refuse.
    await waitFor(() => expect(view.container.querySelector(".chat__titles h1")).toBeNull());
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

  it("lets the owner name Users, and states the machine risk of a Local Computer", async () => {
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "info");

    // The owner starts with the Bot alone, and the editor offers the three
    // access modes.
    const select = element<HTMLSelectElement>(view, 'select[name="bot_access"]');
    expect(select.value).toBe("owner_only");
    expect(view.container.querySelector("input[name='access_user_u2']")).toBeNull();
    // No risk is stated while nobody else may use the Bot.
    expect(panelText(view, "Access")).not.toContain("computer");

    // Everyone in the Space: a Local Computer carries the machine risk, and
    // the owner saves it.
    flush(() => fireEvent.change(select, { target: { value: "everyone" } }));
    await waitFor(() =>
      expect(panelText(view, "Access")).toContain("This Bot runs on Ada's computer."),
    );
    expect(panelText(view, "Access")).toContain("approved by them");

    await waitFor(() => expect(button(view, "Save access").disabled).toBe(false));
    press(view, "Save access");
    await waitFor(() =>
      expect(space.sharings).toEqual([{ bot: "b1", access: { kind: "everyone" } }]),
    );

    // Named Users: the Space's other Users are checkboxes, and the owner picks
    // the one the Bot is shared with.
    flush(() => fireEvent.change(select, { target: { value: "named" } }));
    await waitFor(() => expect(element(view, 'input[name="access_user_u2"]')).toBeTruthy());
    // A named access with no name is not worth sending.
    await waitFor(() => expect(button(view, "Save access").disabled).toBe(true));
    flush(() => fireEvent.click(element(view, 'input[name="access_user_u2"]')));
    await waitFor(() => expect(button(view, "Save access").disabled).toBe(false));
    press(view, "Save access");
    await waitFor(() =>
      expect(space.sharings.at(-1)).toEqual({
        bot: "b1",
        access: { kind: "named", users: ["u2"] },
      }),
    );
    // The owner's page reads the access it saved back, with Grace named.
    await waitFor(() => expect(space.bot.access).toEqual({ kind: "named", users: ["u2"] }));
    await waitFor(() =>
      expect(element<HTMLSelectElement>(view, 'select[name="bot_access"]').value).toBe("named"),
    );
    expect(element<HTMLInputElement>(view, 'input[name="access_user_u2"]').checked).toBe(true);
  });

  it("reads a Bot shared with a Member as read-only and sends no owner command", async () => {
    memberSpace();
    space.chats = [space.chat, sharedChat()];
    const view = await openChat();

    // Open the caller's Chat with the shared Bot, then the Bot's panel from its
    // header.
    flush(() => fireEvent.click(rosterRow(view, "Aria")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Aria"));
    await openBotPanel(view);
    await openBotTab(view, "info");

    // The name is text, not a form, and the access is the owner's answer.
    expect(view.container.querySelector('input[name="bot_name"]')).toBeNull();
    expect(panelText(view, "Identity")).toContain("Aria");
    expect(view.container.querySelector("[data-primary-action]")).toBeNull();
    expect(view.container.querySelector('input[name="bot_manage_bots"]')).toBeNull();
    expect(panelText(view, "Identity")).not.toContain("Primary Bot");
    expect(panelText(view, "Identity")).not.toContain("Manage Bots & Groups");
    expect(panelText(view, "Access")).toContain("Named Users: Ada");
    // The Model and thinking level are read-only: the rows state what the Bot
    // uses and no chooser opens from them.
    expect(view.container.querySelector(".bot-model__trigger")).toBeNull();
    expect(panelText(view, "Model")).toContain("Space default");
    expect(panelText(view, "Model")).toContain("Thinking");
    expect(view.container.querySelector('select[name="bot_access"]')).toBeNull();
    expect(() => button(view, "Save access")).toThrow();

    // The Computer tab keeps what the Bot says and drops the owner's controls:
    // no move, no grants, no full access, and no local path.
    await openBotTab(view, "computer");
    expect(view.container.querySelector('select[name="move_target"]')).toBeNull();
    expect(view.container.querySelector('input[name="full_access"]')).toBeNull();
    expect(panelText(view, "Computer")).not.toContain("/w");
    expect(panelText(view, "Computer")).not.toContain("Write folders");

    // Rules & memory keeps the reader's own memory and drops the rules and the
    // owner's library reads.
    await openBotTab(view, "rules");
    expect(() => anyPanelText(view, "Ask and Allow rules")).toThrow();
    await waitFor(() => expect(panelText(view, "Memory")).toBeTruthy());

    // A shared Bot's page never asks for the owner-only reads or writes.
    expect(space.asked).not.toContain("bot_update");
    expect(space.asked).not.toContain("user_primary_bot_set");
    expect(space.asked).not.toContain("bot_sharing");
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
    await openBotTab(view, "info");
    expect(panelText(view, "Model")).toContain("Atlas");
    expect(panelText(view, "Model")).not.toContain("No longer available");
  });
});

describe("the Settings split", () => {
  useView();

  it("hides Invitations from a Member and falls back when their role leaves it", async () => {
    space.account.role = "admin";
    space.account.is_admin = true;
    space.users = [
      { id: "u1", display_name: "Ada", role: "admin", authenticator: false },
      { id: "u2", display_name: "Grace", role: "owner", authenticator: false },
    ];
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);

    // An Admin may read both sections.
    flush(() => fireEvent.click(settingsSection(view, "Members")));
    await waitFor(() => expect(panelText(view, "Members")).toContain("Ada"));
    flush(() => fireEvent.click(settingsSection(view, "Invitations")));
    await waitFor(() => expect(panelText(view, "Invitations")).toBeTruthy());

    // The Owner makes the reader a Member: the Invitations section leaves the
    // list and its pane falls back to a section the reader may still read.
    space.users = [
      { id: "u1", display_name: "Ada", role: "member", authenticator: false },
      { id: "u2", display_name: "Grace", role: "owner", authenticator: false },
    ];
    record("neha.user.updated", { user: "u1", role: "member" });
    await waitFor(() => expect(() => settingsSection(view, "Invitations")).toThrow());
    await waitFor(() => expect(panelText(view, "Preferences")).toBeTruthy());
    // A Member changes no role and transfers nothing.
    flush(() => fireEvent.click(settingsSection(view, "Members")));
    await waitFor(() => expect(panelText(view, "Members")).toContain("Grace"));
    expect(() => button(view, "Make Admin")).toThrow();
    expect(() => button(view, "Transfer Space")).toThrow();
  });
});
