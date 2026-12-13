import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { space } from "@/test/fakeSpace";
import {
  button,
  drain,
  element,
  mobile,
  openChat,
  record,
  renderApp,
  rosterRow,
  setViewWidth,
  useView,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

afterEach(() => vi.useRealTimers());

function menuItems(view: ReturnType<typeof renderApp>): HTMLButtonElement[] {
  return Array.from(
    view.baseElement.querySelectorAll<HTMLButtonElement>("[data-bot-menu-panel] [role='menuitem']"),
  );
}

function touchPointer(type: string, x = 0, y = 0): MouseEvent {
  const event = new MouseEvent(type, { bubbles: true, clientX: x, clientY: y });
  Object.defineProperties(event, {
    pointerId: { value: 1 },
    pointerType: { value: "touch" },
    isPrimary: { value: true },
  });
  return event;
}

function openChatsSurface(): void {
  history.pushState(
    {
      chat: null,
      view: "chats",
      settings: false,
      search: false,
      section: null,
      bot: null,
      pluginsTab: "discover",
    },
    "",
    "/",
  );
  window.dispatchEvent(new PopStateEvent("popstate"));
}

describe("the Bot row menu", () => {
  it("offers Details and Mute to every reader, and owner actions last", async () => {
    space.chats = [space.chat, space.otherChat];
    space.primaryBot = space.bot.id;
    space.extraBots = [space.sharedBot];
    const view = await openChat();

    const shared = rosterRow(view, "Aria");
    expect(shared.parentElement?.classList.contains("roster__item")).toBe(true);
    const more = shared.parentElement?.querySelector<HTMLButtonElement>(".roster__row-more");
    if (!more) throw new Error("no wide-row action");
    expect(more?.parentElement).toBe(shared.parentElement);
    expect(shared.contains(more)).toBe(false);

    flush(() => fireEvent.contextMenu(shared, { button: 2 }));
    expect(menuItems(view).map((item) => item.textContent?.trim())).toEqual([
      "Bot settings",
      "Mute notifications",
    ]);
    expect(menuItems(view)[0]?.getAttribute("aria-label")).toBe("Bot settings for Aria");
    expect(view.baseElement.querySelector("[data-delete-action='b4']")).toBeNull();
    const settings = menuItems(view)[0];
    if (!settings) throw new Error("no Bot settings item");
    flush(() => fireEvent.click(settings));
    await waitFor(() =>
      expect(element(view, ".bot-panel .page__titles h1").textContent).toBe("Bot settings"),
    );
    await waitFor(() => expect(element(view, ".bot-settings__name-text").textContent).toBe("Aria"));

    flush(() => fireEvent.contextMenu(rosterRow(view, "Quill"), { button: 2 }));
    const owned = menuItems(view);
    expect(owned.map((item) => item.textContent?.trim())).toEqual([
      "Bot settings",
      "Mute notifications",
      "Set as Primary Bot",
      "Delete Quill",
    ]);
    expect(owned.at(-1)?.dataset.deleteAction).toBe("b2");
    expect(owned.at(-1)?.previousElementSibling?.tagName).toBe("HR");
    expect(owned[2]?.getAttribute("aria-label")).toBe("Set Quill as Primary Bot");

    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(view.baseElement.querySelector("[data-bot-menu-panel]")).toBeNull());
    const quillMore = rosterRow(view, "Quill").parentElement?.querySelector<HTMLButtonElement>(
      ".roster__row-more",
    );
    if (!quillMore) throw new Error("no Quill row action");
    flush(() => fireEvent.click(quillMore));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-bot-menu-panel]")).toBeTruthy(),
    );
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(view.baseElement.querySelector("[data-bot-menu-panel]")).toBeNull());
    expect(document.activeElement).toBe(quillMore);

    setViewWidth(390);
    await drain();
    // A phone keeps the action visible rather than hiding it behind a long
    // press, and it still opens the row's menu.
    const phoneMore = rosterRow(view, "Quill").parentElement?.querySelector<HTMLButtonElement>(
      ".roster__row-more",
    );
    if (!phoneMore) throw new Error("no phone row action");
    expect(phoneMore.classList.contains("roster__row-more--always")).toBe(true);
    expect(phoneMore.getAttribute("aria-label")).toBe("Actions for Quill");
    flush(() => fireEvent.click(phoneMore));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-bot-menu-panel]")).toBeTruthy(),
    );
    expect(menuItems(view).map((item) => item.textContent?.trim())).toContain("Set as Primary Bot");
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(view.baseElement.querySelector("[data-bot-menu-panel]")).toBeNull());
  });

  it("flips a bottom row's menu above the row", async () => {
    const view = await openChat();
    const row = rosterRow(view, "Scout");
    vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(220);
    vi.spyOn(row, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 700,
      top: 700,
      bottom: 740,
      left: 0,
      right: 240,
      width: 240,
      height: 40,
      toJSON: () => ({}),
    });
    flush(() => fireEvent.contextMenu(row, { button: 2 }));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-bot-menu-panel]")).toBeTruthy(),
    );
    await drain();
    const panel = element<HTMLElement>(view, "[data-bot-menu-panel]");
    const top = Number.parseFloat(panel.style.top);
    expect(top).toBeLessThan(700);
    expect(top + panel.offsetHeight).toBeLessThanOrEqual(window.innerHeight);
  });

  it("constrains a menu taller than both sides to the selected space", async () => {
    const view = await openChat();
    const row = rosterRow(view, "Scout");
    vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(600);
    vi.spyOn(row, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 300,
      top: 300,
      bottom: 340,
      left: 0,
      right: 240,
      width: 240,
      height: 40,
      toJSON: () => ({}),
    });
    flush(() => fireEvent.contextMenu(row, { button: 2 }));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-bot-menu-panel]")).toBeTruthy(),
    );
    await drain();
    const panel = element<HTMLElement>(view, "[data-bot-menu-panel]");
    const available = window.innerHeight - 340 - 6 - 12;
    const top = Number.parseFloat(panel.style.top);
    expect(panel.style.maxHeight).toBe(`${available}px`);
    expect(top + available).toBeLessThanOrEqual(window.innerHeight);
    expect(panel.style.overflowY).toBe("auto");
  });

  it("skips a disabled Mute item with the arrow keys", async () => {
    space.chats = [space.chat, space.otherChat];
    space.primaryBot = space.bot.id;
    const view = await openChat();
    const release = space.holdCommand("notification_mute");
    try {
      flush(() => fireEvent.contextMenu(rosterRow(view, "Quill"), { button: 2 }));
      const mute = element<HTMLButtonElement>(view, "[data-mute-action='b2']");
      flush(() => fireEvent.click(mute));
      await waitFor(() => expect(mute.disabled).toBe(true));
      const details = menuItems(view)[0];
      if (!details) throw new Error("no Bot settings item");
      details.focus();
      flush(() => fireEvent.keyDown(details, { key: "ArrowDown" }));
      expect(document.activeElement?.textContent).toContain("Set as Primary Bot");
    } finally {
      release();
      await drain();
    }
  });

  it("confirms a shared, working Primary Bot and opens the next Primary Chat", async () => {
    space.chats = [space.chat, space.otherChat];
    space.primaryBot = space.bot.id;
    space.bot.access = { kind: "named", users: ["u2", "u3"] };
    space.statuses[space.chat.id] = "working";
    space.extraBots = [space.sharedBot];
    const view = await openChat();
    flush(() => fireEvent.click(rosterRow(view, "Aria")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Aria"));

    const openDelete = () => {
      flush(() => fireEvent.contextMenu(rosterRow(view, "Scout"), { button: 2 }));
      flush(() => fireEvent.click(element(view, "[data-delete-action='b1']")));
    };
    openDelete();
    const dialog = element<HTMLElement>(view, ".delete-bot-dialog");
    expect(dialog.textContent).toContain("Delete Scout?");
    expect(
      Array.from(dialog.querySelectorAll<HTMLElement>("[data-delete-consequence]")).map(
        (line) => line.textContent,
      ),
    ).toEqual([
      "Its private Chats, Pages, memory, and Automations are removed. Group Messages stay with its name marked deleted.",
      "2 other Users use this Bot; they lose it and their Chats",
      "Its requests stop.",
      "Files it left on Workstation stay there.",
      "Quill becomes your Primary Bot.",
    ]);
    const cancel = dialog.querySelector<HTMLButtonElement>(".btn--quiet");
    if (!cancel) throw new Error("no Cancel control");
    await waitFor(() => expect(document.activeElement).toBe(cancel));
    flush(() => fireEvent.click(cancel));
    await waitFor(() => expect(view.baseElement.querySelector(".delete-bot-dialog")).toBeNull());
    expect(space.botDeletes).toEqual([]);

    openDelete();
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(view.baseElement.querySelector(".delete-bot-dialog")).toBeNull());
    expect(space.botDeletes).toEqual([]);

    openDelete();
    flush(() => fireEvent.click(element(view, ".delete-bot-dialog .btn--danger")));
    await waitFor(() => expect(space.botDeletes).toEqual(["b1"]));
    expect(space.frames).toContainEqual({ name: "bot_delete", args: { bot: "b1" } });
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Quill"));
  });

  it("lands once when the confirm and broadcast both see the open Bot deleted", async () => {
    space.extraBots = [space.otherBot];
    const view = await openChat();
    flush(() => fireEvent.contextMenu(rosterRow(view, "Scout"), { button: 2 }));
    flush(() => fireEvent.click(element(view, "[data-delete-action='b1']")));
    flush(() => fireEvent.click(element(view, ".delete-bot-dialog .btn--danger")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Quill"));
    expect(space.chatOpens.filter((bot) => bot === "b2")).toHaveLength(1);
  });

  // The browser flushed the dialog's own effects after the confirm cleared the
  // pending Bot, and a dialog that read that signal re-rendered with null and
  // halted its reactivity on "Deleting…". The dialog reads the Bot it was
  // opened with, so clearing the signal only swaps it out.
  it("closes the dialog without an error once the confirm lands", async () => {
    const errors: unknown[] = [];
    const onError = (event: ErrorEvent) => errors.push(event.error ?? event.message);
    const consoleError = vi
      .spyOn(console, "error")
      .mockImplementation((...args: unknown[]) => errors.push(args.join(" ")));
    window.addEventListener("error", onError);
    try {
      space.extraBots = [space.otherBot];
      mobile();
      const view = renderApp();
      await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
      flush(() => fireEvent.contextMenu(rosterRow(view, "Scout"), { button: 2 }));
      flush(() => fireEvent.click(element(view, "[data-delete-action='b1']")));
      // The roster refresh that follows the command answers late, as it does
      // over a network, so the dialog's effects flush around the landing.
      const release = space.holdCommand("bot_list");
      try {
        flush(() => fireEvent.click(element(view, ".delete-bot-dialog .btn--danger")));
        await waitFor(() => expect(space.botDeletes).toEqual(["b1"]));
        release();
        await waitFor(() =>
          expect(view.baseElement.querySelector(".delete-bot-dialog")).toBeNull(),
        );
        expect(errors).toEqual([]);
      } finally {
        release();
      }
    } finally {
      window.removeEventListener("error", onError);
      consoleError.mockRestore();
    }
  });

  it("does not land over a newer Chat choice while a remote delete refreshes", async () => {
    space.chats = [space.chat, space.otherChat];
    space.primaryBot = space.bot.id;
    space.extraBots = [space.sharedBot];
    const view = await openChat();
    const release = space.holdCommand("bot_list");
    expect(space.holds.bot_list).toHaveLength(1);
    space.chats = space.chats.filter((chat) => chat.bot !== "b1");
    record("neha.bot.deleted", { bot: "b1", deleted_by: "u1", groups: [] });
    await waitFor(() => expect(space.holds.bot_list).toHaveLength(0));
    flush(() => fireEvent.click(rosterRow(view, "Aria")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Aria"));
    release();
    await drain();
    expect(element(view, ".chat__name-text").textContent).toBe("Aria");
  });

  it("ignores a Chat open that succeeds after its Bot was deleted", async () => {
    space.chats = [space.chat];
    space.extraBots = [space.otherBot];
    const view = await openChat();
    const releaseChat = space.holdCommand("chat_open");
    const releaseBots = space.holdCommand("bot_list");
    flush(() => fireEvent.click(rosterRow(view, "Quill")));
    await waitFor(() => expect(space.holds.chat_open).toHaveLength(0));

    record("neha.bot.deleted", { bot: "b2", deleted_by: "u1", groups: [] });
    await waitFor(() => expect(space.holds.bot_list).toHaveLength(0));
    const reads = space.asked.filter((name) => name === "bot_list").length;
    space.extraBots = [];
    releaseBots();
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "bot_list").length).toBeGreaterThan(reads),
    );
    await drain();

    // The old command still resolves successfully, but its Bot is no longer
    // in the client's roster when the answer lands.
    const releaseLateBots = space.holdCommand("bot_list");
    space.extraBots = [space.otherBot];
    releaseChat();
    await drain();
    await waitFor(() => expect(space.holds.bot_list).toHaveLength(0));
    expect(element(view, ".chat__name-text").textContent).toBe("Scout");
    expect(view.container.querySelector('[data-bot-row="b2"]')).toBeNull();
    expect(view.container.querySelector(".bot-panel")).toBeNull();
    releaseLateBots();
    await drain();
  });

  it("does not land while a remote delete refreshes on Plugins", async () => {
    space.chats = [space.chat, space.otherChat];
    space.primaryBot = space.bot.id;
    const view = await openChat();
    flush(() => fireEvent.click(button(view, "Plugins")));
    await waitFor(() =>
      expect(element(view, '.roster__plugins[aria-current="page"]')).toBeTruthy(),
    );
    const release = space.holdCommand("bot_list");
    expect(space.holds.bot_list).toHaveLength(1);
    space.chats = space.chats.filter((chat) => chat.bot !== "b1");
    record("neha.bot.deleted", { bot: "b1", deleted_by: "u1", groups: [] });
    await waitFor(() => expect(space.holds.bot_list).toHaveLength(0));
    release();
    await drain();
    expect(element(view, '.roster__plugins[aria-current="page"]')).toBeTruthy();
    expect(view.container.querySelector(".chat__name-text")).toBeNull();
  });

  it("closes a deleted Bot page without leaving Plugins", async () => {
    space.chats = [space.chat, space.otherChat];
    space.primaryBot = space.bot.id;
    mobile();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
    flush(() => fireEvent.click(element(view, ".chat__bot-settings")));
    await waitFor(() => expect(view.container.querySelector(".bot-panel")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Plugins")));
    await waitFor(() =>
      expect(element(view, '.roster__plugins[aria-current="page"]')).toBeTruthy(),
    );
    const release = space.holdCommand("bot_list");
    expect(space.holds.bot_list).toHaveLength(1);
    space.chats = space.chats.filter((chat) => chat.bot !== "b1");
    record("neha.bot.deleted", { bot: "b1", deleted_by: "u1", groups: [] });
    await waitFor(() => expect(space.holds.bot_list).toHaveLength(0));
    release();
    await drain();
    expect(element(view, '.roster__plugins[aria-current="page"]')).toBeTruthy();
    openChatsSurface();
    await waitFor(() => expect(view.container.querySelector(".chat, .select-chat")).toBeTruthy());
    expect(view.container.querySelector(".bot-panel")).toBeNull();
    expect(view.container.querySelector(".chat__name-text")?.textContent).not.toBe("Scout");
  });

  it("retires a deleted active Chat while another surface stays open", async () => {
    space.chats = [space.chat, space.otherChat];
    space.primaryBot = space.bot.id;
    mobile();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
    flush(() => fireEvent.click(button(view, "Plugins")));
    await waitFor(() =>
      expect(element(view, '.roster__plugins[aria-current="page"]')).toBeTruthy(),
    );
    const release = space.holdCommand("bot_list");
    expect(space.holds.bot_list).toHaveLength(1);
    space.chats = space.chats.filter((chat) => chat.bot !== "b1");
    record("neha.bot.deleted", { bot: "b1", deleted_by: "u1", groups: [] });
    await waitFor(() => expect(space.holds.bot_list).toHaveLength(0));
    release();
    await drain();
    expect(element(view, '.roster__plugins[aria-current="page"]')).toBeTruthy();
    openChatsSurface();
    await waitFor(() => expect(view.container.querySelector(".chat, .select-chat")).toBeTruthy());
    expect(view.container.querySelector(".chat__name-text")?.textContent).not.toBe("Scout");
  });

  it("does not land after Boards is chosen during a remote delete refresh", async () => {
    space.chats = [space.chat, space.otherChat];
    space.primaryBot = space.bot.id;
    const view = await openChat();
    const release = space.holdCommand("bot_list");
    expect(space.holds.bot_list).toHaveLength(1);
    space.chats = space.chats.filter((chat) => chat.bot !== "b1");
    record("neha.bot.deleted", { bot: "b1", deleted_by: "u1", groups: [] });
    await waitFor(() => expect(space.holds.bot_list).toHaveLength(0));
    flush(() => fireEvent.click(button(view, "Boards")));
    await waitFor(() =>
      expect(element(view, '.roster__work[aria-current="page"]').textContent).toContain("Boards"),
    );
    release();
    await drain();
    expect(element(view, '.roster__work[aria-current="page"]').textContent).toContain("Boards");
    expect(view.container.querySelector(".chat__name-text")).toBeNull();
  });

  it("opens on a long press, swallows its click, cancels a move, and keeps keyboard navigation", async () => {
    space.chats = [space.chat, space.otherChat];
    space.primaryBot = space.bot.id;
    const view = await openChat();
    flush(() => fireEvent.click(rosterRow(view, "Quill")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Quill"));
    const scout = rosterRow(view, "Scout");

    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    fireEvent(scout, touchPointer("pointerdown"));
    fireEvent(document.body, touchPointer("pointerdown"));
    vi.advanceTimersByTime(500);
    await drain();
    expect(view.baseElement.querySelector("[data-bot-menu-panel]")).toBeNull();

    fireEvent(scout, touchPointer("pointerdown"));
    vi.advanceTimersByTime(499);
    await drain();
    expect(view.baseElement.querySelector("[data-bot-menu-panel]")).toBeNull();
    vi.advanceTimersByTime(1);
    await drain();
    expect(view.baseElement.querySelector("[data-bot-menu-panel]")).toBeTruthy();
    fireEvent(scout, touchPointer("pointerup"));
    fireEvent.mouseDown(scout, { button: 0 });
    flush(() => fireEvent.click(scout));
    await drain();
    expect(view.baseElement.querySelector("[data-bot-menu-panel]")).toBeTruthy();
    expect(element(view, ".chat__name-text").textContent).toBe("Quill");

    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await drain();
    fireEvent(scout, touchPointer("pointerdown"));
    fireEvent(scout, touchPointer("pointermove", 11, 0));
    vi.advanceTimersByTime(500);
    await drain();
    expect(view.baseElement.querySelector("[data-bot-menu-panel]")).toBeNull();

    flush(() => fireEvent.keyDown(scout, { key: "ContextMenu" }));
    await drain();
    expect(document.activeElement?.textContent).toContain("Bot settings");
    const active = () => {
      const node = document.activeElement;
      if (!(node instanceof HTMLElement)) throw new Error("no focused menu item");
      return node;
    };
    flush(() => fireEvent.keyDown(active(), { key: "ArrowDown" }));
    expect(document.activeElement?.textContent).toContain("Mute notifications");
    flush(() => fireEvent.keyDown(active(), { key: "End" }));
    expect(document.activeElement?.textContent).toContain("Delete Scout");
    flush(() => fireEvent.keyDown(active(), { key: "Home" }));
    expect(document.activeElement?.textContent).toContain("Bot settings");
    flush(() => fireEvent.keyDown(active(), { key: "Escape" }));
    await drain();
    expect(view.baseElement.querySelector("[data-bot-menu-panel]")).toBeNull();
    expect(document.activeElement).toBe(scout);
  });

  it("deletes from Info on a phone and returns to the list", async () => {
    mobile();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(element(view, ".chat__bot-settings")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".chat__bot-settings")));
    await waitFor(() => expect(element(view, "[data-bot-home]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-bot-more] button")));
    const deleteItem = Array.from(
      document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]'),
    ).find((item) => item.textContent?.trim() === "Delete Bot");
    if (!deleteItem) throw new Error("no Delete Bot item in the settings menu");
    flush(() => fireEvent.click(deleteItem));
    const dialog = element<HTMLElement>(view, ".delete-bot-dialog");
    expect(dialog.textContent).toContain("Delete Scout?");
    const confirm = dialog.querySelector<HTMLButtonElement>(".btn--danger");
    if (!confirm) throw new Error("no Delete Bot confirmation");
    flush(() => fireEvent.click(confirm));
    await waitFor(() => expect(space.botDeletes).toEqual(["b1"]));
    await waitFor(() => expect(view.container.querySelector(".app--detail")).toBeNull());
  });
});
