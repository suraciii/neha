import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DeploymentConfig } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import SpaceInviteView from "./SpaceInviteView";

const config: DeploymentConfig = {
  initialized: true,
  ux_mode: "single",
  address_mode: "single_origin",
  require_email: false,
  email_delivery: false,
  email_otp_enabled: false,
  registration_mode: "invite_only",
  default_space_quota: 0,
  initial_credit_enabled: false,
  passkey_enabled: false,
  default_space_id: "s1",
  root_origin: "http://neha.test",
  domain: "neha.test",
  password_login: true,
  external_providers: [],
  account: null,
};

const lookup = {
  space_name: "Shared Work",
  space_address: "default",
  inviter: "Ada",
  role: "member",
};

function answer(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

let assign: ReturnType<typeof vi.fn>;

beforeEach(() => {
  setLocale("en-US");
  assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  history.replaceState(null, "", "/");
});

describe("Space invitation", () => {
  it("names the Board an invitation lands the new Member on", async () => {
    const boardId = "0190a5b0-0000-7000-8000-000000000001";
    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
      answer({
        ...lookup,
        landing_kind: "board",
        landing_id: boardId,
        landing_title: "Launch Board",
      }),
    );
    const view = render(() => <SpaceInviteView config={config} token="space-secret" />);

    await waitFor(() => expect(view.getByText("Board “Launch Board”")).toBeTruthy());
    expect(view.getByText("Collaboration target")).toBeTruthy();
  });

  it("names the Group an invitation lands the new Member in", async () => {
    const groupId = "0190a5b0-0000-7000-8000-000000000002";
    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
      answer({
        ...lookup,
        landing_kind: "group",
        landing_id: groupId,
        landing_title: "Design",
      }),
    );
    const view = render(() => <SpaceInviteView config={config} token="space-secret" />);

    await waitFor(() => expect(view.getByText("Group “Design”")).toBeTruthy());
  });

  it("keeps the landing row off an invitation with no landing target", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(answer(lookup));
    const view = render(() => <SpaceInviteView config={config} token="space-secret" />);

    await waitFor(() => expect(view.getByLabelText("Username")).toBeTruthy());
    expect(view.queryByText("Collaboration target")).toBeNull();
  });

  it("registers a Local User with token, username, and password only", async () => {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer(lookup))
      .mockResolvedValueOnce(answer({ account: { id: "a1" }, url: "http://localhost:3000/" }));
    const view = render(() => <SpaceInviteView config={config} token="space-secret" />);

    await waitFor(() => expect(view.getByLabelText("Username")).toBeTruthy());
    expect(view.queryByLabelText("Email")).toBeNull();
    expect(view.queryByText("Invitation")).toBeNull();
    flush(() => fireEvent.input(view.getByLabelText("Username"), { target: { value: "grace" } }));
    flush(() =>
      fireEvent.input(view.getByLabelText("Password"), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(view.container.querySelector("form")!));

    await waitFor(() => expect(assign).toHaveBeenCalledWith("http://localhost:3000/"));
    expect(fetchSpy).toHaveBeenNthCalledWith(
      1,
      "/api/host/space-invitations/lookup",
      expect.objectContaining({
        method: "POST",
        credentials: "include",
        body: JSON.stringify({ token: "space-secret" }),
      }),
    );
    expect(fetchSpy).toHaveBeenNthCalledWith(
      2,
      "/api/host/space-invitations/register",
      expect.objectContaining({
        method: "POST",
        credentials: "include",
        body: JSON.stringify({
          token: "space-secret",
          username: "grace",
          password: "correct horse battery",
        }),
      }),
    );
  });

  it("retries acceptance after a provisioning-pending registration", async () => {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer(lookup))
      .mockResolvedValueOnce(answer({ code: "member_provision_pending", message: "pending" }, 503))
      .mockResolvedValueOnce(answer({ code: "member_provision_pending", message: "pending" }, 503))
      .mockResolvedValueOnce(answer({ url: "http://localhost:3000/" }));
    const view = render(() => <SpaceInviteView config={config} token="space-secret" />);

    await waitFor(() => expect(view.getByLabelText("Username")).toBeTruthy());
    flush(() => fireEvent.input(view.getByLabelText("Username"), { target: { value: "grace" } }));
    flush(() =>
      fireEvent.input(view.getByLabelText("Password"), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(view.container.querySelector("form")!));

    await waitFor(() => expect(view.getByText("Try again")).toBeTruthy());
    flush(() => fireEvent.click(view.getByText("Try again")));
    // A second pending answer keeps the retry action and the committed
    // Account instead of falling back to the registration form.
    await waitFor(() => expect(view.getByText("Try again")).toBeTruthy());
    flush(() => fireEvent.click(view.getByText("Try again")));
    await waitFor(() => {
      const button = view.getByText("Try again").closest("button");
      if (!button || button.disabled) throw new Error("the retry is not ready");
    });
    flush(() => fireEvent.click(view.getByText("Try again")));
    await waitFor(() => expect(assign).toHaveBeenCalledWith("http://localhost:3000/"));
    expect(fetchSpy).toHaveBeenLastCalledWith(
      expect.stringContaining("/api/host/space-invitations/accept"),
      expect.objectContaining({ method: "POST" }),
    );
  });

  it("shows the Hosted Space without a label before routing to register or sign-in", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(answer(lookup));
    const view = render(() => (
      <SpaceInviteView config={{ ...config, require_email: true }} token="space-secret" />
    ));

    await waitFor(() => expect(view.getByText("Shared Work")).toBeTruthy());
    expect(view.queryByText("Invitation")).toBeNull();
    expect(view.getByRole("link", { name: "Create Account" }).getAttribute("href")).toBe(
      "/register?invitation=default#space-secret",
    );
    expect(view.getByRole("link", { name: "I already have an Account" }).getAttribute("href")).toBe(
      "/login?join=1#space-secret",
    );
    expect(view.queryByLabelText("Email")).toBeNull();
  });

  it("shows one actionable message for the real not_found lookup response", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
      answer({ code: "not_found", message: "the invitation is not valid or has expired" }, 404),
    );
    const view = render(() => <SpaceInviteView config={config} token="space-secret" />);

    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toContain(
        "This invitation is not valid. Ask for a new link.",
      ),
    );
  });

  it("resumes a name-taken registration with an alternate Space display name", async () => {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer(lookup))
      .mockResolvedValueOnce(
        answer(
          {
            code: "name_taken",
            message: "that name is already used in this Space",
            account: {
              id: "a1",
              email: "grace@example.test",
              username: null,
              email_verified: true,
              display_name: "Grace",
              is_operator: false,
              space_quota: 1,
            },
          },
          409,
        ),
      )
      .mockResolvedValueOnce(answer({ url: "http://localhost:3000/__auth?code=handoff" }));
    const view = render(() => (
      <SpaceInviteView config={{ ...config, require_email: true }} token="space-secret" register />
    ));

    await waitFor(() => expect(view.getByLabelText("Email")).toBeTruthy());
    flush(() =>
      fireEvent.input(view.getByLabelText("Email"), { target: { value: "grace@example.test" } }),
    );
    flush(() =>
      fireEvent.input(view.getByLabelText("Display name"), { target: { value: "Grace" } }),
    );
    flush(() =>
      fireEvent.input(view.getByLabelText("Password"), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(view.container.querySelector("form")!));

    await waitFor(() => expect(view.getByLabelText("Name in this Space")).toBeTruthy());
    flush(() =>
      fireEvent.input(view.getByLabelText("Name in this Space"), { target: { value: "Grace H" } }),
    );
    flush(() => fireEvent.submit(view.container.querySelector("form")!));

    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith("http://localhost:3000/__auth?code=handoff"),
    );
    expect(fetchSpy).toHaveBeenNthCalledWith(
      3,
      "/api/host/space-invitations/accept",
      expect.objectContaining({
        body: JSON.stringify({ token: "space-secret", display_name: "Grace H" }),
      }),
    );
  });

  it("recovers a signed-in Account name collision without another login", async () => {
    const signedIn = {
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
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer(lookup))
      .mockResolvedValueOnce(answer({ code: "name_taken", message: "name taken" }, 409))
      .mockResolvedValueOnce(answer({ url: "http://localhost:3000/__auth?code=handoff" }));
    const view = render(() => (
      <SpaceInviteView config={{ ...config, account: signedIn }} token="space-secret" />
    ));

    await waitFor(() =>
      expect(view.getByRole<HTMLButtonElement>("button", { name: "Join in browser" })).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(view.getByRole<HTMLButtonElement>("button", { name: "Join in browser" })),
    );
    await waitFor(() => expect(view.getByLabelText("Name in this Space")).toBeTruthy());
    flush(() =>
      fireEvent.input(view.getByLabelText("Name in this Space"), { target: { value: "Ada H" } }),
    );
    flush(() => fireEvent.submit(view.container.querySelector("form")!));

    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith("http://localhost:3000/__auth?code=handoff"),
    );
    expect(fetchSpy).toHaveBeenNthCalledWith(
      3,
      "/api/host/space-invitations/accept",
      expect.objectContaining({
        body: JSON.stringify({ token: "space-secret", display_name: "Ada H" }),
      }),
    );
    expect(fetchSpy.mock.calls.some(([path]) => String(path) === "/api/host/login")).toBe(false);
  });

  it("cools the verification send for a minute and restarts it on a new email", async () => {
    vi.spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer(lookup))
      .mockResolvedValueOnce(answer({ verification_required: true }));
    const view = render(() => (
      <SpaceInviteView
        config={{ ...config, require_email: true, email_delivery: true }}
        token="space-secret"
        register
      />
    ));

    await waitFor(() => expect(view.getByLabelText("Email")).toBeTruthy());
    const email = view.getByLabelText("Email");
    const send = view.getByRole<HTMLButtonElement>("button", { name: "Send verification code" });
    expect(email.closest(".auth__email-row")?.contains(send)).toBe(true);
    expect(send.className).toContain("btn--soft");
    expect(
      view.getByText("Request a verification code for this email before creating your account."),
    ).toBeTruthy();
    expect(view.getByRole<HTMLButtonElement>("button", { name: "Create Account" }).disabled).toBe(
      true,
    );
    flush(() =>
      fireEvent.input(view.getByLabelText("Email"), { target: { value: "grace@example.test" } }),
    );

    vi.useFakeTimers();
    try {
      flush(() =>
        fireEvent.click(
          view.getByRole<HTMLButtonElement>("button", { name: "Send verification code" }),
        ),
      );
      await vi.advanceTimersByTimeAsync(0);
      flush();

      const resend = view.getByRole<HTMLButtonElement>("button", {
        name: "Resend verification code (60s)",
      });
      expect(resend.disabled).toBe(true);
      expect(resend.className).toContain("btn--quiet");
      expect(view.getByRole<HTMLButtonElement>("button", { name: "Create Account" }).disabled).toBe(
        false,
      );

      vi.advanceTimersByTime(1_000);
      flush();
      expect(
        view.getByRole<HTMLButtonElement>("button", { name: "Resend verification code (59s)" })
          .disabled,
      ).toBe(true);

      vi.advanceTimersByTime(9_000);
      flush();
      flush(() =>
        fireEvent.input(view.getByLabelText("Email"), { target: { value: "ada@example.test" } }),
      );
      expect(
        view.getByRole<HTMLButtonElement>("button", { name: "Send verification code" }).disabled,
      ).toBe(false);
      expect(view.getByRole<HTMLButtonElement>("button", { name: "Create Account" }).disabled).toBe(
        true,
      );
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("Space invitation external sign-in", () => {
  const withProviders: DeploymentConfig = {
    ...config,
    external_providers: [{ id: "google", kind: "google", display_name: "Google" }],
  };
  const providerUrl = "https://accounts.google.test/o/oauth2/auth?state=abc";

  it("carries the Space invitation in the provider start body, never its URL", async () => {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer(lookup))
      .mockResolvedValueOnce(answer({ url: providerUrl }));
    const view = render(() => <SpaceInviteView config={withProviders} token="space-secret" />);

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
    // The invitation is a secret: it travels in the request body, so reverse
    // proxies and browser history never record it.
    expect(fetchSpy).toHaveBeenNthCalledWith(
      2,
      "/api/host/oauth/google/start",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ space_invite: "space-secret" }),
      }),
    );
  });

  it("keeps the Space invitation on a refused return so the sign-in can be retried", async () => {
    history.replaceState(null, "", "/space-invite?oauth_error=cancelled#space-secret");
    vi.spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer(lookup))
      .mockResolvedValueOnce(answer({ url: providerUrl }));
    const view = render(() => <SpaceInviteView config={withProviders} token="space-secret" />);

    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toContain(
        "Sign-in was cancelled before it finished",
      ),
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
  });

  it("offers the same providers on the registration page", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(answer(lookup));
    const view = render(() => (
      <SpaceInviteView config={withProviders} token="space-secret" register />
    ));

    await waitFor(() =>
      expect(
        view.getByRole<HTMLButtonElement>("button", { name: "Continue with Google" }),
      ).toBeTruthy(),
    );
  });

  it("withholds password registration when password sign-in is off", async () => {
    const externalOnly: DeploymentConfig = {
      ...withProviders,
      require_email: true,
      password_login: false,
    };
    vi.spyOn(globalThis, "fetch").mockImplementation(async () => answer(lookup));
    const view = render(() => <SpaceInviteView config={externalOnly} token="space-secret" />);

    await waitFor(() =>
      expect(view.getByRole("button", { name: "Continue with Google" })).toBeTruthy(),
    );
    expect(
      view.getByText(
        "This Deployment signs people in with an identity provider. Choose one to join this Space.",
      ),
    ).toBeTruthy();
    expect(view.queryByRole("link", { name: "Create Account" })).toBeNull();
    expect(view.getByRole("link", { name: "I already have an Account" })).toBeTruthy();
    cleanup();

    const registering = render(() => (
      <SpaceInviteView config={externalOnly} token="space-secret" register />
    ));
    await waitFor(() =>
      expect(registering.getByRole("button", { name: "Continue with Google" })).toBeTruthy(),
    );
    expect(registering.queryByLabelText("Password")).toBeNull();
    expect(registering.queryByLabelText("Display name")).toBeNull();
    expect(registering.queryByRole("button", { name: "Create Account" })).toBeNull();
  });

  it("explains a failure when the callback returns without the invitation token", async () => {
    history.replaceState(null, "", "/space-invite?oauth_error=taken");
    const view = render(() => <SpaceInviteView config={withProviders} token="" />);

    await waitFor(() =>
      expect(
        view.getByText(/This external account is already linked to another Account/),
      ).toBeTruthy(),
    );
    expect(window.location.search).toBe("");
  });

  it("keeps the pending approval code on the register and sign-in routes", async () => {
    history.replaceState(null, "", "/space-invite?device=ABCD-EFGH#space-secret");
    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(answer(lookup));
    const view = render(() => (
      <SpaceInviteView config={{ ...config, require_email: true }} token="space-secret" />
    ));

    await waitFor(() => expect(view.getByText("Shared Work")).toBeTruthy());
    expect(view.getByRole("link", { name: "Create Account" }).getAttribute("href")).toBe(
      "/register?invitation=default&device=ABCD-EFGH#space-secret",
    );
    expect(view.getByRole("link", { name: "I already have an Account" }).getAttribute("href")).toBe(
      "/login?join=1&device=ABCD-EFGH#space-secret",
    );
  });

  it("returns to the pending approval after registering", async () => {
    history.replaceState(null, "", "/space-invite?device=ABCD-EFGH#space-secret");
    vi.spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer(lookup))
      .mockResolvedValueOnce(answer({ account: { id: "a1" }, url: "http://localhost:3000/" }));
    const view = render(() => <SpaceInviteView config={config} token="space-secret" />);

    await waitFor(() => expect(view.getByLabelText("Username")).toBeTruthy());
    flush(() => fireEvent.input(view.getByLabelText("Username"), { target: { value: "grace" } }));
    flush(() =>
      fireEvent.input(view.getByLabelText("Password"), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(view.container.querySelector("form")!));

    await waitFor(() => expect(assign).toHaveBeenCalledWith("/device?code=ABCD-EFGH"));
    expect(assign).not.toHaveBeenCalledWith("http://localhost:3000/");
  });

  it("returns to the pending approval after a signed-in Account accepts", async () => {
    const signedIn = {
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
    history.replaceState(null, "", "/space-invite?device=ABCD-EFGH#space-secret");
    vi.spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer(lookup))
      .mockResolvedValueOnce(answer({ url: "http://localhost:3000/__auth?code=handoff" }));
    const view = render(() => (
      <SpaceInviteView config={{ ...config, account: signedIn }} token="space-secret" />
    ));

    await waitFor(() =>
      expect(view.getByRole<HTMLButtonElement>("button", { name: "Join in browser" })).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(view.getByRole<HTMLButtonElement>("button", { name: "Join in browser" })),
    );

    await waitFor(() => expect(assign).toHaveBeenCalledWith("/device?code=ABCD-EFGH"));
    expect(assign).not.toHaveBeenCalledWith("http://localhost:3000/__auth?code=handoff");
  });

  it("offers the desktop app first and hands the invitation over", async () => {
    window.localStorage.clear();
    const signedIn = {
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
    history.replaceState(null, "", "/space-invite#space-secret");
    vi.spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer(lookup))
      .mockResolvedValueOnce(answer({ code: "handoff-code-1234", expires_in: 600 }));
    const originalUa = navigator.userAgent;
    Object.defineProperty(navigator, "userAgent", {
      configurable: true,
      value: "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0) AppleWebKit/605.1.15 Safari/605.1.15",
    });
    try {
      const view = render(() => (
        <SpaceInviteView config={{ ...config, account: signedIn }} token="space-secret" />
      ));

      const desktop = await view.findByRole("button", { name: "Open in Neha Desktop" });
      expect(desktop.className).toContain("btn--primary");
      flush(() => fireEvent.click(desktop));

      await waitFor(() =>
        expect(assign).toHaveBeenCalledWith(
          "neha://join?code=handoff-code-1234&origin=http%3A%2F%2Flocalhost%3A3000",
        ),
      );
      expect(window.localStorage.getItem("neha.invitation.preferred")).toBe("desktop");
      expect(window.location.hash).toBe("#space-secret");
      const notice = view.getByText(/Handed off to Neha Desktop/);
      const browserButton = view.getByRole("button", { name: "Join in browser" });
      expect(
        notice.compareDocumentPosition(browserButton) & Node.DOCUMENT_POSITION_FOLLOWING,
      ).not.toBe(0);
      expect(assign).not.toHaveBeenCalledWith("http://localhost:3000/__auth?code=handoff");
    } finally {
      Object.defineProperty(navigator, "userAgent", { configurable: true, value: originalUa });
    }
  });

  it("offers the Get the app dialog beside the desktop hint, and nothing once downloads are off", async () => {
    window.localStorage.clear();
    const signedIn = {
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
    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(answer(lookup));
    const view = render(() => (
      <SpaceInviteView
        config={{
          ...config,
          account: signedIn,
          client_downloads: {
            source: "hosted",
            releases_url: "https://neha.test/downloads/releases",
            macos_arm64: "https://neha.test/downloads/Neha-2026.12.1-mac-arm64.dmg",
          },
        }}
        token="space-secret"
      />
    ));

    await view.findByRole("button", { name: "Open in Neha Desktop" });
    // The link closes the sentence that names the desktop app, not the handoff.
    const hint = view.getByText(/Needs the Neha desktop app/);
    const link = within(hint).getByRole("button", {
      name: "Not installed yet? Download the desktop app",
    });
    expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull();
    flush(() => fireEvent.click(link));
    await waitFor(() => expect(view.baseElement.querySelector('[role="dialog"]')).toBeTruthy());
    expect(
      view.baseElement.querySelector(
        '[role="dialog"] a[href="https://neha.test/downloads/Neha-2026.12.1-mac-arm64.dmg"]',
      ),
    ).toBeTruthy();
    expect(assign).not.toHaveBeenCalled();
    cleanup();

    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(answer(lookup));
    const off = render(() => (
      <SpaceInviteView
        config={{ ...config, account: signedIn, client_downloads_disabled: true }}
        token="space-secret"
      />
    ));
    await off.findByRole("button", { name: "Open in Neha Desktop" });
    expect(off.getByText(/Needs the Neha desktop app/)).toBeTruthy();
    expect(
      off.queryByRole("button", { name: "Not installed yet? Download the desktop app" }),
    ).toBeNull();
  });

  it("remembers continuing in the browser and offers it first next time", async () => {
    window.localStorage.clear();
    const signedIn = {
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
    vi.spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer(lookup))
      .mockResolvedValueOnce(answer({ url: "http://localhost:3000/__auth?code=handoff" }));
    const view = render(() => (
      <SpaceInviteView config={{ ...config, account: signedIn }} token="space-secret" />
    ));

    const browser = await view.findByRole("button", { name: "Join in browser" });
    flush(() => fireEvent.click(browser));
    await waitFor(() => expect(assign).toHaveBeenCalled());
    expect(window.localStorage.getItem("neha.invitation.preferred")).toBe("browser");
    cleanup();

    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(answer(lookup));
    const again = render(() => (
      <SpaceInviteView config={{ ...config, account: signedIn }} token="space-secret" />
    ));
    const primary = await again.findByRole("button", { name: "Join in browser" });
    expect(primary.className).toContain("btn--primary");
    // The desktop action is still drawn quietly, so the way to get the desktop
    // app stays beside it even after a browser-first choice.
    expect(again.getByRole("button", { name: "Open in Neha Desktop" })).toBeTruthy();
    expect(again.getByText(/Needs the Neha desktop app/)).toBeTruthy();
  });

  it("leaves a desktop-started approval to the browser", async () => {
    const signedIn = {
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
    history.replaceState(null, "", "/space-invite?device=ABCD-EFGH#space-secret");
    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(answer(lookup));
    const view = render(() => (
      <SpaceInviteView config={{ ...config, account: signedIn }} token="space-secret" />
    ));

    await waitFor(() => expect(view.getByRole("button", { name: "Join in browser" })).toBeTruthy());
    expect(view.queryByRole("button", { name: "Open in Neha Desktop" })).toBeNull();
  });

  it("hands a dual-origin page's invitation to the external origin", async () => {
    const signedIn = {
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
    vi.spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer(lookup))
      .mockResolvedValueOnce(answer({ code: "handoff-code-1234", expires_in: 600 }));
    const view = render(() => (
      <SpaceInviteView
        config={{ ...config, account: signedIn, external_origin: "https://acme.example" }}
        token="space-secret"
      />
    ));

    const desktop = await view.findByRole("button", { name: "Open in Neha Desktop" });
    flush(() => fireEvent.click(desktop));
    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith(
        "neha://join?code=handoff-code-1234&origin=https%3A%2F%2Facme.example",
      ),
    );
  });

  it("offers the browser first on a phone, even without a stored preference", async () => {
    window.localStorage.clear();
    const agent = vi
      .spyOn(navigator, "userAgent", "get")
      .mockReturnValue(
        "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1",
      );
    try {
      const signedIn = {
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
      vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(answer(lookup));
      const view = render(() => (
        <SpaceInviteView config={{ ...config, account: signedIn }} token="space-secret" />
      ));

      const browser = await view.findByRole("button", { name: "Join in browser" });
      expect(browser.className).toContain("btn--primary");
      const desktop = view.getByRole("button", { name: "Open in Neha Desktop" });
      expect(desktop.className).toContain("btn--quiet");
      expect(desktop.className).not.toContain("btn--primary");
    } finally {
      agent.mockRestore();
    }
  });

  it("treats a coarse, hoverless pointer as a phone browser", async () => {
    window.localStorage.clear();
    const previous = Object.getOwnPropertyDescriptor(window, "matchMedia");
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: (query: string) =>
        ({
          matches: query === "(pointer: coarse) and (hover: none)",
          media: query,
        }) as MediaQueryList,
    });
    try {
      const signedIn = {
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
      vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(answer(lookup));
      const view = render(() => (
        <SpaceInviteView config={{ ...config, account: signedIn }} token="space-secret" />
      ));

      const browser = await view.findByRole("button", { name: "Join in browser" });
      expect(browser.className).toContain("btn--primary");
      expect(view.getByRole("button", { name: "Open in Neha Desktop" }).className).toContain(
        "btn--quiet",
      );
    } finally {
      if (previous) Object.defineProperty(window, "matchMedia", previous);
      else Reflect.deleteProperty(window, "matchMedia");
    }
  });

  it("defaults to Join in browser on Linux and lets a signed-in user switch accounts without losing the token", async () => {
    window.localStorage.clear();
    history.replaceState(null, "", "/space-invite#space-secret");
    const signedIn = {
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
    const onSignedOut = vi.fn();
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer(lookup))
      .mockResolvedValueOnce(answer({ signed_out: true }));

    const view = render(() => (
      <SpaceInviteView
        config={{ ...config, account: signedIn }}
        token="space-secret"
        onSignedOut={onSignedOut}
      />
    ));

    const browser = await view.findByRole("button", { name: "Join in browser" });
    expect(browser.className).toContain("btn--primary");

    flush(() => fireEvent.click(view.getByRole("button", { name: "Use another account" })));
    await waitFor(() => expect(onSignedOut).toHaveBeenCalledOnce());
    expect(fetchSpy).toHaveBeenLastCalledWith(
      "/api/host/logout",
      expect.objectContaining({ method: "POST" }),
    );
    expect(window.location.hash).toBe("#space-secret");
  });

  it("links Brand and failure recovery to /console on subdomain deployments and / on single-origin", async () => {
    vi.spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer({ code: "gone", message: "the invitation has expired" }, 410))
      .mockResolvedValueOnce(answer({ code: "gone", message: "the invitation has expired" }, 410));

    const subdomainView = render(() => (
      <SpaceInviteView
        config={{ ...config, ux_mode: "multi", address_mode: "subdomain" }}
        token="expired-secret"
      />
    ));
    await waitFor(() =>
      expect(subdomainView.getByRole("link", { name: "Back to Neha" }).getAttribute("href")).toBe(
        "/console",
      ),
    );
    expect(within(subdomainView.getByRole("banner")).getByRole("link").getAttribute("href")).toBe(
      "/console",
    );
    cleanup();

    const singleOriginView = render(() => (
      <SpaceInviteView config={config} token="expired-secret" />
    ));
    await waitFor(() =>
      expect(
        singleOriginView.getByRole("link", { name: "Back to Neha" }).getAttribute("href"),
      ).toBe("/"),
    );
    expect(
      within(singleOriginView.getByRole("banner")).getByRole("link").getAttribute("href"),
    ).toBe("/");
  });

  it("treats a 401 from logout during switchAccount as already signed out", async () => {
    const signedIn = {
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
    const onSignedOut = vi.fn();
    vi.spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer(lookup))
      .mockResolvedValueOnce(answer({ error: "unauthorized" }, 401));
    const view = render(() => (
      <SpaceInviteView
        config={{ ...config, account: signedIn }}
        token="space-secret"
        onSignedOut={onSignedOut}
      />
    ));

    const switchBtn = await view.findByRole("button", { name: "Use another account" });
    flush(() => fireEvent.click(switchBtn));

    await waitFor(() => expect(onSignedOut).toHaveBeenCalledTimes(1));
  });
});
