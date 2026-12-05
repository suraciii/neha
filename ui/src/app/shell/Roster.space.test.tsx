// The desktop Space chip shares the roster header with the account avatar.
// It names the current Space, counts waits in other Spaces, and anchors its picker.
import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, Chat, Group } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { space } from "@/test/fakeSpace";
import Roster from "./Roster";

const account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } as Account;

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
  libraryOpen: false,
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
  onPlugins: () => {},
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

afterEach(() => {
  cleanup();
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
    // A reader hears the count in the bridge's one sentence.
    expect(chip(view).getAttribute("aria-label")).toBe("Spaces: Acme, 0 waiting in other Spaces");
    expect(chip(view).getAttribute("aria-haspopup")).toBe("menu");
    expect(chip(view).querySelector(".spacechip__count")).toBeNull();

    // The shell reports the waits in the other Spaces; the chip carries them.
    flush(() => shell.tell({ waiting: 3 }));
    await waitFor(() =>
      expect(chip(view).querySelector(".spacechip__count")?.textContent).toBe("3"),
    );
    expect(chip(view).getAttribute("aria-label")).toBe("Spaces: Acme, 3 waiting in other Spaces");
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
      "Spaces: Acme Studio, 2 waiting in other Spaces",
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

    expect(shell.openSpaces).toHaveBeenCalledWith(rect);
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
    const button = view.container.querySelector<HTMLButtonElement>(".side-empty__retry");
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
    const button = view.container.querySelector<HTMLButtonElement>(".side-empty__retry");
    flush(() => button && fireEvent.click(button));
    expect(retry).toHaveBeenCalledTimes(1);
  });

  it("offers a retry when a refresh failed and the last roster was empty", () => {
    const retry = vi.fn();
    const view = render(() => <Roster {...base} readFailed onRetryWorkspace={retry} />);
    expect(view.container.textContent).toContain("Could not read Bots.");
    const button = view.container.querySelector<HTMLButtonElement>(".side-empty__retry");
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
    expect(view.container.querySelectorAll(".roster__row-more")).toHaveLength(1);
  });
});

// The plus opens the New menu, and New Bot opens the same centred dialog on a
// wide viewport and the same dialog as a bottom sheet on a phone.
describe("the New menu", () => {
  const creating = { canCreateBot: true };

  function chooseNewBot(view: ReturnType<typeof render>) {
    flush(() => fireEvent.click(elementOf(view, ".roster__new")));
    const item = [...view.container.querySelectorAll<HTMLElement>('[role="menuitem"]')].find(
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
      [...view.container.querySelectorAll('[role="menuitem"]')].map((item) =>
        item.textContent?.trim(),
      ),
    ).toEqual(["New Bot"]);
    expect(view.container.querySelector(".roster__new-group")).toBeNull();
  });

  it("opens New Bot in a centred dialog without replacing the roster list", () => {
    const view = render(() => <Roster {...base} {...creating} />);
    chooseNewBot(view);
    const form = document.querySelector<HTMLFormElement>(".dialog.roster-create");
    expect(form).not.toBeNull();
    expect(form?.getAttribute("role")).toBe("dialog");
    expect(form?.getAttribute("aria-modal")).toBe("true");
    expect(document.querySelector(".dialog-layer")).not.toBeNull();
    expect(view.container.querySelector(".roster__list")).not.toBeNull();
    expect(view.container.querySelector(".roster-create")).toBeNull();
  });

  it("raises the New Bot form as a modal sheet on a phone", async () => {
    const view = render(() => <Roster {...base} {...creating} mobile />);
    chooseNewBot(view);
    const sheet = document.querySelector<HTMLFormElement>(".roster-create");
    expect(sheet?.getAttribute("role")).toBe("dialog");
    expect(sheet?.getAttribute("aria-modal")).toBe("true");
    expect(sheet?.querySelector(".dialog__title")?.textContent).toBe("Create new Bot");
    expect(sheet?.querySelector(".roster-create__foot .btn--primary")?.textContent).toBe(
      "Create Bot",
    );
    expect(sheet?.querySelectorAll(".create-bot__colour")).toHaveLength(11);
    // The roster's own list holds no form while the sheet covers it.
    expect(view.container.querySelector(".roster-create")).toBeNull();
    expect(view.container.querySelector(".roster__list")).not.toBeNull();
    // Cancel closes the sheet and gives the focus back to the plus.
    const cancel = sheet?.querySelector<HTMLButtonElement>(".roster-create__foot .btn--quiet");
    if (!cancel) throw new Error("no Cancel");
    flush(() => fireEvent.click(cancel));
    expect(document.querySelector(".roster-create")).toBeNull();
    await waitFor(() =>
      expect(document.activeElement).toBe(view.container.querySelector(".roster__new")),
    );
  });

  it("holds focus in the desktop dialog and returns it to the plus on Cancel", async () => {
    const view = render(() => <Roster {...base} {...creating} />);
    chooseNewBot(view);
    await waitFor(() =>
      expect(document.activeElement).toBe(document.querySelector('[name="bot_name"]')),
    );
    const cancel = document.querySelector<HTMLButtonElement>(".roster-create__foot .btn--quiet");
    if (!cancel) throw new Error("no Cancel");
    fireEvent.click(cancel);
    await waitFor(() => expect(document.querySelector(".roster-create")).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.container.querySelector(".roster__new")),
    );
  });
});
