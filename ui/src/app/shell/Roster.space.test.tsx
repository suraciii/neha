// The desktop Space chip shares the roster header with the account avatar.
// It names the current Space, counts waits in other Spaces, and anchors its picker.
import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, AttentionEntry, BoardView, Chat, Computer, Group } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { closeShortcutLayer, forgetShortcutLayers } from "@/shared/lib/interaction";
import { browserLocation } from "@/shared/lib/navigation";
import { space } from "@/test/fakeSpace";
import type { ConsoleLinks } from "./consoleLinks";
import Roster from "./Roster.testkit";

const account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } as Account;

function waitingEntry(chat: Chat): AttentionEntry {
  return {
    kind: "approval",
    approval: {
      approval: "a1",
      run: "r1",
      bot: "b1",
      chat: chat.id,
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "printf hi",
      reason: "rule",
      rule: null,
      decided: null,
    },
    conversation: chat,
    bot: "b1",
    botName: "Scout",
    detail: "",
    waitingOn: "u1",
  };
}

// A roster with no Bots: the chip is the whole of what this test reads.
const base = {
  account,
  bots: [],
  chats: [],
  activeChat: null,
  previews: {},
  statuses: {},
  progress: {},
  unread: {},
  attention: [],
  computers: [],
  canCreateBot: false,
  mobile: false,
  onCreateBot: async () => null,
  onChat: () => {},
  onDetails: () => {},
  onDelete: () => {},
  onStart: () => {},
  onNameBot: () => {},
  onSearch: () => {},
  searchOpen: false,
  newBotRequest: 0,
  onSettings: () => {},
  onSignOut: () => {},
  notificationBusy: () => false,
  notificationMuted: () => false,
  onNotificationMute: async () => true,
  workspaceFailed: false,
  readFailed: false,
  onRetryWorkspace: () => {},
};

function roster(overrides: Partial<Parameters<typeof Roster>[0]> = {}) {
  return <Roster {...base} {...overrides} />;
}

// The bridge a Space page holds.
function bridge(label = "Acme") {
  const openSpaces = vi.fn();
  const stop = vi.fn();
  let announce: ((attention: { waiting: number; label?: string }) => void) | null = null;
  const api = {
    openSpaces,
    getSpaceLabel: vi.fn().mockResolvedValue(label),
    hostedRoot: vi.fn().mockResolvedValue("https://example.com"),
    openYourSpaces: vi.fn().mockResolvedValue({ ok: true }),
    onSpaceAttention: vi.fn(
      (callback: (attention: { waiting: number; label?: string }) => void) => {
        announce = callback;
        return stop;
      },
    ),
  };
  (window as Window).nehaDesktop = api;
  return {
    api,
    openSpaces,
    stop,
    tell: (attention: { waiting: number; label?: string }) => announce?.(attention),
  };
}

function chip(view: ReturnType<typeof render>): HTMLButtonElement {
  const found = view.container.querySelector<HTMLButtonElement>(".spacechip");
  if (!found) throw new Error("no Space chip in the roster");
  return found;
}

// The browser's replacement for a navigation jsdom cannot do: the test reads
// where the page tried to go.
function hostedLocation(hostname = "work.neha.test") {
  vi.spyOn(browserLocation, "hostname").mockReturnValue(hostname);
  vi.spyOn(browserLocation, "host").mockReturnValue(hostname);
  return vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
}

// A roster on a Hosted Space: its deployment root, the directory's name, and
// the way into Settings.
function hostedRoster(
  options: { name?: string | null; onSettings?: () => void; mobile?: boolean } = {},
) {
  return roster({
    hostedSpace: {
      name: options.name === undefined ? "Work" : options.name,
      yourSpacesUrl: "https://neha.test",
    },
    onSpaceSettings: options.onSettings,
    mobile: options.mobile ?? false,
  });
}

function hostedChip(view: ReturnType<typeof render>): HTMLButtonElement {
  const found = view.container.querySelector<HTMLButtonElement>(".spacechip-wrap .spacechip");
  if (!found) throw new Error("no Hosted Space chip in the roster");
  return found;
}

function hostedMenu(view: ReturnType<typeof render>): HTMLElement {
  const found = view.baseElement.querySelector<HTMLElement>(".spacechip__menu");
  if (!found) throw new Error("no Hosted Space menu in the roster");
  return found;
}

function menuItem(view: ReturnType<typeof render>, label: string): HTMLElement {
  const found = [...hostedMenu(view).querySelectorAll<HTMLElement>('[role="menuitem"]')].find(
    (known) => known.textContent?.trim() === label,
  );
  if (!found) throw new Error(`no ${label} item in the Hosted Space menu`);
  return found;
}

// The Console pages the App hands a Hosted Space's account menu.
function hostedLinks(overrides: Partial<ConsoleLinks> = {}): ConsoleLinks {
  return {
    account: "https://neha.test/console/account",
    spaces: "https://neha.test/console/spaces",
    invitations: "https://neha.test/console/invitations",
    invitationsPending: 0,
    admin: "https://neha.test/console/admin",
    ...overrides,
  };
}

function accountTrigger(view: ReturnType<typeof render>): HTMLButtonElement {
  const found = view.container.querySelector<HTMLButtonElement>(".roster__account");
  if (!found) throw new Error("no account trigger");
  return found;
}

function accountMenu(view: ReturnType<typeof render>): HTMLElement {
  const found = view.baseElement.querySelector<HTMLElement>(".action-menu");
  if (!found) throw new Error("no account menu");
  return found;
}

// Opening the account menu and reading its items in the order the reader sees.
function openAccountMenu(view: ReturnType<typeof render>): HTMLElement[] {
  flush(() => fireEvent.click(accountTrigger(view)));
  return [...accountMenu(view).querySelectorAll<HTMLElement>('[role="menuitem"]')];
}

function accountLabels(items: HTMLElement[]): (string | undefined)[] {
  return items.map((item) => item.textContent?.trim());
}

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
  delete (window as { nehaDesktop?: unknown }).nehaDesktop;
  flush(() => setLocale("en-US"));
  vi.restoreAllMocks();
});

describe("the roster's Space chip", () => {
  it("draws no Space chip or brand mark when no desktop shell is there", () => {
    const view = render(roster);
    expect(view.container.querySelector(".spacechip")).toBeNull();
    expect(view.container.querySelector(".roster__head .brand__mark")).toBeNull();
  });

  it("names the Space and counts the waits in the other Spaces", async () => {
    const shell = bridge();
    const view = render(roster);
    flush();

    await waitFor(() => expect(chip(view).textContent).toContain("Acme"));
    // The mark carries the label's first letter, in the upper case.
    expect(chip(view).querySelector(".spacemark")?.textContent).toBe("A");
    // The desktop shell's Space is a compact icon; its name stays readable to
    // assistive technology and as the tooltip, not as a second line.
    expect(chip(view).classList.contains("spacechip--compact")).toBe(true);
    // A reader hears the count in the bridge's one sentence.
    expect(chip(view).getAttribute("aria-label")).toBe(
      "Spaces: Acme, 0 waiting for you in other Spaces",
    );
    expect(chip(view).getAttribute("title")).toBeNull();
    vi.useFakeTimers();
    try {
      fireEvent.mouseEnter(chip(view));
      vi.advanceTimersByTime(400);
      flush();
      expect(document.querySelector('[role="tooltip"]')?.textContent).toBe(
        "Spaces: Acme, 0 waiting for you in other Spaces",
      );
      fireEvent.mouseLeave(chip(view));
      flush();
    } finally {
      vi.useRealTimers();
    }
    expect(chip(view).getAttribute("aria-haspopup")).toBe("menu");
    expect(chip(view).querySelector(".spacechip__count")).toBeNull();

    // The shell reports the waits in the other Spaces; the chip carries them.
    flush(() => shell.tell({ waiting: 3 }));
    await waitFor(() =>
      expect(chip(view).querySelector(".spacechip__count")?.textContent).toBe("3"),
    );
    expect(chip(view).getAttribute("aria-label")).toBe(
      "Spaces: Acme, 3 waiting for you in other Spaces",
    );
    expect(chip(view).getAttribute("title")).toBeNull();
    vi.useFakeTimers();
    try {
      fireEvent.mouseEnter(chip(view));
      vi.advanceTimersByTime(400);
      flush();
      expect(document.querySelector('[role="tooltip"]')?.textContent).toBe(
        "Spaces: Acme, 3 waiting for you in other Spaces",
      );
      fireEvent.mouseLeave(chip(view));
      flush();
    } finally {
      vi.useRealTimers();
    }
  });

  it("takes a rename from the shell's attention channel", async () => {
    const shell = bridge();
    const view = render(roster);
    flush();
    await waitFor(() => expect(chip(view).textContent).toContain("Acme"));

    // The shell reports a wait and the Space's new label together.
    flush(() => shell.tell({ waiting: 2, label: "Acme Studio" }));
    await waitFor(() => expect(chip(view).textContent).toContain("Acme Studio"));
    expect(chip(view).getAttribute("aria-label")).toBe(
      "Spaces: Acme Studio, 2 waiting for you in other Spaces",
    );
    expect(chip(view).querySelector(".spacemark")?.textContent).toBe("A");
  });

  it("asks the shell for the picker at the chip's own place", async () => {
    const shell = bridge();
    const view = render(roster);
    flush();
    await waitFor(() => expect(chip(view).textContent).toContain("Acme"));

    const rect = { x: 12, y: 34, width: 120, height: 34 };
    vi.spyOn(chip(view), "getBoundingClientRect").mockReturnValue({
      ...rect,
      top: rect.y,
      left: rect.x,
      right: rect.x + rect.width,
      bottom: rect.y + rect.height,
      toJSON: () => rect,
    } as DOMRect);
    flush(() => fireEvent.click(chip(view)));

    expect(shell.openSpaces).toHaveBeenCalledWith(rect, "en-US");
    expect(chip(view).getAttribute("aria-expanded")).toBe("true");
  });

  it("stops listening to the shell when the roster goes", async () => {
    const shell = bridge();
    const view = render(roster);
    flush();
    await waitFor(() => expect(shell.api.onSpaceAttention).toHaveBeenCalled());

    view.unmount();
    expect(shell.stop).toHaveBeenCalled();
  });
});

// A browser reaches one Hosted Space: the chip names it and opens a quiet menu
// that leads to the deployment, to Settings, or to a second Space through an
// invitation link the deployment issued.
describe("the roster's Hosted Space chip", () => {
  it("names the Space, its host, and the reader's role", async () => {
    hostedLocation();
    const view = render(() => hostedRoster());
    expect(hostedChip(view).textContent).toContain("Work");
    expect(hostedChip(view).querySelector(".spacemark")?.textContent).toBe("W");
    // A Hosted Space keeps its named entry: the compact shell chip is the
    // desktop shell's alone.
    expect(hostedChip(view).classList.contains("spacechip--compact")).toBe(false);
    expect(hostedChip(view).getAttribute("aria-haspopup")).toBe("menu");
    expect(hostedChip(view).getAttribute("aria-label")).toBe("Work, Space menu");

    flush(() => fireEvent.click(hostedChip(view)));
    expect(hostedChip(view).getAttribute("aria-expanded")).toBe("true");
    expect(
      hostedMenu(view).previousElementSibling?.classList.contains("popover-scrim") ?? false,
    ).toBe(false);
    expect(hostedMenu(view).textContent).toContain("work.neha.test · Space Owner");
    // Your Spaces leads to this deployment's root, not to a list the page
    // could read from another origin.
    expect(menuItem(view, "Your Spaces").getAttribute("href")).toBe("https://neha.test");
    // Administration lives in the account menu, so the chip never repeats it.
    expect(
      [...hostedMenu(view).querySelectorAll<HTMLElement>('[role="menuitem"]')].map((item) =>
        item.textContent?.trim(),
      ),
    ).toEqual(["Your Spaces", "Join a Space", "Space settings"]);
    // The menu opens on its first action.
    await waitFor(() => expect(document.activeElement).toBe(menuItem(view, "Your Spaces")));
  });

  it("falls back to the host before the directory answers", () => {
    hostedLocation();
    const view = render(() => hostedRoster({ name: null }));
    expect(hostedChip(view).textContent).toContain("work.neha.test");
  });

  it("opens Settings on the Space group", () => {
    hostedLocation();
    const onSettings = vi.fn();
    const view = render(() => hostedRoster({ onSettings }));
    flush(() => fireEvent.click(hostedChip(view)));
    flush(() => fireEvent.click(menuItem(view, "Space settings")));
    expect(onSettings).toHaveBeenCalledTimes(1);
    expect(view.baseElement.querySelector(".spacechip__menu")).toBeNull();
  });

  it("closes the Space menu on an outside touch in the header, list, or footer", async () => {
    hostedLocation();
    const view = render(() => hostedRoster());
    for (const tag of ["header", "nav", "footer"] as const) {
      flush(() => fireEvent.click(hostedChip(view)));
      await waitFor(() => expect(screen.queryByRole("menu", { name: "Space menu" })).toBeTruthy());
      const region = view.container.querySelector<HTMLElement>(tag);
      if (!region) throw new Error(`no ${tag} in the roster`);
      flush(() => fireEvent.pointerDown(region, { pointerType: "touch" }));
      expect(screen.queryByRole("menu", { name: "Space menu" })).toBeNull();
    }
  });

  it("closes the Space menu on an outside touchstart when pointerdown is not delivered", async () => {
    hostedLocation();
    const view = render(() => hostedRoster());
    flush(() => fireEvent.click(hostedChip(view)));
    await waitFor(() => expect(screen.queryByRole("menu", { name: "Space menu" })).toBeTruthy());
    const list = view.container.querySelector<HTMLElement>("nav");
    if (!list) throw new Error("no roster list");
    flush(() => fireEvent.touchStart(list));
    expect(screen.queryByRole("menu", { name: "Space menu" })).toBeNull();
  });

  it("catches phone outside taps on a transparent backdrop", async () => {
    hostedLocation();
    const view = render(() => hostedRoster({ mobile: true }));
    flush(() => fireEvent.click(hostedChip(view)));
    await waitFor(() => expect(screen.queryByRole("menu", { name: "Space menu" })).toBeTruthy());
    const scrim = hostedMenu(view).previousElementSibling as HTMLElement | null;
    if (!scrim) throw new Error("no transparent backdrop on the phone menu");
    expect(scrim.classList.contains("popover-scrim")).toBe(true);
    expect(scrim.classList.contains("popover-scrim--transparent")).toBe(true);
    flush(() => fireEvent.click(scrim));
    expect(screen.queryByRole("menu", { name: "Space menu" })).toBeNull();
  });

  it("keeps the Space menu open across unrelated scrolls and closes on a history step", async () => {
    hostedLocation();
    const view = render(() => hostedRoster());
    flush(() => fireEvent.click(hostedChip(view)));
    await waitFor(() => expect(screen.queryByRole("menu", { name: "Space menu" })).toBeTruthy());
    flush(() => window.dispatchEvent(new Event("scroll")));
    expect(screen.queryByRole("menu", { name: "Space menu" })).not.toBeNull();
    flush(() => window.dispatchEvent(new PopStateEvent("popstate")));
    expect(screen.queryByRole("menu", { name: "Space menu" })).toBeNull();

    flush(() => fireEvent.click(hostedChip(view)));
    await waitFor(() => expect(screen.queryByRole("menu", { name: "Space menu" })).toBeTruthy());
    flush(() => window.dispatchEvent(new Event("hashchange")));
    expect(screen.queryByRole("menu", { name: "Space menu" })).toBeNull();
  });

  it("keeps the Join a Space form open across a viewport scroll", async () => {
    hostedLocation();
    const view = render(() => hostedRoster({ mobile: true }));
    flush(() => fireEvent.click(hostedChip(view)));
    flush(() => fireEvent.click(menuItem(view, "Join a Space")));
    const field = await screen.findByRole("textbox");
    await waitFor(() => expect(document.activeElement).toBe(field));
    flush(() => window.dispatchEvent(new Event("scroll")));
    expect(screen.queryByRole("menu", { name: "Space menu" })).not.toBeNull();
  });

  it("keeps the Join a Space form open when a drag releases outside the menu", async () => {
    hostedLocation();
    const view = render(() => hostedRoster({ mobile: true }));
    flush(() => fireEvent.click(hostedChip(view)));
    flush(() => fireEvent.click(menuItem(view, "Join a Space")));
    const field = await screen.findByRole("textbox");
    flush(() => fireEvent.pointerDown(field));
    flush(() => fireEvent.mouseDown(field));
    flush(() => fireEvent.click(document.body));
    expect(screen.queryByRole("menu", { name: "Space menu" })).not.toBeNull();
  });

  it("toggles the Space menu closed on a second press of the chip", async () => {
    hostedLocation();
    const view = render(() => hostedRoster());
    flush(() => fireEvent.click(hostedChip(view)));
    await waitFor(() => expect(screen.queryByRole("menu", { name: "Space menu" })).toBeTruthy());
    flush(() => fireEvent.pointerDown(hostedChip(view)));
    flush(() => fireEvent.touchStart(hostedChip(view)));
    flush(() => fireEvent.click(hostedChip(view)));
    expect(screen.queryByRole("menu", { name: "Space menu" })).toBeNull();
  });

  it("closes the Space menu after choosing Your Spaces and keeps the link", async () => {
    hostedLocation();
    const view = render(() => hostedRoster());
    flush(() => fireEvent.click(hostedChip(view)));
    const link = menuItem(view, "Your Spaces");
    expect(link.getAttribute("href")).toBe("https://neha.test");
    link.addEventListener("click", (event) => event.preventDefault(), { once: true });
    flush(() => fireEvent.click(link));
    expect(screen.queryByRole("menu", { name: "Space menu" })).toBeNull();
  });

  it("accepts a same-deployment invitation and leaves for it", async () => {
    const assign = hostedLocation();
    const view = render(() => hostedRoster());
    flush(() => fireEvent.click(hostedChip(view)));
    flush(() => fireEvent.click(menuItem(view, "Join a Space")));
    const field = view.baseElement.querySelector<HTMLInputElement>(".spacejoin__input");
    const form = view.baseElement.querySelector<HTMLFormElement>(".spacejoin");
    if (!field || !form) throw new Error("no invitation form");
    await waitFor(() => expect(document.activeElement).toBe(field));
    expect(
      [...form.querySelectorAll(".spacejoin__actions .btn")].map((button) =>
        button.textContent?.trim(),
      ),
    ).toEqual(["Cancel", "Continue"]);

    flush(() => fireEvent.input(field, { target: { value: "/space-invite#secret" } }));
    flush(() => fireEvent.submit(form));
    expect(assign).toHaveBeenCalledWith("https://neha.test/space-invite#secret");
    expect(screen.queryByRole("menu", { name: "Space menu" })).toBeNull();
  });

  it("refuses a link from another origin and stays in the Space", async () => {
    const assign = hostedLocation();
    const view = render(() => hostedRoster());
    flush(() => fireEvent.click(hostedChip(view)));
    flush(() => fireEvent.click(menuItem(view, "Join a Space")));
    const field = view.baseElement.querySelector<HTMLInputElement>(".spacejoin__input");
    const form = view.baseElement.querySelector<HTMLFormElement>(".spacejoin");
    if (!field || !form) throw new Error("no invitation form");

    flush(() =>
      fireEvent.input(field, { target: { value: "https://evil.example/space-invite#secret" } }),
    );
    flush(() => fireEvent.submit(form));
    expect(assign).not.toHaveBeenCalled();
    expect(view.baseElement.querySelector(".spacejoin__error")?.textContent).toBe(
      "Paste a Space or Account invitation link from neha.test.",
    );
    expect(field.getAttribute("aria-invalid")).toBe("true");
    expect(view.baseElement.querySelector(".spacechip__menu")).not.toBeNull();
  });

  it("leaves the invitation field before it closes the menu on Escape", async () => {
    hostedLocation();
    const view = render(() => hostedRoster());
    flush(() => fireEvent.click(hostedChip(view)));
    flush(() => fireEvent.click(menuItem(view, "Join a Space")));
    expect(view.baseElement.querySelector(".spacejoin")).not.toBeNull();

    flush(() => expect(closeShortcutLayer()).toBe(true));
    await waitFor(() => expect(view.baseElement.querySelector(".spacejoin")).toBeNull());
    expect(view.baseElement.querySelector(".spacechip__menu")).not.toBeNull();
    await waitFor(() => expect(document.activeElement?.textContent?.trim()).toBe("Join a Space"));

    flush(() => expect(closeShortcutLayer()).toBe(true));
    expect(view.baseElement.querySelector(".spacechip__menu")).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(hostedChip(view)));
  });

  it("keeps the menu when a focused node is removed, and closes when focus leaves", async () => {
    hostedLocation();
    const view = render(() => hostedRoster());
    flush(() => fireEvent.click(hostedChip(view)));
    const first = menuItem(view, "Your Spaces");
    await waitFor(() => expect(document.activeElement).toBe(first));

    // Removing the focused node, or a window that loses focus, reports no
    // related target. That is not the reader tabbing out of the menu.
    flush(() => fireEvent.focusOut(first, { relatedTarget: null }));
    expect(view.baseElement.querySelector(".spacechip__menu")).not.toBeNull();

    const outside = document.createElement("button");
    document.body.append(outside);
    try {
      flush(() => fireEvent.focusOut(first, { relatedTarget: outside }));
      expect(view.baseElement.querySelector(".spacechip__menu")).toBeNull();
    } finally {
      outside.remove();
    }
  });
});

describe("the roster's active Group", () => {
  it("scrolls a Group row into view when search opens it after mount", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Launch",
      created: "2026-01-01T00:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }],
      status: "idle",
      active_runs: [],
    };
    const [activeGroup, setActiveGroup] = createSignal<Group | null>(null);
    render(() => <Roster {...base} groups={[group]} activeGroup={activeGroup()} />);
    const scrolled: Element[] = [];
    const hadScroll = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = function scrollIntoView() {
      scrolled.push(this);
    };
    try {
      flush(() => setActiveGroup(group));
      await waitFor(() => expect(scrolled).toHaveLength(1));
      expect(scrolled[0]?.classList.contains("roster__row")).toBe(true);
      expect(scrolled[0]?.classList.contains("is-active")).toBe(true);
      expect(scrolled[0]?.textContent).toContain("Launch");
    } finally {
      Element.prototype.scrollIntoView = hadScroll;
    }
  });

  it("says the read failed instead of claiming there are no Bots", () => {
    const retry = vi.fn();
    const view = render(() => <Roster {...base} workspaceFailed onRetryWorkspace={retry} />);
    expect(view.container.textContent).toContain("Could not read Bots.");
    expect(view.container.textContent).not.toContain("No Bots yet");
    const button = view.container.querySelector<HTMLButtonElement>(".roster__empty button");
    expect(button?.textContent).toBe("Try again");
    flush(() => button && fireEvent.click(button));
    expect(retry).toHaveBeenCalledTimes(1);
  });

  it("offers a retry above a populated roster when a refresh fails", () => {
    const retry = vi.fn();
    const view = render(() => (
      <Roster
        {...base}
        bots={[space.bot]}
        chats={[space.chat]}
        readFailed
        onRetryWorkspace={retry}
      />
    ));
    expect(view.container.textContent).toContain("This refresh did not finish.");
    const button = view.container.querySelector<HTMLButtonElement>(".roster__empty button");
    flush(() => button && fireEvent.click(button));
    expect(retry).toHaveBeenCalledTimes(1);
  });

  it("offers a retry when a refresh failed and the last roster was empty", () => {
    const retry = vi.fn();
    const view = render(() => <Roster {...base} readFailed onRetryWorkspace={retry} />);
    expect(view.container.textContent).toContain("Could not read Bots.");
    const button = view.container.querySelector<HTMLButtonElement>(".roster__empty button");
    expect(button?.textContent).toBe("Try again");
    flush(() => button && fireEvent.click(button));
    expect(retry).toHaveBeenCalledTimes(1);
  });
});

describe("retained Chat rows", () => {
  it("orders several revoked Chats by id after Bots and before Groups", () => {
    const revoked = (id: string, name: string) =>
      ({ id, owner: "u1", bot: `b-${id}`, bot_name: name, bot_usable: false }) as Chat;
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Launch",
      created: "2026-01-01T00:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }],
      status: "idle",
      active_runs: [],
    };
    const view = render(() => (
      <Roster
        {...base}
        bots={[space.bot]}
        chats={[revoked("z", "Zed"), revoked("a", "Aria")]}
        groups={[group]}
      />
    ));

    expect(
      Array.from(view.container.querySelectorAll(".roster__name")).map((name) => name.textContent),
    ).toEqual(["Scout", "Aria", "Zed", "Launch"]);
    // Every Bot and Group row carries its quiet row action; the revoked Chat
    // keeps none.
    expect(view.container.querySelectorAll(".roster__row-more")).toHaveLength(2);
  });
});

describe("the roster's row action", () => {
  it("keeps the … action keyboard-reachable on a phone, opens the sheet on a long press or trigger click, and keeps it quiet on a wide viewport", async () => {
    const phone = render(() => <Roster {...base} bots={[space.bot]} chats={[space.chat]} mobile />);
    const phoneRow = phone.container.querySelector<HTMLButtonElement>(
      `[data-bot-row="${space.bot.id}"]`,
    );
    const phoneMore =
      phoneRow?.parentElement?.querySelector<HTMLButtonElement>("button[data-bot-menu]");
    expect(phoneMore).toBeTruthy();
    expect(phoneMore?.classList.contains("roster__row-more")).toBe(true);

    // Keyboard / AT users can activate the mobile … button directly to open the bottom sheet.
    flush(() => fireEvent.click(phoneMore!));
    const triggerSheet = phone.baseElement.querySelector<HTMLElement>(
      `[data-bot-menu-panel="${space.bot.id}"]`,
    );
    expect(triggerSheet?.classList.contains("popover--sheet")).toBe(true);
    expect(triggerSheet?.classList.contains("roster-sheet")).toBe(true);
    expect(triggerSheet?.previousElementSibling?.classList.contains("popover-scrim")).toBe(true);
    flush(() => expect(closeShortcutLayer()).toBe(true));
    expect(phone.baseElement.querySelector(`[data-bot-menu-panel="${space.bot.id}"]`)).toBeNull();

    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      const press = new MouseEvent("pointerdown", { bubbles: true, clientX: 20, clientY: 20 });
      Object.defineProperties(press, {
        pointerId: { value: 1 },
        pointerType: { value: "touch" },
        isPrimary: { value: true },
      });
      if (!phoneRow) throw new Error("no phone row");
      fireEvent(phoneRow, press);
      vi.advanceTimersByTime(500);
      for (let turn = 0; turn < 4; turn += 1) await Promise.resolve();
      flush();
      const sheet = phone.baseElement.querySelector<HTMLElement>(
        `[data-bot-menu-panel="${space.bot.id}"]`,
      );
      expect(sheet?.classList.contains("roster-sheet")).toBe(true);
      expect(sheet?.classList.contains("popover--sheet")).toBe(true);
      expect(sheet?.querySelector('[role="presentation"]')?.textContent).toContain("Scout");
      expect(sheet?.querySelector('[role="menuitem"]')?.textContent).toContain("Bot settings");
      // Releasing the long press delivers trailing mouse events to the pressed
      // row; they must not dismiss the sheet.
      fireEvent.pointerUp(phoneRow);
      fireEvent.mouseDown(phoneRow);
      fireEvent.click(phoneRow);
      expect(
        phone.baseElement.querySelector(`[data-bot-menu-panel="${space.bot.id}"]`),
      ).toBeTruthy();
    } finally {
      vi.useRealTimers();
    }
    phone.unmount();

    // The wide viewport reveals the same action on hover or keyboard focus, so
    // it carries no phone-only class there.
    const wide = render(() => <Roster {...base} bots={[space.bot]} chats={[space.chat]} />);
    const wideAction = wide.container.querySelector<HTMLElement>("button[data-bot-menu]");
    expect(wideAction).toBeTruthy();
    expect(wideAction?.classList.contains("roster__row-more--always")).toBe(false);
  });

  it("toggles the Bot row menu closed on a second press of its … button", () => {
    const view = render(() => <Roster {...base} bots={[space.bot]} chats={[space.chat]} />);
    const trigger = view.container.querySelector<HTMLButtonElement>(".roster__row-more");
    if (!trigger) throw new Error("no row menu trigger");
    flush(() => fireEvent.click(trigger));
    expect(view.baseElement.querySelector(`[data-bot-menu-panel="${space.bot.id}"]`)).toBeTruthy();

    // Pointerdown + click on the same trigger must toggle closed instead of
    // closing on pointerdown and immediately re-opening on click.
    flush(() => fireEvent.pointerDown(trigger));
    flush(() => fireEvent.click(trigger));
    expect(view.baseElement.querySelector(`[data-bot-menu-panel="${space.bot.id}"]`)).toBeNull();
  });

  it("keeps focus in an open row menu when a refresh replaces its Bot, Group, or Board", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Launch",
      created: "2026-01-01T00:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }],
      status: "idle",
      active_runs: [],
    };
    const board: BoardView = {
      board: "b1",
      owner: "u1",
      name: "Roadmap",
      claimants: [],
      tags: [],
      created: "2026-01-01T00:00:00.000Z",
      standalone: true,
      members: [],
      archived: false,
    };
    const [bots, setBots] = createSignal([space.bot]);
    const [groups, setGroups] = createSignal<Group[]>([group]);
    const [boards, setBoards] = createSignal<BoardView[]>([board]);
    const view = render(() => (
      <Roster {...base} bots={bots()} chats={[space.chat]} groups={groups()} boards={boards()} />
    ));
    const scope = within(view.container);

    async function assertSurvivesRefresh(
      triggerName: string,
      panelSelector: string,
      refresh: () => void,
    ) {
      flush(() => fireEvent.click(scope.getByRole("button", { name: triggerName })));
      const menu = await waitFor(() => {
        const found = view.baseElement.querySelector<HTMLElement>(panelSelector);
        expect(found).toBeTruthy();
        return found as HTMLElement;
      });
      await waitFor(() => expect(menu.contains(document.activeElement)).toBe(true));
      const focused = document.activeElement as HTMLElement;
      flush(refresh);
      await waitFor(() => expect(menu.contains(document.activeElement)).toBe(true));
      expect(document.activeElement).toBe(focused);

      // The refreshed menu still walks its items from the keyboard.
      flush(() => fireEvent.keyDown(document.activeElement as HTMLElement, { key: "ArrowDown" }));
      expect(document.activeElement).not.toBe(focused);
      expect(menu.contains(document.activeElement)).toBe(true);
      flush(() => expect(closeShortcutLayer()).toBe(true));
      await waitFor(() => expect(view.baseElement.querySelector(panelSelector)).toBeNull());
    }

    await assertSurvivesRefresh(
      t("notify.rowMenu", { name: space.bot.name }),
      `[data-bot-menu-panel="${space.bot.id}"]`,
      () => setBots([{ ...space.bot, name: "Scout refreshed" }]),
    );
    await assertSurvivesRefresh(
      t("group.more", { name: group.name }),
      `[data-group-menu-panel="${group.id}"]`,
      () => setGroups([{ ...group, name: "Launch refreshed" }]),
    );
    await assertSurvivesRefresh(
      t("boards.more", { name: board.name }),
      `[data-board-menu-panel="${board.board}"]`,
      () => setBoards([{ ...board, name: "Roadmap refreshed" }]),
    );
  });

  it("keeps the account menu open when clicking its non-focusable header", () => {
    const view = render(() => <Roster {...base} />);
    const trigger = view.container.querySelector<HTMLButtonElement>(".roster__account");
    if (!trigger) throw new Error("no account trigger");
    flush(() => fireEvent.click(trigger));
    const head = view.baseElement.querySelector<HTMLElement>(".action-menu__head");
    if (!head) throw new Error("no account menu head");
    flush(() => fireEvent.focusOut(head, { relatedTarget: null }));
    expect(view.baseElement.querySelector(".action-menu")).toBeTruthy();
  });
});

describe("the phone roster rows", () => {
  const primary = () => ({ ...space.bot, primary: true });
  const previews = {
    [space.chat.id]: { text: "Latest reply", file: false, at: "2026-01-01T09:30:00.000Z" },
  };

  function avatarHasDot(row: ParentNode): boolean {
    const avatar = row.querySelector("[data-avatar-engine]");
    return [...(avatar?.querySelectorAll("span") ?? [])].some((span) =>
      span.classList.contains("bav__dot"),
    );
  }

  function timeSpans(row: ParentNode): Element[] {
    return [...row.querySelectorAll("span")].filter((span) =>
      span.classList.contains("roster__time"),
    );
  }

  it("keeps a resting Primary Bot's preview screen-reader-only and reveals one active line", () => {
    const idle = render(() => (
      <Roster {...base} bots={[primary()]} chats={[space.chat]} previews={previews} mobile />
    ));
    const idleRow = idle.container.querySelector<HTMLButtonElement>('[data-bot-row="b1"]');
    if (!idleRow) throw new Error("no Primary row");
    expect(idleRow.classList.contains("roster__row--primary")).toBe(true);
    expect(within(idleRow).getByText("Latest reply").classList.contains("sr-only")).toBe(true);
    expect(idleRow.querySelector("[data-roster-state]")).toBeNull();
    expect(avatarHasDot(idleRow)).toBe(false);
    idle.unmount();

    const unread = render(() => (
      <Roster
        {...base}
        bots={[primary()]}
        chats={[space.chat]}
        previews={previews}
        unread={{ h1: true }}
        mobile
      />
    ));
    const unreadRow = unread.container.querySelector<HTMLButtonElement>('[data-bot-row="b1"]');
    if (!unreadRow) throw new Error("no unread Primary row");
    expect(unreadRow.classList.contains("is-unread")).toBe(true);
    expect(within(unreadRow).getByText("Latest reply").classList.contains("sr-only")).toBe(false);
    expect(unreadRow.querySelector("[data-roster-state]")).toBeNull();
    expect(unreadRow.querySelector("[data-avatar-engine]")?.classList.contains("bav--unread")).toBe(
      true,
    );
    expect(avatarHasDot(unreadRow)).toBe(true);
    unread.unmount();

    const waiting = render(() => (
      <Roster
        {...base}
        bots={[primary()]}
        chats={[space.chat]}
        previews={previews}
        statuses={{ h1: "waiting" }}
        attention={[waitingEntry(space.chat)]}
        mobile
      />
    ));
    const waitingRow = waiting.container.querySelector<HTMLButtonElement>('[data-bot-row="b1"]');
    if (!waitingRow) throw new Error("no waiting Primary row");
    const waitingState = waitingRow.querySelector("[data-roster-state]");
    expect(waitingState?.textContent).toContain("Waiting");
    expect(waitingState?.classList.contains("sr-only")).toBe(false);
    expect(within(waitingRow).queryByText("Latest reply")).toBeNull();
    expect(avatarHasDot(waitingRow)).toBe(true);
    waiting.unmount();

    const working = render(() => (
      <Roster
        {...base}
        bots={[primary()]}
        chats={[space.chat]}
        previews={previews}
        statuses={{ h1: "working" }}
        mobile
      />
    ));
    const workingRow = working.container.querySelector<HTMLButtonElement>('[data-bot-row="b1"]');
    if (!workingRow) throw new Error("no working Primary row");
    const workingState = workingRow.querySelector("[data-roster-state]");
    expect(workingState?.textContent).toBe("Working");
    expect(workingState?.classList.contains("roster__state--working")).toBe(true);
    expect(workingState?.classList.contains("sr-only")).toBe(false);
    expect(within(workingRow).queryByText("Latest reply")).toBeNull();
    working.unmount();
  });

  it("keeps a working unread Bot's state row working and an idle unread row preview-only", () => {
    const working = render(() => (
      <Roster
        {...base}
        bots={[space.bot]}
        chats={[space.chat]}
        previews={previews}
        statuses={{ h1: "working" }}
        unread={{ h1: true }}
        mobile
      />
    ));
    const workingRow = working.container.querySelector<HTMLButtonElement>('[data-bot-row="b1"]');
    if (!workingRow) throw new Error("no working unread Bot row");
    const workingState = workingRow.querySelector("[data-roster-state]");
    expect(workingState?.textContent).toBe("Working");
    expect(workingState?.classList.contains("roster__state--working")).toBe(true);
    expect(workingState?.classList.contains("roster__state--unread")).toBe(false);
    expect(workingState?.getAttribute("data-roster-state")).toBe("working");
    working.unmount();

    const unread = render(() => (
      <Roster
        {...base}
        bots={[space.bot]}
        chats={[space.chat]}
        previews={previews}
        unread={{ h1: true }}
        mobile
      />
    ));
    const unreadRow = unread.container.querySelector<HTMLButtonElement>('[data-bot-row="b1"]');
    if (!unreadRow) throw new Error("no idle unread Bot row");
    expect(unreadRow.querySelector("[data-roster-state]")).toBeNull();
    expect(unreadRow.classList.contains("is-unread")).toBe(true);
    expect(
      unreadRow.querySelector("[data-roster-dot]")?.classList.contains("roster__dot--unread"),
    ).toBe(true);
    unread.unmount();
  });

  it("moves an ordinary Bot's status dot to the trailing column on a phone and keeps the avatar dot on desktop", () => {
    const phone = render(() => (
      <Roster
        {...base}
        bots={[space.bot]}
        chats={[space.chat]}
        previews={previews}
        unread={{ h1: true }}
        mobile
      />
    ));
    const phoneRow = phone.container.querySelector<HTMLButtonElement>('[data-bot-row="b1"]');
    if (!phoneRow) throw new Error("no phone Bot row");
    const phoneTrail = phoneRow.querySelector("[data-roster-trail]");
    const phoneTimes = timeSpans(phoneRow);
    expect(phoneTimes).toHaveLength(1);
    expect(phoneTrail?.contains(phoneTimes[0] ?? null)).toBe(true);
    const phoneDot = phoneTrail?.querySelector("[data-roster-dot]");
    expect(phoneDot?.classList.contains("roster__dot--trail")).toBe(true);
    expect(phoneDot?.classList.contains("roster__dot--unread")).toBe(true);
    expect(phoneRow.querySelectorAll("[data-roster-dot]")).toHaveLength(1);
    expect(avatarHasDot(phoneRow)).toBe(false);
    phone.unmount();

    const waiting = render(() => (
      <Roster
        {...base}
        bots={[space.bot]}
        chats={[space.chat]}
        previews={previews}
        statuses={{ h1: "waiting" }}
        attention={[waitingEntry(space.chat)]}
        mobile
      />
    ));
    const waitingRow = waiting.container.querySelector<HTMLButtonElement>('[data-bot-row="b1"]');
    const waitingDot = waitingRow?.querySelector("[data-roster-trail] [data-roster-dot]");
    expect(waitingDot?.classList.contains("roster__dot--waiting")).toBe(true);
    waiting.unmount();

    const wide = render(() => (
      <Roster
        {...base}
        bots={[space.bot]}
        chats={[space.chat]}
        previews={previews}
        unread={{ h1: true }}
      />
    ));
    const wideRow = wide.container.querySelector<HTMLButtonElement>('[data-bot-row="b1"]');
    if (!wideRow) throw new Error("no wide Bot row");
    expect(wideRow.querySelector("[data-roster-trail]")).toBeNull();
    expect(wideRow.querySelectorAll("[data-roster-dot]")).toHaveLength(0);
    expect(avatarHasDot(wideRow)).toBe(true);
    expect(timeSpans(wideRow)).toHaveLength(1);
    expect(timeSpans(wideRow)[0]?.textContent).toBeTruthy();
    wide.unmount();
  });

  it("moves a Group row's status dot to the trailing column on a phone", () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Launch",
      created: "2026-01-01T00:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }],
      status: "idle",
      active_runs: [],
    };
    const groupPreviews = {
      g1: { text: "Hello", file: false, at: "2026-01-01T09:30:00.000Z" },
    };
    const phone = render(() => (
      <Roster {...base} groups={[group]} previews={groupPreviews} unread={{ g1: true }} mobile />
    ));
    const phoneRow = phone.container.querySelector<HTMLButtonElement>('[data-group-row="g1"]');
    const phoneTrail = phoneRow?.querySelector("[data-roster-trail]");
    expect(timeSpans(phoneRow ?? document.createElement("div"))).toHaveLength(1);
    expect(
      phoneTrail?.contains(timeSpans(phoneRow ?? document.createElement("div"))[0] ?? null),
    ).toBe(true);
    const phoneDots = [...(phoneRow?.querySelectorAll("[data-roster-dot]") ?? [])];
    expect(phoneDots).toHaveLength(1);
    expect(phoneDots[0]?.classList.contains("roster__dot--trail")).toBe(true);
    expect(phoneDots[0]?.classList.contains("roster__dot--unread")).toBe(true);
    expect(phoneTrail?.contains(phoneDots[0] ?? null)).toBe(true);
    phone.unmount();

    const wide = render(() => (
      <Roster {...base} groups={[group]} previews={groupPreviews} unread={{ g1: true }} />
    ));
    const wideRow = wide.container.querySelector<HTMLButtonElement>('[data-group-row="g1"]');
    const wideDots = [...(wideRow?.querySelectorAll("[data-roster-dot]") ?? [])];
    expect(wideDots).toHaveLength(1);
    expect(wideDots[0]?.classList.contains("roster__dot--trail")).toBe(false);
    expect(wideDots[0]?.parentElement?.classList.contains("roster__avatar")).toBe(true);
    expect(wideRow?.querySelector("[data-roster-trail]")).toBeNull();
    expect(timeSpans(wideRow ?? document.createElement("div"))).toHaveLength(1);
    wide.unmount();
  });

  it("shows a cleaned draft under the name and lets Waiting outrank it", () => {
    const drafts = { [space.chat.id]: "**Ship** the report\nnext" };
    const wide = render(() => (
      <Roster {...base} bots={[space.bot]} chats={[space.chat]} drafts={drafts} />
    ));
    const wideRow = wide.container.querySelector<HTMLButtonElement>('[data-bot-row="b1"]');
    expect(wideRow?.querySelector("[data-roster-draft]")?.textContent).toBe("Draft: ");
    expect(wideRow?.textContent).toContain("Draft: Ship the report next");
    wide.unmount();

    flush(() => setLocale("zh-CN"));
    const phone = render(() => (
      <Roster {...base} bots={[space.bot]} chats={[space.chat]} drafts={drafts} mobile />
    ));
    const phoneRow = phone.container.querySelector<HTMLButtonElement>('[data-bot-row="b1"]');
    expect(phoneRow?.querySelector("[data-roster-draft]")?.textContent).toBe("草稿：");
    expect(phoneRow?.textContent).toContain("草稿：Ship the report next");
    phone.unmount();
    flush(() => setLocale("en-US"));

    const waiting = render(() => (
      <Roster
        {...base}
        bots={[space.bot]}
        chats={[space.chat]}
        drafts={drafts}
        statuses={{ h1: "waiting" }}
        attention={[waitingEntry(space.chat)]}
        mobile
      />
    ));
    const waitingRow = waiting.container.querySelector<HTMLButtonElement>('[data-bot-row="b1"]');
    expect(waitingRow?.querySelector("[data-roster-state]")).toBeTruthy();
    expect(waitingRow?.querySelector("[data-roster-draft]")).toBeNull();
    waiting.unmount();
  });

  it("hides an archived Group's draft and keeps drafts on active Groups", () => {
    const active: Group = {
      id: "g1",
      owner: "u1",
      name: "Active",
      created: "2026-01-01T00:00:00.000Z",
      members: [],
      status: "idle",
      active_runs: [],
    };
    const archived: Group = { ...active, id: "g2", name: "Archived", archived: true };
    const view = render(() => (
      <Roster
        {...base}
        groups={[active, archived]}
        drafts={{ g1: "Active draft", g2: "Archived draft" }}
        previews={{ g2: { text: "Archived preview", file: false } }}
      />
    ));
    const activeRow = view.container.querySelector<HTMLButtonElement>('[data-group-row="g1"]');
    if (!activeRow) throw new Error("no active Group row");
    expect(activeRow.querySelector("[data-roster-draft]")?.textContent).toBe("Draft: ");
    expect(activeRow.textContent).toContain("Active draft");

    const toggle = [...view.container.querySelectorAll<HTMLButtonElement>(".segmented__item")].find(
      (button) => button.textContent?.trim() === "Archived",
    );
    if (!toggle) throw new Error("no Archived Group toggle");
    flush(() => fireEvent.click(toggle));
    const archivedRow = view.container.querySelector<HTMLButtonElement>('[data-group-row="g2"]');
    if (!archivedRow) throw new Error("no archived Group row");
    expect(archivedRow.querySelector("[data-roster-draft]")).toBeNull();
    expect(archivedRow.textContent).not.toContain("Draft: ");
    expect(archivedRow.textContent).toContain("Archived preview");
    view.unmount();
  });
});

describe("the roster's Group pictures", () => {
  it("keeps one placeholder of the composite's own size for an empty Group", () => {
    const empty: Group = {
      id: "g1",
      owner: "u1",
      name: "Ops",
      created: "2026-01-01T00:00:00.000Z",
      members: [],
      status: "idle",
      active_runs: [],
    };
    const view = render(() => <Roster {...base} groups={[empty]} />);
    const pictures = view.container.querySelector<HTMLElement>(
      ".roster__row--group .member-pictures",
    );
    if (!pictures) throw new Error("no Group pictures");
    expect(pictures.classList.contains("member-pictures--empty")).toBe(true);
    expect(pictures.querySelector(":scope > .avatar")?.textContent).toBe("O");
  });
});

// The plus opens the New menu, and New Bot opens the same centred dialog on a
// wide viewport and the same dialog as a bottom sheet on a phone.
describe("the New menu", () => {
  const creating = { canCreateBot: true };

  function chooseNewBot(view: ReturnType<typeof render>) {
    flush(() => fireEvent.click(elementOf(view, ".roster__new")));
    const item = [...view.baseElement.querySelectorAll<HTMLElement>('[role="menuitem"]')].find(
      (known) => known.textContent?.trim() === "New Bot",
    );
    if (!item) throw new Error("no New Bot item");
    flush(() => fireEvent.click(item));
  }

  function elementOf(view: ReturnType<typeof render>, selector: string) {
    const found = view.container.querySelector<HTMLElement>(selector);
    if (!found) throw new Error(`no ${selector}`);
    return found;
  }

  it("lists New Bot alone when the Space cannot make Groups", () => {
    const view = render(() => <Roster {...base} {...creating} />);
    flush(() => fireEvent.click(elementOf(view, ".roster__new")));
    expect(
      [...view.baseElement.querySelectorAll('[role="menuitem"]')].map((item) =>
        item.textContent?.trim(),
      ),
    ).toEqual(["New Bot"]);
    expect(view.container.querySelector(".roster__new-group")).toBeNull();
  });

  it("opens New Bot in a centred dialog without replacing the roster list", async () => {
    const view = render(() => <Roster {...base} {...creating} />);
    chooseNewBot(view);
    const form = await waitFor(() => {
      const found = document.querySelector<HTMLFormElement>(".dialog.roster-create");
      expect(found).not.toBeNull();
      return found;
    });
    expect(form?.getAttribute("role")).toBe("dialog");
    expect(form?.getAttribute("aria-modal")).toBe("true");
    expect(document.querySelector(".dialog-layer")).not.toBeNull();
    expect(view.container.querySelector(".roster__list")).not.toBeNull();
    expect(view.container.querySelector(".roster-create")).toBeNull();
  });

  it("raises the New Bot form as a modal sheet on a phone", async () => {
    const view = render(() => <Roster {...base} {...creating} mobile />);
    chooseNewBot(view);
    const sheet = await waitFor(() => {
      const found = document.querySelector<HTMLFormElement>(".roster-create");
      expect(found).not.toBeNull();
      return found;
    });
    expect(sheet?.getAttribute("role")).toBe("dialog");
    expect(sheet?.getAttribute("aria-modal")).toBe("true");
    expect(sheet?.querySelector(".dialog__title")?.textContent).toBe("New Bot");
    expect(sheet?.querySelector(".roster-create__foot .btn--primary")?.textContent).toBe(
      "Create Bot",
    );
    expect(sheet?.querySelector('button[aria-label="Change picture"]')).toBeTruthy();
    expect(sheet?.querySelector("[data-avatar-series]")).toBeNull();
    // The roster's own list holds no form while the sheet covers it.
    expect(view.container.querySelector(".roster-create")).toBeNull();
    expect(view.container.querySelector(".roster__list")).not.toBeNull();
    // Closing the untouched sheet returns focus to the control that opened it.
    const close = sheet?.querySelector<HTMLButtonElement>(".dialog__close");
    if (!close) throw new Error("no Close");
    flush(() => fireEvent.click(close));
    await waitFor(() => expect(document.querySelector(".roster-create")).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.container.querySelector(".roster__new")),
    );
  });

  it("holds focus in the desktop dialog and returns it to the plus on Close", async () => {
    const view = render(() => <Roster {...base} {...creating} />);
    chooseNewBot(view);
    await waitFor(() =>
      expect(document.activeElement).toBe(document.querySelector('[name="bot_name"]')),
    );
    const close = document.querySelector<HTMLButtonElement>(".roster-create .dialog__close");
    if (!close) throw new Error("no Close");
    fireEvent.click(close);
    await waitFor(() => expect(document.querySelector(".roster-create")).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.container.querySelector(".roster__new")),
    );
  });

  it("offers an SSH Computer beside a Local one as the new Bot's Home", async () => {
    const sshConfig = {
      host: "build.example.com",
      port: 2222,
      username: "ada",
      host_key_fingerprint: "SHA256:abc",
      auth_kind: "private_key" as const,
      read_only: false,
    };
    const ssh: Computer = {
      ...space.computer,
      id: "s1",
      kind: "ssh",
      name: "Build Box",
      working_dir: "/srv/app",
      online: true,
      supports_grants: false,
      supports_full_access: false,
      supports_cwd: true,
      ssh: sshConfig,
      ssh_status: "ready",
    };
    const unreachable: Computer = {
      ...ssh,
      id: "s2",
      name: "Old Box",
      online: false,
      ssh: { ...sshConfig, host: "old.example.com" },
      ssh_status: { unreachable: "connection refused" },
    };
    const view = render(() => (
      <Roster
        {...base}
        {...creating}
        computers={[space.computer, space.hostedComputer, ssh, unreachable]}
      />
    ));
    chooseNewBot(view);
    const trigger = document.querySelector<HTMLButtonElement>('button[name="bot_computer"]');
    if (!trigger) throw new Error("no Computer picker");
    flush(() => fireEvent.click(trigger));
    const menu = within(await within(view.baseElement).findByRole("menu", { name: "Computer" }));
    // A Local Computer and a reachable SSH Computer can take the new Bot; an
    // unreachable SSH Computer stays disabled, and a Hosted Computer is never a
    // Home choice.
    expect(menu.getByRole("menuitemradio", { name: /Local Computer/ })).toBeTruthy();
    const ready = menu.getByRole("menuitemradio", {
      name: /Build Box.*ada@build.example.com:2222/,
    });
    const old = menu.getByRole("menuitemradio", { name: /Old Box.*ada@old.example.com:2222/ });
    expect(ready).toHaveProperty("disabled", false);
    expect(old).toHaveProperty("disabled", true);
    expect(menu.queryByRole("menuitemradio", { name: /Hosted Computer/ })).toBeNull();
  });
});

// The account menu is the one way from a Space to the Console's pages on a
// Hosted Deployment. A Local Deployment has no Console and keeps Settings and
// Sign out alone.
describe("the roster's account menu", () => {
  it("sends a Hosted Account to the Console's pages", async () => {
    const view = render(() => roster({ consoleLinks: hostedLinks() }));
    const items = openAccountMenu(view);

    expect(accountLabels(items)).toEqual([
      "Account & security",
      "Your Spaces",
      "Invitations",
      "Administration",
      "Sign out",
    ]);
    expect(items.map((item) => item.getAttribute("href"))).toEqual([
      "https://neha.test/console/account",
      "https://neha.test/console/spaces",
      "https://neha.test/console/invitations",
      "https://neha.test/console/admin",
      null,
    ]);
    // No invitation waits, so the Invitations item carries no count.
    expect(accountMenu(view).querySelector(".action-menu__count")).toBeNull();
    // The menu opens on its first action.
    await waitFor(() => expect(document.activeElement).toBe(items[0]));

    // Choosing a Console page closes the menu behind the navigation.
    const yourSpaces = items[1];
    if (!yourSpaces) throw new Error("no Your Spaces item");
    yourSpaces.addEventListener("click", (event) => event.preventDefault(), { once: true });
    flush(() => fireEvent.click(yourSpaces));
    expect(view.baseElement.querySelector(".action-menu")).toBeNull();
  });

  it("leaves out the Console pages this deployment does not offer", () => {
    const view = render(() =>
      roster({ consoleLinks: hostedLinks({ invitations: null, admin: null }) }),
    );
    expect(accountLabels(openAccountMenu(view))).toEqual([
      "Account & security",
      "Your Spaces",
      "Sign out",
    ]);
  });

  it("shows the pending invitation count on the Invitations item", () => {
    const view = render(() => roster({ consoleLinks: hostedLinks({ invitationsPending: 2 }) }));
    const items = openAccountMenu(view);

    const invitations = items.find((item) => item.getAttribute("href")?.endsWith("/invitations"));
    if (!invitations) throw new Error("no Invitations item");
    expect(invitations.getAttribute("aria-label")).toBe("Invitations, 2 pending");
    const count = invitations.querySelector(".action-menu__count");
    expect(count?.textContent).toBe("2");
    expect(count?.getAttribute("aria-hidden")).toBe("true");
    // The count never leaks into the visible label of another item.
    expect(accountLabels(items)).toEqual([
      "Account & security",
      "Your Spaces",
      "Invitations2",
      "Administration",
      "Sign out",
    ]);
  });

  it("keeps Local Sign out alone", () => {
    const onSignOut = vi.fn();
    const view = render(() => roster({ consoleLinks: null, onSignOut }));

    const items = openAccountMenu(view);
    expect(accountLabels(items)).toEqual(["Sign out"]);
    expect(accountMenu(view).querySelector('a[href*="/console/"]')).toBeNull();
    expect(accountMenu(view).querySelector(".action-menu__count")).toBeNull();

    const signOut = items[0];
    if (!signOut) throw new Error("no Sign out item");
    flush(() => fireEvent.click(signOut));
    expect(onSignOut).toHaveBeenCalledTimes(1);
  });
});

describe("passive update notice", () => {
  it("renders a quiet update row, reloads on click, and reports offline failure inline", async () => {
    const reload = vi.fn(async () => false);
    const view = render(() => roster({ updateAvailable: true, onReloadApp: reload }));

    const notice = view.container.querySelector("[data-roster-update]");
    expect(notice?.textContent).toContain("Update available");
    const button = notice?.querySelector<HTMLButtonElement>("button");
    expect(button?.textContent).toBe("Update");

    fireEvent.click(button!);
    await vi.waitFor(() => {
      expect(reload).toHaveBeenCalledTimes(1);
      expect(notice?.textContent).toContain("The reload did not finish. Try again.");
    });
  });

  it("collapses the update control to an accessible icon button on the folded rail", async () => {
    const reload = vi.fn(async () => true);
    const view = render(() =>
      roster({ updateAvailable: true, collapsed: true, onReloadApp: reload }),
    );

    const iconButton = view.getByRole("button", { name: "Update available — reload" });
    fireEvent.click(iconButton);
    await vi.waitFor(() => expect(reload).toHaveBeenCalledTimes(1));
  });
});
