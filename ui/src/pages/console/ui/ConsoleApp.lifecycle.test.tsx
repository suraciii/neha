import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { HostAccount } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import ConsoleApp from "./ConsoleApp";

const operator: HostAccount = {
  id: "operator-1",
  email: "operator@example.test",
  username: null,
  email_verified: true,
  display_name: "Operator",
  is_operator: true,
  space_quota: 3,
  status: "active",
  created_at: 0,
};

const member: HostAccount = {
  id: "member-1",
  email: "member@example.test",
  username: null,
  email_verified: true,
  display_name: "Member",
  is_operator: false,
  space_quota: 1,
  status: "active",
  created_at: 0,
};

function capabilitiesFor(account: HostAccount | null, pendingCount: number) {
  return {
    default_section: "spaces",
    spaces: { visible: true, can_create: true },
    invitations: {
      received: pendingCount > 0,
      can_join_by_link: false,
      pending_count: pendingCount,
    },
    account: {
      credentials: true,
      email: true,
      external_identities: false,
      sessions: true,
      devices: true,
    },
    ...(account?.is_operator
      ? {
          administration: {
            accounts: true,
            admission: true,
            account_invitations: true,
            spaces: true,
            models: true,
            credits: true,
            hosted_compute: true,
            system: true,
          },
        }
      : {}),
  };
}

function jsonAnswer(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

function deferred(): { promise: Promise<void>; resolve: () => void } {
  let resolve!: () => void;
  const promise = new Promise<void>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

function mockLifecycle(options: {
  current: HostAccount | null;
  initialized?: boolean;
  emailDelivery?: boolean;
  pending?: (account: HostAccount) => number;
  redeemAccount?: HostAccount;
  /** Delays the nth config read, or resolves at once when it returns undefined. */
  configGate?: (read: number) => Promise<void> | undefined;
  /** Overrides the Account the nth config read answers with (null models expiry). */
  configAccount?: (read: number, current: HostAccount | null) => HostAccount | null | undefined;
}) {
  let current = options.current;
  let initialized = options.initialized ?? true;
  const pending = options.pending ?? (() => 0);
  let configReads = 0;
  const fetchSpy = vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = String(input);
    const method = init?.method ?? "GET";
    if (path === "/api/host/config" && method === "GET") {
      configReads += 1;
      const read = configReads;
      const snapshot = current;
      const override = options.configAccount?.(read, snapshot);
      const answerAccount = override === undefined ? snapshot : override;
      const body = {
        initialized,
        ux_mode: "multi",
        address_mode: "subdomain",
        deployment_mode: "cluster",
        require_email: true,
        email_delivery: options.emailDelivery ?? false,
        email_otp_enabled: false,
        registration_mode: "invite_only",
        default_space_quota: 0,
        passkey_enabled: false,
        default_space_id: null,
        root_origin: window.location.origin,
        domain: "example.test",
        password_login: true,
        external_providers: [],
        account: answerAccount,
        console: capabilitiesFor(answerAccount, answerAccount ? pending(answerAccount) : 0),
      };
      await options.configGate?.(read);
      return jsonAnswer(body);
    }
    if (path === "/api/host/login" && method === "POST") {
      const body = JSON.parse(String(init?.body)) as { identifier: string };
      current = body.identifier === operator.email ? operator : member;
      return jsonAnswer(current);
    }
    if (path === "/api/host/logout" && method === "POST") {
      current = null;
      return new Response(null, { status: 204 });
    }
    if (path === "/api/host/setup" && method === "POST") {
      initialized = true;
      current = operator;
      return jsonAnswer(operator);
    }
    if (path === "/api/host/spaces" && method === "GET") {
      return jsonAnswer({ spaces: [] });
    }
    if (path === "/api/host/me" && method === "GET") {
      if (!current) throw new Error("the Account page requires an Account");
      return jsonAnswer({ ...current, has_authenticator: false, has_password: false });
    }
    if (path === "/api/host/sessions" && method === "GET") {
      return jsonAnswer([]);
    }
    if (path === "/api/host/passkeys" && method === "GET") {
      return jsonAnswer([]);
    }
    if (path === "/api/host/identities" && method === "GET") {
      return jsonAnswer({ identities: [] });
    }
    if (path === "/api/host/admin/accounts" && method === "GET") {
      return jsonAnswer({ accounts: [] });
    }
    if (path === "/api/host/invitations/lookup" && method === "POST") {
      return jsonAnswer({ quota: 1 });
    }
    if (path === "/api/host/invitations/redeem" && method === "POST") {
      if (!options.redeemAccount) throw new Error("this test has no redeem answer");
      current = options.redeemAccount;
      return jsonAnswer(current);
    }
    if (path === "/api/host/email/change/request" && method === "POST") {
      if (!current) throw new Error("email change requires an Account");
      const body = JSON.parse(String(init?.body)) as { email: string };
      current = { ...current, email: body.email, email_verified: true };
      return jsonAnswer({ sent: false, account: current });
    }
    if (path === "/api/host/email/verify/request" && method === "POST") {
      return jsonAnswer({ sent: true });
    }
    if (path === "/api/host/email/verify" && method === "POST") {
      if (!current) throw new Error("email verification requires an Account");
      current = { ...current, email_verified: true };
      return jsonAnswer(current);
    }
    if (path === "/api/host/invitations" && method === "GET") {
      return jsonAnswer({ invitations: [] });
    }
    throw new Error(`unexpected request ${method} ${path}`);
  });
  return { fetchSpy };
}

async function signIn(view: ReturnType<typeof render>, email: string): Promise<void> {
  await waitFor(() => expect(view.getByLabelText("Email")).toBeTruthy());
  flush(() => fireEvent.input(view.getByLabelText("Email"), { target: { value: email } }));
  flush(() =>
    fireEvent.input(view.getByLabelText("Password"), {
      target: { value: "correct horse battery" },
    }),
  );
  flush(() => fireEvent.submit(view.baseElement.querySelector("form") as HTMLFormElement));
}

async function verifyEmailOnAccountPage(view: ReturnType<typeof render>): Promise<void> {
  await waitFor(() => expect(view.getByRole("button", { name: "Send code" })).toBeTruthy());
  flush(() => fireEvent.click(view.getByRole("button", { name: "Send code" })));
  const codeInput = await waitFor(() => view.getByLabelText("Verification code"));
  flush(() => fireEvent.input(codeInput, { target: { value: "123456" } }));
  flush(() => fireEvent.click(view.getByRole("button", { name: "Verify" })));
}

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  window.history.replaceState(null, "", "/");
});

describe("ConsoleApp account lifecycle", () => {
  it("shows Administration to an Operator who signs in without reloading", async () => {
    window.history.replaceState(null, "", "/console/spaces");
    const { fetchSpy } = mockLifecycle({ current: null });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByLabelText("Email")).toBeTruthy());
    expect(view.baseElement.querySelector('nav a[href^="/console/admin"]')).toBeNull();

    await signIn(view, operator.email ?? "");
    await waitFor(() => expect(view.getByRole("link", { name: "Administration" })).toBeTruthy());
    expect(window.location.pathname).toBe("/console/spaces");
    expect(fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/config")).toHaveLength(
      2,
    );
  });

  it("clears Administration and pending badges when another Account signs in after sign-out", async () => {
    window.history.replaceState(null, "", "/console/spaces");
    mockLifecycle({
      current: operator,
      pending: (account) => (account.is_operator ? 2 : 0),
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("link", { name: "Administration" })).toBeTruthy());
    expect(view.getByRole("link", { name: /^Invitations/ }).textContent).toContain("2");

    flush(() => fireEvent.click(view.getByRole("button", { name: "Sign out" })));
    await waitFor(() => expect(view.getByLabelText("Email")).toBeTruthy());
    expect(view.baseElement.querySelector('nav a[href^="/console/admin"]')).toBeNull();

    await signIn(view, member.email ?? "");
    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.baseElement.querySelector('nav a[href^="/console/admin"]')).toBeNull();
    expect(view.queryByRole("link", { name: /^Invitations/ })).toBeNull();
    expect(view.baseElement.textContent).not.toContain("Administration");
  });

  it("refreshes the pending badge after the Account verifies its email", async () => {
    window.history.replaceState(null, "", "/console/spaces");
    const { fetchSpy } = mockLifecycle({
      current: { ...member, email_verified: false },
      emailDelivery: true,
      pending: (account) => (account.email_verified ? 1 : 0),
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Verify your email" })).toBeTruthy(),
    );
    expect(view.queryByRole("link", { name: /^Invitations/ })).toBeNull();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Send code" })));
    const codeInput = await waitFor(() => {
      const input = view.baseElement.querySelector<HTMLInputElement>(
        'input[autocomplete="one-time-code"]',
      );
      expect(input).toBeTruthy();
      return input as HTMLInputElement;
    });
    flush(() => fireEvent.input(codeInput, { target: { value: "123456" } }));
    flush(() => fireEvent.submit(codeInput.closest("form") as HTMLFormElement));

    await waitFor(() => expect(view.baseElement.textContent).toContain("Your email is verified."));
    await waitFor(() =>
      expect(view.getByRole("link", { name: /^Invitations/ }).textContent).toContain("1"),
    );
    expect(
      fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/config").length,
    ).toBeGreaterThanOrEqual(2);
  });

  it("refreshes the Administration banner and pending badge after verifying in Account & security", async () => {
    window.history.replaceState(null, "", "/console/admin/invitations");
    const { fetchSpy } = mockLifecycle({
      current: { ...operator, email_verified: false },
      emailDelivery: true,
      pending: (account) => (account.email_verified ? 2 : 0),
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByText("Verify your Operator email")).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("link", { name: "Verify email" })));
    await waitFor(() => expect(window.location.pathname).toBe("/console/account"));
    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Verify your email" })).toBeTruthy(),
    );

    flush(() => fireEvent.click(view.getByRole("button", { name: "Send code" })));
    const codeInput = await waitFor(() => view.getByLabelText("Verification code"));
    flush(() => fireEvent.input(codeInput, { target: { value: "123456" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Verify" })));

    await waitFor(() =>
      expect(view.queryByRole("heading", { name: "Verify your email" })).toBeNull(),
    );
    await waitFor(() =>
      expect(view.getByRole("link", { name: /^Invitations/ }).textContent).toContain("2"),
    );

    flush(() => fireEvent.click(view.getByRole("link", { name: "Administration" })));
    await waitFor(() => expect(window.location.pathname).toBe("/console/admin/invitations"));
    await waitFor(() => expect(view.queryByText("Verify your Operator email")).toBeNull());
    expect(
      fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/config").length,
    ).toBeGreaterThanOrEqual(2);
  });

  it("refreshes pending counts after the Account changes its email", async () => {
    window.history.replaceState(null, "", "/console/account");
    const { fetchSpy } = mockLifecycle({
      current: member,
      emailDelivery: false,
      pending: (account) => (account.email === "new@example.test" ? 3 : 0),
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("button", { name: "Change email" })).toBeTruthy());
    expect(view.queryByRole("link", { name: /^Invitations/ })).toBeNull();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Change email" })));
    const newEmail = await waitFor(() => view.getByLabelText("New email"));
    flush(() => fireEvent.input(newEmail, { target: { value: "new@example.test" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Change email" })));

    await waitFor(() => expect(view.getByText("Email changed.")).toBeTruthy());
    await waitFor(() =>
      expect(view.getByRole("link", { name: /^Invitations/ }).textContent).toContain("3"),
    );
    expect(
      fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/config").length,
    ).toBeGreaterThanOrEqual(2);
  });

  it("discards an email-verification config refresh that answers after sign-out", async () => {
    window.history.replaceState(null, "", "/console/account");
    const gate = deferred();
    const { fetchSpy } = mockLifecycle({
      current: { ...operator, email_verified: false },
      emailDelivery: true,
      pending: (account) => (account.email_verified ? 2 : 0),
      configGate: (read) => (read === 2 ? gate.promise : undefined),
    });
    const view = render(() => <ConsoleApp />);

    await verifyEmailOnAccountPage(view);
    await waitFor(() =>
      expect(
        fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/config"),
      ).toHaveLength(2),
    );

    flush(() => fireEvent.click(view.getByRole("button", { name: "Sign out" })));
    await waitFor(() => expect(view.getByLabelText("Email")).toBeTruthy());

    gate.resolve();
    await new Promise((done) => setTimeout(done, 0));
    flush();

    expect(view.getByLabelText("Email")).toBeTruthy();
    expect(view.baseElement.querySelector('nav a[href^="/console/admin"]')).toBeNull();
    expect(view.queryByRole("link", { name: /^Invitations/ })).toBeNull();
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/space-invitations/received"),
    ).toBe(false);
    expect(fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/admin/accounts")).toBe(
      false,
    );
  });

  it("does not let an Operator's late refresh overwrite a newly signed-in Account", async () => {
    window.history.replaceState(null, "", "/console/account");
    const gate = deferred();
    const { fetchSpy } = mockLifecycle({
      current: { ...operator, email_verified: false },
      emailDelivery: true,
      pending: (account) => (account.email_verified ? (account.is_operator ? 2 : 4) : 0),
      configGate: (read) => (read === 2 ? gate.promise : undefined),
    });
    const view = render(() => <ConsoleApp />);

    await verifyEmailOnAccountPage(view);
    await waitFor(() =>
      expect(
        fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/config"),
      ).toHaveLength(2),
    );

    flush(() => fireEvent.click(view.getByRole("button", { name: "Sign out" })));
    await waitFor(() => expect(view.getByLabelText("Email")).toBeTruthy());
    await signIn(view, member.email ?? "");
    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Account & security" })).toBeTruthy(),
    );
    await waitFor(() =>
      expect(view.getByRole("link", { name: /^Invitations/ }).textContent).toContain("4"),
    );
    expect(view.queryByRole("link", { name: "Administration" })).toBeNull();

    gate.resolve();
    await new Promise((done) => setTimeout(done, 0));
    flush();

    expect(view.queryByRole("link", { name: "Administration" })).toBeNull();
    expect(view.getByRole("link", { name: /^Invitations/ }).textContent).toContain("4");
    expect(view.baseElement.textContent).toContain("member@example.test");
    expect(fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/admin/accounts")).toBe(
      false,
    );
  });

  it("returns to sign-in when a config refresh answers with an expired session", async () => {
    window.history.replaceState(null, "", "/console/account");
    const gate = deferred();
    const { fetchSpy } = mockLifecycle({
      current: { ...operator, email_verified: false },
      emailDelivery: true,
      pending: (account) => (account.email_verified ? 2 : 0),
      configGate: (read) => (read === 2 ? gate.promise : undefined),
      configAccount: (read) => (read === 2 ? null : undefined),
    });
    const view = render(() => <ConsoleApp />);

    await verifyEmailOnAccountPage(view);
    await waitFor(() =>
      expect(
        fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/config"),
      ).toHaveLength(2),
    );
    expect(view.getByRole("link", { name: "Administration" })).toBeTruthy();

    gate.resolve();
    await new Promise((done) => setTimeout(done, 0));
    flush();

    await waitFor(() => expect(view.getByLabelText("Email")).toBeTruthy());
    expect(window.location.pathname).toBe("/login");
    expect(view.baseElement.querySelector('nav a[href^="/console/admin"]')).toBeNull();
    expect(view.queryByRole("link", { name: /^Invitations/ })).toBeNull();
    expect(fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/admin/accounts")).toBe(
      false,
    );
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/space-invitations/received"),
    ).toBe(false);
  });

  it("refreshes Console capabilities after redeeming an invitation while signed out", async () => {
    window.history.replaceState(null, "", "/invite#invite-secret");
    const { fetchSpy } = mockLifecycle({
      current: null,
      redeemAccount: member,
      pending: (account) => (account.id === member.id ? 1 : 0),
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("button", { name: "Create account" })).toBeTruthy());
    flush(() =>
      fireEvent.input(view.getByLabelText("Email"), { target: { value: "member@example.test" } }),
    );
    flush(() =>
      fireEvent.input(view.getByLabelText("Display name"), { target: { value: "Member" } }),
    );
    flush(() =>
      fireEvent.input(view.getByLabelText("Password"), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(view.baseElement.querySelector("form") as HTMLFormElement));

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    await waitFor(() =>
      expect(view.getByRole("link", { name: /^Invitations/ }).textContent).toContain("1"),
    );
    expect(
      fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/config").length,
    ).toBeGreaterThanOrEqual(2);
  });

  it("refreshes Console capabilities after signing in from an invitation link", async () => {
    window.history.replaceState(null, "", "/invite#invite-secret");
    const { fetchSpy } = mockLifecycle({
      current: null,
      pending: (account) => (account.is_operator ? 2 : 0),
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("button", { name: "Already have an account? Sign in" })).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Already have an account? Sign in" })),
    );
    await signIn(view, operator.email ?? "");
    await waitFor(() => expect(view.getByText(/Signed in as/)).toBeTruthy());
    await waitFor(() =>
      expect(
        fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/config").length,
      ).toBeGreaterThanOrEqual(2),
    );

    flush(() => fireEvent.click(view.getByRole("link", { name: "Console" })));
    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    await waitFor(() =>
      expect(view.getByRole("link", { name: /^Invitations/ }).textContent).toContain("2"),
    );
  });

  it("writes an explicit monotonic Console history step and returns to the entry", async () => {
    window.history.replaceState(null, "", "/console/spaces");
    mockLifecycle({ current: operator });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.getByRole("link", { name: "Administration" })).toBeTruthy();
    const entry = window.history.state?.entry;
    expect(typeof entry).toBe("boolean");
    expect(window.history.state).toMatchObject({ surface: "console", step: 0 });

    flush(() => fireEvent.click(view.getByRole("link", { name: "Administration" })));
    await waitFor(() => expect(window.location.pathname).toBe("/console/admin/invitations"));
    expect(window.history.state).toEqual({ surface: "console", step: 1, entry });

    flush(() => fireEvent.click(view.getByRole("tab", { name: "Accounts" })));
    await waitFor(() => expect(window.location.pathname).toBe("/console/admin/accounts"));
    expect(window.history.state).toEqual({ surface: "console", step: 1, entry });

    window.history.back();
    await waitFor(() => expect(window.location.pathname).toBe("/console/spaces"));
    expect(window.history.state).toEqual({ surface: "console", step: 0, entry });
  });

  it("refreshes capabilities after first-run setup so the Operator sees Administration", async () => {
    window.history.replaceState(null, "", "/console");
    mockLifecycle({ current: null, initialized: false });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.baseElement.querySelector('input[name="setup_token"]')).toBeTruthy(),
    );
    const form = view.baseElement.querySelector("form") as HTMLFormElement;
    const token = view.baseElement.querySelector<HTMLInputElement>('input[name="setup_token"]');
    const identifier = form.querySelector<HTMLInputElement>('input[name="identifier"]');
    const displayName = form.querySelector<HTMLInputElement>('input[name="display_name"]');
    const password = form.querySelector<HTMLInputElement>('input[name="password"]');
    if (!token || !identifier || !displayName || !password) {
      throw new Error("the setup form is missing a field");
    }
    flush(() => fireEvent.input(token, { target: { value: "setup-token" } }));
    flush(() => fireEvent.input(identifier, { target: { value: operator.email } }));
    flush(() => fireEvent.input(displayName, { target: { value: "Operator" } }));
    flush(() => fireEvent.input(password, { target: { value: "correct horse battery" } }));
    flush(() => fireEvent.submit(form));

    await waitFor(() => expect(view.getByRole("link", { name: "Administration" })).toBeTruthy());
    expect(window.location.pathname).toBe("/console/spaces");
  });
});
