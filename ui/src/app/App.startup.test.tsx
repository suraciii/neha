// What the page asks the Space when it opens, and that every read it sends
// travels in a frame the Space's own decoder accepts. The fake Space refuses a
// frame whose args shape the real decoder would refuse, so a call site that
// names the wrong shape cannot reach its first Chat.

import { fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import App from "@/app/App";
import type { Account, DeploymentConfig, HostAccount, Message, RecordEvent } from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import { browserLocation } from "@/shared/lib/navigation";
import { runListItem, runTraceResult, space } from "@/test/fakeSpace";
import {
  button,
  drain,
  element,
  mobile,
  openChat,
  openSettingsSection,
  openSettingsSurface,
  renderApp,
  settingsSection,
  useView,
} from "@/test/view";

const fault = vi.hoisted(() => ({
  boards: false,
  runReader: false,
  taskDialog: false,
  taskDialogRenders: 0,
}));

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

vi.mock("@/pages/chat", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/pages/chat")>();
  return {
    ...actual,
    RunDetailsView: (props: Parameters<typeof actual.RunDetailsView>[0]) => {
      if (fault.runReader) throw new Error("the Run reader failed");
      return actual.RunDetailsView(props);
    },
  };
});

vi.mock("@/pages/boards", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/pages/boards")>();
  return {
    ...actual,
    BoardsPage: (props: Parameters<typeof actual.BoardsPage>[0]) => {
      if (fault.boards) throw new Error("the Boards surface failed");
      return actual.BoardsPage(props);
    },
    TaskDialog: (props: Parameters<typeof actual.TaskDialog>[0]) => {
      fault.taskDialogRenders += 1;
      if (fault.taskDialog) throw new Error("the Task dialog failed");
      return actual.TaskDialog(props);
    },
  };
});

useView();

const hostAccount: HostAccount = {
  id: "a1",
  email: null,
  username: "ada",
  email_verified: false,
  display_name: "Ada",
  is_operator: true,
  space_quota: 1,
  status: "active",
  created_at: 0,
};

const config: DeploymentConfig = {
  initialized: true,
  ux_mode: "single",
  address_mode: "single_origin",
  require_email: false,
  email_delivery: false,
  email_otp_enabled: false,
  registration_mode: "invite_only",
  default_space_quota: 0,
  passkey_enabled: false,
  default_space_id: "s1",
  root_origin: window.location.origin,
  domain: "neha.test",
  password_login: true,
  external_providers: [],
  account: null,
};

function answer(body: unknown, status = 200): Response {
  return new Response(body === null ? null : JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

beforeEach(() => {
  history.replaceState({}, "", "/");
  vi.spyOn(api, "spaceBootstrap").mockResolvedValue({
    ux_mode: "single",
    address_mode: "single_origin",
    deployment_mode: "standalone",
    root_origin: window.location.origin,
  });
  vi.spyOn(api, "deploymentConfig").mockResolvedValue(config);
  // The signed-in shell reads the Host identity for the account menu's
  // sign-out guard; a Space without that route answers not_found.
  vi.spyOn(api, "hostMe").mockRejectedValue(new ApiError(404, "not_found", "not found"));
  vi.spyOn(api, "setMyLocale").mockImplementation(async (value) => ({ locale: value }));
});

describe("App startup", () => {
  it("keeps a signed-out Local page from naming itself from the deployment config", async () => {
    vi.mocked(api.deploymentConfig).mockResolvedValue({
      ...config,
      deployment_mode: "local",
      space_name: "Studio & Mac",
    });
    vi.spyOn(api, "me").mockRejectedValue(new ApiError(401, "unauthorized", "signed out"));
    const previous = document.title;
    try {
      const view = render(() => <App />);
      await waitFor(() => expect(view.baseElement.querySelector(".auth")).toBeTruthy());
      await waitFor(() => expect(document.title).toBe("localhost — Neha"));
      expect(document.title).not.toContain("Studio & Mac");
    } finally {
      document.title = previous;
    }
  });

  it("reloads the signed-in entry after login so the Space name reaches the HTML", async () => {
    vi.mocked(api.deploymentConfig).mockResolvedValue({
      ...config,
      deployment_mode: "local",
      space_name: "Studio & Mac",
    });
    vi.spyOn(api, "me").mockRejectedValue(new ApiError(401, "unauthorized", "signed out"));
    vi.spyOn(api, "login").mockResolvedValue(hostAccount);
    const replace = vi.spyOn(browserLocation, "replace").mockImplementation(() => {});
    const previous = document.title;
    try {
      const view = render(() => <App />);
      await waitFor(() => expect(view.baseElement.querySelector(".auth")).toBeTruthy());
      await waitFor(() => expect(document.title).toBe("localhost — Neha"));
      flush(() => {
        fireEvent.input(element(view, 'input[name="identifier"]'), {
          target: { value: "Ada" },
        });
        fireEvent.input(element(view, 'input[name="password"]'), {
          target: { value: "password1" },
        });
      });
      flush(() => fireEvent.click(button(view, "Sign in")));

      await waitFor(() => expect(replace).toHaveBeenCalledWith("/"));
      // The page must not boot the workspace in place: its HTML still names
      // Neha until the navigation loads the signed-in shell.
      expect(space.asked).not.toContain("bot_list");
    } finally {
      document.title = previous;
    }
  });

  it("reloads a cached signed-in shell when the Space is already signed out", async () => {
    vi.spyOn(api, "me").mockRejectedValue(new ApiError(401, "unauthorized", "signed out"));
    const replace = vi.spyOn(browserLocation, "replace").mockImplementation(() => {});
    const meta = document.createElement("meta");
    meta.name = "apple-mobile-web-app-title";
    meta.content = "Studio & Mac";
    document.head.append(meta);
    const deleted: string[] = [];
    vi.stubGlobal("caches", {
      keys: async () => ["neha-shell-v10"],
      open: async () => ({
        delete: async (key: string) => {
          deleted.push(key);
          return true;
        },
      }),
    });
    sessionStorage.clear();
    try {
      const view = render(() => <App />);
      await waitFor(() => expect(view.baseElement.querySelector(".auth")).toBeTruthy());
      await waitFor(() => expect(replace).toHaveBeenCalledWith("/"));
      expect(deleted).toContain("/");
      expect(deleted).toContain("/manifest.webmanifest");
    } finally {
      meta.remove();
      sessionStorage.clear();
      vi.unstubAllGlobals();
    }
  });

  it("sends a signed-out device sign-in to its approval entry without workspace reads", async () => {
    history.replaceState({}, "", "/device?code=ABCD-2345");
    vi.spyOn(api, "me").mockRejectedValue(new ApiError(401, "unauthorized", "signed out"));
    vi.spyOn(api, "login").mockResolvedValue(hostAccount);
    const replace = vi.spyOn(browserLocation, "replace").mockImplementation(() => {});
    const view = render(() => <App />);
    await waitFor(() => expect(view.baseElement.querySelector(".auth")).toBeTruthy());
    expect(location.pathname).toBe("/login");
    expect(new URLSearchParams(location.search).get("return_to")).toBe("/device?code=ABCD-2345");
    flush(() => {
      fireEvent.input(element(view, 'input[name="identifier"]'), {
        target: { value: "Ada" },
      });
      fireEvent.input(element(view, 'input[name="password"]'), {
        target: { value: "password1" },
      });
    });
    flush(() => fireEvent.click(button(view, "Sign in")));

    await waitFor(() => expect(replace).toHaveBeenCalledWith("/device?code=ABCD-2345"));
    expect(space.asked).not.toContain("bot_list");
    expect(space.asked).not.toContain("chat_list");
    expect(space.asked).not.toContain("computer_list");
    expect(space.asked).not.toContain("preference_list");
    expect(location.pathname).toBe("/device");
    expect(location.search).toBe("?code=ABCD-2345");
  });

  it("carries the device approval page through an external sign-in", async () => {
    history.replaceState({}, "", "/device?code=ABCD-2345");
    vi.mocked(api.deploymentConfig).mockResolvedValue({
      ...config,
      external_providers: [{ id: "google", kind: "google", display_name: "Google" }],
    });
    vi.spyOn(api, "me").mockRejectedValue(new ApiError(401, "unauthorized", "signed out"));
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const view = render(() => <App />);

    await waitFor(() => expect(location.pathname).toBe("/login"));
    expect(new URLSearchParams(location.search).get("return_to")).toBe("/device?code=ABCD-2345");
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Continue with Google" })).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(
        view.getByRole<HTMLButtonElement>("button", { name: "Continue with Google" }),
      ),
    );

    // The provider round trip lands on the approval page, not the workspace.
    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith(
        `${window.location.origin}/api/host/oauth/google/start?return_to=%2Fdevice%3Fcode%3DABCD-2345`,
      ),
    );
  });

  it("keeps a failed external sign-in and its return target on the address bar", async () => {
    // The callback answers a failed sign-in on `/login`, naming the reason and
    // where the visitor was going. A signed-out visitor must see both, and the
    // retry must still carry the return target.
    history.replaceState(
      {},
      "",
      "/login?oauth_error=cancelled&return_to=%2Fdevice%3Fcode%3DABCD-EFGH",
    );
    vi.mocked(api.deploymentConfig).mockResolvedValue({
      ...config,
      external_providers: [{ id: "google", kind: "google", display_name: "Google" }],
    });
    vi.spyOn(api, "me").mockRejectedValue(new ApiError(401, "unauthorized", "signed out"));
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const view = render(() => <App />);

    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toContain(
        "Sign-in was cancelled before it finished",
      ),
    );
    expect(location.pathname).toBe("/login");
    expect(new URLSearchParams(location.search).get("return_to")).toBe("/device?code=ABCD-EFGH");

    await waitFor(() =>
      expect(view.getByRole("button", { name: "Continue with Google" })).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(
        view.getByRole<HTMLButtonElement>("button", { name: "Continue with Google" }),
      ),
    );

    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith(
        `${window.location.origin}/api/host/oauth/google/start?return_to=%2Fdevice%3Fcode%3DABCD-EFGH`,
      ),
    );
  });

  it("keeps a root Thread deep link through external OAuth sign-in", async () => {
    history.replaceState({}, "", "/?chat=g1&thread=t1");
    vi.mocked(api.deploymentConfig).mockResolvedValue({
      ...config,
      external_providers: [{ id: "google", kind: "google", display_name: "Google" }],
    });
    vi.spyOn(api, "me").mockRejectedValue(new ApiError(401, "unauthorized", "signed out"));
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const view = render(() => <App />);

    await waitFor(() =>
      expect(view.getByRole("button", { name: "Continue with Google" })).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(
        view.getByRole<HTMLButtonElement>("button", { name: "Continue with Google" }),
      ),
    );
    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith(
        `${window.location.origin}/api/host/oauth/google/start?return_to=%2F%3Fchat%3Dg1%26thread%3Dt1`,
      ),
    );
  });

  it("sends a signed-out device entry on /device to its approval entry", async () => {
    history.replaceState({}, "", "/device");
    vi.spyOn(api, "me").mockRejectedValue(new ApiError(401, "unauthorized", "signed out"));
    vi.spyOn(api, "login").mockResolvedValue(hostAccount);
    const replace = vi.spyOn(browserLocation, "replace").mockImplementation(() => {});
    const view = render(() => <App />);
    await waitFor(() => expect(view.baseElement.querySelector(".auth")).toBeTruthy());
    flush(() => {
      fireEvent.input(element(view, 'input[name="identifier"]'), {
        target: { value: "Ada" },
      });
      fireEvent.input(element(view, 'input[name="password"]'), {
        target: { value: "password1" },
      });
    });
    flush(() => fireEvent.click(button(view, "Sign in")));

    await waitFor(() => expect(replace).toHaveBeenCalledWith("/device"));
    expect(location.pathname).toBe("/device");
    expect(location.search).toBe("");
    expect(space.asked).not.toContain("bot_list");
    expect(space.asked).not.toContain("chat_list");
    expect(space.asked).not.toContain("computer_list");
    expect(space.asked).not.toContain("preference_list");
  });

  it("shows Boot while a signed-in workspace loads", async () => {
    vi.spyOn(api, "me").mockResolvedValue(space.account as Account);
    const release = space.holdCommand("bot_list");
    const view = render(() => <App />);
    try {
      await waitFor(() => expect(space.holds.bot_list).toHaveLength(0));
      expect(view.baseElement.querySelector(".boot")).toBeTruthy();
      expect(view.baseElement.querySelector(".app")).toBeNull();
    } finally {
      release();
    }
    await waitFor(() => expect(view.baseElement.querySelector("form.composer")).toBeTruthy());
  });

  it("shows a Space invitation even when the browser is already signed in", async () => {
    space.hosted = true;
    space.yourSpacesUrl = location.origin;
    history.replaceState({}, "", "/space-invite#space-secret");
    vi.spyOn(api, "deploymentConfig").mockResolvedValue({ ...config, account: hostAccount });
    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
      answer({
        space_name: "Shared Work",
        space_address: "default",
        inviter: "Ada",
        role: "member",
        label: "Grace",
      }),
    );
    const view = renderApp();
    try {
      await waitFor(() => expect(view.baseElement.querySelector(".auth")).toBeTruthy());
      expect(view.baseElement.textContent).toContain("Join this Space");
      await waitFor(() =>
        expect(view.getByRole("button", { name: "Join in browser" })).toBeTruthy(),
      );
      expect(view.baseElement.querySelector(".roster")).toBeNull();
    } finally {
      history.replaceState({}, "", "/");
    }
  });

  it("redirects an uninitialized SingleOrigin root to one-step setup when bootstrap returns 503", async () => {
    vi.spyOn(api, "spaceBootstrap").mockRejectedValue(
      new ApiError(503, "unavailable", "not initialized"),
    );
    const hostConfig = vi.spyOn(api, "deploymentConfig").mockResolvedValue({
      ...config,
      initialized: false,
      default_space_id: null,
    });
    const me = vi.spyOn(api, "me");
    const view = render(() => <App />);

    await waitFor(() => expect(view.getByLabelText("Username")).toBeTruthy());
    expect(location.pathname).toBe("/setup");
    expect(hostConfig).toHaveBeenCalledOnce();
    expect(me).not.toHaveBeenCalled();
  });

  it("keeps a SingleOrigin default Space at the root", async () => {
    const view = renderApp();

    await waitFor(() => expect(view.baseElement.querySelector("form.composer")).toBeTruthy());
    expect(location.pathname).toBe("/");
  });

  it("boots a Subdomain Space via /api/space/bootstrap with zero /api/host/config calls", async () => {
    space.hosted = true;
    space.yourSpacesUrl = "https://neha.test";
    space.spaceName = "Work";
    const receivedCount = vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      if (String(input) === "/api/space/invitations/received-count") {
        return answer({ pending_count: 2 });
      }
      throw new Error(`unexpected request ${String(input)}`);
    });
    const view = renderApp();
    const hostConfig = vi.mocked(api.deploymentConfig);

    await waitFor(() => expect(view.baseElement.querySelector("form.composer")).toBeTruthy());
    await waitFor(() =>
      expect(receivedCount).toHaveBeenCalledWith(
        "/api/space/invitations/received-count",
        expect.objectContaining({ credentials: "same-origin" }),
      ),
    );
    expect(view.baseElement.querySelector(".offline")).toBeNull();
    expect(view.baseElement.querySelector(".spacechip-wrap")?.textContent).toContain("Work");

    // The Space's own origin counts the received invitations, and the Account
    // menu names the count beside its Invitations entry.
    flush(() => fireEvent.click(element(view, ".roster__account")));
    const invitations = await waitFor(() => {
      const item = view.baseElement.querySelector<HTMLElement>(
        '.action-menu a[href="https://neha.test/console/invitations"]',
      );
      expect(item).toBeTruthy();
      expect(item?.getAttribute("aria-label")).toBe("Invitations, 2 pending");
      return item as HTMLElement;
    });
    expect(invitations.querySelector(".action-menu__count")?.textContent).toBe("2");
    flush(() => fireEvent.click(element(view, ".roster__account")));

    await openSettingsSection(view, "Members");
    expect(view.baseElement.querySelector(".settings-section__title")?.textContent).toBe("Members");
    // Hosted Deployments keep the Account and its security in the Console, so
    // the navigation links there instead of rendering the forms.
    const consoleLink = await waitFor(() => {
      const link = view.baseElement.querySelector<HTMLAnchorElement>(".settings__nav-link");
      expect(link).toBeTruthy();
      return link as HTMLAnchorElement;
    });
    expect(() => settingsSection(view, "Account")).toThrow();
    expect(consoleLink.getAttribute("href")).toBe("https://neha.test/console/account");
    expect(view.baseElement.querySelector('[name="current_password"]')).toBeNull();
    expect(hostConfig).not.toHaveBeenCalled();
  });

  it("refreshes the Subdomain Space's invitation count when the window regains focus", async () => {
    space.hosted = true;
    space.yourSpacesUrl = "https://neha.test";
    let count = 1;
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      if (String(input) === "/api/space/invitations/received-count") {
        return answer({ pending_count: count });
      }
      throw new Error(`unexpected request ${String(input)}`);
    });
    const view = renderApp();

    await waitFor(() => expect(view.baseElement.querySelector("form.composer")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".roster__account")));
    await waitFor(() =>
      expect(
        view.baseElement
          .querySelector('.action-menu a[href="https://neha.test/console/invitations"]')
          ?.getAttribute("aria-label"),
      ).toBe("Invitations, 1 pending"),
    );

    count = 3;
    flush(() => window.dispatchEvent(new Event("focus")));
    await waitFor(() =>
      expect(
        view.baseElement
          .querySelector('.action-menu a[href="https://neha.test/console/invitations"]')
          ?.getAttribute("aria-label"),
      ).toBe("Invitations, 3 pending"),
    );
  });

  it("shows the Console Invitations entry for a SingleOrigin Space that receives invitations", async () => {
    space.hosted = true;
    space.yourSpacesUrl = location.origin;
    const view = renderApp({
      deployment: {
        console: {
          default_section: "spaces",
          spaces: { visible: true, can_create: true },
          invitations: { received: true, can_join_by_link: false, pending_count: 0 },
          account: {
            credentials: true,
            email: true,
            external_identities: false,
            sessions: true,
            devices: true,
          },
        },
      },
    });

    await waitFor(() => expect(view.baseElement.querySelector("form.composer")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".roster__account")));
    const invitations = await waitFor(() => {
      const item = view.baseElement.querySelector<HTMLElement>(
        `.action-menu a[href="${location.origin}/console/invitations"]`,
      );
      expect(item).toBeTruthy();
      return item as HTMLElement;
    });
    // No invitation waits, so the received capability alone keeps the entry.
    expect(invitations.getAttribute("aria-label")).toBeNull();
    expect(invitations.querySelector(".action-menu__count")).toBeNull();
  });

  it("leaves Invitations out of a SingleOrigin Space's account menu when the Console hides it", async () => {
    space.hosted = true;
    space.yourSpacesUrl = location.origin;
    const view = renderApp({
      deployment: {
        console: {
          default_section: "spaces",
          spaces: { visible: true, can_create: true },
          invitations: { received: false, can_join_by_link: false, pending_count: 0 },
          account: {
            credentials: true,
            email: true,
            external_identities: false,
            sessions: true,
            devices: true,
          },
        },
      },
    });

    await waitFor(() => expect(view.baseElement.querySelector("form.composer")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".roster__account")));
    expect(
      view.baseElement.querySelector(
        `.action-menu a[href="${location.origin}/console/invitations"]`,
      ),
    ).toBeNull();
  });

  it("does not read the Space-origin invitation count on a Local Space", async () => {
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockResolvedValue(answer({ pending_count: 4 }));
    const view = renderApp({ deployment: { deployment_mode: "local" } });

    await waitFor(() => expect(view.baseElement.querySelector("form.composer")).toBeTruthy());
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/space/invitations/received-count"),
    ).toBe(false);
  });

  it("redirects a Subdomain /device route via /api/space/bootstrap without opening a WebSocket", async () => {
    history.replaceState({}, "", "/device?code=ABCD-2345");
    vi.spyOn(api, "spaceBootstrap").mockResolvedValue({
      ux_mode: "multi",
      address_mode: "subdomain",
      deployment_mode: "standalone",
      root_origin: "https://neha.test",
    });
    const hostConfig = vi.spyOn(api, "deploymentConfig");
    const me = vi.spyOn(api, "me");
    const replace = vi.spyOn(browserLocation, "replace").mockImplementation(() => {});

    render(() => <App />);

    await waitFor(() =>
      expect(replace).toHaveBeenCalledWith("https://neha.test/device?code=ABCD-2345"),
    );
    expect(hostConfig).not.toHaveBeenCalled();
    expect(me).not.toHaveBeenCalled();
    expect(space.asked).toEqual([]);
  });

  it("fails closed on /device for an N-1 Subdomain Space without opening a WebSocket", async () => {
    history.replaceState({}, "", "/device?code=ABCD-2345");
    vi.spyOn(api, "spaceBootstrap").mockRejectedValue(new ApiError(404, "not_found", "not found"));
    vi.spyOn(api, "deploymentConfig").mockRejectedValue(
      new ApiError(404, "not_found", "not found"),
    );
    const me = vi.spyOn(api, "me");

    const view = render(() => <App />);

    await waitFor(() => expect(view.baseElement.querySelector(".offline")).toBeTruthy());
    expect(me).not.toHaveBeenCalled();
    expect(space.asked).toEqual([]);
  });

  it("keeps a Hosted SingleOrigin Space's Account in the Console", async () => {
    space.hosted = true;
    space.yourSpacesUrl = location.origin;
    const view = renderApp();
    const hostConfig = vi.mocked(api.deploymentConfig);

    await waitFor(() => expect(view.baseElement.querySelector("form.composer")).toBeTruthy());
    await openSettingsSurface(view);
    // Even when the Space shares the Deployment root, its Account belongs to
    // the Console; Settings keeps only the link.
    const consoleLink = await waitFor(() => {
      const link = view.baseElement.querySelector<HTMLAnchorElement>(".settings__nav-link");
      expect(link).toBeTruthy();
      return link as HTMLAnchorElement;
    });
    expect(() => settingsSection(view, "Account")).toThrow();
    expect(consoleLink.getAttribute("href")).toBe(`${location.origin}/console/account`);
    expect(view.baseElement.querySelector('[name="current_password"]')).toBeNull();
    expect(hostConfig).toHaveBeenCalled();
  });

  it("sends a multi-Space root to Your Spaces via lazy ConsoleApp when bootstrap returns 404", async () => {
    const multi: DeploymentConfig = {
      ...config,
      ux_mode: "multi",
      address_mode: "subdomain",
      default_space_id: null,
      account: hostAccount,
    };
    vi.spyOn(api, "spaceBootstrap").mockRejectedValue(new ApiError(404, "not_found", "not found"));
    vi.spyOn(api, "deploymentConfig").mockResolvedValue(multi);
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const path = String(input);
      if (path === "/api/host/config") return answer(multi);
      if (path === "/api/host/spaces") return answer({ spaces: [] });
      if (path === "/api/space/invitations/received-count") return answer({ pending_count: 0 });
      throw new Error(`unexpected request ${path}`);
    });
    const view = render(() => <App />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(location.pathname).toBe("/console/spaces");
    expect(view.baseElement.querySelector(".roster")).toBeNull();
  });

  it("loads the workspace through frames the Space's decoder accepts", async () => {
    const view = await openChat();

    // The fake Space refuses a unit command that carries args and an argument
    // command that carries none, so these four reads arriving is the call sites
    // naming the shape the real decoder needs.
    expect(space.asked.filter((name) => name !== "space_settings").slice(0, 4)).toEqual([
      "provider_list",
      "model_list",
      "bot_list",
      "chat_list",
    ]);
    // The lists loaded: the Chat they named is open and nothing failed.
    expect(view.getByRole("textbox")).toBeTruthy();
    expect(view.baseElement.querySelector('[role="alert"]')).toBeNull();
  });

  it("keeps the opening surface until the Space's workspace has loaded", async () => {
    const release = space.holdCommand("bot_list");
    const view = renderApp();
    try {
      await waitFor(() => expect(space.holds.bot_list).toHaveLength(0));
      // The account is known, but the lists are not. Painting the signed-in
      // frame now would show an empty Space before the real roster arrives.
      expect(view.baseElement.querySelector(".boot")).toBeTruthy();
      expect(view.baseElement.querySelector(".app")).toBeNull();
    } finally {
      release();
    }
    await waitFor(() => expect(view.baseElement.querySelector("form.composer")).toBeTruthy());
    expect(view.baseElement.querySelector(".boot")).toBeNull();
  });

  it("restores a phone's Chat before painting its roster", async () => {
    history.replaceState({ chat: space.chat.id, view: "chats" }, "");
    mobile();
    const release = space.holdCommand("bot_list");
    const view = renderApp();
    try {
      try {
        await waitFor(() => expect(space.holds.bot_list).toHaveLength(0));
        expect(view.baseElement.querySelector(".boot")).toBeTruthy();
        expect(view.baseElement.querySelector(".roster")).toBeNull();
      } finally {
        release();
      }
      await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
      expect(view.baseElement.querySelector(".boot")).toBeNull();
    } finally {
      history.replaceState(null, "", "/");
    }
  });

  it("does not wait for Conversation previews before painting the first Chat", async () => {
    space.chats = [space.chat, space.otherChat];
    let releasePreview = () => {};
    const preview = new Promise<void>((resolve) => {
      releasePreview = resolve;
    });
    space.chatDelay = async (id) => {
      if (id === space.otherChat.id) await preview;
    };
    const view = renderApp();
    try {
      await waitFor(() => expect(view.baseElement.querySelector("form.composer")).toBeTruthy());
      expect(view.baseElement.querySelector(".boot")).toBeNull();
    } finally {
      releasePreview();
      space.chatDelay = null;
    }
  });

  it("shows a read failure and retries in place", async () => {
    space.refuse = { provider_list: new Error("read failed") };
    const view = renderApp();
    try {
      await waitFor(() =>
        expect(element(view, ".select-chat h2").textContent).toBe("Could not read the Space"),
      );
      expect(view.baseElement.textContent).toContain("Could not read Bots.");

      space.refuse = {};
      const retry = view.baseElement.querySelector<HTMLButtonElement>(".select-chat .btn--primary");
      expect(retry?.textContent).toBe("Try again");
      flush(() => retry && fireEvent.click(retry));
      await waitFor(() => expect(view.baseElement.querySelector("form.composer")).toBeTruthy());
      expect(view.baseElement.querySelector(".select-chat")).toBeNull();
    } finally {
      space.refuse = {};
    }
  });

  it("keeps working silently when the Space serves another build", async () => {
    document.head.insertAdjacentHTML("beforeend", '<meta name="neha-build" content="page-a" />');
    space.helloRelease = "space-b";
    const view = renderApp();
    try {
      await waitFor(() => expect(view.baseElement.querySelector("form.composer")).toBeTruthy());
      // A compatible build change opens no prompt, reloads nothing, and leaves
      // the workspace the User is in working.
      expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull();
      expect(view.baseElement.textContent).not.toContain("Space version changed");
      expect(view.baseElement.querySelector(".roster")).toBeTruthy();
    } finally {
      document.querySelector('meta[name="neha-build"]')?.remove();
      space.helloRelease = null;
    }
  });

  it("replaces the client when the Space refuses this page's protocol", async () => {
    space.outdatedRelease = "space-b";
    const view = renderApp();
    try {
      await waitFor(() =>
        expect(view.baseElement.querySelector(".offline__title")?.textContent).toBe(
          "This page needs a reload",
        ),
      );
      expect(view.baseElement.querySelector(".roster")).toBeNull();
      expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull();
    } finally {
      space.outdatedRelease = null;
    }
  });

  it("retries a failed refresh from the open Chat's banner", async () => {
    const view = await openChat();
    space.refuse.provider_list = new Error("the list read failed");
    space.handlers?.onEvent?.({
      seq: "1",
      kind: "neha.provider.added",
      version: 1,
      at: "2026-01-01T00:00:01.000Z",
      author: { kind: "user", id: "u1" },
      data: { provider: space.providers[0]?.id ?? "p1" },
    } as unknown as RecordEvent);
    try {
      await waitFor(() => expect(view.baseElement.querySelector(".banner__retry")).toBeTruthy());
      expect(element(view, ".chat__name-text").textContent).toBe(space.bot.name);
      space.refuse = {};
      flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".banner__retry")));
      await waitFor(() => expect(view.baseElement.querySelector(".banner__retry")).toBeNull());
      expect(view.getByRole("textbox")).toBeTruthy();
    } finally {
      space.refuse = {};
    }
  });

  it("runs the phone restore when a queued read is the first success", async () => {
    history.replaceState({ chat: space.chat.id, view: "chats" }, "");
    mobile();
    space.refuse.provider_list = new Error("the list read failed");
    const view = renderApp();
    try {
      await waitFor(() =>
        expect(element(view, ".select-chat h2").textContent).toBe("Could not read the Space"),
      );
      space.refuse = {};
      await waitFor(() => expect(space.handlers).not.toBeNull());
      space.handlers?.onEvent?.({
        seq: "1",
        kind: "neha.provider.added",
        version: 1,
        at: "2026-01-01T00:00:01.000Z",
        author: { kind: "user", id: "u1" },
        data: { provider: space.providers[0]?.id ?? "p1" },
      } as unknown as RecordEvent);
      await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
    } finally {
      space.refuse = {};
      history.replaceState({}, "", "/");
    }
  });

  it("opens the Primary Bot's Chat when a queued read is the first success on a wide window", async () => {
    const release = space.holdCommand("provider_list");
    const view = renderApp();
    try {
      await waitFor(() => expect(space.holds.provider_list).toHaveLength(0));
      await waitFor(() => expect(space.handlers).not.toBeNull());
      // The snapshot's calibration fills the Chat list while the entry read is
      // still waiting. A desktop event then queues a reread without asking it to
      // select a Chat, because the Chat list is no longer empty.
      await waitFor(() => expect(space.asked).toContain("attention_list"));
      space.handlers?.onEvent?.({
        seq: "1",
        kind: "neha.provider.added",
        version: 1,
        at: "2026-01-01T00:00:01.000Z",
        author: { kind: "user", id: "u1" },
        data: { provider: space.providers[0]?.id ?? "p1" },
      } as unknown as RecordEvent);
      let refusals = 1;
      space.refuse = new Proxy(
        {},
        {
          get: (_target, key) =>
            key === "provider_list" && refusals-- > 0
              ? new Error("the first list read failed")
              : undefined,
        },
      ) as Record<string, Error>;
      release();
      await waitFor(() =>
        expect(element(view, ".chat__name-text").textContent).toBe(space.bot.name),
      );
      expect(view.baseElement.querySelector(".select-chat")).toBeNull();
      expect(view.getByRole("textbox")).toBeTruthy();
    } finally {
      release();
      space.refuse = {};
      history.replaceState({}, "", "/");
    }
  });

  it("opens the Chat and Message a notification names when a queued read is the first success", async () => {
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
    const release = space.holdCommand("provider_list");
    const view = renderApp();
    try {
      await waitFor(() => expect(space.holds.provider_list).toHaveLength(0));
      await waitFor(() => expect(space.handlers).not.toBeNull());
      // A notification arrives while the first read is still pending. The event
      // queues a reread; the first read then fails, so the queued read is the
      // page's first successful snapshot.
      space.handlers?.onEvent?.({
        seq: "1",
        kind: "neha.provider.added",
        version: 1,
        at: "2026-01-01T00:00:01.000Z",
        author: { kind: "user", id: "u1" },
        data: { provider: "p1" },
      } as unknown as RecordEvent);
      let refusals = 1;
      space.refuse = new Proxy(
        {},
        {
          get: (_target, key) =>
            key === "provider_list" && refusals-- > 0
              ? new Error("the first list read failed")
              : undefined,
        },
      ) as Record<string, Error>;
      release();
      await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
      await waitFor(() =>
        expect(view.baseElement.querySelector('[data-message="m1"]')).toBeTruthy(),
      );
      // The link names the Message, so opening the Chat lands on it rather than
      // merely rendering it somewhere in the stream.
      await waitFor(() => expect(scroll).toHaveBeenCalled());
      expect(location.search).toBe("");
    } finally {
      space.refuse = {};
      if (original) Element.prototype.scrollIntoView = original;
      history.replaceState({}, "", "/");
    }
  });

  it("renders the phone's connect entry without booting the workspace", async () => {
    history.replaceState({}, "", "/connect?pair=nonce-1");
    vi.spyOn(api, "deploymentConfig").mockResolvedValue({
      ...config,
      deployment_mode: "local",
      external_origin: "https://phone.example.test",
      space_name: "Ada Studio",
    });
    const me = vi.spyOn(api, "me");
    const start = vi.spyOn(api, "connectStart").mockResolvedValue({
      device: "device-1",
      code: "abcd1234",
      expires_in: 900,
      interval: 30,
    });
    vi.spyOn(api, "connectPoll").mockResolvedValue({ status: "pending" });
    const view = render(() => <App />);
    try {
      await waitFor(() =>
        expect(
          view.getByRole("button", { name: "Request a connection to this device" }),
        ).toBeTruthy(),
      );
      expect(me).not.toHaveBeenCalled();
      expect(space.asked).not.toContain("bot_list");
      expect(view.getByText("Connecting to Ada Studio")).toBeTruthy();
      fireEvent.click(view.getByRole("button", { name: "Request a connection to this device" }));
      await waitFor(() => expect(start).toHaveBeenCalledWith("nonce-1"));
    } finally {
      history.replaceState({}, "", "/");
    }
  });

  it("renders the phone's connect entry when the deployment configuration fails", async () => {
    history.replaceState({}, "", "/connect?pair=nonce-1");
    // A browser with no remembered mode is hosted; a Local Space would show
    // the offline-or-asleep state instead (covered below).
    localStorage.clear();
    vi.spyOn(api, "deploymentConfig").mockRejectedValue(new TypeError("unreachable"));
    const me = vi.spyOn(api, "me");
    const view = render(() => <App />);
    try {
      await waitFor(() =>
        expect(
          view.getByRole("button", { name: "Request a connection to this device" }),
        ).toBeTruthy(),
      );
      // With no configuration the page still names the neutral title and never
      // opens the workspace's command socket.
      expect(view.getByText("Connecting to Neha")).toBeTruthy();
      expect(view.baseElement.querySelector(".offline")).toBeNull();
      expect(me).not.toHaveBeenCalled();
    } finally {
      history.replaceState({}, "", "/");
    }
  });

  it("shows the Local offline state when /connect cannot read the configuration", async () => {
    history.replaceState({}, "", "/connect?pair=nonce-1");
    localStorage.setItem("neha.deploymentMode", "local");
    const deploymentConfig = vi
      .spyOn(api, "deploymentConfig")
      .mockRejectedValueOnce(new TypeError("unreachable"))
      .mockResolvedValue({
        ...config,
        deployment_mode: "local",
        external_origin: "https://phone.example.test",
      });
    const view = render(() => <App />);
    try {
      await waitFor(() => expect(view.getByText("This computer cannot be reached.")).toBeTruthy());
      expect(view.getByText(/may be offline or asleep/)).toBeTruthy();

      // Retry reads the deployment again; the page then offers the code action.
      fireEvent.click(view.getByRole("button", { name: "Try again" }));
      await waitFor(() =>
        expect(
          view.getByRole("button", { name: "Request a connection to this device" }),
        ).toBeTruthy(),
      );
      expect(deploymentConfig).toHaveBeenCalledTimes(2);
    } finally {
      localStorage.removeItem("neha.deploymentMode");
      history.replaceState({}, "", "/");
    }
  });

  it("sends a signed-in browser from /connect to the workspace", async () => {
    history.replaceState({}, "", "/connect?pair=nonce-1");
    vi.spyOn(api, "deploymentConfig").mockResolvedValue({
      ...config,
      account: hostAccount,
      deployment_mode: "local",
      external_origin: "https://phone.example.test",
    });
    const replace = vi.spyOn(browserLocation, "replace").mockImplementation(() => {});
    const view = render(() => <App />);
    try {
      await waitFor(() => expect(replace).toHaveBeenCalledWith("/"));
      expect(view.baseElement.querySelector(".auth")).toBeNull();
    } finally {
      history.replaceState({}, "", "/");
    }
  });

  it("clears a stale Local mode when the configuration names a Hosted Space", async () => {
    history.replaceState({}, "", "/connect?pair=nonce-1");
    localStorage.setItem("neha.deploymentMode", "local");
    vi.spyOn(api, "connectStart").mockRejectedValue(new TypeError("unreachable"));
    const view = render(() => <App />);
    try {
      await waitFor(() =>
        expect(
          view.getByRole("button", { name: "Request a connection to this device" }),
        ).toBeTruthy(),
      );
      // A successful read without deployment_mode is the Hosted contract and
      // replaces the mode an earlier visit cached.
      expect(localStorage.getItem("neha.deploymentMode")).toBeNull();

      fireEvent.click(view.getByRole("button", { name: "Request a connection to this device" }));
      await waitFor(() => expect(view.getByText("Could not connect")).toBeTruthy());
      expect(view.queryByText("This computer cannot be reached.")).toBeNull();
    } finally {
      localStorage.removeItem("neha.deploymentMode");
      history.replaceState({}, "", "/");
    }
  });

  it("hands a SingleOrigin Console address to ConsoleApp", async () => {
    // A Hosted Deployment owns `/admin` in the Console: the App keeps the page
    // for the lazy ConsoleApp, which rewrites the earlier address to its own.
    history.replaceState({}, "", "/admin");
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const path = String(input);
      if (path === "/api/host/invitations") return answer({ invitations: [] });
      if (path === "/api/host/spaces") return answer({ spaces: [] });
      return answer({
        ...config,
        ux_mode: "multi",
        address_mode: "subdomain",
        root_origin: window.location.origin,
        external_providers: [],
        account: hostAccount,
      });
    });
    const view = renderApp();
    await waitFor(() => expect(view.container.querySelector(".host")).toBeTruthy());
    await waitFor(() => expect(window.location.pathname).toBe("/console/admin"));
    expect(view.baseElement.querySelector("form.composer")).toBeNull();
  });

  it("returns a Local Space's Console addresses to its root", async () => {
    // A Local Deployment has no Console: an address from a bookmark or an
    // earlier release puts the reader back on the Space root.
    for (const path of ["/admin", "/account", "/your-spaces", "/console/spaces"]) {
      history.replaceState({}, "", path);
      const view = renderApp({ deployment: { deployment_mode: "local" } });
      try {
        await waitFor(() => expect(view.baseElement.querySelector("form.composer")).toBeTruthy());
        expect(window.location.pathname).toBe("/");
      } finally {
        view.unmount();
      }
    }
  });

  it("deduplicates initial startup WebSocket reads on a cold signed-in open", async () => {
    const view = await openChat();
    await waitFor(() => expect(space.asked).toContain("attention_list"));
    await waitFor(() => expect(space.asked).toContain("preference_list"));
    await waitFor(() => expect(space.asked).toContain("quota_status"));
    expect(view.getByRole("textbox")).toBeTruthy();

    const count = (name: string) => space.asked.filter((asked) => asked === name).length;
    expect(count("quota_status")).toBe(1);
    expect(count("preference_list")).toBe(1);
    expect(count("chat_list")).toBe(1);
    expect(count("group_list")).toBe(1);
    expect(count("space_settings")).toBe(1);
    expect(count("notification_list")).toBe(1);
    expect(count("bot_show")).toBe(1);
    expect(count("feature_flags")).toBeLessThanOrEqual(1);
  });
});

describe("an unreachable Space", () => {
  it("keeps the shell and offers a retry instead of the sign-in form", async () => {
    localStorage.clear();
    vi.spyOn(api, "spaceBootstrap").mockResolvedValue({
      ux_mode: "single",
      address_mode: "single_origin",
      deployment_mode: "standalone",
      root_origin: location.origin,
    });
    vi.spyOn(api, "deploymentConfig").mockResolvedValue({
      initialized: true,
      ux_mode: "single",
      address_mode: "single_origin",
      require_email: false,
      email_delivery: false,
      email_otp_enabled: false,
      registration_mode: "invite_only",
      default_space_quota: 0,
      passkey_enabled: false,
      default_space_id: "s1",
      root_origin: location.origin,
      domain: "neha.test",
      password_login: true,
      external_providers: [],
      account: null,
    });
    vi.spyOn(api, "me")
      .mockRejectedValueOnce(new TypeError("Failed to fetch"))
      .mockResolvedValue(space.account as Account);
    const view = render(() => <App />);

    await waitFor(() => expect(view.container.querySelector(".offline")).toBeTruthy());
    expect(view.container.querySelector(".auth")).toBeNull();

    fireEvent.click(element(view, ".offline button"));
    await waitFor(() => expect(view.container.querySelector(".app")).toBeTruthy());
    expect(view.container.querySelector(".offline")).toBeNull();
  });

  it("names the computer a Local Space runs on", async () => {
    history.replaceState({}, "", "/");
    localStorage.clear();
    vi.spyOn(api, "spaceBootstrap").mockResolvedValue({
      ux_mode: "single",
      address_mode: "single_origin",
      deployment_mode: "local",
      root_origin: location.origin,
    });
    vi.spyOn(api, "deploymentConfig").mockResolvedValue({
      initialized: true,
      ux_mode: "single",
      address_mode: "single_origin",
      require_email: false,
      email_delivery: false,
      email_otp_enabled: false,
      registration_mode: "invite_only",
      default_space_quota: 0,
      passkey_enabled: false,
      default_space_id: "s1",
      root_origin: location.origin,
      domain: "neha.test",
      password_login: true,
      external_providers: [],
      deployment_mode: "local",
      account: null,
    });
    vi.spyOn(api, "me").mockRejectedValue(new TypeError("Failed to fetch"));
    const view = render(() => <App />);

    await waitFor(() => expect(view.container.querySelector(".offline")).toBeTruthy());
    expect(view.container.textContent).toContain("may be offline or asleep");
    expect(view.container.textContent).toContain("Wake it");
    localStorage.clear();
  });

  it("remembers a Local Space across a cold start that only has localStorage", async () => {
    history.replaceState({}, "", "/");
    localStorage.clear();
    sessionStorage.clear();
    localStorage.setItem("neha.deploymentMode", "local");
    vi.spyOn(api, "spaceBootstrap").mockRejectedValue(new TypeError("Failed to fetch"));
    vi.spyOn(api, "deploymentConfig").mockRejectedValue(new TypeError("Failed to fetch"));
    vi.spyOn(api, "me").mockRejectedValue(new TypeError("Failed to fetch"));
    const view = render(() => <App />);

    await waitFor(() => expect(view.container.querySelector(".offline")).toBeTruthy());
    expect(sessionStorage.getItem("neha.deploymentMode")).toBeNull();
    expect(view.container.textContent).toContain("may be offline or asleep");
    expect(view.container.textContent).toContain("Wake it");
    localStorage.clear();
  });
});

describe("App fault isolation", () => {
  function runReply(): Message {
    return {
      id: "m2",
      chat: space.chat.id,
      author: { kind: "bot", id: space.bot.id },
      acting: space.account.id,
      text: "Done.",
      at: "2026-01-01T00:00:01.000Z",
      seq: "2",
      run: "r1",
      file: null,
      run_summary: { run: "r1", action_count: 1, has_reasoning: false, has_details: true },
    };
  }

  afterEach(() => {
    fault.boards = false;
    fault.runReader = false;
    fault.taskDialog = false;
    fault.taskDialogRenders = 0;
  });

  it("keeps the shell mounted when a surface throws and Retry brings it back", async () => {
    fault.boards = true;
    space.boards = [
      {
        board: "board1",
        owner: "u1",
        name: "Launch Board",
        claimants: [],
        tags: [],
        created: "2026-01-01T00:00:00.000Z",
        standalone: true,
        members: [],
        archived: false,
      },
    ];
    const view = renderApp();
    try {
      // The Boards surface is a cold path: it first mounts when the reader
      // opens a Board from the roster, so the failure comes from that row.
      await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
      await waitFor(() => expect(element(view, '[data-board-row="board1"]')).toBeTruthy());
      flush(() => fireEvent.click(element(view, '[data-board-row="board1"]')));
      await waitFor(() => expect(view.getByRole("alert")).toBeTruthy());

      expect(view.container.querySelector(".roster")).toBeTruthy();
      expect(view.container.querySelector(".roster__account")).toBeTruthy();
      expect(view.getByRole("alert").textContent).toContain("This part could not be shown");
      expect(view.container.querySelector("form.composer")).toBeNull();
      expect(button(view, "Retry")).toBeTruthy();
      expect(button(view, "Close")).toBeTruthy();

      fault.boards = false;
      flush(() => fireEvent.click(button(view, "Retry")));
      await waitFor(() => expect(view.container.querySelector(".boards-page")).toBeTruthy());
      expect(view.queryByRole("alert")).toBeNull();
      expect(view.container.querySelector(".roster")).toBeTruthy();
      await drain();
    } finally {
      fault.boards = false;
    }
  });

  it("closes a persistently failing Run reader instead of reopening it", async () => {
    fault.runReader = true;
    space.messages = [runReply()];
    space.runTraces.r1 = runTraceResult(runListItem());
    const view = await openChat();
    try {
      const trigger = await view.findByRole("button", { name: "Message actions" });
      flush(() => fireEvent.click(trigger));
      const process = await screen.findByRole("menuitem", { name: /View process/ });
      flush(() => fireEvent.click(process));
      await waitFor(() =>
        expect(view.container.textContent).toContain("This part could not be shown"),
      );

      flush(() => fireEvent.click(button(view, "Close")));
      await waitFor(() =>
        expect(view.container.textContent).not.toContain("This part could not be shown"),
      );
      expect(view.container.querySelector(".run-details")).toBeNull();
      expect(element(view, ".select-chat").textContent).toContain("Select a Chat");
      await drain();
      expect(view.container.textContent).not.toContain("This part could not be shown");
    } finally {
      fault.runReader = false;
    }
  });

  it("shows a failing TaskDialog in a visible modal alertdialog and closes cleanly on mobile", async () => {
    mobile();
    fault.taskDialog = true;
    space.boards = [
      {
        board: "board1",
        owner: "u1",
        name: "Alpha Board",
        claimants: [],
        tags: [],
        created: "2026-01-01T00:00:00.000Z",
        standalone: true,
        members: [{ member: { kind: "bot", id: "b1" }, added_by: "u1", role: "post" }],
        archived: false,
      },
    ];
    space.tasks = [
      {
        task: "t1",
        group: "board1",
        root_message: "m-task-1",
        thread: "m-task-1",
        owner: "u1",
        assignee: null,
        tags: [],
        needs: [],
        state: "ready",
        active_run: null,
        claimed_by: null,
        created: "2026-01-01T09:00:00.000Z",
        changed_seq: "1",
      },
    ];
    const view = renderApp();
    try {
      await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
      await waitFor(() => expect(element(view, '[data-board-row="board1"]')).toBeTruthy());
      flush(() => fireEvent.click(element(view, '[data-board-row="board1"]')));
      await waitFor(() => expect(element(view, "[data-board-scope-trigger]")).toBeTruthy());
      flush(() => fireEvent.click(element(view, "[data-board-scope-trigger]")));
      const allTasks = await waitFor(() => {
        const found = document.querySelector<HTMLButtonElement>('[data-board-scope-item="all"]');
        if (!found) throw new Error("no All Tasks scope item");
        return found;
      });
      flush(() => fireEvent.click(allTasks));
      await waitFor(() => expect(element(view, ".board-lanes__card")).toBeTruthy());

      flush(() => fireEvent.click(element(view, ".board-lanes__card")));
      const alertDialog = await waitFor(() => {
        const dialog = document.querySelector<HTMLElement>('.dialog-layer [role="alertdialog"]');
        expect(dialog).toBeTruthy();
        return dialog as HTMLElement;
      });
      expect(alertDialog.textContent).toContain("This part could not be shown");
      expect(view.container.querySelector(".all-tasks")).toBeTruthy();
      const rendersBeforeClose = fault.taskDialogRenders;

      const closeButton = Array.from(
        alertDialog.querySelectorAll<HTMLButtonElement>("button"),
      ).find((known) => known.textContent?.trim() === "Close");
      expect(closeButton).toBeTruthy();
      flush(() => fireEvent.click(closeButton as HTMLButtonElement));

      await waitFor(() =>
        expect(document.querySelector('.dialog-layer [role="alertdialog"]')).toBeNull(),
      );
      expect(fault.taskDialogRenders).toBe(rendersBeforeClose);
      expect(view.container.querySelector(".all-tasks")).toBeTruthy();
    } finally {
      fault.taskDialog = false;
    }
  });
});
