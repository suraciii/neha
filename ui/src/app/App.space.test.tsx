// The window's title names the Space the page shows and counts what waits for
// the User there, in the one shape the desktop shell parses. The browser client
// names the host it was opened on.

import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { RecordEvent } from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import { browserLocation } from "@/shared/lib/navigation";
import { space } from "@/test/fakeSpace";
import { element, openChat, renderApp, useView, type View } from "@/test/view";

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

  it("counts the unmuted T1 requests, not the Bots that wait", async () => {
    // One Bot waits on an approval and a credential request: both are T1
    // requests, so the title counts two items rather than one Bot.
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
    await waitFor(() => expect(document.title).toBe("(2) localhost — Neha"));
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

  it("names the Local Space from the deployment when running in a browser", async () => {
    renderApp({
      deployment: {
        deployment_mode: "local",
        address_mode: "single_origin",
        space_name: "Alice's MacBook Pro",
      },
    });
    await waitFor(() => expect(document.title).toBe("Alice's MacBook Pro — Neha"));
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
    // General is retired: the chip's "Space settings" entry lands on Members,
    // where the Space's name and people now live.
    expect(
      view.baseElement.querySelector('[data-section="members"]')?.getAttribute("aria-current"),
    ).toBe("page");
  });
});

function openSignOut(view: View) {
  flush(() => fireEvent.click(element(view, ".roster__account")));
  const signOut = Array.from(view.baseElement.querySelectorAll<HTMLButtonElement>("button")).find(
    (known) => known.textContent?.trim() === "Sign out",
  );
  if (!signOut) throw new Error("no Sign out menu item");
  flush(() => fireEvent.click(signOut));
}

describe("Subdomain Space sign-out", () => {
  it("revokes the Space credential before returning to the Deployment root", async () => {
    space.hosted = true;
    space.yourSpacesUrl = "https://neha.test";
    const logoutSpace = vi.spyOn(api, "logoutSpace").mockResolvedValue(undefined);
    const view = await openChat();
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const meta = document.createElement("meta");
    meta.name = "apple-mobile-web-app-title";
    meta.content = "Studio & Mac";
    document.head.append(meta);
    let releaseCache = () => {};
    const cacheDelete = new Promise<void>((resolve) => {
      releaseCache = resolve;
    });
    const deleted: string[] = [];
    vi.stubGlobal("caches", {
      keys: async () => ["neha-shell-v10"],
      open: async () => ({
        delete: async (key: string) => {
          deleted.push(key);
          await cacheDelete;
          return true;
        },
      }),
    });
    try {
      openSignOut(view);

      await waitFor(() => expect(logoutSpace).toHaveBeenCalledOnce());
      expect(meta.getAttribute("content")).toBe("Neha");
      // The root navigation must wait for the cached Space name to be dropped.
      expect(assign).not.toHaveBeenCalled();
      releaseCache();
      await waitFor(() => expect(assign).toHaveBeenCalledWith("https://neha.test/console/spaces"));
      expect(deleted).toContain("/");
      expect(deleted).toContain("/manifest.webmanifest");
    } finally {
      releaseCache();
      meta.remove();
      vi.unstubAllGlobals();
    }
  });

  it("posts an empty JSON body and leaves the Space after the Space signs out", async () => {
    space.hosted = true;
    space.yourSpacesUrl = "https://neha.test";
    const view = await openChat();
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const requests: {
      url: string;
      method?: string;
      contentType: string | null;
      body: BodyInit | null;
    }[] = [];
    vi.mocked(globalThis.fetch).mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
      requests.push({
        url,
        method: init?.method,
        contentType: new Headers(init?.headers).get("content-type"),
        body: init?.body ?? null,
      });
      if (url === "/api/logout/space") {
        return new Response(JSON.stringify({ signed_out: true }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }
      throw new Error(`unexpected sign-out request ${url}`);
    });

    openSignOut(view);

    await waitFor(() => expect(requests).toHaveLength(1));
    expect(requests[0]).toEqual({
      url: "/api/logout/space",
      method: "POST",
      contentType: "application/json",
      body: "{}",
    });
    await waitFor(() => expect(assign).toHaveBeenCalledWith("https://neha.test/console/spaces"));
    await waitFor(() => expect(view.container.querySelector(".roster")).toBeNull());
  });

  it("finishes the local sign-out when the Space Session is already gone", async () => {
    space.hosted = true;
    space.yourSpacesUrl = "https://neha.test";
    vi.spyOn(api, "logoutSpace").mockRejectedValueOnce(
      new ApiError(401, "unauthorized", "the session ended"),
    );
    const view = await openChat();
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});

    openSignOut(view);

    await waitFor(() => expect(assign).toHaveBeenCalledWith("https://neha.test/console/spaces"));
    await waitFor(() => expect(view.container.querySelector(".roster")).toBeNull());
    expect(view.baseElement.querySelector(".roster > .banner")).toBeNull();
  });

  it("shows a sign-out failure in the roster and keeps the Space open", async () => {
    space.hosted = true;
    space.yourSpacesUrl = "https://neha.test";
    vi.spyOn(api, "logoutSpace").mockRejectedValueOnce(
      new ApiError(500, "http_error", "the Space failed"),
    );
    const view = await openChat();
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});

    openSignOut(view);

    await waitFor(() =>
      expect(element(view, ".roster > .banner").textContent).toBe(
        "Could not sign out. The Space cannot complete this request.",
      ),
    );
    expect(assign).not.toHaveBeenCalled();
    expect(view.baseElement.querySelector(".roster")).toBeTruthy();
  });
});

describe("SingleOrigin Space sign-out", () => {
  it("uses the same-origin Host logout for an equal root origin", async () => {
    space.hosted = true;
    space.yourSpacesUrl = location.origin;
    const logout = vi.spyOn(api, "logout");
    const logoutSpace = vi.spyOn(api, "logoutSpace");
    const view = await openChat();

    openSignOut(view);

    await waitFor(() => expect(logout).toHaveBeenCalledWith(false));
    expect(logoutSpace).not.toHaveBeenCalled();
  });

  it("shows a sign-out failure in the roster and keeps the Space open", async () => {
    space.hosted = true;
    space.yourSpacesUrl = location.origin;
    space.logoutFails = true;
    const view = await openChat();

    openSignOut(view);

    await waitFor(() =>
      expect(element(view, ".roster > .banner").textContent).toBe(
        "Could not sign out. Can’t connect right now. Check your connection and try again.",
      ),
    );
    expect(view.baseElement.querySelector(".roster")).toBeTruthy();
    expect(view.baseElement.querySelector(".auth")).toBeNull();
  });
});
