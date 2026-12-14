// The window's title names the Space the page shows and counts what waits for
// the User there, in the one shape the desktop shell parses. The browser client
// names the host it was opened on.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import { api, type RecordEvent } from "@/shared/api";
import { browserLocation } from "@/shared/lib/navigation";
import { space } from "@/test/fakeSpace";
import { element, openChat, renderApp, useView } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

afterEach(() => {
  document.title = "";
  delete (window as { nehaDesktop?: unknown }).nehaDesktop;
});

describe("the window title", () => {
  it("names the host when the browser client has nothing waiting", async () => {
    await openChat();
    await waitFor(() => expect(document.title).toBe("localhost — Neha"));
  });

  it("puts the count of what waits in front of the name", async () => {
    // One approval waits in a Chat the page is not reading: the attention list
    // the roster reads also carries the count the shell parses.
    space.chats = [space.chat, space.otherChat];
    space.approvals.push({
      approval: "a-r2",
      run: "r2",
      bot: "b2",
      chat: "h2",
      action: "act-r2",
      step: 1,
      tool: "shell",
      summary: "printf hi > a.txt",
      reason: "first_use_local",
      rule: null,
    });
    renderApp();
    await waitFor(() => expect(document.title).toBe("(1) localhost — Neha"));
  });

  it("drops the waiting count when a shared Bot's access is revoked", async () => {
    space.chats = [space.chat, space.otherChat];
    space.approvals.push({
      approval: "a-r2",
      run: "r2",
      bot: "b2",
      chat: "h2",
      action: "act-r2",
      step: 1,
      tool: "shell",
      summary: "printf hi > a.txt",
      reason: "first_use_local",
      rule: null,
    });
    renderApp();
    await waitFor(() => expect(document.title).toBe("(1) localhost — Neha"));

    // The Space no longer lists the Approval for this User after the Bot's
    // sharing is revoked; the authority event asks for the one read that
    // clears the badge and the title together.
    space.approvals = [];
    space.handlers?.onEvent?.({
      seq: "9",
      kind: "neha.bot.access.changed",
      version: 1,
      at: "2026-01-01T00:00:09.000Z",
      author: { kind: "user", id: "u1" },
      acting: null,
      data: { bot: "b2", access: { kind: "owner_only" } },
    } as unknown as RecordEvent);
    await waitFor(() => expect(document.title).toBe("localhost — Neha"));
  });

  it("names the Space the desktop shell names", async () => {
    (window as Window).nehaDesktop = {
      openSpaces: vi.fn(),
      getSpaceLabel: vi.fn().mockResolvedValue("Acme Studio"),
      hostedRoot: vi.fn().mockResolvedValue("https://example.com"),
      openYourSpaces: vi.fn().mockResolvedValue({ ok: true }),
      onSpaceAttention: vi.fn(() => () => {}),
    };
    renderApp();
    await waitFor(() => expect(document.title).toBe("Acme Studio — Neha"));
  });

  it("counts the Bots that wait, not their requests", async () => {
    // One Bot waits on an approval and a credential request: the title names
    // one Bot waiting, not two requests.
    space.approvals.push({
      approval: "a-r2",
      run: "r2",
      bot: "b1",
      chat: "h1",
      action: "act-r2",
      step: 1,
      tool: "shell",
      summary: "printf hi > a.txt",
      reason: "first_use_local",
      rule: null,
    });
    space.vaultRequests.push({
      request: "v-r2",
      run: "r2",
      chat: "h1",
      bot: "b1",
      kind: "secret",
      name: "site-api-key",
      label: "Site API key",
      purpose: "Sign in to the site.",
      replace: null,
      saved: false,
      declined: false,
    });
    renderApp();
    await waitFor(() => expect(document.title).toBe("(1) localhost — Neha"));
  });

  it("takes a rename from the shell's attention channel", async () => {
    // The App and the roster each subscribe; the shell tells both.
    const listeners: ((attention: { waiting: number; label?: string }) => void)[] = [];
    (window as Window).nehaDesktop = {
      openSpaces: vi.fn(),
      getSpaceLabel: vi.fn().mockResolvedValue("Acme Studio"),
      hostedRoot: vi.fn().mockResolvedValue("https://example.com"),
      openYourSpaces: vi.fn().mockResolvedValue({ ok: true }),
      onSpaceAttention: vi.fn(
        (callback: (attention: { waiting: number; label?: string }) => void) => {
          listeners.push(callback);
          return () => {};
        },
      ),
    };
    renderApp();
    await waitFor(() => expect(document.title).toBe("Acme Studio — Neha"));

    flush(() => {
      for (const listener of listeners) listener({ waiting: 0, label: "Renamed Studio" });
    });
    await waitFor(() => expect(document.title).toBe("Renamed Studio — Neha"));
  });

  it("names the Hosted Space in the browser, from the deployment directory", async () => {
    space.hosted = true;
    space.yourSpacesUrl = "https://neha.test";
    space.spaceName = "Work";
    await openChat();
    await waitFor(() => expect(document.title).toBe("Work — Neha"));
  });

  it("falls back to the host while the directory has no name", async () => {
    space.hosted = true;
    space.yourSpacesUrl = "https://neha.test";
    await openChat();
    await waitFor(() => expect(document.title).toBe("localhost — Neha"));
  });
});

describe("the Hosted Space chip", () => {
  it("names the Space the browser serves without a desktop shell", async () => {
    space.hosted = true;
    space.yourSpacesUrl = "https://neha.test";
    space.spaceName = "Work";
    const view = await openChat();
    await waitFor(() =>
      expect(view.baseElement.querySelector(".spacechip-wrap")?.textContent).toContain("Work"),
    );
  });

  it("keeps the roster quiet on a Local Space", async () => {
    const view = await openChat();
    expect(view.baseElement.querySelector(".spacechip-wrap")).toBeNull();
  });

  it("opens Settings on the Space group from the Hosted chip", async () => {
    space.hosted = true;
    space.yourSpacesUrl = "https://neha.test";
    space.spaceName = "Work";
    const view = await openChat();
    await waitFor(() =>
      expect(view.baseElement.querySelector(".spacechip-wrap .spacechip")).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(view.baseElement.querySelector<HTMLElement>(".spacechip-wrap .spacechip")!),
    );
    // The chip links to the Console's Your Spaces, and never offers the Admin
    // Console: Administration belongs to the account menu.
    const yourSpaces = [
      ...view.baseElement.querySelectorAll<HTMLAnchorElement>("a[role='menuitem']"),
    ];
    expect(
      yourSpaces.find((known) => known.textContent?.trim() === "Your Spaces")?.getAttribute("href"),
    ).toBe("https://neha.test/console/spaces");
    expect(view.baseElement.textContent).not.toContain("Administration");
    const item = [...view.baseElement.querySelectorAll<HTMLElement>('[role="menuitem"]')].find(
      (known) => known.textContent?.trim() === "Space settings",
    );
    if (!item) throw new Error("no Space settings item");
    flush(() => fireEvent.click(item));
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeTruthy());
    expect(
      view.baseElement.querySelector('[data-section="general"]')?.getAttribute("aria-current"),
    ).toBe("page");
  });
});

describe("Subdomain Space sign-out", () => {
  it("revokes the Space credential before returning to the Deployment root", async () => {
    space.hosted = true;
    space.yourSpacesUrl = "https://neha.test";
    const logoutSpace = vi.spyOn(api, "logoutSpace").mockResolvedValue(undefined);
    const view = await openChat();
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});

    flush(() => fireEvent.click(element(view, ".roster__account")));
    const signOut = Array.from(view.baseElement.querySelectorAll<HTMLButtonElement>("button")).find(
      (known) => known.textContent?.trim() === "Sign out",
    );
    expect(signOut).toBeTruthy();
    flush(() => fireEvent.click(signOut!));

    await waitFor(() => expect(logoutSpace).toHaveBeenCalledOnce());
    await waitFor(() => expect(assign).toHaveBeenCalledWith("https://neha.test/console/spaces"));
  });
});

describe("SingleOrigin Space sign-out", () => {
  it("uses the same-origin Host logout for an equal root origin", async () => {
    space.hosted = true;
    space.yourSpacesUrl = location.origin;
    const logout = vi.spyOn(api, "logout");
    const logoutSpace = vi.spyOn(api, "logoutSpace");
    const view = await openChat();

    flush(() => fireEvent.click(element(view, ".roster__account")));
    const signOut = Array.from(view.baseElement.querySelectorAll<HTMLButtonElement>("button")).find(
      (known) => known.textContent?.trim() === "Sign out",
    );
    expect(signOut).toBeTruthy();
    flush(() => fireEvent.click(signOut!));

    await waitFor(() => expect(logout).toHaveBeenCalledWith(false));
    expect(logoutSpace).not.toHaveBeenCalled();
  });
});
