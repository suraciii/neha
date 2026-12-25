import { cleanup, fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DeploymentConfig, HostAccount } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import ConsoleApp from "./ConsoleApp";

const account: HostAccount = {
  id: "a1",
  email: "ada@example.test",
  username: null,
  email_verified: true,
  display_name: "Ada",
  is_operator: false,
  space_quota: 1,
  status: "active",
  created_at: 0,
};

const config: DeploymentConfig = {
  initialized: true,
  ux_mode: "multi",
  address_mode: "subdomain",
  require_email: true,
  email_delivery: false,
  email_otp_enabled: false,
  registration_mode: "invite_only",
  default_space_quota: 0,
  passkey_enabled: false,
  default_space_id: null,
  root_origin: "http://localhost:3000",
  domain: "example.test",
  password_login: true,
  external_providers: [],
  account,
};

const lookup = {
  space_name: "Shared Work",
  space_address: "shared",
  inviter: "Ada",
  role: "member",
};

function answer(body: unknown, status = 200): Response {
  return new Response(body === null ? null : JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

function mockLocationAssign(): ReturnType<typeof vi.fn> {
  return vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
}

beforeEach(() => {
  setLocale("en-US");
  history.replaceState({}, "", "/your-spaces");
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  history.replaceState({}, "", "/");
});

describe("the Deployment root", () => {
  it("keeps Your Spaces limited to opening, deleting, and leaving", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const path = String(input);
      if (path === "/api/host/config") return answer(config);
      if (path === "/api/host/spaces") {
        return answer({
          spaces: [
            {
              id: "s1",
              owner_account_id: "a2",
              address: "shared",
              name: "Shared Work",
              status: "active",
              role: "member",
            },
          ],
        });
      }
      throw new Error(`unexpected request ${path}`);
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByText("Shared Work")).toBeTruthy());
    expect(view.getByRole("button", { name: "Open" })).toBeTruthy();
    expect(view.getByRole("button", { name: /Leave/ })).toBeTruthy();
    expect(view.queryByRole("button", { name: "Members" })).toBeNull();
    expect(view.queryByRole("button", { name: "Invitations" })).toBeNull();
    expect(view.queryByText("Space invitation")).toBeNull();
  });

  it("removes a Space from the list after a 204 leave response", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const path = String(input);
      const method = init?.method ?? "GET";
      if (path === "/api/host/config") return answer(config);
      if (path === "/api/host/spaces") {
        return answer({
          spaces: [
            {
              id: "s1",
              owner_account_id: "a2",
              address: "shared",
              name: "Shared Work",
              status: "active",
              role: "member",
            },
          ],
        });
      }
      if (path === "/api/host/spaces/s1/leave-impact") {
        return answer({
          owned_bots: 0,
          shared_bots: 0,
          affected_other_standing_work: 0,
          shared_pages_to_archive: 0,
          private_pages_deleted: 0,
          groups_needing_successor: 0,
        });
      }
      if (path === "/api/host/spaces/s1/leave" && method === "POST") {
        return new Response(null, { status: 204 });
      }
      throw new Error(`unexpected request ${method} ${path}`);
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByText("Shared Work")).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("button", { name: /Leave/ })));
    await waitFor(() => expect(view.baseElement.querySelector(".host__space-leave")).toBeTruthy());
    const dialog = view.baseElement.querySelector(".host__space-leave");
    if (!dialog) throw new Error("no leave dialog");
    const leave = Array.from(dialog.querySelectorAll<HTMLButtonElement>("button")).find(
      (known) => known.textContent?.trim() === "Leave Space",
    );
    expect(leave).toBeTruthy();
    flush(() => fireEvent.click(leave!));

    await waitFor(() => expect(view.queryByText("Shared Work")).toBeNull());
    expect(view.baseElement.textContent).toContain("Shared Work was removed from Your Spaces.");
  });

  it("opens a Space through the root handoff URL", async () => {
    history.replaceState({}, "", "/your-spaces");
    const assign = mockLocationAssign();
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const path = String(input);
      if (path === "/api/host/config") return answer(config);
      if (path === "/api/host/spaces") {
        return answer({
          spaces: [
            {
              id: "s1",
              owner_account_id: "a1",
              address: "shared",
              name: "Shared Work",
              status: "active",
              role: "owner",
            },
          ],
        });
      }
      if (path === "/api/host/spaces/s1/enter") {
        return answer({ url: "http://shared.example.test/__auth?code=one-time" });
      }
      throw new Error(`unexpected request ${path}`);
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("button", { name: "Open" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("button", { name: "Open" })));
    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith("http://shared.example.test/__auth?code=one-time"),
    );
  });

  it("closes the Space actions menu with Escape through the Host's dispatcher", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const path = String(input);
      if (path === "/api/host/config") return answer(config);
      if (path === "/api/host/spaces") {
        return answer({
          spaces: [
            {
              id: "s1",
              owner_account_id: "a1",
              address: "mine",
              name: "Mine",
              status: "active",
              role: "owner",
            },
          ],
        });
      }
      throw new Error(`unexpected request ${path}`);
    });
    const view = render(() => <ConsoleApp />);
    await waitFor(() => expect(view.getByRole("button", { name: "Open" })).toBeTruthy());

    flush(() => fireEvent.click(view.getByRole("button", { name: "Actions for Mine" })));
    expect(document.querySelector(".action-menu")).toBeTruthy();

    // The Host entry has no signed-in route; its own dispatcher must deliver
    // Escape to the shared shortcut layer the menu registered.
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(document.querySelector(".action-menu")).toBeNull());
  });

  it("shows a Hosted Space invitation before routing to register or sign-in", async () => {
    history.replaceState({}, "", "/space-invite#space-secret");
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const path = String(input);
      if (path === "/api/host/config") return answer({ ...config, account: null });
      if (path === "/api/host/space-invitations/lookup") {
        return answer(lookup);
      }
      throw new Error(`unexpected request ${path}`);
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByText("Shared Work")).toBeTruthy());
    expect(view.queryByText("Invitation")).toBeNull();
    expect(view.getByRole("link", { name: "Create Account" }).getAttribute("href")).toBe(
      "/register?invitation=shared#space-secret",
    );
    expect(view.getByRole("link", { name: "I already have an Account" }).getAttribute("href")).toBe(
      "/login?join=1#space-secret",
    );
  });

  it("sends a signed-out terminal approval through login with return_to", async () => {
    history.replaceState({}, "", "/device?code=ABCD-2345");
    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(answer({ ...config, account: null }));
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.baseElement.querySelector(".auth")).toBeTruthy());
    expect(location.pathname).toBe("/login");
    expect(new URLSearchParams(location.search).get("return_to")).toBe("/device?code=ABCD-2345");
  });

  it("preserves the fragment token through Hosted registration", async () => {
    history.replaceState({}, "", "/register?invitation=shared#space-secret");
    const assign = mockLocationAssign();
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const path = String(input);
      if (path === "/api/host/config") return answer({ ...config, account: null });
      if (path === "/api/host/space-invitations/lookup") return answer(lookup);
      if (path === "/api/host/space-invitations/register") {
        return answer({ account, url: "http://localhost:3000/__auth?code=handoff" });
      }
      throw new Error(`unexpected request ${path}`);
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByLabelText("Email")).toBeTruthy());
    flush(() =>
      fireEvent.input(view.getByLabelText("Email"), { target: { value: "grace@example.test" } }),
    );
    flush(() =>
      fireEvent.input(view.getByLabelText("Display name"), { target: { value: "Grace" } }),
    );
    flush(() =>
      fireEvent.input(view.baseElement.querySelector('input[name="password"]')!, {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(view.baseElement.querySelector("form")!));

    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith("http://localhost:3000/__auth?code=handoff"),
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/space-invitations/register",
      expect.objectContaining({
        body: JSON.stringify({
          token: "space-secret",
          email: "grace@example.test",
          display_name: "Grace",
          password: "correct horse battery",
        }),
      }),
    );
  });

  it("preserves the fragment token through Hosted sign-in and acceptance", async () => {
    history.replaceState({}, "", "/login?join=1#space-secret");
    const assign = mockLocationAssign();
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const path = String(input);
      if (path === "/api/host/config") return answer({ ...config, account: null });
      if (path === "/api/host/login") return answer(account);
      if (path === "/api/host/space-invitations/accept") {
        return answer({ url: "http://localhost:3000/__auth?code=handoff" });
      }
      throw new Error(`unexpected request ${path}`);
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByLabelText("Email")).toBeTruthy());
    flush(() =>
      fireEvent.input(view.getByLabelText("Email"), { target: { value: "ada@example.test" } }),
    );
    flush(() =>
      fireEvent.input(view.getByLabelText("Password"), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(view.baseElement.querySelector("form")!));

    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith("http://localhost:3000/__auth?code=handoff"),
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/space-invitations/accept",
      expect.objectContaining({ body: JSON.stringify({ token: "space-secret" }) }),
    );
  });

  it("recovers a Space name collision after invitation sign-in without another login", async () => {
    history.replaceState({}, "", "/login?join=1#space-secret");
    const assign = mockLocationAssign();
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const path = String(input);
      if (path === "/api/host/config") return answer({ ...config, account: null });
      if (path === "/api/host/login") return answer(account);
      if (path === "/api/host/space-invitations/accept") {
        const body = init?.body ? JSON.parse(String(init.body)) : {};
        if (typeof body.display_name !== "string") {
          return answer({ code: "name_taken", message: "name taken" }, 409);
        }
        return answer({ url: "http://localhost:3000/__auth?code=handoff" });
      }
      throw new Error(`unexpected request ${path}`);
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByLabelText("Email")).toBeTruthy());
    flush(() =>
      fireEvent.input(view.getByLabelText("Email"), { target: { value: "ada@example.test" } }),
    );
    flush(() =>
      fireEvent.input(view.getByLabelText("Password"), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(view.baseElement.querySelector("form")!));

    await waitFor(() => expect(view.getByLabelText("Name in this Space")).toBeTruthy());
    flush(() =>
      fireEvent.input(view.getByLabelText("Name in this Space"), { target: { value: "Ada H" } }),
    );
    flush(() => fireEvent.submit(view.baseElement.querySelector("form")!));

    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith("http://localhost:3000/__auth?code=handoff"),
    );
    expect(fetchSpy.mock.calls.filter(([path]) => String(path) === "/api/host/login")).toHaveLength(
      1,
    );
    expect(
      fetchSpy.mock.calls.filter(([path]) => String(path) === "/api/host/space-invitations/accept"),
    ).toHaveLength(2);
  });

  it("resumes Account invitation acceptance after shared sign-in", async () => {
    history.replaceState({}, "", "/invite#account-secret");
    let signedIn: HostAccount | null = null;
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const path = String(input);
      if (path === "/api/host/config") return answer({ ...config, account: signedIn });
      if (path === "/api/host/login") {
        signedIn = account;
        return answer(account);
      }
      if (path === "/api/host/invitations/lookup") return answer({ quota: 2 });
      if (path === "/api/host/invitations/accept") {
        return answer({ account, consumed: true });
      }
      if (path === "/api/host/spaces") return answer({ spaces: [] });
      throw new Error(`unexpected request ${path}`);
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("button", { name: "Already have an account? Sign in" })).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Already have an account? Sign in" })),
    );
    await waitFor(() => expect(view.getByLabelText("Email")).toBeTruthy());
    flush(() =>
      fireEvent.input(view.getByLabelText("Email"), { target: { value: "ada@example.test" } }),
    );
    flush(() =>
      fireEvent.input(view.getByLabelText("Password"), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(view.baseElement.querySelector("form")!));

    await waitFor(() => expect(view.getByText("Space quota: 1 to 2")).toBeTruthy());
    expect(
      fetchSpy.mock.calls.some(([path]) => String(path) === "/api/host/invitations/accept"),
    ).toBe(false);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Accept invitation" })));
    await waitFor(() =>
      expect(fetchSpy).toHaveBeenCalledWith(
        "/api/host/invitations/accept",
        expect.objectContaining({ body: JSON.stringify({ token: "account-secret" }) }),
      ),
    );
    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
  });

  it("returns to device approval after signing in from the saved return_to", async () => {
    history.replaceState({}, "", "/device?code=ABCD-2345");
    let signedIn: HostAccount | null = null;
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const path = String(input);
      if (path === "/api/host/config") return answer({ ...config, account: signedIn });
      if (path === "/api/host/login") {
        signedIn = account;
        return answer(account);
      }
      if (path === "/api/host/devices/preview") {
        return answer({ client: "pluto", expires_in: 900 });
      }
      if (path === "/api/host/devices/approve") {
        return answer({ account, already_bound: false });
      }
      throw new Error(`unexpected request ${path}`);
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByLabelText("Email")).toBeTruthy());
    flush(() =>
      fireEvent.input(view.getByLabelText("Email"), { target: { value: "ada@example.test" } }),
    );
    flush(() =>
      fireEvent.input(view.getByLabelText("Password"), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(view.baseElement.querySelector("form")!));

    await waitFor(() =>
      expect(view.baseElement.querySelector(".terminal-approval__code")?.textContent).toBe(
        "ABCD-2345",
      ),
    );
    expect(location.pathname).toBe("/device");
    expect(location.search).toBe("?code=ABCD-2345");
    const allow = view.getByRole<HTMLButtonElement>("button", { name: "Allow" });
    await waitFor(() => expect(allow.disabled).toBe(false));
    flush(() => fireEvent.click(allow));
    await waitFor(() =>
      expect(view.baseElement.querySelector(".terminal-approval__title")?.textContent).toBe(
        "Terminal signed in",
      ),
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/devices/approve",
      expect.objectContaining({ body: JSON.stringify({ code: "ABCD-2345" }) }),
    );
  });

  it("offers an invited reader a way to register from the device sign-in page", async () => {
    history.replaceState({}, "", "/device?code=ABCD-EFGH#space-secret");
    let signedIn: HostAccount | null = null;
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const path = String(input);
      if (path === "/api/host/config") return answer({ ...config, account: signedIn });
      if (path === "/api/host/login") {
        signedIn = account;
        return answer(account);
      }
      if (path === "/api/host/devices/preview") {
        return answer({ client: "pluto", expires_in: 900 });
      }
      throw new Error(`unexpected request ${path}`);
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByLabelText("Email")).toBeTruthy());
    // The invitation stays in the fragment and only feeds this exit: the
    // reader without an Account registers on the invitation's own page, which
    // carries the pending device code so the join can return to this approval.
    expect(
      view
        .getByRole("link", { name: "No account? Create one with the invitation link" })
        .getAttribute("href"),
    ).toBe("/space-invite?device=ABCD-EFGH#space-secret");

    flush(() =>
      fireEvent.input(view.getByLabelText("Email"), { target: { value: "ada@example.test" } }),
    );
    flush(() =>
      fireEvent.input(view.getByLabelText("Password"), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(view.container.querySelector("form")!));

    // Signing in must return to the device page and leave the invitation to the
    // approval: accepting it here would consume it and strand the desktop.
    await waitFor(() =>
      expect(view.container.querySelector(".terminal-approval__code")?.textContent).toBe(
        "ABCD-EFGH",
      ),
    );
    expect(location.pathname).toBe("/device");
    expect(location.search).toBe("?code=ABCD-EFGH");
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/space-invitations/accept"),
    ).toBe(false);
    // The invitation stays in the fragment, so no request this page made could
    // have carried it to the server.
    expect(fetchSpy.mock.calls.every(([url]) => !String(url).includes("space-secret"))).toBe(true);
  });

  it("renders the approval inside the Host frame without a second main or Brand", async () => {
    history.replaceState({}, "", "/device?code=ABCD2345");
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const path = String(input);
      if (path === "/api/host/config") return answer(config);
      if (path === "/api/host/devices/preview") {
        return answer({ client: "pluto", expires_in: 900 });
      }
      throw new Error(`unexpected request ${path}`);
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.baseElement.querySelector(".terminal-approval__code")?.textContent).toBe(
        "ABCD-2345",
      ),
    );
    expect(view.baseElement.querySelector(".terminal-approval__body")).toBeTruthy();
    expect(view.baseElement.querySelector("main.terminal-approval")).toBeNull();
    expect(view.baseElement.querySelector(".host__main > .terminal-approval")).toBeTruthy();
    expect(view.baseElement.querySelector(".terminal-approval .brand")).toBeNull();
    expect(view.baseElement.querySelector(".host__bar")).toBeTruthy();
    expect(view.baseElement.querySelectorAll("header")).toHaveLength(1);
    expect(view.baseElement.querySelectorAll("main")).toHaveLength(1);
  });

  it("renders a single entry header on signed-out AuthShell routes", async () => {
    history.replaceState({}, "", "/");
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const path = String(input);
      if (path === "/api/host/config") {
        return answer({ ...config, account: null });
      }
      throw new Error(`unexpected request ${path}`);
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.baseElement.querySelector(".auth__head")).toBeTruthy());
    expect(view.baseElement.querySelector(".host__bar")).toBeNull();
    expect(view.baseElement.querySelectorAll("header")).toHaveLength(1);
    // A signed-out entry page has no sidebar shell, so its main keeps the
    // Host column's centring and page padding instead of the console reset.
    const main = view.baseElement.querySelector("main.console__main");
    expect(main).toBeTruthy();
    expect(main?.classList.contains("console__main--chrome")).toBe(false);
    expect(view.baseElement.querySelector(".console__body--sections")).toBeNull();
    expect(view.baseElement.querySelector(".console__nav")).toBeNull();
  });

  it("reads Authenticator state from Host me on the root Account page", async () => {
    history.replaceState({}, "", "/account");
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const path = String(input);
      if (path === "/api/host/config") return answer(config);
      if (path === "/api/host/me") {
        return answer({ ...account, is_operator: true, has_authenticator: true });
      }
      if (path === "/api/host/sessions") return answer([]);
      if (path === "/api/host/passkeys") return answer([]);
      throw new Error(`unexpected request ${path}`);
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("button", { name: "Remove" })).toBeTruthy());
    expect(view.baseElement.textContent).toContain("Ada · ada@example.test");
    expect(view.baseElement.textContent).toContain("Operator");
    expect(view.baseElement.textContent).not.toContain("Ada · Owner");
    // The signed-in Account section runs inside the console's sidebar shell,
    // which is the only layout allowed to clear the Host column's padding.
    const main = view.baseElement.querySelector("main.console__main");
    expect(main?.classList.contains("console__main--chrome")).toBe(true);
    expect(view.baseElement.querySelector(".console__body--sections")).toBeTruthy();
    expect(view.baseElement.querySelector(".console__nav")).toBeTruthy();
    // HostAccountPage keeps the real subdomain config and opts into inline
    // management via surface="host-root", without rendering Subdomain links.
    expect(view.queryByRole("link", { name: "Manage Account" })).toBeNull();
    expect(view.queryByRole("link", { name: "Open Your Spaces" })).toBeNull();
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/me",
      expect.objectContaining({ credentials: "include" }),
    );
  });
});

describe("ConsoleApp external sign-in return targets", () => {
  const providerUrl = "https://accounts.google.test/o/oauth2/auth?state=abc";
  const signedOutConfig: DeploymentConfig = {
    ...config,
    account: null,
    external_providers: [{ id: "google", kind: "google", display_name: "Google" }],
  };

  it("keeps the Space entry as the return target of a provider sign-in", async () => {
    history.replaceState({}, "", "/login?space=space-1");
    const assign = mockLocationAssign();
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const path = String(input);
      if (path === "/api/host/config") return answer(signedOutConfig);
      throw new Error(`unexpected request ${path}`);
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("button", { name: "Continue with Google" })).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(
        view.getByRole<HTMLButtonElement>("button", { name: "Continue with Google" }),
      ),
    );

    // The callback comes back to this entry so the Space can be entered, not
    // to Your Spaces where the Space the visitor opened would be forgotten.
    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith(
        `${window.location.origin}/api/host/oauth/google/start?return_to=%2Flogin%3Fspace%3Dspace-1`,
      ),
    );
  });

  it("keeps an Account invitation when the invitation lands on sign-in", async () => {
    history.replaceState({}, "", "/invite#account-secret");
    const assign = mockLocationAssign();
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const path = String(input);
      if (path === "/api/host/config") return answer(signedOutConfig);
      if (path === "/api/host/invitations/lookup") return answer({ quota: 2 });
      if (path === "/api/host/oauth/google/start") return answer({ url: providerUrl });
      throw new Error(`unexpected request ${path}`);
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("button", { name: "Already have an account? Sign in" })).toBeTruthy(),
    );
    expect(view.getByText("Includes a quota to create up to 2 Spaces.")).toBeTruthy();
    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Already have an account? Sign in" })),
    );
    await waitFor(() =>
      expect(
        view.getByRole<HTMLButtonElement>("button", { name: "Continue with Google" }),
      ).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(
        view.getByRole<HTMLButtonElement>("button", { name: "Continue with Google" }),
      ),
    );

    await waitFor(() => expect(assign).toHaveBeenCalledWith(providerUrl));
    const start = fetchSpy.mock.calls.find(
      ([path]) => String(path) === "/api/host/oauth/google/start",
    );
    expect(start?.[1]?.method).toBe("POST");
    expect(start?.[1]?.body).toBe(JSON.stringify({ invite: "account-secret" }));
  });

  it("rejects an expired Account invitation before a signed-out visitor fills the form", async () => {
    history.replaceState({}, "", "/invite#expired-secret");
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const path = String(input);
      if (path === "/api/host/config") return answer(signedOutConfig);
      if (path === "/api/host/invitations/lookup") {
        return answer(
          { code: "not_found", message: "the invitation is not valid or has expired" },
          404,
        );
      }
      throw new Error(`unexpected request ${path}`);
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("alert").textContent).toContain("no longer valid"));
    expect(view.queryByLabelText("Email")).toBeNull();
    expect(view.queryByRole("button", { name: "Create account" })).toBeNull();
  });
});

describe("the Console bar's Get the app entry", () => {
  const offered: DeploymentConfig = {
    ...config,
    client_downloads: {
      source: "hosted",
      version: "2026.12.1",
      releases_url: "https://example.test/downloads/releases",
      macos_arm64: "https://example.test/downloads/Neha-2026.12.1-mac-arm64.dmg",
      windows_x64: "https://example.test/downloads/Neha-Setup-2026.12.1.exe",
    },
  };

  function mockConfig(answered: DeploymentConfig) {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const path = String(input);
      if (path === "/api/host/config") return answer(answered);
      if (path === "/api/host/spaces") return answer({ spaces: [] });
      throw new Error(`unexpected request ${path}`);
    });
  }

  it("offers the installers the Deployment serves and opens the shared dialog", async () => {
    mockConfig(offered);
    const view = render(() => <ConsoleApp />);

    const entry = await view.findByRole("button", { name: "Get the app" });
    expect(screen.queryByRole("dialog")).toBeNull();
    flush(() => fireEvent.click(entry));

    // The dialog is portaled to the body, outside the render container.
    const dialog = await screen.findByRole("dialog");
    expect(dialog.textContent).toContain("All downloads and versions");
    expect(
      dialog.querySelector<HTMLAnchorElement>(
        'a[href="https://example.test/downloads/Neha-2026.12.1-mac-arm64.dmg"]',
      ),
    ).toBeTruthy();
    // An installer is a plain link: no second, empty tab is left behind.
    expect(
      dialog.querySelector<HTMLAnchorElement>("a[href$='.dmg']")?.getAttribute("target"),
    ).toBeNull();
    // The releases page is HTML, so it opens beside the Console.
    expect(
      dialog
        .querySelector<HTMLAnchorElement>('a[href="https://example.test/downloads/releases"]')
        ?.getAttribute("target"),
    ).toBe("_blank");

    flush(() => fireEvent.click(screen.getByRole("button", { name: "Close" })));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("stays hidden when downloads are off and the page cannot be installed as an app", async () => {
    // jsdom is a plain-HTTP Linux desktop browser: no Home Screen to add and
    // no installable page, so an Operator's off switch leaves nothing to offer.
    mockConfig({ ...offered, client_downloads: undefined, client_downloads_disabled: true });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByText("Ada")).toBeTruthy());
    expect(view.queryByRole("button", { name: "Get the app" })).toBeNull();
    expect(view.queryByRole("button", { name: "Add to Home Screen" })).toBeNull();
  });
});
