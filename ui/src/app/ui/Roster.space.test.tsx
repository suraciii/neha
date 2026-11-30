// The roster's top line when the desktop shell is there: the Space chip takes
// the line's leading position, while the browser client's roster draws no
// brand (the Neha mark belongs to the sign-in page). The chip names the Space
// the shell says, counts the waits in the other Spaces, and asks the shell to
// put its picker where the chip sits.
import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account } from "@/shared/api/wire";
import { setLocale } from "@/shared/i18n";
import Roster from "./Roster";

const account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } as Account;

// A roster with no Bots: the chip is the whole of what this test reads.
function roster() {
  return (
    <Roster
      account={account}
      bots={[]}
      chats={[]}
      activeChat={null}
      previews={{}}
      statuses={{}}
      progress={{}}
      unread={{}}
      attention={[]}
      libraryOpen={false}
      computers={[]}
      canCreateBot={false}
      onCreateBot={async () => null}
      onChat={() => {}}
      onStart={() => {}}
      onNameBot={() => {}}
      onSearch={() => {}}
      searchOpen={false}
      newBotRequest={0}
      onPlugins={() => {}}
      onSettings={() => {}}
      onSignOut={() => {}}
    />
  );
}

// The bridge a Space page holds.
function bridge(label = "Acme") {
  const openSpaces = vi.fn();
  const stop = vi.fn();
  let announce: ((attention: { waiting: number; label?: string }) => void) | null = null;
  const api = {
    openSpaces,
    getSpaceLabel: vi.fn().mockResolvedValue(label),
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
    // The browser roster's one line is the New Bot action; the brand mark
    // belongs to the sign-in page, not the roster.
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
