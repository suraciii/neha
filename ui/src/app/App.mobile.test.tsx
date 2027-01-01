// The client at a phone width: the roster is the page until a Chat or a
// surface opens, and the system Back walks the same steps the page's Back does.
import { cleanup, fireEvent, screen, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import { t } from "@/shared/i18n";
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
  type View,
} from "@/test/view";
import { openComputer, openComputers } from "./App.manage.testkit";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

// Mobile navigation tests only assert Screen mount/unmount across history
// steps; stubbing ScreenPanel keeps jsdom free of noVNC TLS & ResizeObserver
// errors.
vi.mock("@/pages/chat/ui/ScreenPanel", () => ({
  default: () => <section data-mock-screen="" />,
}));

function appRoot(view: View): HTMLElement {
  const root = view.container.firstElementChild as HTMLElement | null;
  if (!root) throw new Error("missing app root");
  return root;
}

function isDetailOpen(view: View): boolean {
  return appRoot(view).classList.contains("app--detail");
}

function rosterAside(view: View): HTMLElement {
  const aside = view.container.querySelector<HTMLElement>("aside#bot-roster");
  if (!aside) throw new Error("missing roster aside");
  return aside;
}

function accountButton(view: View): HTMLButtonElement {
  return within(rosterAside(view)).getByRole("button", { name: "Account menu for Ada" });
}

function newMenuButton(view: View): HTMLButtonElement {
  return within(rosterAside(view)).getByRole("button", { name: "New" });
}

function chatHeaderHeading(view: View): HTMLElement {
  const main = within(view.container).getByRole("main");
  const heading = main.querySelector<HTMLElement>("header h1");
  if (!heading) throw new Error("missing chat header heading");
  return heading;
}

function chatHeaderButton(view: View, name?: string): HTMLButtonElement {
  const btn = within(chatHeaderHeading(view)).getByRole<HTMLButtonElement>("button");
  if (name !== undefined && !btn.textContent?.includes(name)) {
    throw new Error(`expected chat heading to contain ${name}, got ${btn.textContent}`);
  }
  return btn;
}

function querySettingsDialog(view: View): HTMLElement | null {
  const close = within(view.baseElement).queryByRole("button", { name: "Close Settings" });
  return close?.closest<HTMLElement>('[role="dialog"]') ?? null;
}

function settingsDialog(view: View): HTMLElement {
  const found = querySettingsDialog(view);
  if (!found) throw new Error("no Settings dialog in the view");
  return found;
}

function settingsNav(view: View): HTMLElement {
  return within(settingsDialog(view)).getByRole("navigation", { name: "Settings sections" });
}

function settingsHeadBack(view: View): HTMLButtonElement {
  const head = settingsDialog(view).querySelector("header");
  if (!head) throw new Error("missing Settings header");
  return within(head).getByRole("button", { name: /Back/i });
}

function settingsHeadTitle(view: View): string | null {
  const head = settingsDialog(view).querySelector("header");
  if (!head) throw new Error("missing Settings header");
  return within(head).getByRole("heading", { level: 2 }).textContent;
}

function openSettings(view: View) {
  flush(() => fireEvent.click(element(view, '[aria-label="Settings"]')));
}

describe("the mobile client", () => {
  useView();

  it("opens a Chat from the roster as a history entry that Back closes", async () => {
    history.replaceState(null, "");
    mobile();
    const view = renderApp();

    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    expect(isDetailOpen(view)).toBe(false);
    const before = history.length;

    fireEvent.click(rosterRow(view, "Scout"));
    await waitFor(() => expect(isDetailOpen(view)).toBe(true));
    expect(history.state?.chat).toBe(space.chat.id);
    expect(history.length).toBe(before + 1);

    history.back();
    await waitFor(() => expect(isDetailOpen(view)).toBe(false));
    expect(rosterRow(view, "Scout")).toBeTruthy();

    history.forward();
    await waitFor(() => expect(isDetailOpen(view)).toBe(true));
  });

  it("keeps language and device push controls out of the phone roster", async () => {
    history.replaceState(null, "");
    mobile();
    const view = renderApp();

    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    const aside = rosterAside(view);
    const foot = aside.querySelector("footer");
    if (!foot) throw new Error("missing roster footer");
    expect(within(aside).queryByRole("button", { name: /language/i })).toBeNull();
    expect(within(aside).queryByRole("button", { name: "Notifications" })).toBeNull();
    expect(
      within(foot)
        .getByRole("button", { name: "Settings" })
        .querySelector("svg use")
        ?.getAttribute("href"),
    ).toBe("/sprite.svg#i-gear");
    expect(within(foot).getAllByRole("button")).toHaveLength(2);

    setViewWidth(1024);
    flush();
    expect(within(aside).queryByRole("button", { name: /language/i })).toBeNull();
    expect(within(aside).queryByRole("button", { name: "Notifications" })).toBeNull();
    expect(within(foot).getAllByRole("button")).toHaveLength(3);
  });

  it("opens the New Bot keyboard shortcut as a sheet from a narrow Chat", async () => {
    history.replaceState({ chat: space.chat.id, view: "chats" }, "");
    mobile();
    const view = renderApp();
    const header = await waitFor(() => chatHeaderButton(view, "Scout"));
    fireEvent.keyDown(header, { key: "n", ctrlKey: true, altKey: true });

    await waitFor(() =>
      expect(document.activeElement).toBe(document.querySelector('[name="bot_name"]')),
    );
    const sheet = screen.getByRole("dialog", { name: "New Bot" });
    expect(sheet.getAttribute("aria-modal")).toBe("true");
    expect(isDetailOpen(view)).toBe(false);
    expect(history.state?.chat).toBeNull();

    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "New Bot" })).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(newMenuButton(view)));
  });

  it("lets phone Back leave picture and template pages without losing the New Bot draft", async () => {
    history.replaceState(null, "");
    mobile();
    const view = renderApp();
    const root = within(view.baseElement);
    await waitFor(() => expect(newMenuButton(view)).toBeTruthy());
    flush(() => fireEvent.click(newMenuButton(view)));
    flush(() => fireEvent.click(button(view, "New Bot")));
    const name = () => view.baseElement.querySelector<HTMLInputElement>('[name="bot_name"]');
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

    const forward = new Promise<void>((resolve) => {
      window.addEventListener("popstate", () => resolve(), { once: true });
    });
    history.forward();
    await forward;
    expect(name()).toBeNull();
    expect(history.state?.nehaDialog).toBeUndefined();
    expect(space.asked).not.toContain("bot_create");
  });

  it("moves an open New Bot form into the sheet when the viewport narrows", async () => {
    history.replaceState(null, "");
    desktop();
    space.chats = [];
    const view = renderApp();
    await waitFor(() => expect(newMenuButton(view)).toBeTruthy());
    flush(() => fireEvent.click(newMenuButton(view)));
    flush(() => fireEvent.click(button(view, "New Bot")));
    await waitFor(() => expect(screen.getByRole("dialog", { name: "New Bot" })).toBeTruthy());

    mobile();
    expect(screen.getByRole("dialog", { name: "New Bot" })).toBeTruthy();
    await waitFor(() =>
      expect(document.activeElement).toBe(document.querySelector('[name="bot_name"]')),
    );
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "New Bot" })).toBeNull());
  });

  it("restores an open Chat from its history entry after a reload", async () => {
    history.replaceState({ chat: space.chat.id, view: "chats", section: null, bot: null }, "");
    const before = history.length;
    mobile();
    const view = renderApp();

    await waitFor(() => expect(isDetailOpen(view)).toBe(true));
    expect(history.state?.chat).toBe(space.chat.id);
    expect(history.length).toBe(before);
    await waitFor(() => expect(chatHeaderButton(view, "Scout")).toBeTruthy());
  });

  it("returns a restored Bot details screen to the Chats list when its Bot is gone", async () => {
    history.replaceState(
      { chat: space.chat.id, view: "bots", bot: "bot-that-left", section: null },
      "",
    );
    mobile();
    const view = renderApp();

    await waitFor(() => expect(chatHeaderButton(view, "Scout")).toBeTruthy());
    expect(history.state?.view).toBe("chats");
    expect(history.state?.bot ?? null).toBeNull();
    expect(view.baseElement.querySelector("[data-bot-home]")).toBeNull();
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
    const detail = element<HTMLElement>(view, 'div[data-computer="p5"]');
    flush(() => fireEvent.click(within(detail).getByRole("button", { name: /Scout/ })));
    fireEvent.click(within(detail).getByRole("button", { name: "Open Scout's screen" }));

    await waitFor(() => expect(querySettingsDialog(view)).toBeNull());
    await waitFor(() => expect(chatHeaderButton(view, "Scout")).toBeTruthy());
    await waitFor(() => expect(view.baseElement.querySelector("[data-mock-screen]")).toBeTruthy());
    expect(history.state?.settings).toBe(false);

    history.back();
    await waitFor(() => expect(view.baseElement.querySelector("[data-mock-screen]")).toBeNull());
    expect(isDetailOpen(view)).toBe(true);
    expect(querySettingsDialog(view)).toBeNull();

    history.forward();
    await waitFor(() => expect(view.baseElement.querySelector("[data-mock-screen]")).toBeTruthy());
    expect(querySettingsDialog(view)).toBeNull();

    history.back();
    await waitFor(() => expect(view.baseElement.querySelector("[data-mock-screen]")).toBeNull());
    history.back();
    await waitFor(() => expect(isDetailOpen(view)).toBe(false));
    expect(querySettingsDialog(view)).toBeNull();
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
      await waitFor(() => expect(isDetailOpen(view)).toBe(true));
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
    const trigger = await waitFor(() =>
      within(within(view.container).getByRole("main")).getByRole<HTMLButtonElement>("button", {
        name: new RegExp(page.title),
      }),
    );
    trigger.focus();
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(element(view, "[data-page-viewer]")).toBeTruthy());
    expect(history.state?.nehaOverlay).toMatchObject({ kind: "page", page: page.id });

    history.back();
    await waitFor(() => expect(view.baseElement.querySelector("[data-page-viewer]")).toBeNull());
    expect(chatHeaderButton(view, "Scout")).toBeTruthy();
    expect(history.state?.chat).toBe(space.chat.id);
    expect(document.activeElement).toBe(trigger);

    history.forward();
    const reopened = await waitFor(() => element<HTMLElement>(view, "[data-page-viewer]"));
    flush(() => fireEvent.click(within(reopened).getByRole("button", { name: t("common.back") })));
    await waitFor(() => expect(view.baseElement.querySelector("[data-page-viewer]")).toBeNull());

    history.back();
    await waitFor(() => expect(isDetailOpen(view)).toBe(false));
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
    const trigger = await waitFor(() =>
      within(within(view.container).getByRole("main")).getByRole<HTMLButtonElement>("button", {
        name: new RegExp(page.title),
      }),
    );
    flush(() => fireEvent.click(trigger));
    const viewer = await waitFor(() => element<HTMLElement>(view, "[data-page-viewer]"));

    flush(() => fireEvent.click(within(viewer).getByRole("button", { name: t("common.back") })));
    await waitFor(() => expect(view.baseElement.querySelector("[data-page-viewer]")).toBeNull());
    expect(chatHeaderButton(view, "Scout")).toBeTruthy();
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
    const trigger = await waitFor(() =>
      within(within(view.container).getByRole("main")).getByRole<HTMLButtonElement>("button", {
        name: new RegExp(page.title),
      }),
    );
    flush(() => fireEvent.click(trigger));
    const viewer = await waitFor(() => element<HTMLElement>(view, "[data-page-viewer]"));

    setViewWidth(1024);
    flush();
    flush(() => fireEvent.click(within(viewer).getByRole("button", { name: t("common.back") })));
    await waitFor(() => expect(view.baseElement.querySelector("[data-page-viewer]")).toBeNull());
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
    const trigger = await waitFor(() =>
      within(within(opened.container).getByRole("main")).getByRole<HTMLButtonElement>("button", {
        name: new RegExp(page.title),
      }),
    );
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(element(opened, "[data-page-viewer]")).toBeTruthy());

    cleanup();
    const view = renderApp();
    const viewer = await waitFor(() => element<HTMLElement>(view, "[data-page-viewer]"));
    await waitFor(() => expect(chatHeaderButton(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(within(viewer).getByRole("button", { name: t("common.back") })));
    await waitFor(() => expect(view.baseElement.querySelector("[data-page-viewer]")).toBeNull());
    expect(history.state?.nehaOverlay ?? null).toBeNull();
  });

  it("restores the screen its history entry names after a reload", async () => {
    history.replaceState(null, "");
    mobile();
    const opened = renderApp();

    await waitFor(() => expect(rosterRow(opened, "Scout")).toBeTruthy());
    fireEvent.click(rosterRow(opened, "Scout"));
    await waitFor(() => expect(isDetailOpen(opened)).toBe(true));
    openSettings(opened);
    await waitFor(() => expect(settingsNav(opened)).toBeTruthy());
    flush(() => fireEvent.click(button(opened, "Models")));
    await waitFor(() => expect(panelText(opened, "Models")).toBeTruthy());
    const before = history.length;

    cleanup();
    const view = renderApp();

    await waitFor(() => expect(panelText(view, "Models")).toBeTruthy());
    expect(isDetailOpen(view)).toBe(true);
    expect(history.length).toBe(before);

    history.back();
    await waitFor(() => expect(querySettingsDialog(view)).toBeNull());
    expect(chatHeaderButton(view, "Scout")).toBeTruthy();
  });

  it("opens and closes a Screen from a Chat the entry restored", async () => {
    history.replaceState({ chat: space.chat.id }, "");
    space.hostedComputer.space = false;
    space.hostedComputer.screen = true;
    space.hostedComputer.online = true;
    space.bot.computer = "p5";
    mobile();
    const view = renderApp();

    await waitFor(() => expect(chatHeaderButton(view, "Scout")).toBeTruthy());
    const main = within(view.container).getByRole("main");
    fireEvent.click(
      await waitFor(() => within(main).getByRole("button", { name: "More actions" })),
    );
    const toggle = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>('[data-phone-action="screen"]');
      if (!found) throw new Error("no screen menu item");
      return found;
    });
    fireEvent.click(toggle);

    await waitFor(() => expect(view.baseElement.querySelector("[data-mock-screen]")).toBeTruthy());
    expect(history.state?.chat).toBe(space.chat.id);

    history.back();
    await waitFor(() => expect(view.baseElement.querySelector("[data-mock-screen]")).toBeNull());
    expect(isDetailOpen(view)).toBe(true);

    history.forward();
    await waitFor(() => expect(view.baseElement.querySelector("[data-mock-screen]")).toBeTruthy());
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
    const dialog = settingsDialog(view);
    expect(settingsHeadTitle(view)).toBe("Computers");
    expect(history.state?.section).toBe("computers");
    expect(view.baseElement.querySelector('[name="pairing_code"]')).toBeNull();
    expect(history.length).toBe(before);

    const settings = within(dialog);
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

    await waitFor(() =>
      expect(panelText(view, "Hosted Computers")).toContain("Hosted Computer limits"),
    );
    expect(settingsHeadTitle(view)).toBe("Computers");
    expect(history.state?.section).toBe("space-computers");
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

    const before = history.length;
    await waitFor(() => expect(isDetailOpen(view)).toBe(true));
    // A wide window anchors its default Chat as the bottom history step, so
    // narrowing keeps that same entry without growing the stack.
    expect(history.state?.chat).toBe(space.chat.id);
    expect(history.length).toBe(before);

    narrow = true;
    for (const listener of listeners) listener({ matches: true });
    await waitFor(() => expect(history.state?.chat).toBe(space.chat.id));
    expect(history.length).toBe(before);
  });

  it("closes the sheet from the phone's history as its Close control does", async () => {
    history.replaceState(null, "");
    mobile();
    const view = renderApp();

    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    fireEvent.click(rosterRow(view, "Scout"));
    await waitFor(() => expect(isDetailOpen(view)).toBe(true));

    openSettings(view);
    await waitFor(() => expect(settingsNav(view)).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Models")));
    await waitFor(() => expect(panelText(view, "Models")).toBeTruthy());

    flush(() => fireEvent.click(settingsHeadBack(view)));
    await waitFor(() => expect(settingsNav(view)).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Models")));
    await waitFor(() => expect(panelText(view, "Models")).toBeTruthy());

    history.back();
    await waitFor(() => expect(querySettingsDialog(view)).toBeNull());
    expect(chatHeaderButton(view, "Scout")).toBeTruthy();
    expect(history.state?.chat).toBe(space.chat.id);

    history.back();
    await waitFor(() => expect(isDetailOpen(view)).toBe(false));
    expect(history.state?.chat ?? null).toBeNull();
    expect(rosterRow(view, "Scout")).toBeTruthy();
  });

  it("keeps the phone Chat header's floating controls reachable and working", async () => {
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
    await waitFor(() => expect(isDetailOpen(view)).toBe(true));
    await waitFor(() => expect(chatHeaderButton(view, "Scout")).toBeTruthy());
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-approval="a1"]')).toBeTruthy(),
    );

    const heading = chatHeaderHeading(view);
    const identityBtn = within(heading).getByRole("button");
    expect(identityBtn.querySelector("[data-avatar-engine]")).toBeTruthy();
    expect(identityBtn.textContent).toContain("Scout");
    expect(within(heading).getAllByRole("button")).toHaveLength(1);
    expect(identityBtn.querySelector("svg")).toBeNull();
    const main = within(view.container).getByRole("main");
    expect(view.getByRole("button", { name: "Approval needed" })).toBeTruthy();
    const stopBtn = await waitFor(() =>
      within(main).getByRole("button", {
        name: t("chat.work.stopChatAria"),
      }),
    );
    expect(stopBtn).toBeTruthy();

    const scrolled: string[] = [];
    const original = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = function scrollIntoView() {
      scrolled.push(this.getAttribute("data-approval") ?? "");
    };
    try {
      flush(() => fireEvent.click(view.getByRole("button", { name: "Approval needed" })));
      await waitFor(() => expect(scrolled).toContain("a1"));
    } finally {
      if (original) Element.prototype.scrollIntoView = original;
    }

    flush(() => fireEvent.click(stopBtn));
    await waitFor(() => expect(space.stoppedRuns).toEqual(["r1"]));
    expect(space.decisions).toEqual([]);

    flush(() => fireEvent.click(identityBtn));
    const gearBtn = await waitFor(() =>
      within(view.baseElement).getByRole("button", { name: t("bot.settings.title") }),
    );
    expect(view.container.querySelector("[data-bot-home]")).toBeNull();
    expect(history.state.view).toBe("bot-overview");
    const chatPane = () => {
      const found = main.querySelector<HTMLElement>(
        'section[aria-label="Chat with Scout"]',
      )?.parentElement;
      if (!found) throw new Error("missing chat pane");
      return found;
    };
    expect(chatPane().hasAttribute("inert")).toBe(true);

    flush(() => fireEvent.click(gearBtn));
    await waitFor(() => expect(element(view, "[data-bot-home]")).toBeTruthy());
    const memory = await waitFor(() => element(view, '[data-bot-tab="memory"]'));
    flush(() => fireEvent.click(memory));
    await waitFor(() => expect(element(view, '[data-bot-page="memory"]')).toBeTruthy());
    history.back();
    await waitFor(() => expect(element(view, "[data-bot-home]")).toBeTruthy());
    history.forward();
    await waitFor(() => expect(element(view, '[data-bot-page="memory"]')).toBeTruthy());

    flush(() => fireEvent.click(element(view, "[data-bot-back]")));
    await waitFor(() => expect(element(view, "[data-bot-home]")).toBeTruthy());
    const botPanel = element<HTMLElement>(view, "[data-bot-section]");
    flush(() => fireEvent.click(within(botPanel).getByRole("button", { name: /Back/i })));
    await waitFor(() =>
      expect(
        within(view.baseElement).getByRole("button", { name: t("bot.settings.title") }),
      ).toBeTruthy(),
    );
    history.back();
    await waitFor(() => expect(history.state?.view).toBe("chats"));
    await waitFor(() =>
      expect(
        within(view.baseElement).queryByRole("button", { name: t("bot.settings.title") }),
      ).toBeNull(),
    );
    await waitFor(() => expect(chatPane().hasAttribute("inert")).toBe(false));

    flush(() => fireEvent.click(within(main).getByRole("button", { name: "Back to Chats" })));
    await waitFor(() => expect(isDetailOpen(view)).toBe(false));
    expect(rosterRow(view, "Scout")).toBeTruthy();
  });

  it("keeps the phone header's navigation target when a Bot name is long", async () => {
    const longName = "Board Preparation and Weekly Review Assistant";
    space.bot.name = longName;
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
    await waitFor(() => expect(chatHeaderButton(view, longName)).toBeTruthy());
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-approval="a1"]')).toBeTruthy(),
    );

    const heading = chatHeaderHeading(view);
    const identityBtn = within(heading).getByRole("button");
    expect(identityBtn.querySelector("[data-avatar-engine]")).toBeTruthy();
    expect(identityBtn.textContent).toContain(longName);
    expect(within(heading).getAllByRole("button")).toHaveLength(1);
    const main = within(view.container).getByRole("main");
    expect(within(main).getByRole("button", { name: "Back to Chats" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Approval needed" })).toBeTruthy();
    await waitFor(() =>
      expect(within(main).getByRole("button", { name: t("chat.work.stopChatAria") })).toBeTruthy(),
    );
    expect(heading.closest("header")?.classList.contains("chat__head")).toBe(true);
  });

  it("keeps the phone composer's +, pill field, and send control, and sends on Enter", async () => {
    history.replaceState(null, "");
    mobile();
    const view = renderApp();

    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    const form = await waitFor(() => {
      const found = view.baseElement.querySelector<HTMLFormElement>("form");
      if (!found) throw new Error("missing composer form");
      return found;
    });
    await waitFor(() => expect(space.handlers).not.toBeNull());
    await waitFor(() => expect(chatHeaderButton(view, "Scout")).toBeTruthy());
    expect(form.classList.contains("composer--idle")).toBe(true);

    const textarea = within(form).getByRole<HTMLTextAreaElement>("textbox");
    expect(within(form).getByRole("button", { name: t("chat.composer.tools") })).toBeTruthy();
    expect(within(form).queryByRole("button", { name: t("chat.send") })).toBeNull();
    expect(textarea.placeholder).toBe("Ask Scout");
    setViewWidth(1024);
    await waitFor(() => expect(textarea.placeholder).toBe("Message Scout…"));

    flush(() => fireEvent.input(textarea, { target: { value: "plan the release" } }));
    expect(within(form).getByRole("button", { name: t("chat.send") })).toBeTruthy();
    fireEvent.keyDown(textarea, { key: "Enter", shiftKey: true });
    expect(space.sent).toHaveLength(0);

    fireEvent.keyDown(textarea, { key: "Enter" });
    await waitFor(() => expect(space.sent).toHaveLength(1));
  });

  it("walks the unified Plugins page back out of the phone's history", async () => {
    history.replaceState(null, "");
    mobile();
    const view = renderApp();

    await openPlugins(view);
    expect(history.state?.view).toBe("chats");
    expect(history.state?.settings).toBe(true);
    expect(history.state?.section).toBe("plugins");
    expect(history.state?.pluginsTab).toBe("discover");

    const manage = await waitFor(() => element(view, '[data-plugins-tab-button="added"]'));
    flush(() => fireEvent.click(manage));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy(),
    );
    expect(history.state?.settings).toBe(true);
    expect(history.state?.section).toBe("plugins");
    expect(history.state?.pluginsTab).toBe("added");
    await waitFor(() => expect(space.asked).toContain("skill_list"));

    history.back();
    await waitFor(() => expect(querySettingsDialog(view)).toBeNull());
    expect(rosterRow(view, "Scout")).toBeTruthy();

    await openPlugins(view);
    await waitFor(() => expect(history.state?.section).toBe("plugins"));
    expect(view.baseElement.querySelector("[data-plugins-resize]")).toBeNull();
    expect(view.baseElement.querySelector("[data-plugins-back]")).toBeNull();
    flush(() => fireEvent.click(element(view, 'button[aria-label="Close Settings"]')));
    await waitFor(() => expect(querySettingsDialog(view)).toBeNull());
    expect(history.state?.settings).not.toBe(true);
  });

  it("restores either legacy library route into Plugins without losing its tab", async () => {
    history.replaceState({ chat: null, view: "skills", section: null, bot: null }, "");
    mobile();
    const skills = renderApp();
    await waitFor(() =>
      expect(within(skills.baseElement).getByRole("heading", { name: "Plugins" })).toBeTruthy(),
    );
    await waitFor(() =>
      expect(skills.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy(),
    );
    expect(space.asked).toContain("skill_list");
    cleanup();

    history.replaceState({ chat: null, view: "integrations", section: null, bot: null }, "");
    const integrations = renderApp();
    await waitFor(() =>
      expect(
        within(integrations.baseElement).getByRole("heading", { name: "Plugins" }),
      ).toBeTruthy(),
    );
    await waitFor(() =>
      expect(integrations.baseElement.querySelector('[data-plugins-tab="discover"]')).toBeTruthy(),
    );
    expect(space.asked).toContain("plugin_browse");
  });

  it("restores a library view from its history entry after a reload", async () => {
    history.replaceState({ chat: null, view: "skills", section: null, bot: null }, "");
    const before = history.length;
    mobile();
    const view = renderApp();

    await waitFor(() =>
      expect(within(view.baseElement).getByRole("heading", { name: "Plugins" })).toBeTruthy(),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy(),
    );
    await waitFor(() => expect(space.asked).toContain("skill_list"));
    expect(history.length).toBe(before);
  });

  it("takes a management pane's Back and the system Back as one step", async () => {
    history.replaceState(null, "");
    mobile();
    const view = renderApp();

    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    fireEvent.click(rosterRow(view, "Scout"));
    await waitFor(() => expect(isDetailOpen(view)).toBe(true));

    openSettings(view);
    await waitFor(() => expect(settingsNav(view)).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Computers")));
    await waitFor(() => expect(panelText(view, "Computers")).toBeTruthy());

    flush(() => fireEvent.click(settingsHeadBack(view)));
    await waitFor(() => expect(settingsNav(view)).toBeTruthy());

    history.back();
    await waitFor(() => expect(querySettingsDialog(view)).toBeNull());
    expect(isDetailOpen(view)).toBe(true);
    expect(history.state?.chat).toBe(space.chat.id);
  });

  it("keeps the narrow first-run roster with the pairing card instead of setup", async () => {
    space.providers = [];
    space.models = [];
    space.chats = [];
    history.replaceState(null, "");
    mobile();
    const view = renderApp();

    await waitFor(() => expect(rosterAside(view)).toBeTruthy());
    expect(appRoot(view).className).toBe("app");
    expect(within(rosterAside(view)).getByText("No Bots yet")).toBeTruthy();
    expect(view.baseElement.querySelector("[data-chat-pairing]")).toBeTruthy();
    expect(view.baseElement.textContent).not.toContain("Select a Chat to open it.");

    const open = element<HTMLButtonElement>(view, "[data-open-computers]");
    expect(open.textContent).toBe("Add a computer");
    flush(() => fireEvent.click(open));
    await waitFor(() =>
      expect(
        within(settingsDialog(view)).getByRole("button", { name: /command line/i }),
      ).toBeTruthy(),
    );
  });

  it("offers the home-screen hint once after a browser connect", async () => {
    history.replaceState(null, "");
    mobile();
    sessionStorage.setItem("neha.connect.homeScreenHint", "1");
    const view = renderApp();
    try {
      await waitFor(() => expect(view.getByText(/Add Neha to your home screen/)).toBeTruthy());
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
      await waitFor(() => expect(chatHeaderButton(view, "Scout")).toBeTruthy());
      await waitFor(() =>
        expect(within(rosterAside(view)).getByText(/Add Neha to your home screen/)).toBeTruthy(),
      );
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

    flush(() => fireEvent.click(settingsHeadBack(view)));
    await waitFor(() =>
      expect(view.baseElement.querySelector('div[data-computer="p1"]')).toBeNull(),
    );
    expect(settingsDialog(view)).toBeTruthy();
    expect(history.state?.nehaSettingsSubpage).toBeUndefined();

    flush(() =>
      fireEvent.click(
        within(view.baseElement).getByRole("button", { name: "Add your own computer" }),
      ),
    );
    await waitFor(() =>
      expect(
        within(settingsDialog(view)).getByRole("button", { name: "Pair via command line" }),
      ).toBeTruthy(),
    );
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

    flush(() => fireEvent.click(settingsHeadBack(view)));
    await waitFor(() => expect(view.baseElement.querySelector('[name="pairing_code"]')).toBeNull());
    expect(
      within(settingsDialog(view)).getByRole("button", { name: "Pair via command line" }),
    ).toBeTruthy();
    expect(history.state?.nehaSettingsSubpage?.depth).toBe(1);

    flush(() => fireEvent.click(settingsHeadBack(view)));
    await waitFor(() =>
      expect(
        within(settingsDialog(view)).queryByRole("button", { name: "Pair via command line" }),
      ).toBeNull(),
    );
    expect(
      within(settingsDialog(view)).getByRole("button", { name: "Add your own computer" }),
    ).toBeTruthy();
    expect(history.state?.nehaSettingsSubpage).toBeUndefined();

    history.back();
    await waitFor(() => expect(querySettingsDialog(view)).toBeNull());
    expect(rosterRow(view, "Scout")).toBeTruthy();
  });

  it("closes the whole Settings dialog in one step from a subpage", async () => {
    history.replaceState(null, "");
    mobile();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    fireEvent.click(rosterRow(view, "Scout"));
    await waitFor(() => expect(isDetailOpen(view)).toBe(true));
    openSettings(view);
    await waitFor(() => expect(settingsNav(view)).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Computers")));
    await waitFor(() =>
      expect(
        within(settingsDialog(view)).getByRole("button", { name: "Add your own computer" }),
      ).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(
        within(view.baseElement).getByRole("button", { name: "Add your own computer" }),
      ),
    );
    await waitFor(() =>
      expect(
        within(settingsDialog(view)).getByRole("button", { name: "Pair via command line" }),
      ).toBeTruthy(),
    );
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

    flush(() =>
      fireEvent.click(within(view.baseElement).getByRole("button", { name: "Close Settings" })),
    );
    await waitFor(() => expect(querySettingsDialog(view)).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(accountButton(view)));
    expect(isDetailOpen(view)).toBe(true);
    expect(history.state?.chat).toBe(space.chat.id);
    expect(history.state?.settings).toBe(false);
    expect(history.state?.nehaSettingsSubpage).toBeUndefined();
    history.back();
    await waitFor(() => expect(isDetailOpen(view)).toBe(false));
    expect(rosterRow(view, "Scout")).toBeTruthy();
  });

  it("keeps a pending subpage write open when the system Back is pressed", async () => {
    history.replaceState(null, "");
    mobile();
    const desktopComputer = {
      ...space.hostedComputer,
      id: "d-rename",
      name: "Work",
      space: false,
      screen: true,
      online: false,
      asleep: true,
      starting: false,
    };
    space.computers = [desktopComputer];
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

      const detail = element<HTMLElement>(view, 'div[data-computer="d-rename"]');
      const menu = within(detail).getByRole<HTMLButtonElement>("button", {
        name: t("notify.rowMenu", { name: "Work" }),
      });
      await waitFor(() => expect(menu.disabled).toBe(false));
      flush(() => fireEvent.click(menu));
      const rename = await waitFor(() => {
        const found = Array.from(
          document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]'),
        ).find((item) => item.textContent?.trim() === "Rename");
        if (!found) throw new Error("the Rename menu item is missing");
        return found;
      });
      flush(() => fireEvent.click(rename));
      const input = await waitFor(() => {
        const found = view.baseElement.querySelector<HTMLInputElement>('[name="computer_rename"]');
        expect(found).toBeTruthy();
        return found as HTMLInputElement;
      });
      flush(() => fireEvent.input(input, { target: { value: "Work 2" } }));
      fireEvent.keyDown(input, { key: "Enter" });
      await waitFor(() => expect(settingsHeadBack(view).disabled).toBe(true));

      const push = vi.spyOn(window.history, "pushState");
      history.back();
      await waitFor(() => expect(push).toHaveBeenCalled());
      expect(view.baseElement.querySelector('div[data-computer="d-rename"]')).toBeTruthy();
      expect(history.state?.nehaSettingsSubpage?.depth).toBe(1);

      release();
      await waitFor(() =>
        expect(space.computerRenames).toContainEqual({ computer: "d-rename", name: "Work 2" }),
      );
      await waitFor(() => expect(settingsHeadBack(view).disabled).toBe(false));
      flush(() => fireEvent.click(settingsHeadBack(view)));
      await waitFor(() =>
        expect(view.baseElement.querySelector('div[data-computer="d-rename"]')).toBeNull(),
      );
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
    await waitFor(() => expect(settingsNav(view)).toBeTruthy());

    flush(() => fireEvent.click(element(view, '[data-section="account"]')));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-phone-connect-open]")).toBeTruthy(),
    );
    flush(() => fireEvent.click(element(view, "[data-phone-connect-open]")));
    const channelsLink = await waitFor(() =>
      within(view.baseElement).getByRole("button", { name: "Chat on WeChat or Telegram" }),
    );
    await waitFor(() => expect(history.state?.nehaSettingsSubpage?.depth).toBe(1));

    flush(() => fireEvent.click(channelsLink));
    await waitFor(() =>
      expect(within(view.baseElement).getByRole("dialog", { name: "Channels" })).toBeTruthy(),
    );
    expect(
      within(view.baseElement).queryByRole("button", { name: "Chat on WeChat or Telegram" }),
    ).toBeNull();
    expect(history.state?.settings).toBe(true);
    expect(history.state?.section).toBe("channels");
    expect(history.state?.nehaSettingsSubpage).toBeUndefined();

    history.back();
    await waitFor(() => expect(querySettingsDialog(view)).toBeNull());
    expect(rosterRow(view, "Scout")).toBeTruthy();
  });
});
