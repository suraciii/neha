// The client at a phone width: the roster is the page until a Chat or a
// surface opens, and the system Back walks the same steps the page's Back does.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import { cleanup, fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import { space } from "./test/fakeSpace";
import { button, element, mobile, panelText, renderApp, rosterRow, useView } from "./test/view";

vi.mock("./lib/ws", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./lib/ws")>()),
  Commands: (await import("./test/fakeSpace")).FakeCommands,
}));

// Opens the account menu and chooses Settings on the screen it is on.
function openSettings(view: ReturnType<typeof renderApp>) {
  flush(() => fireEvent.click(element(view, ".roster__account")));
  flush(() => fireEvent.click(button(view, "Settings")));
}

describe("the mobile client", () => {
  useView();

  it("opens a Chat from the roster as a history entry that Back closes", async () => {
    history.replaceState(null, "");
    mobile();
    const view = renderApp();

    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    expect(view.container.querySelector(".app--detail")).toBeNull();
    const before = history.length;

    fireEvent.click(rosterRow(view, "Scout"));
    await waitFor(() => expect(view.container.querySelector(".app--detail")).toBeTruthy());
    expect(history.state?.chat).toBe(space.chat.id);
    // A push, not a replace, so the entry has somewhere to go back to.
    expect(history.length).toBe(before + 1);

    history.back();
    await waitFor(() => expect(view.container.querySelector(".app--detail")).toBeNull());
    expect(rosterRow(view, "Scout")).toBeTruthy();

    // Forward reopens the Chat its entry names.
    history.forward();
    await waitFor(() => expect(view.container.querySelector(".app--detail")).toBeTruthy());
  });

  it("restores an open Chat from its history entry after a reload", async () => {
    history.replaceState({ chat: space.chat.id, view: "chats", section: null, bot: null }, "");
    const before = history.length;
    mobile();
    const view = renderApp();

    await waitFor(() => expect(view.container.querySelector(".app--detail")).toBeTruthy());
    expect(history.state?.chat).toBe(space.chat.id);
    expect(history.length).toBe(before);
    await waitFor(() => expect(element(view, ".chat__titles h1").textContent).toBe("Scout"));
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
      await waitFor(() => expect(view.container.querySelector(".app--detail")).toBeTruthy());
      expect(history.state?.chat).toBe(space.chat.id);
      expect(location.search).toBe("");
      await waitFor(() => expect(view.container.querySelector('[data-message="m1"]')).toBeTruthy());
      await waitFor(() => expect(scroll).toHaveBeenCalled());
    } finally {
      if (original) Element.prototype.scrollIntoView = original;
    }
    history.replaceState(null, "", "/");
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
    await waitFor(() => expect(element(opened, ".settings-home")).toBeTruthy());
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

    // And the step the entry holds returns to the Settings list.
    history.back();
    await waitFor(() => expect(element(view, ".settings-home")).toBeTruthy());
  });

  it("restores a Chat from an entry the client before this one wrote", async () => {
    // The client before this one wrote an entry that names only its Chat. An
    // installed client that upgrades and reloads must land on that Chat, in the
    // same entry rather than in a new one.
    history.replaceState({ nehaChat: space.chat.id }, "");
    const before = history.length;
    mobile();
    const view = renderApp();

    await waitFor(() => expect(view.container.querySelector(".app--detail")).toBeTruthy());
    expect(history.state?.nehaChat).toBe(space.chat.id);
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

    await waitFor(() => expect(view.container.querySelector(".app--detail")).toBeTruthy());
    expect(history.state?.chat ?? null).toBeNull();

    narrow = true;
    for (const listener of listeners) listener({ matches: true });
    await waitFor(() => expect(history.state?.chat).toBe(space.chat.id));
  });

  it("walks a management detail back out of the phone's history", async () => {
    // A phone shows one surface at a time, so a management detail is a step the
    // system Back must be able to leave. Backing out of the Models section the
    // User reached from the account menu returns to the Settings list, and the
    // next Back leaves Settings and then closes the Chat behind it.
    history.replaceState(null, "");
    mobile();
    const view = renderApp();

    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    fireEvent.click(rosterRow(view, "Scout"));
    await waitFor(() => expect(view.container.querySelector(".app--detail")).toBeTruthy());

    openSettings(view);
    await waitFor(() => expect(element(view, ".settings-home")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Models")));
    await waitFor(() => expect(panelText(view, "Models")).toBeTruthy());

    // The system Back leaves the detail for the Settings list, which is what the
    // page's own Back does.
    history.back();
    await waitFor(() => expect(element(view, ".settings-home")).toBeTruthy());

    // The next Back leaves Settings for the Chat the surface was opened from.
    history.back();
    await waitFor(() => expect(element(view, ".chat__titles h1").textContent).toBe("Scout"));
    expect(history.state?.chat).toBe(space.chat.id);

    // And the one after that closes the Chat, the way a Chat with no surface
    // behind it does.
    history.back();
    await waitFor(() => expect(view.container.querySelector(".app--detail")).toBeNull());
    expect(history.state?.chat ?? null).toBeNull();
    expect(rosterRow(view, "Scout")).toBeTruthy();
  });

  it("walks the Skills library back out of the phone's history", async () => {
    // The Plugins row opens a library. Skills sits beside Integrations in it, and
    // the library is a step of its own, so the system Back leaves it for the
    // roster rather than skipping it, and Forward lands on the library again.
    history.replaceState(null, "");
    mobile();
    const view = renderApp();

    await waitFor(() => expect(view.container.querySelector(".roster__plugins")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".roster__plugins")));
    await waitFor(() => expect(element(view, ".library > h1").textContent).toBe("Integrations"));
    expect(history.state?.view).toBe("integrations");

    flush(() => fireEvent.click(button(view, "Skills")));
    await waitFor(() => expect(element(view, ".library > h1").textContent).toBe("Skills"));
    expect(history.state?.view).toBe("skills");
    await waitFor(() => expect(space.asked).toContain("skill_list"));

    history.back();
    await waitFor(() => expect(element(view, ".library > h1").textContent).toBe("Integrations"));
    expect(history.state?.view).toBe("integrations");

    // The view's own Back selects the Chats, and the history records the screen
    // it lands on.
    flush(() => fireEvent.click(element(view, ".library__back button")));
    await waitFor(() => expect(history.state?.view).toBe("chats"));
    expect(view.container.querySelector(".library")).toBeNull();
    expect(rosterRow(view, "Scout")).toBeTruthy();
  });

  it("restores a library view from its history entry after a reload", async () => {
    // A phone reloads into the library its entry names: the decoder reads the
    // view back as Skills rather than as Chats, and the view reads its list.
    history.replaceState({ chat: null, view: "skills", section: null, bot: null }, "");
    const before = history.length;
    mobile();
    const view = renderApp();

    await waitFor(() => expect(element(view, ".library > h1").textContent).toBe("Skills"));
    await waitFor(() => expect(space.asked).toContain("skill_list"));
    // The restore wrote no entry of its own.
    expect(history.length).toBe(before);
  });

  it("takes a management page's Back out of the phone's history", async () => {
    // The page's Back and the system Back are one step: pressing the page's Back
    // leaves the same entry behind, so the system Back then leaves the surface
    // rather than the Chat it was opened from.
    history.replaceState(null, "");
    mobile();
    const view = renderApp();

    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    fireEvent.click(rosterRow(view, "Scout"));
    await waitFor(() => expect(view.container.querySelector(".app--detail")).toBeTruthy());

    openSettings(view);
    await waitFor(() => expect(element(view, ".settings-home")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Computers")));
    await waitFor(() => expect(panelText(view, "Computers")).toBeTruthy());

    // The page's Back leaves the section for the list of sections.
    flush(() => fireEvent.click(element(view, ".page__back")));
    await waitFor(() => expect(element(view, ".settings-home")).toBeTruthy());

    // And the system Back leaves the surface for the Chat it was opened from.
    history.back();
    await waitFor(() => expect(view.container.querySelector(".app--detail")).toBeTruthy());
    expect(history.state?.chat).toBe(space.chat.id);
  });

  it("shows the setup steps alone during a narrow first run", async () => {
    // A Space with no Provider and no Bot shows its two setup steps; on a phone
    // the steps fill the viewport, and the roster appears once setup is done.
    space.providers = [];
    space.chats = [];
    history.replaceState(null, "");
    mobile();
    const view = renderApp();

    await waitFor(() => expect(element(view, ".app").className).toContain("app--setup"));
    expect(view.container.querySelector(".setup")).toBeTruthy();
    expect(element(view, ".app").className).not.toContain("app--detail");
    await waitFor(() => expect(view.container.querySelector(".app--setup")).toBeTruthy());
  });

  it("keeps the narrow layout's roster hidden beside an open surface", () => {
    // The shell's layout is a stylesheet rule: beside a detail the roster gives
    // way, and a library or the setup steps fill the viewport the same way.
    const css = readFileSync(resolve(process.cwd(), "src/styles.css"), "utf8");
    const narrow = css.slice(css.indexOf("@media (max-width: 900px)"));
    expect(narrow).toContain(".app--detail .roster");
    expect(narrow).toContain(".app--library .roster");
    expect(narrow).toContain(".app--setup .roster");
    expect(narrow).toMatch(/\.app--detail \.main[^{]*\{[^}]*display:\s*flex/);
  });
});
