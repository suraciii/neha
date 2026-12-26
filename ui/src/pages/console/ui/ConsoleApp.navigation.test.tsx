import { fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import ConsoleApp from "./ConsoleApp";
import {
  buttonByText,
  consoleAccountOf,
  consoleCapabilitiesOf,
  consoleSpaceOf,
  formWithInput,
  inputBySelector,
  mockHostApi,
  mockLocationAssign,
  required,
  settle,
  setupConsoleTestEnv,
  submitLogin,
  type TestAccount,
  type TestAdminSpace,
} from "./ConsoleApp.testkit";

setupConsoleTestEnv();

describe("Console navigation", () => {
  const account: TestAccount = consoleAccountOf();
  const operator: TestAccount = { ...account, is_operator: true, space_quota: 3 };

  it("opens the default section at the bare Console address", async () => {
    window.history.replaceState(null, "", "/console");
    const fetchSpy = mockHostApi({
      account,
      auth: { consoleCapabilities: consoleCapabilitiesOf() },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Create your Space" })).toBeTruthy(),
    );
    expect(window.location.pathname).toBe("/console/spaces");
    expect(view.queryByRole("navigation", { name: "Console sections" })).toBeNull();
    expect(fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/config")).toBe(true);
  });

  it("keeps Console navigation visible for an Operator with zero Spaces", async () => {
    window.history.replaceState(null, "", "/console/spaces");
    mockHostApi({
      account: operator,
      auth: {
        consoleCapabilities: consoleCapabilitiesOf({
          administration: {
            accounts: true,
            admission: true,
            account_invitations: true,
            spaces: true,
            models: true,
            plugins: true,
            credits: true,
            hosted_compute: false,
            system: true,
          },
        }),
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.getByRole("navigation", { name: "Console sections" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Create and start" })).toBeTruthy();
  });

  it("lands a zero-quota Account with pending invitations directly on Invitations", async () => {
    window.history.replaceState(null, "", "/console");
    mockHostApi({
      account: { ...account, space_quota: 0 },
      auth: {
        consoleCapabilities: consoleCapabilitiesOf({
          default_section: "invitations",
          invitations: { received: true, can_join_by_link: true, pending_count: 1 },
        }),
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(window.location.pathname).toBe("/console/invitations"));
    await waitFor(() => expect(view.getByRole("heading", { name: "Invitations" })).toBeTruthy());
  });

  it("moves an earlier address to its Console section and keeps its query", async () => {
    window.history.replaceState(null, "", "/account?oauth_pending=wait-1");
    mockHostApi({ account, auth: { consoleCapabilities: consoleCapabilitiesOf() } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Account & security" })).toBeTruthy(),
    );
    expect(window.location.pathname).toBe("/console/account");
    expect(window.location.search).toBe("?oauth_pending=wait-1");
  });

  it("moves Your Spaces and Administration to their Console addresses", async () => {
    window.history.replaceState(null, "", "/your-spaces");
    mockHostApi({
      account: operator,
      auth: {
        consoleCapabilities: consoleCapabilitiesOf({
          administration: {
            accounts: true,
            admission: true,
            account_invitations: false,
            spaces: false,
            models: false,
            plugins: false,
            credits: false,
            hosted_compute: false,
            system: true,
          },
        }),
      },
      admin: {},
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(window.location.pathname).toBe("/console/spaces");

    flush(() => fireEvent.click(view.getByRole("link", { name: "Administration" })));
    await waitFor(() => expect(window.location.pathname).toBe("/console/admin/accounts"));
    expect(view.getByRole("tab", { name: "Accounts" }).getAttribute("aria-selected")).toBe("true");
  });

  it("shows only the sections the Control Plane offers", async () => {
    window.history.replaceState(null, "", "/console/spaces");
    mockHostApi({
      account,
      auth: {
        consoleCapabilities: consoleCapabilitiesOf({
          spaces: { visible: true, can_create: false },
          invitations: { received: true, can_join_by_link: false, pending_count: 2 },
        }),
      },
    });

    const shown = render(() => <ConsoleApp />);
    await waitFor(() => expect(shown.getByRole("link", { name: /^Invitations/ })).toBeTruthy());
    expect(shown.getByRole("link", { name: "Your Spaces" })).toBeTruthy();
    expect(shown.getByRole("link", { name: "Account & security" })).toBeTruthy();
    expect(shown.baseElement.textContent).toContain("2");
    expect(shown.baseElement.querySelector('nav a[href="/console/billing"]')).toBeNull();
    expect(shown.baseElement.querySelector('nav a[href^="/console/admin"]')).toBeNull();
  });

  it("shows the Billing section and loads /console/billing when Deployment billing is active", async () => {
    window.history.replaceState(null, "", "/console/spaces");
    const fetchSpy = mockHostApi({
      account,
      spaces: {
        items: [
          {
            id: "s1",
            owner_account_id: account.id,
            name: "Work",
            address: "work",
            owner_email: account.email,
            status: "active",
            role: "owner",
          },
        ],
      },
      auth: {
        consoleCapabilities: consoleCapabilitiesOf({
          billing: { visible: true },
        }),
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("link", { name: "Credits" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("link", { name: "Credits" })));
    await waitFor(() => expect(window.location.pathname).toBe("/console/billing"));
    await waitFor(() => expect(view.getByRole("heading", { name: "Credits" })).toBeTruthy());
    expect(fetchSpy.mock.calls.some(([url]) => String(url).startsWith("/api/host/billing"))).toBe(
      true,
    );
  });

  it("preserves a signed-out /console/billing deep link through sign-in", async () => {
    window.history.replaceState(null, "", "/console/billing");
    let signedIn = false;
    mockHostApi({
      account: null,
      auth: {
        loginAccount: account,
      },
      routes: [
        ({ path }) => {
          if (path === "/api/host/login") {
            signedIn = true;
            return undefined;
          }
          if (path === "/api/host/config") {
            return new Response(
              JSON.stringify({
                initialized: true,
                ux_mode: "multi",
                address_mode: "subdomain",
                deployment_mode: "cluster",
                require_email: true,
                domain: "example.test",
                root_origin: "http://localhost:3000",
                email_delivery: false,
                initial_credit_enabled: false,
                password_login: true,
                default_space_id: null,
                external_providers: [],
                account: signedIn ? account : null,
                console: consoleCapabilitiesOf({
                  billing: { visible: signedIn },
                }),
              }),
              { status: 200, headers: { "content-type": "application/json" } },
            );
          }
          return undefined;
        },
      ],
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(
        inputBySelector(view.baseElement, 'input[autocomplete="current-password"]'),
      ).toBeTruthy(),
    );
    expect(window.location.pathname).toBe("/console/billing");

    await submitLogin(view.baseElement, account.email);
    await waitFor(() => expect(view.getByRole("heading", { name: "Credits" })).toBeTruthy());
    expect(window.location.pathname).toBe("/console/billing");
  });

  it("denies Administration to an Account without the capability", async () => {
    window.history.replaceState(null, "", "/console/admin");
    mockHostApi({ account, auth: { consoleCapabilities: consoleCapabilitiesOf() } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Operator access required" })).toBeTruthy(),
    );
    expect(window.location.pathname).toBe("/console/admin");
    expect(view.baseElement.querySelector('nav a[href^="/console/admin"]')).toBeNull();
    const back = within(view.getByRole("main")).getByRole<HTMLAnchorElement>("link", {
      name: "Your Spaces",
    });
    expect(back.getAttribute("href")).toBe("/console/spaces");
    flush(() => fireEvent.click(back));
    await waitFor(() => expect(window.location.pathname).toBe("/console/spaces"));
  });

  it("returns a non-Operator on a single-origin Administration page to the Space root", async () => {
    window.history.replaceState(null, "", "/console/admin");
    mockHostApi({
      account,
      auth: {
        uxMode: "single",
        addressMode: "single_origin",
        deploymentMode: "standalone",
        consoleCapabilities: consoleCapabilitiesOf({ default_section: "account" }),
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Operator access required" })).toBeTruthy(),
    );
    const back = within(view.getByRole("main")).getByRole<HTMLAnchorElement>("link", {
      name: "Back to Space",
    });
    expect(back.getAttribute("href")).toBe("/");
  });

  it("lands on the default Console section after signing in from /login", async () => {
    window.history.replaceState(null, "", "/login");
    mockHostApi({
      account: null,
      auth: {
        loginAccount: account,
        consoleCapabilities: consoleCapabilitiesOf(),
      },
    });
    const view = render(() => <ConsoleApp />);

    await submitLogin(view.container, "owner@example.test");

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(window.location.pathname).toBe("/console/spaces");
  });

  it("lands a zero-quota user with pending invitations on /console/invitations after signing in from /", async () => {
    window.history.replaceState(null, "", "/");
    let signedIn = false;
    const invitedMember: TestAccount = {
      ...account,
      id: "a-invited",
      email: "invited@example.test",
      display_name: "Invited",
      space_quota: 0,
      is_operator: false,
    };
    mockHostApi({
      account: null,
      auth: {
        loginAccount: invitedMember,
      },
      routes: [
        ({ path }) => {
          if (path === "/api/host/login") {
            signedIn = true;
            return new Response(JSON.stringify(invitedMember), {
              status: 200,
              headers: { "content-type": "application/json" },
            });
          }
          if (path === "/api/host/config") {
            return new Response(
              JSON.stringify({
                initialized: true,
                ux_mode: "multi",
                address_mode: "subdomain",
                deployment_mode: "standalone",
                require_email: true,
                email_delivery: false,
                email_otp_enabled: false,
                registration_mode: "invite_only",
                default_space_quota: 1,
                initial_credit_enabled: false,
                passkey_enabled: false,
                password_login: true,
                external_providers: [],
                default_space_id: null,
                root_origin: "http://localhost:3000",
                domain: "example.test",
                account: signedIn ? invitedMember : null,
                console: consoleCapabilitiesOf(
                  signedIn
                    ? {
                        default_section: "invitations",
                        invitations: { received: true, can_join_by_link: true, pending_count: 1 },
                      }
                    : {},
                ),
              }),
              { status: 200, headers: { "content-type": "application/json" } },
            );
          }
          return undefined;
        },
      ],
    });
    const view = render(() => <ConsoleApp />);

    await submitLogin(view.container, "invited@example.test");

    await waitFor(() => expect(window.location.pathname).toBe("/console/invitations"));
    await waitFor(() => expect(view.getByRole("heading", { name: "Invitations" })).toBeTruthy());
  });

  it("lands on the default Console section after completing setup on /setup", async () => {
    window.history.replaceState(null, "", "/setup#setup-secret");
    let initialized = false;
    let signedIn: TestAccount | null = null;
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
      const path = new URL(url, window.location.origin).pathname;
      if (path === "/api/host/config") {
        return new Response(
          JSON.stringify({
            initialized,
            ux_mode: "multi",
            address_mode: "subdomain",
            deployment_mode: "cluster",
            require_email: true,
            domain: "example.test",
            root_origin: window.location.origin,
            email_delivery: false,
            email_otp_enabled: false,
            registration_mode: "invite_only",
            default_space_quota: 1,
            initial_credit_enabled: false,
            passkey_enabled: false,
            password_login: true,
            default_space_id: null,
            external_providers: [],
            account: signedIn,
            console: consoleCapabilitiesOf(),
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (path === "/api/host/setup") {
        initialized = true;
        signedIn = operator;
        return new Response(JSON.stringify(operator), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }
      if (path === "/api/host/spaces") {
        return new Response(JSON.stringify({ spaces: [] }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }
      return new Response(JSON.stringify({}), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    });

    const view = render(() => <ConsoleApp />);

    const identifier = await view.findByLabelText("Email");
    flush(() => fireEvent.input(identifier, { target: { value: "owner@example.test" } }));
    flush(() =>
      fireEvent.input(view.getByLabelText("Display name"), { target: { value: "Owner" } }),
    );
    flush(() =>
      fireEvent.input(view.getByLabelText("Password"), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(formWithInput(view.container, 'input[name="identifier"]')));

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(window.location.pathname).toBe("/console/spaces");
  });

  it("sends a Local Deployment's Console entry file back to the Space", async () => {
    window.history.replaceState(null, "", "/console.html");
    mockHostApi({
      account,
      auth: {
        uxMode: "single",
        addressMode: "single_origin",
        deploymentMode: "local",
      },
    });
    const replace = vi.spyOn(browserLocation, "replace").mockImplementation(() => {});
    render(() => <ConsoleApp />);

    await waitFor(() => expect(replace).toHaveBeenCalledWith("/"));
  });

  it("returns to the one Space from a single-origin Console", async () => {
    window.history.replaceState(null, "", "/console/account");
    mockHostApi({
      account,
      auth: {
        uxMode: "single",
        addressMode: "single_origin",
        deploymentMode: "standalone",
        consoleCapabilities: consoleCapabilitiesOf({ default_section: "account" }),
      },
    });
    const view = render(() => <ConsoleApp />);

    const back = await waitFor(() => {
      const link = view.baseElement.querySelector<HTMLAnchorElement>('a.console__back[href="/"]');
      expect(link).toBeTruthy();
      return link as HTMLAnchorElement;
    });
    expect(back.textContent).toContain("Back to Space");
  });

  it("leads the brand home to the single-origin Console's default section", async () => {
    window.history.replaceState(null, "", "/console/spaces");
    mockHostApi({
      account,
      auth: {
        uxMode: "single",
        addressMode: "single_origin",
        deploymentMode: "standalone",
        consoleCapabilities: consoleCapabilitiesOf({ default_section: "account" }),
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const brand = required(
      view.baseElement.querySelector<HTMLAnchorElement>("a.console__brand"),
      "the brand link is missing",
    );
    expect(brand.getAttribute("href")).toBe("/console/account");
    flush(() => fireEvent.click(brand));
    await waitFor(() => expect(window.location.pathname).toBe("/console/account"));
    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Account & security" })).toBeTruthy(),
    );
  });
});

describe("ConsoleApp Space return", () => {
  beforeEach(() => window.sessionStorage.clear());

  const account: TestAccount = consoleAccountOf({ is_operator: true });
  const space: TestAdminSpace = consoleSpaceOf({
    owner_account_id: account.id,
    owner_email: account.email,
  });
  const handoffUrl = "https://work.example.test/__auth?code=handoff-code";

  it("enters the requested Space directly when the Account is already signed in", async () => {
    window.history.replaceState(null, "", "/login?space=space-1");
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({
      account,
      spaces: { items: [space], enterUrl: handoffUrl },
    });
    render(() => <ConsoleApp />);

    await waitFor(() => expect(assign).toHaveBeenCalledWith(handoffUrl));
    expect(fetchSpy.mock.calls.map(([url]) => String(url))).toEqual([
      "/api/host/config",
      "/api/host/spaces",
      "/api/host/spaces/space-1/enter",
    ]);
  });

  it("shows an error and loads Your Spaces when the requested Space is unavailable", async () => {
    window.history.replaceState(null, "", "/login?space=space-1");
    const fetchSpy = mockHostApi({ account, spaces: { items: [] } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.getByRole("alert").textContent).toContain(
      "This Space is not available to your Account.",
    );
    expect(window.location.search).toBe("");
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/spaces/space-1/enter"),
    ).toBe(false);
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/spaces",
      expect.objectContaining({ method: "GET" }),
    );
  });

  it("stops when a return was just attempted and the page came back", async () => {
    window.history.replaceState(null, "", "/login?space=space-1");
    window.sessionStorage.setItem("neha.return.space-1", String(Date.now()));
    const fetchSpy = mockHostApi({ account, spaces: { items: [space] } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.getByRole("alert").textContent).toContain(
      "The Space could not finish signing you in.",
    );
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/spaces/space-1/enter"),
    ).toBe(false);
    expect(window.location.search).toBe("");
  });

  it("stops after a failed handoff instead of entering the Space again", async () => {
    window.history.replaceState(null, "", "/login?space=space-1&failed=1");
    const fetchSpy = mockHostApi({ account, spaces: { items: [space] } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.getByRole("alert").textContent).toContain(
      "The Space could not finish signing you in.",
    );
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/spaces/space-1/enter"),
    ).toBe(false);
    expect(window.location.search).toBe("");
  });

  it("enters a root-requested Space directly without replacing the entry first", async () => {
    window.history.replaceState(null, "", "/?space=space-1");
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({
      account,
      spaces: { items: [space], enterUrl: handoffUrl },
    });
    render(() => <ConsoleApp />);

    await waitFor(() => expect(assign).toHaveBeenCalledWith(handoffUrl));
    expect(fetchSpy.mock.calls.map(([url]) => String(url))).toEqual([
      "/api/host/config",
      "/api/host/spaces",
      "/api/host/spaces/space-1/enter",
    ]);
  });

  it("keeps ?space= on the root entry while signed out and enters it after sign-in", async () => {
    window.history.replaceState(null, "", "/?space=space-1");
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({
      account: null,
      auth: { loginAccount: account },
      spaces: { items: [space], enterUrl: handoffUrl },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(
        inputBySelector(view.baseElement, 'input[autocomplete="current-password"]'),
      ).toBeTruthy(),
    );
    expect(window.location.pathname).toBe("/");
    expect(window.location.search).toBe("?space=space-1");

    await submitLogin(view.baseElement, account.email);

    await waitFor(() => expect(assign).toHaveBeenCalledWith(handoffUrl));
    expect(fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/config")).toHaveLength(
      2,
    );
  });

  it("shows a failed root return on Your Spaces instead of retrying the handoff", async () => {
    window.history.replaceState(null, "", "/?space=space-1&failed=1");
    const fetchSpy = mockHostApi({ account, spaces: { items: [space] } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.getByRole("alert").textContent).toContain(
      "The Space could not finish signing you in.",
    );
    expect(window.location.pathname).toBe("/console/spaces");
    expect(window.location.search).toBe("");
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/spaces/space-1/enter"),
    ).toBe(false);
  });

  it("enters the Space after signing in from a failed root return", async () => {
    window.history.replaceState(null, "", "/?space=space-1&failed=1");
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({
      account: null,
      auth: { loginAccount: account },
      spaces: { items: [space], enterUrl: handoffUrl },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(
        inputBySelector(view.baseElement, 'input[autocomplete="current-password"]'),
      ).toBeTruthy(),
    );
    expect(window.location.pathname).toBe("/");
    expect(window.location.search).toBe("?space=space-1&failed=1");

    await submitLogin(view.baseElement, account.email);

    await waitFor(() => expect(assign).toHaveBeenCalledWith(handoffUrl));
    expect(view.queryByRole("alert")).toBeNull();
    expect(fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/config")).toHaveLength(
      2,
    );
  });
});

describe("ConsoleApp return to Space", () => {
  const account: TestAccount = consoleAccountOf({ id: "account-return" });
  const work: TestAdminSpace = consoleSpaceOf({
    id: "space-work",
    owner_account_id: account.id,
    address: "work",
    name: "Work",
    owner_email: account.email,
  });
  const paused: TestAdminSpace = consoleSpaceOf({
    id: "space-old",
    owner_account_id: account.id,
    address: "old",
    name: "Old",
    owner_email: account.email,
    status: "disabled",
  });

  beforeEach(() => window.sessionStorage.clear());
  afterEach(() => window.sessionStorage.clear());

  function backTo(name: string): HTMLButtonElement | null {
    return (
      Array.from(document.querySelectorAll<HTMLButtonElement>("button")).find((button) =>
        button.textContent?.includes(`Back to ${name}`),
      ) ?? null
    );
  }

  it("offers the active Space a subdomain Console link came from and opens it again", async () => {
    window.history.replaceState(null, "", "/console/account?from=work");
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({ account, spaces: { items: [work, paused] } });
    const view = render(() => <ConsoleApp />);

    const back = await waitFor(() => {
      const found = backTo("Work");
      expect(found).toBeTruthy();
      return found as HTMLButtonElement;
    });
    expect(window.location.pathname).toBe("/console/account");
    expect(window.location.search).toBe("");
    expect(back.classList.contains("console__back")).toBe(true);

    flush(() => fireEvent.click(back));
    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith(
        "https://space-work.example.test/__auth?code=handoff-code",
      ),
    );
    expect(
      fetchSpy.mock.calls.some(
        ([url, init]) =>
          String(url) === "/api/host/spaces/space-work/enter" && init?.method === "POST",
      ),
    ).toBe(true);
    expect(view.baseElement.querySelector(".console__back")).not.toBeNull();
  });

  it("ignores an unknown or inactive return Space", async () => {
    window.history.replaceState(null, "", "/console/spaces?from=old");
    mockHostApi({ account, spaces: { items: [work, paused] } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    await waitFor(() => expect(window.location.search).toBe(""));
    expect(backTo("Old")).toBeNull();
    expect(view.baseElement.querySelector(".console__back")).toBeNull();
  });

  it("remembers the return Space for the Account across Console pages in the tab", async () => {
    window.history.replaceState(null, "", "/console/account?from=work");
    mockHostApi({ account, spaces: { items: [work] } });
    const first = render(() => <ConsoleApp />);
    await waitFor(() => expect(backTo("Work")).toBeTruthy());
    first.unmount();

    window.history.replaceState(null, "", "/console/spaces");
    mockHostApi({ account, spaces: { items: [work] } });
    const second = render(() => <ConsoleApp />);
    await waitFor(() => expect(second.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    await waitFor(() => expect(backTo("Work")).toBeTruthy());
  });

  it("remembers the return Space after signing in from a Console Account link", async () => {
    window.history.replaceState(null, "", "/console/account?from=work");
    mockHostApi({
      account: null,
      auth: { loginAccount: account },
      spaces: { items: [work] },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(
        inputBySelector(view.baseElement, 'input[autocomplete="current-password"]'),
      ).toBeTruthy(),
    );
    expect(window.location.search).toBe("?from=work");

    await submitLogin(view.baseElement, account.email);
    await waitFor(() => expect(backTo("Work")).toBeTruthy());
    expect(window.location.pathname).toBe("/console/account");
    expect(window.location.search).toBe("");
  });

  it("strips from when login restores a return_to address", async () => {
    window.history.replaceState(
      null,
      "",
      `/login?return_to=${encodeURIComponent("/console/account?from=work")}`,
    );
    mockHostApi({
      account: null,
      auth: { loginAccount: account },
      spaces: { items: [work] },
    });
    const view = render(() => <ConsoleApp />);

    await submitLogin(view.baseElement, account.email);
    await waitFor(() => expect(backTo("Work")).toBeTruthy());
    expect(window.location.pathname).toBe("/console/account");
    expect(window.location.search).toBe("");
  });

  it("strips from when a signed-in return_to lands on the Console Account page", async () => {
    window.history.replaceState(
      null,
      "",
      `/login?return_to=${encodeURIComponent("/console/account?from=work")}`,
    );
    mockHostApi({ account, spaces: { items: [work] } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Account & security" })).toBeTruthy(),
    );
    await waitFor(() => expect(backTo("Work")).toBeTruthy());
    expect(window.location.pathname).toBe("/console/account");
    expect(window.location.search).toBe("");
  });
});

describe("ConsoleApp email verification", () => {
  const unverified: TestAccount = consoleAccountOf({
    id: "account-verify",
    email_verified: false,
  });

  it("does not prompt an Account whose email is already verified", async () => {
    mockHostApi({
      account: { ...unverified, email_verified: true },
      auth: { emailVerification: true },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Create your Space" })).toBeTruthy(),
    );
    expect(view.queryByRole("heading", { name: "Verify your email" })).toBeNull();
    expect(buttonByText(view.baseElement, "Send code")).toBeUndefined();
  });

  it("does not prompt or request a code when email verification is not configured", async () => {
    const fetchSpy = mockHostApi({ account: unverified, auth: { emailVerification: false } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Create your Space" })).toBeTruthy(),
    );
    expect(view.queryByRole("heading", { name: "Verify your email" })).toBeNull();
    expect(buttonByText(view.baseElement, "Send code")).toBeUndefined();
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url).startsWith("/api/host/email/verify")),
    ).toBe(false);
  });

  it("keeps the form open after a rejected code and localizes the recovery in Chinese", async () => {
    setLocale("zh-CN");
    const fetchSpy = mockHostApi({
      account: unverified,
      auth: {
        emailVerification: true,
        emailVerificationFailures: 1,
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "验证邮箱" })).toBeTruthy());
    vi.useFakeTimers();
    try {
      flush(() =>
        fireEvent.click(
          required(buttonByText(view.baseElement, "发送验证码"), "the Send code action is missing"),
        ),
      );
      await settle();
      const codeInput = inputBySelector(view.baseElement, 'input[autocomplete="one-time-code"]');
      flush(() => fireEvent.input(codeInput, { target: { value: "000000" } }));
      const verify = required(
        buttonByText(view.baseElement, "验证"),
        "the Verify action is missing",
      );
      expect(verify.disabled).toBe(false);
      flush(() =>
        fireEvent.submit(formWithInput(view.baseElement, 'input[autocomplete="one-time-code"]')),
      );
      await settle();

      expect(view.baseElement.textContent).toContain(
        "验证码无效或已过期。请重新发送验证码后再试。",
      );
      expect(inputBySelector(view.baseElement, 'input[autocomplete="one-time-code"]')).toBe(
        codeInput,
      );

      // The resend waits out the window the first send opened.
      const cooling = required(
        buttonByText(view.baseElement, "重新发送验证码 (60s)"),
        "the cooling Resend code action is missing",
      );
      expect(cooling.disabled).toBe(true);
      await settle(60_000);
      const resend = required(
        buttonByText(view.baseElement, "重新发送验证码"),
        "the Resend code action is missing",
      );
      expect(resend.disabled).toBe(false);
      flush(() => fireEvent.click(resend));
      await settle();

      expect(
        fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/email/verify/request")
          .length,
      ).toBe(2);
      expect(codeInput.disabled).toBe(false);
      expect(codeInput.value).toBe("");
      flush(() => fireEvent.input(codeInput, { target: { value: "654321" } }));
      expect(verify.disabled).toBe(false);
      flush(() =>
        fireEvent.submit(formWithInput(view.baseElement, 'input[autocomplete="one-time-code"]')),
      );
      await settle();

      expect(view.baseElement.textContent).toContain("邮箱已验证。");
      expect(view.queryByRole("heading", { name: "验证邮箱" })).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("names the initial credit when a verified email unlocks one", async () => {
    mockHostApi({
      account: unverified,
      auth: { emailVerification: true, initialCredit: true },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Verify your email" })).toBeTruthy(),
    );
    expect(view.baseElement.textContent).toContain(
      "Verify your email to reset your password and claim your initial Credits.",
    );
  });

  it("does not start the verification cooldown when sending the code fails", async () => {
    const fetchSpy = mockHostApi({
      account: unverified,
      auth: {
        emailVerification: true,
        emailVerificationRequestFailures: 1,
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Verify your email" })).toBeTruthy(),
    );
    const send = required(buttonByText(view.baseElement, "Send code"), "the Send code action");
    flush(() => fireEvent.click(send));
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("The code could not be sent. Try again."),
    );

    const retry = required(
      buttonByText(view.baseElement, "Send code"),
      "the Send code retry action",
    );
    expect(retry.disabled).toBe(false);
    flush(() => fireEvent.click(retry));
    await waitFor(() =>
      expect(view.baseElement.querySelector('input[autocomplete="one-time-code"]')).toBeTruthy(),
    );
    expect(
      fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/email/verify/request")
        .length,
    ).toBe(2);
  });

  it("reminds an unverified Operator to verify the email on the admin page", async () => {
    window.history.replaceState(null, "", "/admin");
    mockHostApi({
      account: consoleAccountOf({
        id: "operator-verify",
        email: "operator@example.test",
        email_verified: false,
        display_name: "Operator",
        is_operator: true,
        space_quota: 3,
      }),
      auth: { emailVerification: true },
      admin: {},
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("tab", { name: "Account invitations" })).toBeTruthy(),
    );
    const banner = required(
      view.baseElement.querySelector<HTMLElement>(".banner[role='status']"),
      "the verification banner is missing",
    );
    expect(banner.textContent).toContain("Verify your Operator email");
    expect(banner.textContent).toContain(
      "Password reset and Account recovery start from this address.",
    );
    const action = required(banner.querySelector("a"), "the Verify email link is missing");
    expect(action.getAttribute("href")).toBe("/console/account");
    expect(action.textContent?.trim()).toBe("Verify email");
  });

  it("leaves the admin page quiet for a verified Operator", async () => {
    window.history.replaceState(null, "", "/admin");
    mockHostApi({
      account: consoleAccountOf({
        id: "operator-verify",
        email: "operator@example.test",
        email_verified: true,
        display_name: "Operator",
        is_operator: true,
        space_quota: 3,
      }),
      auth: { emailVerification: true },
      admin: {},
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("tab", { name: "Account invitations" })).toBeTruthy(),
    );
    expect(view.baseElement.querySelector(".banner")).toBeNull();
  });

  it("preserves deviceCode and inviteRegisterHref on signed-out /login redirected from /device with an invite fragment", async () => {
    window.history.replaceState(
      null,
      "",
      "/login?return_to=%2Fdevice%3Fcode%3Dabcd-efgh#invite-secret",
    );
    mockHostApi({
      account: null,
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByText(/ABCD-EFGH/)).toBeTruthy());
    const inviteLink = view.baseElement.querySelector<HTMLAnchorElement>(
      'a[href="/space-invite?device=ABCD-EFGH#invite-secret"]',
    );
    expect(inviteLink).toBeTruthy();
  });
});
