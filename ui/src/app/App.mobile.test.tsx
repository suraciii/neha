// The client at a phone width: the roster is the page until a Chat or a
// surface opens, and the system Back walks the same steps the page's Back does.
import { cleanup, fireEvent, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import { ProtocolError } from "@/shared/api";
import { pageOf, space } from "@/test/fakeSpace";
import {
  button,
  desktop,
  element,
  mobile,
  openPlugins,
  panelText,
  renderApp,
  rosterRow,
  setViewWidth,
  useView,
} from "@/test/view";
import { workspaceTrigger } from "@/test/workspace";
import { openComputer, openComputers } from "./App.manage.testkit";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

// Mobile navigation tests only assert Screen mount/unmount across history
// steps; stubbing ScreenPanel keeps jsdom free of noVNC TLS & ResizeObserver
// errors.
vi.mock("@/pages/chat/ui/ScreenPanel", () => ({
  default: () => <section class="screen" />,
}));

// Opens the account menu and chooses Settings on the screen it is on.
function openSettings(view: ReturnType<typeof renderApp>) {
  flush(() => fireEvent.click(element(view, ".roster__account")));
  // The account menu always names the dialog "Settings"; the Space menu keeps
  // its own direct "Space settings" entry.
  flush(() => fireEvent.click(button(view, "Settings")));
}

describe("the mobile client", () => {
  useView();

  it("opens a Chat from the roster as a history entry that Back closes", async () => {
    history.replaceState(null, "");
    mobile();
    const view = renderApp();

    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    expect(view.baseElement.querySelector(".app--detail")).toBeNull();
    const before = history.length;

    fireEvent.click(rosterRow(view, "Scout"));
    await waitFor(() => expect(view.baseElement.querySelector(".app--detail")).toBeTruthy());
    expect(history.state?.chat).toBe(space.chat.id);
    // A push, not a replace, so the entry has somewhere to go back to.
    expect(history.length).toBe(before + 1);

    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".app--detail")).toBeNull());
    expect(rosterRow(view, "Scout")).toBeTruthy();

    // Forward reopens the Chat its entry names.
    history.forward();
    await waitFor(() => expect(view.baseElement.querySelector(".app--detail")).toBeTruthy());
  });

  it("keeps language and device push controls out of the phone roster", async () => {
    history.replaceState(null, "");
    mobile();
    const view = renderApp();

    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    expect(view.baseElement.querySelector(".roster .locale-switch")).toBeNull();
    expect(view.baseElement.querySelector(".roster .notify")).toBeNull();
    expect(workspaceTrigger(view).getAttribute("aria-expanded")).toBe("false");
    expect(element(view, ".roster__foot").querySelectorAll("button")).toHaveLength(2);

    // The wide desktop browser footer adds the ambient Get the app icon beside
    // account and Workspace, while still keeping language and push controls out.
    setViewWidth(1024);
    flush();
    expect(view.baseElement.querySelector(".roster .locale-switch")).toBeNull();
    expect(view.baseElement.querySelector(".roster .notify")).toBeNull();
    expect(workspaceTrigger(view).getAttribute("aria-expanded")).toBe("false");
    expect(element(view, ".roster__foot").querySelectorAll("button")).toHaveLength(3);
  });

  it("opens the New Bot keyboard shortcut as a sheet from a narrow Chat", async () => {
    history.replaceState({ chat: space.chat.id, view: "chats" }, "");
    mobile();
    const view = renderApp();
    await waitFor(() => expect(element(view, ".chat__name")).toBeTruthy());
    fireEvent.keyDown(element(view, ".chat__name"), { key: "n", ctrlKey: true, altKey: true });
    // On a phone the form rises from the bottom as a modal sheet, and the
    // name field takes the focus inside it.
    await waitFor(() =>
      expect(document.activeElement).toBe(document.querySelector('[name="bot_name"]')),
    );
    const sheet = document.querySelector<HTMLElement>(".roster-create");
    expect(sheet?.getAttribute("role")).toBe("dialog");
    expect(sheet?.getAttribute("aria-modal")).toBe("true");
    expect(view.baseElement.querySelector(".app--detail")).toBeNull();
    expect(history.state?.chat).toBeNull();
    // Escape closes the sheet and returns the focus to the roster's plus.
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(document.querySelector(".roster-create")).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.baseElement.querySelector(".roster__new")),
    );
  });

  it("lets phone Back leave picture and template pages without losing the New Bot draft", async () => {
    history.replaceState(null, "");
    mobile();
    const view = renderApp();
    const root = within(view.baseElement);
    await waitFor(() => expect(element(view, ".roster__new")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".roster__new")));
    flush(() => fireEvent.click(button(view, "New Bot")));
    const name = () =>
      view.baseElement.querySelector<HTMLInputElement>('.roster-create [name="bot_name"]');
    const input = await root.findByRole("textbox", { name: "Name" });
    expect(document.activeElement).not.toBe(input);
    flush(() => fireEvent.input(input, { target: { value: "Mira" } }));

    for (const [entry, heading] of [
      ["Change picture", "Change picture"],
      ["From template", "Create from template"],
    ] as const) {
      flush(() => fireEvent.click(root.getByRole("button", { name: entry })));
      await root.findByRole("heading", { name: heading });
      history.back();
      await waitFor(() => expect(name()?.value).toBe("Mira"));
      expect(root.queryByRole("alertdialog")).toBeNull();
    }
    history.back();
    const prompt = await root.findByRole("alertdialog");
    flush(() => fireEvent.click(within(prompt).getByRole("button", { name: "Discard" })));
    await waitFor(() => expect(name()).toBeNull());
    expect(history.state?.nehaDialog).toBeUndefined();
    // Forward can revisit the entry, but cannot restore a discarded draft or
    // leave Android thinking an invisible dialog is on top of the roster.
    const forward = new Promise<void>((resolve) => {
      window.addEventListener("popstate", () => resolve(), { once: true });
    });
    history.forward();
    await forward;
    expect(name()).toBeNull();
    expect(history.state?.nehaDialog).toBeUndefined();
    expect(space.asked).not.toContain("bot_create");
  });

  it("keeps the New Bot sheet while its create is on its way", async () => {
    history.replaceState(null, "");
    mobile();
    space.chats = [];
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__new")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".roster__new")));
    flush(() => fireEvent.click(button(view, "New Bot")));
    await waitFor(() => expect(document.querySelector(".roster-create")).toBeTruthy());
    // The form is read through its own dialog root, which the sheet shares.
    const sheet = () => document.querySelector<HTMLElement>(".roster-create");
    const name = () => sheet()?.querySelector<HTMLInputElement>('[name="bot_name"]');
    const create = () => sheet()?.querySelector<HTMLButtonElement>(".btn--primary");
    await waitFor(() => expect(name()).toBeTruthy());
    flush(() => fireEvent.input(name() as HTMLInputElement, { target: { value: "Nova" } }));
    await waitFor(() => expect(create()?.disabled).toBe(false));
    // A create the Space has taken cannot be left: Escape does nothing until
    // the Space has answered.
    space.refuse.bot_create = new ProtocolError("failed_precondition", "connect a Provider first");
    space.holdCreates();
    flush(() => fireEvent.click(create() as HTMLButtonElement));
    await waitFor(() => expect(space.asked).toContain("bot_create"));
    vi.useFakeTimers();
    try {
      fireEvent.keyDown(document, { key: "Escape" });
      await vi.advanceTimersByTimeAsync(50);
    } finally {
      vi.useRealTimers();
    }
    expect(sheet()).toBeTruthy();
    // Once the Space has refused, the name is a draft. Leaving it requires
    // confirmation and gives the focus back to the plus.
    space.releaseCreates();
    await waitFor(() => expect(sheet()?.querySelector('[role="alert"]')).toBeTruthy());
    fireEvent.keyDown(document, { key: "Escape" });
    const confirmation = await within(view.baseElement).findByRole("alertdialog");
    expect(name()?.value).toBe("Nova");
    flush(() => fireEvent.click(within(confirmation).getByRole("button", { name: "Discard" })));
    await waitFor(() => expect(sheet()).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".roster__new")));
  });

  it("moves an open New Bot form into the sheet when the viewport narrows", async () => {
    history.replaceState(null, "");
    desktop();
    space.chats = [];
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__new")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".roster__new")));
    flush(() => fireEvent.click(button(view, "New Bot")));
    await waitFor(() => expect(document.querySelector(".dialog.roster-create")).toBeTruthy());
    // The same dialog crosses the breakpoint as the window narrows: CSS turns
    // it into the bottom sheet without remounting the form or losing its name.
    mobile();
    expect(document.querySelector(".roster-create")).toBeTruthy();
    await waitFor(() =>
      expect(document.activeElement).toBe(
        document.querySelector('.roster-create [name="bot_name"]'),
      ),
    );
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(document.querySelector(".roster-create")).toBeNull());
  });

  it("restores an open Chat from its history entry after a reload", async () => {
    history.replaceState({ chat: space.chat.id, view: "chats", section: null, bot: null }, "");
    const before = history.length;
    mobile();
    const view = renderApp();

    await waitFor(() => expect(view.baseElement.querySelector(".app--detail")).toBeTruthy());
    expect(history.state?.chat).toBe(space.chat.id);
    expect(history.length).toBe(before);
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
  });

  it("returns a restored Bot details screen to the Chats list when its Bot is gone", async () => {
    history.replaceState(
      { chat: space.chat.id, view: "bots", bot: "bot-that-left", section: null },
      "",
    );
    mobile();
    const view = renderApp();

    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
    expect(history.state?.view).toBe("chats");
    expect(history.state?.bot ?? null).toBeNull();
    expect(view.baseElement.querySelector(".bot-panel")).toBeNull();
  });

  it("opens a Desktop's Chat and Screen without Back returning to Settings", async () => {
    history.replaceState(null, "");
    mobile();
    space.hostedComputer.space = false;
    space.hostedComputer.screen = true;
    space.hostedComputer.online = true;
    space.bot.computer = "p5";
    space.computersCapability = {
      hosted_computers: true,
      limit: 3,
      used: 0,
      space_limit: 10,
      space_used: 0,
      always_on: false,
    };
    const view = renderApp();

    await openComputers(view);
    await openComputer(view, "p5");
    const detail = element<HTMLElement>(view, ".computers-detail");
    flush(() => fireEvent.click(within(detail).getByRole("button", { name: /Scout/ })));
    fireEvent.click(within(detail).getByRole("button", { name: "Open Scout's screen" }));

    // The Settings entry became the Chat entry, so the system Back leaves the
    // Chat for the screen before Settings rather than reopening the dialog.
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
    await waitFor(() => expect(view.baseElement.querySelector(".chat__screen--open")).toBeTruthy());
    expect(history.state?.settings).toBe(false);

    // The screen is a history step of its own: Back closes it first and keeps
    // the Chat, and the next Back leaves the Chat for the roster.
    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".screen")).toBeNull());
    expect(view.baseElement.querySelector(".app--detail")).toBeTruthy();
    expect(view.baseElement.querySelector(".settings")).toBeNull();

    // Forward opens the same room again, so the step and the browser agree.
    history.forward();
    await waitFor(() => expect(view.baseElement.querySelector(".screen")).toBeTruthy());
    expect(view.baseElement.querySelector(".settings")).toBeNull();

    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".screen")).toBeNull());
    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".app--detail")).toBeNull());
    expect(view.baseElement.querySelector(".settings")).toBeNull();
  });

  it("opens the Chat and Message a notification names", async () => {
    space.messages = [
      {
        id: "m1",
        chat: space.chat.id,
        author: { kind: "bot", id: space.bot.id },
        acting: space.account.id,
        text: "Done.",
        at: "2026-01-01T00:00:00.000Z",
        seq: "1",
        run: null,
        file: null,
      },
    ];
    history.replaceState(null, "", `/?chat=${space.chat.id}&message=m1`);
    mobile();
    const scroll = vi.fn();
    const original = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = scroll as unknown as typeof Element.prototype.scrollIntoView;
    const view = renderApp();

    try {
      await waitFor(() => expect(view.baseElement.querySelector(".app--detail")).toBeTruthy());
      expect(history.state?.chat).toBe(space.chat.id);
      expect(location.search).toBe("");
      await waitFor(() =>
        expect(view.baseElement.querySelector('[data-message="m1"]')).toBeTruthy(),
      );
      await waitFor(() => expect(scroll).toHaveBeenCalled());
    } finally {
      if (original) Element.prototype.scrollIntoView = original;
    }
    history.replaceState(null, "", "/");
  });

  it("closes a Page viewer before the Chat when Android steps Back", async () => {
    history.replaceState(null, "");
    mobile();
    const page = pageOf();
    space.pages = [page];
    space.showPageCard({ page: page.id, version: page.current_version }, page);
    const view = renderApp();

    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(element(view, "button.page-card")).toBeTruthy());
    const trigger = element<HTMLButtonElement>(view, "button.page-card");
    trigger.focus();
    flush(() => fireEvent.click(element(view, "button.page-card")));
    await waitFor(() => expect(element(view, ".page-viewer")).toBeTruthy());
    expect(history.state?.nehaOverlay).toMatchObject({ kind: "page", page: page.id });

    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".page-viewer")).toBeNull());
    expect(element(view, ".chat__name-text").textContent).toBe("Scout");
    expect(history.state?.chat).toBe(space.chat.id);
    expect(document.activeElement).toBe(trigger);

    history.forward();
    await waitFor(() => expect(element(view, ".page-viewer")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".page-viewer__head .icon-btn")));
    await waitFor(() => expect(view.baseElement.querySelector(".page-viewer")).toBeNull());

    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".app--detail")).toBeNull());
    expect(rosterRow(view, "Scout")).toBeTruthy();
  });

  it("closes a Page viewer from its own control on a phone", async () => {
    history.replaceState(null, "");
    mobile();
    const page = pageOf();
    space.pages = [page];
    space.showPageCard({ page: page.id, version: page.current_version }, page);
    const view = renderApp();

    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(element(view, "button.page-card")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "button.page-card")));
    await waitFor(() => expect(element(view, ".page-viewer")).toBeTruthy());

    flush(() => fireEvent.click(element(view, ".page-viewer__head .icon-btn")));
    await waitFor(() => expect(view.baseElement.querySelector(".page-viewer")).toBeNull());
    expect(element(view, ".chat__name-text").textContent).toBe("Scout");
    expect(history.state?.chat).toBe(space.chat.id);
  });

  it("consumes a phone overlay step after the window becomes wide", async () => {
    history.replaceState(null, "");
    mobile();
    const page = pageOf();
    space.pages = [page];
    space.showPageCard({ page: page.id, version: page.current_version }, page);
    const view = renderApp();

    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(element(view, "button.page-card")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "button.page-card")));
    await waitFor(() => expect(element(view, ".page-viewer")).toBeTruthy());

    setViewWidth(1024);
    flush();
    flush(() => fireEvent.click(element(view, ".page-viewer__head .icon-btn")));
    await waitFor(() => expect(view.baseElement.querySelector(".page-viewer")).toBeNull());
    expect(history.state?.chat).toBe(space.chat.id);
    expect(history.state?.nehaOverlay ?? null).toBeNull();
  });

  it("restores an open Page viewer after the client remounts", async () => {
    history.replaceState(null, "");
    mobile();
    const page = pageOf();
    space.pages = [page];
    space.showPageCard({ page: page.id, version: page.current_version }, page);
    const opened = renderApp();

    await waitFor(() => expect(rosterRow(opened, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(opened, "Scout")));
    await waitFor(() => expect(element(opened, "button.page-card")).toBeTruthy());
    flush(() => fireEvent.click(element(opened, "button.page-card")));
    await waitFor(() => expect(element(opened, ".page-viewer")).toBeTruthy());

    cleanup();
    const view = renderApp();
    await waitFor(() => expect(element(view, ".page-viewer")).toBeTruthy());
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
    flush(() => fireEvent.click(element(view, ".page-viewer__head .icon-btn")));
    await waitFor(() => expect(view.baseElement.querySelector(".page-viewer")).toBeNull());
    expect(history.state?.nehaOverlay ?? null).toBeNull();
  });

  it("restores the screen its history entry names after a reload", async () => {
    // A phone reloads into the screen it was on rather than into the Chat behind
    // it: the entry names the surface and what was open inside it, and restoring
    // it takes no step of its own, so the stack keeps its length and its Back
    // returns to the screen before.
    history.replaceState(null, "");
    mobile();
    const opened = renderApp();

    await waitFor(() => expect(rosterRow(opened, "Scout")).toBeTruthy());
    fireEvent.click(rosterRow(opened, "Scout"));
    await waitFor(() => expect(opened.container.querySelector(".app--detail")).toBeTruthy());
    openSettings(opened);
    await waitFor(() => expect(element(opened, ".settings__nav")).toBeTruthy());
    flush(() => fireEvent.click(button(opened, "Models")));
    await waitFor(() => expect(panelText(opened, "Models")).toBeTruthy());
    const before = history.length;

    // The reload: a fresh client over the history the steps left behind.
    cleanup();
    const view = renderApp();

    await waitFor(() => expect(panelText(view, "Models")).toBeTruthy());
    expect(element(view, ".app").className).toContain("app--detail");
    // The restore wrote no entry of its own.
    expect(history.length).toBe(before);

    // The sheet is one step, so the system Back closes it over the Chat; the
    // pane's own Back is what returns to the list.
    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
    expect(element(view, ".chat__name-text").textContent).toBe("Scout");
  });

  it("opens and closes a Screen from a Chat the entry restored", async () => {
    // Opening the screen writes a step this client can recognize, so Back
    // closes it and Forward opens it again.
    history.replaceState({ chat: space.chat.id }, "");
    space.hostedComputer.space = false;
    space.hostedComputer.screen = true;
    space.hostedComputer.online = true;
    space.bot.computer = "p5";
    mobile();
    const view = renderApp();

    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
    const toggle = view.baseElement.querySelector<HTMLButtonElement>(".chat__screen");
    if (toggle === null) throw new Error("no Screen control in the Chat header");
    fireEvent.click(toggle);

    await waitFor(() => expect(view.baseElement.querySelector(".screen")).toBeTruthy());
    expect(history.state?.chat).toBe(space.chat.id);

    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".screen")).toBeNull());
    expect(view.baseElement.querySelector(".app--detail")).toBeTruthy();

    history.forward();
    await waitFor(() => expect(view.baseElement.querySelector(".screen")).toBeTruthy());
  });

  it("restores the older Computers history as Computers", async () => {
    history.replaceState(
      { chat: space.chat.id, view: "chats", settings: true, section: "computers", bot: null },
      "",
    );
    const before = history.length;
    mobile();
    const view = renderApp();

    await waitFor(() => expect(panelText(view, "Computers")).toBeTruthy());
    expect(element(view, ".dialog__title").textContent).toBe("Computers");
    expect(history.state?.section).toBe("computers");
    expect(view.baseElement.querySelector('[name="pairing_code"]')).toBeNull();
    // Restoring the older entry adds no history step of its own.
    expect(history.length).toBe(before);
    const settings = within(element<HTMLElement>(view, ".settings"));
    flush(() => fireEvent.click(settings.getByRole("button", { name: "Add your own computer" })));
    flush(() => fireEvent.click(settings.getByRole("button", { name: /command line/i })));
    expect(view.baseElement.querySelector('[name="pairing_code"]')).toBeTruthy();
    expect(view.baseElement.querySelector('[name="desktop_quotas_per_user"]')).toBeNull();
    await waitFor(() => expect(history.state?.nehaSettingsSubpage?.depth).toBe(2));
  });

  it("restores the Space Computers history without adding a step", async () => {
    space.computersCapability = {
      hosted_computers: true,
      limit: 3,
      used: 1,
      space_limit: 10,
      space_used: 1,
      always_on: false,
    };
    history.replaceState(
      {
        chat: space.chat.id,
        view: "chats",
        settings: true,
        section: "space-computers",
        bot: null,
      },
      "",
    );
    const before = history.length;
    mobile();
    const view = renderApp();

    await waitFor(() => expect(view.baseElement.querySelector(".admin-computers")).toBeTruthy());
    expect(element(view, ".dialog__title").textContent).toBe("Computers");
    expect(history.state?.section).toBe("space-computers");
    expect(panelText(view, "Hosted Computers")).toContain("Hosted Computer limits");
    expect(view.baseElement.querySelector('[name="computer_name"]')).toBeNull();
    expect(space.asked).toContain("computer_admin_inventory");
    expect(history.length).toBe(before);
  });

  it("gives a wide-window Chat an entry when the window becomes narrow", async () => {
    history.replaceState(null, "");
    let narrow = false;
    const listeners = new Set<(event: { matches: boolean }) => void>();
    Object.defineProperty(window, "matchMedia", {
      writable: true,
      value: (query: string) => ({
        get matches() {
          return narrow;
        },
        media: query,
        addEventListener: (_type: string, listener: (event: { matches: boolean }) => void) => {
          listeners.add(listener);
        },
        removeEventListener: (_type: string, listener: (event: { matches: boolean }) => void) => {
          listeners.delete(listener);
        },
      }),
    });
    const view = renderApp();

    await waitFor(() => expect(view.baseElement.querySelector(".app--detail")).toBeTruthy());
    expect(history.state?.chat ?? null).toBeNull();

    narrow = true;
    for (const listener of listeners) listener({ matches: true });
    await waitFor(() => expect(history.state?.chat).toBe(space.chat.id));
  });

  it("closes the sheet from the phone's history as its Close control does", async () => {
    // The Settings dialog is one step of the phone's history, whatever pane it
    // shows: the system Back closes it over the Chat it was opened from, and the
    // next Back closes that Chat. The pane's own Back returns to the list.
    history.replaceState(null, "");
    mobile();
    const view = renderApp();

    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    fireEvent.click(rosterRow(view, "Scout"));
    await waitFor(() => expect(view.baseElement.querySelector(".app--detail")).toBeTruthy());

    openSettings(view);
    await waitFor(() => expect(element(view, ".settings__nav")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Models")));
    await waitFor(() => expect(panelText(view, "Models")).toBeTruthy());

    // The pane's Back returns to the list within the same step.
    flush(() => fireEvent.click(element(view, ".settings__back")));
    await waitFor(() => expect(element(view, ".settings__nav")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Models")));
    await waitFor(() => expect(panelText(view, "Models")).toBeTruthy());

    // The system Back closes the sheet over the Chat it was opened from.
    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
    expect(element(view, ".chat__name-text").textContent).toBe("Scout");
    expect(history.state?.chat).toBe(space.chat.id);

    // And the one after that closes the Chat, the way a Chat with no surface
    // behind it does.
    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".app--detail")).toBeNull());
    expect(history.state?.chat ?? null).toBeNull();
    expect(rosterRow(view, "Scout")).toBeTruthy();
  });

  it("keeps the phone Chat header's floating controls reachable and working", async () => {
    // The phone header floats a Back circle, the Bot's name pill, and the
    // waiting and Stop controls. Each one keeps the behavior it had: Back
    // returns to the roster, the name opens the Bot's details, the waiting pill
    // leads to the Card, and Stop ends the followed Run.
    history.replaceState(null, "");
    mobile();
    space.messages.push({
      id: "m1",
      chat: space.chat.id,
      author: { kind: "user", id: space.account.id },
      acting: null,
      text: "write it",
      at: "2026-01-01T00:00:00.000Z",
      seq: "1",
      run: "r1",
      file: null,
    });
    space.runs.r1 = { status: "waiting", approval: "a1" };
    space.statuses[space.chat.id] = "waiting";
    space.activeRuns[space.chat.id] = "r1";
    space.approvals.push({
      approval: "a1",
      run: "r1",
      bot: space.bot.id,
      chat: space.chat.id,
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "printf hi > a.txt",
      reason: "first_use_local",
      rule: null,
    });
    const view = renderApp();

    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(view.baseElement.querySelector(".app--detail")).toBeTruthy());
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
    await waitFor(() => expect(view.baseElement.querySelector(".chat__loading")).toBeNull());

    // The identity pill carries the picture and the name as one target; the
    // controls float beside it.
    const identity = element(view, ".chat__identity");
    expect(identity.querySelector(".chat__avatar")).toBeTruthy();
    expect(identity.querySelector(".chat__name-text")?.textContent).toBe("Scout");
    const identityButtons = identity.querySelectorAll("button");
    expect(identityButtons).toHaveLength(1);
    expect(identityButtons[0]).toBe(identity.querySelector(".chat__name"));
    expect(identity.querySelector(".chat__name .chat__avatar")).toBeTruthy();
    expect(identity.querySelector(".chat__name-chev")).toBeNull();
    expect(view.getByRole("button", { name: "Approval needed" })).toBeTruthy();
    expect(element(view, ".chat__stop")).toBeTruthy();

    // The waiting pill leads to the Card that asked.
    const scrolled: string[] = [];
    const original = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = function scrollIntoView() {
      scrolled.push(this.getAttribute("data-approval") ?? "");
    };
    try {
      await waitFor(() => expect(view.baseElement.querySelector(".approval")).toBeTruthy());
      flush(() => fireEvent.click(view.getByRole("button", { name: "Approval needed" })));
      await waitFor(() => expect(scrolled).toContain("a1"));
    } finally {
      if (original) Element.prototype.scrollIntoView = original;
    }

    // Stop ends the Run without answering its approval.
    flush(() => fireEvent.click(element(view, ".chat__stop")));
    await waitFor(() => expect(space.stoppedRuns).toEqual(["r1"]));
    expect(space.decisions).toEqual([]);

    // The name opens the overview without reading the settings page. A gear
    // pushes settings above that overview; system Back restores each surface.
    flush(() => fireEvent.click(element(view, ".chat__name")));
    await waitFor(() => expect(element(view, ".computer__settings")).toBeTruthy());
    expect(view.container.querySelector(".bot-panel")).toBeNull();
    expect(history.state.view).toBe("bot-overview");
    expect(element(view, ".chat-pane").hasAttribute("inert")).toBe(true);
    flush(() => fireEvent.click(element(view, ".computer__settings")));
    await waitFor(() => expect(element(view, ".bot-panel .page__back")).toBeTruthy());
    const memory = await waitFor(() => element(view, '[data-bot-tab="memory"]'));
    flush(() => fireEvent.click(memory));
    await waitFor(() => expect(element(view, '[data-bot-page="memory"]')).toBeTruthy());
    history.back();
    await waitFor(() => expect(element(view, "[data-bot-home]")).toBeTruthy());
    history.forward();
    await waitFor(() => expect(element(view, '[data-bot-page="memory"]')).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".bot-panel .page__back")));
    await waitFor(() => expect(element(view, "[data-bot-home]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".bot-panel .page__back")));
    await waitFor(() => expect(element(view, ".computer__settings")).toBeTruthy());
    history.back();
    await waitFor(() => expect(view.container.querySelector(".computer")).toBeNull());
    expect(element(view, ".chat-pane").hasAttribute("inert")).toBe(false);

    // Back returns to the roster, which is the phone's home surface.
    flush(() => fireEvent.click(element(view, ".chat__back")));
    await waitFor(() => expect(view.baseElement.querySelector(".app--detail")).toBeNull());
    expect(rosterRow(view, "Scout")).toBeTruthy();
  });

  it("keeps the phone header's navigation target when a Bot name is long", async () => {
    // A long name truncates inside the name pill; it must not shrink Back or
    // stretch the pill over the state controls. The stylesheet contract test
    // pins the phone band's sizes, and this test proves the long name still renders in
    // the one pill target between Back and the controls.
    const longName = "Board Preparation and Weekly Review Assistant";
    space.bot.name = longName;
    // The header is at its busiest: the waiting pill and Stop join Back and the
    // long name on the phone's one line.
    space.messages.push({
      id: "m1",
      chat: space.chat.id,
      author: { kind: "user", id: space.account.id },
      acting: null,
      text: "write it",
      at: "2026-01-01T00:00:00.000Z",
      seq: "1",
      run: "r1",
      file: null,
    });
    space.runs.r1 = { status: "waiting", approval: "a1" };
    space.statuses[space.chat.id] = "waiting";
    space.activeRuns[space.chat.id] = "r1";
    space.approvals.push({
      approval: "a1",
      run: "r1",
      bot: space.bot.id,
      chat: space.chat.id,
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "printf hi > a.txt",
      reason: "first_use_local",
      rule: null,
    });
    history.replaceState(null, "");
    mobile();
    const view = renderApp();

    await waitFor(() => expect(rosterRow(view, longName)).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, longName)));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe(longName));
    await waitFor(() => expect(view.baseElement.querySelector(".chat__loading")).toBeNull());

    const identity = element(view, ".chat__identity");
    expect(identity.querySelector(".chat__avatar")).toBeTruthy();
    expect(identity.querySelector(".chat__name-text")?.textContent).toBe(longName);
    // Back stays in the header next to the pill, and the pill is one target
    // holding the picture and the truncated name, even while the controls wait
    // beside it.
    expect(element(view, ".chat__back")).toBeTruthy();
    expect(view.getByRole("button", { name: "Approval needed" })).toBeTruthy();
    expect(element(view, ".chat__stop")).toBeTruthy();
    expect(identity.querySelectorAll("button")).toHaveLength(1);
    expect(identity.parentElement?.classList.contains("chat__head")).toBe(true);
  });

  it("keeps the phone composer's +, pill field, and send control, and sends on Enter", async () => {
    // The `+` floats beside the pill input and the send circle sits inside it;
    // Shift+Enter still inserts a line, and Enter sends.
    history.replaceState(null, "");
    mobile();
    const view = renderApp();

    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(view.baseElement.querySelector("form.composer")).toBeTruthy());
    await waitFor(() => expect(space.handlers).not.toBeNull());
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
    expect(
      view.baseElement.querySelector("form.composer")?.classList.contains("composer--idle"),
    ).toBe(true);

    const field = element(view, ".composer__field");
    const textarea = field.querySelector<HTMLTextAreaElement>("textarea.composer__input");
    if (!textarea) throw new Error("no field inside the composer's pill");
    expect(field.querySelector(".composer__send")).toBeTruthy();
    expect(element(view, ".composer__attach")).toBeTruthy();
    // The phone composer asks the Bot, as the iOS app does; the wide one
    // still offers to write a Message.
    expect(textarea.placeholder).toBe("Ask Scout");
    setViewWidth(1024);
    await waitFor(() => expect(textarea.placeholder).toBe("Message Scout…"));

    flush(() => fireEvent.input(textarea, { target: { value: "plan the release" } }));
    fireEvent.keyDown(textarea, { key: "Enter", shiftKey: true });
    expect(space.sent).toHaveLength(0);

    fireEvent.keyDown(textarea, { key: "Enter" });
    await waitFor(() => expect(space.sent).toHaveLength(1));
  });

  it("walks the unified Plugins page back out of the phone's history", async () => {
    // Plugins is one history step. Choosing Added rewrites that step, so system
    // Back leaves the page for the roster rather than walking an old second
    // library view.
    history.replaceState(null, "");
    mobile();
    const view = renderApp();

    await openPlugins(view);
    expect(history.state?.view).toBe("plugins");
    expect(history.state?.pluginsTab).toBe("discover");

    const manage = await waitFor(() => element(view, '[data-plugins-tab-button="added"]'));
    flush(() => fireEvent.click(manage));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy(),
    );
    expect(history.state?.view).toBe("plugins");
    expect(history.state?.pluginsTab).toBe("added");
    await waitFor(() => expect(space.asked).toContain("skill_list"));

    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".library")).toBeNull());
    expect(rosterRow(view, "Scout")).toBeTruthy();

    await openPlugins(view);
    await waitFor(() => expect(history.state?.view).toBe("plugins"));
    expect(view.baseElement.querySelector("[data-plugins-resize]")).toBeNull();
    // The phone's root page has one close control, not a second Back chevron.
    expect(view.baseElement.querySelector("[data-plugins-back]")).toBeNull();
    flush(() => fireEvent.click(element(view, "[data-plugins-close]")));
    await waitFor(() => expect(view.baseElement.querySelector(".library-frame")).toBeNull());
    expect(history.state?.view).not.toBe("plugins");
  });

  it("restores either legacy library route into Plugins without losing its tab", async () => {
    history.replaceState({ chat: null, view: "skills", section: null, bot: null }, "");
    mobile();
    const skills = renderApp();
    await waitFor(() => expect(element(skills, ".library__head h1").textContent).toBe("Plugins"));
    await waitFor(() =>
      expect(skills.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy(),
    );
    expect(space.asked).toContain("skill_list");
    cleanup();

    history.replaceState({ chat: null, view: "integrations", section: null, bot: null }, "");
    const integrations = renderApp();
    await waitFor(() =>
      expect(element(integrations, ".library__head h1").textContent).toBe("Plugins"),
    );
    await waitFor(() =>
      expect(integrations.baseElement.querySelector('[data-plugins-tab="discover"]')).toBeTruthy(),
    );
    expect(space.asked).toContain("plugin_browse");
  });

  it("restores a library view from its history entry after a reload", async () => {
    // A legacy Skills entry reloads into Plugins → Added and reads its list.
    history.replaceState({ chat: null, view: "skills", section: null, bot: null }, "");
    const before = history.length;
    mobile();
    const view = renderApp();

    await waitFor(() => expect(element(view, ".library__head h1").textContent).toBe("Plugins"));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy(),
    );
    await waitFor(() => expect(space.asked).toContain("skill_list"));
    // The restore wrote no entry of its own.
    expect(history.length).toBe(before);
  });

  it("takes a management pane's Back and the system Back as one step", async () => {
    // The pane's Back and the system Back act on one step: the pane's Back
    // rewrites the sheet's entry to the list, and the system Back then closes
    // the sheet rather than stepping through another one.
    history.replaceState(null, "");
    mobile();
    const view = renderApp();

    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    fireEvent.click(rosterRow(view, "Scout"));
    await waitFor(() => expect(view.baseElement.querySelector(".app--detail")).toBeTruthy());

    openSettings(view);
    await waitFor(() => expect(element(view, ".settings__nav")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Computers")));
    await waitFor(() => expect(panelText(view, "Computers")).toBeTruthy());

    // The page's Back leaves the section for the list of sections.
    flush(() => fireEvent.click(element(view, ".settings__back")));
    await waitFor(() => expect(element(view, ".settings__nav")).toBeTruthy());

    // And the system Back closes the sheet over the Chat it was opened from.
    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
    expect(view.baseElement.querySelector(".app--detail")).toBeTruthy();
    expect(history.state?.chat).toBe(space.chat.id);
  });

  it("keeps the narrow first-run roster with the pairing card instead of setup", async () => {
    // Without a Bot or a Chat the phone's home is the roster; the main area
    // holds the pairing card rather than a full-screen setup page.
    space.providers = [];
    space.models = [];
    space.chats = [];
    history.replaceState(null, "");
    mobile();
    const view = renderApp();

    await waitFor(() => expect(element(view, ".roster")).toBeTruthy());
    expect(element(view, ".app").className).toBe("app");
    expect(element(view, ".empty-state__title").textContent).toBe("No Bots yet");
    expect(view.baseElement.querySelector("[data-chat-pairing]")).toBeTruthy();
    expect(view.baseElement.textContent).not.toContain("Select a Chat to open it.");

    // The phone's own roster home carries the same pairing action. Tapping it
    // opens Settings → Computers in the pairing-add flow.
    const open = element<HTMLButtonElement>(view, "[data-open-computers]");
    expect(open.textContent).toBe("Add a computer");
    flush(() => fireEvent.click(open));
    await waitFor(() => expect(view.baseElement.querySelector(".computers-add")).toBeTruthy());
  });

  it("offers the home-screen hint once after a browser connect", async () => {
    history.replaceState(null, "");
    mobile();
    sessionStorage.setItem("neha.connect.homeScreenHint", "1");
    const view = renderApp();
    try {
      await waitFor(() => expect(view.getByText(/Add Neha to your home screen/)).toBeTruthy());
      // The mark is this visit's: taking it leaves nothing for a later page.
      expect(sessionStorage.getItem("neha.connect.homeScreenHint")).toBeNull();

      flush(() => fireEvent.click(view.getByRole("button", { name: "Dismiss" })));
      await waitFor(() => expect(view.queryByText(/Add Neha to your home screen/)).toBeNull());
      expect(localStorage.getItem("neha.connect.homeScreenHint.dismissed")).toBe("1");
    } finally {
      localStorage.removeItem("neha.connect.homeScreenHint.dismissed");
      sessionStorage.clear();
    }
  });

  it("dismisses the home-screen hint automatically when appinstalled fires", async () => {
    history.replaceState(null, "");
    mobile();
    sessionStorage.setItem("neha.connect.homeScreenHint", "1");
    const view = renderApp();
    try {
      await waitFor(() => expect(view.getByText(/Add Neha to your home screen/)).toBeTruthy());
      const { installPromptCapture, resetInstallPrompt } = await import("@/shared/lib/browser");
      installPromptCapture(window);
      try {
        flush(() => {
          window.dispatchEvent(new Event("appinstalled"));
        });
        await waitFor(() => expect(view.queryByText(/Add Neha to your home screen/)).toBeNull());
        expect(localStorage.getItem("neha.connect.homeScreenHint.dismissed")).toBe("1");
      } finally {
        resetInstallPrompt();
      }
    } finally {
      localStorage.removeItem("neha.connect.homeScreenHint.dismissed");
      sessionStorage.clear();
    }
  });

  it("keeps the home-screen hint visible when a wide window opens the Primary Bot", async () => {
    history.replaceState(null, "");
    desktop();
    sessionStorage.setItem("neha.connect.homeScreenHint", "1");
    const view = renderApp();
    try {
      // A wide workspace opens the Primary Bot's Chat on its own, so the hint
      // lives in the roster beside it rather than on an empty home surface.
      await waitFor(() => expect(view.baseElement.querySelector(".chat")).toBeTruthy());
      await waitFor(() => expect(view.getByText(/Add Neha to your home screen/)).toBeTruthy());
      expect(view.baseElement.querySelector(".roster .connect-hint")).toBeTruthy();
      expect(sessionStorage.getItem("neha.connect.homeScreenHint")).toBeNull();
    } finally {
      sessionStorage.clear();
    }
  });

  it("steps back through Settings subpages with the top Back and the system Back", async () => {
    history.replaceState(null, "");
    mobile();
    const view = renderApp();
    await openComputers(view);
    await openComputer(view, "p1");
    await waitFor(() => expect(history.state?.nehaSettingsSubpage?.depth).toBe(1));

    // The top Back steps out of the Computer page, leaving Settings open.
    flush(() => fireEvent.click(element(view, ".settings .dialog__head .settings__back")));
    await waitFor(() => expect(view.baseElement.querySelector(".computers-detail")).toBeNull());
    expect(view.baseElement.querySelector(".settings")).toBeTruthy();
    expect(history.state?.nehaSettingsSubpage).toBeUndefined();

    // Opening Add, then its second step, stacks two more pages.
    flush(() =>
      fireEvent.click(
        within(view.baseElement).getByRole("button", { name: "Add your own computer" }),
      ),
    );
    await waitFor(() => expect(view.baseElement.querySelector(".computers-add")).toBeTruthy());
    await waitFor(() => expect(history.state?.nehaSettingsSubpage?.depth).toBe(1));
    flush(() =>
      fireEvent.click(
        within(view.baseElement).getByRole("button", {
          name: "Pair via command line",
        }),
      ),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('[name="pairing_code"]')).toBeTruthy(),
    );
    await waitFor(() => expect(history.state?.nehaSettingsSubpage?.depth).toBe(2));

    flush(() => fireEvent.click(element(view, ".settings .dialog__head .settings__back")));
    await waitFor(() => expect(view.baseElement.querySelector('[name="pairing_code"]')).toBeNull());
    expect(view.baseElement.querySelector(".computer-guide")).toBeTruthy();
    expect(history.state?.nehaSettingsSubpage?.depth).toBe(1);

    flush(() => fireEvent.click(element(view, ".settings .dialog__head .settings__back")));
    await waitFor(() => expect(view.baseElement.querySelector(".computers-add")).toBeNull());
    expect(view.baseElement.querySelector(".computers-add-trigger")).toBeTruthy();
    expect(history.state?.nehaSettingsSubpage).toBeUndefined();

    // Once no subpage is open, the system Back closes the dialog over the roster.
    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
    expect(rosterRow(view, "Scout")).toBeTruthy();
  });

  it("closes the whole Settings dialog in one step from a subpage", async () => {
    history.replaceState(null, "");
    mobile();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    fireEvent.click(rosterRow(view, "Scout"));
    await waitFor(() => expect(view.baseElement.querySelector(".app--detail")).toBeTruthy());
    openSettings(view);
    await waitFor(() => expect(element(view, ".settings__nav")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Computers")));
    await waitFor(() =>
      expect(view.baseElement.querySelector(".computers-add-trigger")).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(
        within(view.baseElement).getByRole("button", { name: "Add your own computer" }),
      ),
    );
    await waitFor(() => expect(view.baseElement.querySelector(".computers-add")).toBeTruthy());
    flush(() =>
      fireEvent.click(
        within(view.baseElement).getByRole("button", {
          name: "Pair via command line",
        }),
      ),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('[name="pairing_code"]')).toBeTruthy(),
    );
    await waitFor(() => expect(history.state?.nehaSettingsSubpage?.depth).toBe(2));

    flush(() => fireEvent.click(element(view, ".settings .dialog__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".roster__account")));
    // The dialog left all its subpage steps and its own step behind: the Chat
    // stays on screen, and the next Back returns to the roster.
    expect(view.baseElement.querySelector(".app--detail")).toBeTruthy();
    expect(history.state?.chat).toBe(space.chat.id);
    expect(history.state?.settings).toBe(false);
    expect(history.state?.nehaSettingsSubpage).toBeUndefined();
    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".app--detail")).toBeNull());
    expect(rosterRow(view, "Scout")).toBeTruthy();
  });

  it("keeps a pending subpage write open when the system Back is pressed", async () => {
    history.replaceState(null, "");
    mobile();
    const desktop = {
      ...space.hostedComputer,
      id: "d-rename",
      name: "Work",
      space: false,
      screen: true,
      online: false,
      asleep: true,
      starting: false,
    };
    space.computers = [desktop];
    space.computersCapability = {
      hosted_computers: true,
      limit: 3,
      used: 0,
      space_limit: 10,
      space_used: 0,
      always_on: false,
    };
    const release = space.holdCommand("computer_rename");
    try {
      const view = renderApp();
      await openComputers(view);
      await openComputer(view, "d-rename");
      await waitFor(() => expect(history.state?.nehaSettingsSubpage?.depth).toBe(1));

      const menu = element<HTMLButtonElement>(view, '.computers-detail [aria-haspopup="menu"]');
      await waitFor(() => expect(menu.disabled).toBe(false));
      flush(() => fireEvent.click(menu));
      const rename = Array.from(
        document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]'),
      ).find((item) => item.textContent?.trim() === "Rename");
      if (!rename) throw new Error("the Rename menu item is missing");
      flush(() => fireEvent.click(rename));
      const input = await waitFor(() => {
        const found = view.baseElement.querySelector<HTMLInputElement>('[name="computer_rename"]');
        expect(found).toBeTruthy();
        return found as HTMLInputElement;
      });
      flush(() => fireEvent.input(input, { target: { value: "Work 2" } }));
      fireEvent.keyDown(input, { key: "Enter" });
      const back = () =>
        element<HTMLButtonElement>(view, ".settings .dialog__head .settings__back");
      await waitFor(() => expect(back().disabled).toBe(true));

      const push = vi.spyOn(window.history, "pushState");
      history.back();
      await waitFor(() => expect(push).toHaveBeenCalled());
      expect(view.baseElement.querySelector(".computers-detail")).toBeTruthy();
      expect(history.state?.nehaSettingsSubpage?.depth).toBe(1);

      release();
      await waitFor(() =>
        expect(space.computerRenames).toContainEqual({ computer: "d-rename", name: "Work 2" }),
      );
      await waitFor(() => expect(back().disabled).toBe(false));
      flush(() => fireEvent.click(back()));
      await waitFor(() => expect(view.baseElement.querySelector(".computers-detail")).toBeNull());
    } finally {
      release();
    }
  });

  it("unwinds phone subpage history when switching from Connect phone to Channels", async () => {
    history.replaceState(null, "");
    mobile();
    const { api } = await import("@/shared/http");
    vi.spyOn(api, "connectPair").mockResolvedValue({
      nonce: "nonce-1",
      connect_url: "https://phone.space.test/connect?pair=nonce-1",
      expires_in: 300,
    });
    const view = renderApp({
      deployment: {
        deployment_mode: "local",
        address_mode: "single_origin",
        connect_enabled: true,
        external_origin: "https://phone.space.test",
      },
    });
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    openSettings(view);
    await waitFor(() => expect(element(view, ".settings__nav")).toBeTruthy());

    flush(() => fireEvent.click(element(view, '.settings__item[data-section="account"]')));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-phone-connect-open]")).toBeTruthy(),
    );
    flush(() => fireEvent.click(element(view, "[data-phone-connect-open]")));
    await waitFor(() => expect(view.baseElement.querySelector(".phone-connect-page")).toBeTruthy());
    await waitFor(() => expect(history.state?.nehaSettingsSubpage?.depth).toBe(1));

    // Jump straight from the Connect phone subview into Channels.
    flush(() =>
      fireEvent.click(
        within(view.baseElement).getByRole("button", { name: "Chat on WeChat or Telegram" }),
      ),
    );
    await waitFor(() =>
      expect(within(view.baseElement).getByRole("dialog", { name: "Channels" })).toBeTruthy(),
    );
    expect(view.baseElement.querySelector(".phone-connect-page")).toBeNull();
    expect(history.state?.settings).toBe(true);
    expect(history.state?.section).toBe("channels");
    expect(history.state?.nehaSettingsSubpage).toBeUndefined();

    // System Back must close Settings cleanly rather than landing on an
    // orphaned Account entry underneath Channels.
    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
    expect(rosterRow(view, "Scout")).toBeTruthy();
  });
});
