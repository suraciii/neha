import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { HostAccount, Session } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import type { ReceivedSpaceInvitation, Space } from "../model/hostTypes";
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

const operatorSpace: Space = {
  id: "space-operator",
  owner_account_id: operator.id,
  address: "operator-lab",
  name: "Operator Lab",
  status: "active",
  role: "owner",
  url: "https://operator-lab.example.test/",
  created_at: 0,
  deleted_at: null,
};

const memberSpace: Space = {
  id: "space-member",
  owner_account_id: member.id,
  address: "member-home",
  name: "Member Home",
  status: "active",
  role: "owner",
  url: "https://member-home.example.test/",
  created_at: 0,
  deleted_at: null,
};

function sessionFixture(id: string, overrides: Partial<Session> = {}): Session {
  return {
    id,
    kind: "browser",
    name: "",
    current: false,
    createdAt: 1_700_000_000_000_000,
    lastSeen: 1_700_000_100_000_000,
    ...overrides,
  };
}

function receivedInvitation(
  overrides: Partial<ReceivedSpaceInvitation> = {},
): ReceivedSpaceInvitation {
  return {
    id: "inv-1",
    space_id: "space-work",
    space_name: "Work",
    space_address: "work",
    inviter: "Ada",
    role: "member",
    created_at: 1_700_000_000_000_000,
    expires_at: 1_700_000_900_000_000,
    ...overrides,
  };
}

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
            plugins: false,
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

async function nextAnimationFrame(): Promise<void> {
  await new Promise<void>((resolve) => {
    if (typeof requestAnimationFrame === "function") requestAnimationFrame(() => resolve());
    else setTimeout(resolve, 0);
  });
  flush();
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
  /** The Spaces the nth listing answers with for the session that asked. */
  spaces?: (account: HostAccount) => Space[];
  /** Delays the nth Spaces read, or resolves at once when it returns undefined. */
  spacesGate?: (read: number) => Promise<void> | undefined;
  /** Fails the nth Spaces read when it returns an error. */
  spacesFailure?: (read: number) => Error | undefined;
  /** The received invitations the Account's inbox answers with. */
  inbox?: (account: HostAccount) => ReceivedSpaceInvitation[];
  /** Delays the nth inbox read, or resolves at once when it returns undefined. */
  inboxGate?: (read: number) => Promise<void> | undefined;
  /** The answer the Host sign-out route gives; 204 by default. */
  logoutStatus?: number;
  /** The Sessions the Account page lists; revocations update this list. */
  sessions?: Session[];
  /** Delays the nth Sessions read, or resolves at once when it returns undefined. */
  sessionsGate?: (read: number) => Promise<void> | undefined;
  /** Overrides the Sessions the nth read answers with; defaults to its starting list. */
  sessionsAnswer?: (read: number, sessions: Session[]) => Session[] | undefined;
  /** The answer the nth Sessions read gives; 200 by default. */
  sessionsReadStatus?: (read: number) => number | undefined;
  /** The answer a Sessions write gives; 204 by default. */
  sessionsWriteStatus?: (write: "session" | "others", id?: string) => number | undefined;
  /** The answer an Authenticator enrollment start gives; unset leaves the route unanswered. */
  authenticatorStartStatus?: number;
}) {
  let current = options.current;
  let initialized = options.initialized ?? true;
  let sessions = (options.sessions ?? []).map((session) => ({ ...session }));
  let sessionsReads = 0;
  const pending = options.pending ?? (() => 0);
  let configReads = 0;
  let spacesReads = 0;
  let inboxReads = 0;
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
      if (options.logoutStatus !== undefined && options.logoutStatus !== 204) {
        return jsonAnswer(
          { code: "unauthorized", message: "the session ended" },
          options.logoutStatus,
        );
      }
      current = null;
      return new Response(null, { status: 204 });
    }
    if (path === "/api/host/setup" && method === "POST") {
      initialized = true;
      current = operator;
      return jsonAnswer(operator);
    }
    if (path === "/api/host/spaces" && method === "GET") {
      spacesReads += 1;
      const read = spacesReads;
      const snapshot = current;
      await options.spacesGate?.(read);
      const failure = options.spacesFailure?.(read);
      if (failure) throw failure;
      return jsonAnswer({ spaces: snapshot ? (options.spaces?.(snapshot) ?? []) : [] });
    }
    if (path === "/api/host/me" && method === "GET") {
      if (!current) throw new Error("the Account page requires an Account");
      return jsonAnswer({
        ...current,
        has_authenticator: false,
        has_password: false,
        has_passkey: false,
      });
    }
    if (path === "/api/host/sessions" && method === "GET") {
      sessionsReads += 1;
      const read = sessionsReads;
      const snapshot = sessions.map((session) => ({ ...session }));
      const answer = options.sessionsAnswer?.(read, snapshot) ?? snapshot;
      await options.sessionsGate?.(read);
      const status = options.sessionsReadStatus?.(read) ?? 200;
      if (status !== 200) {
        return jsonAnswer({ code: "internal", message: "the sessions could not be read" }, status);
      }
      return jsonAnswer(answer);
    }
    if (path === "/api/host/authenticator/start" && method === "POST") {
      if (options.authenticatorStartStatus !== undefined) {
        return jsonAnswer(
          { code: "rate_limited", message: "too many authentication attempts" },
          options.authenticatorStartStatus,
        );
      }
    }
    if (path === "/api/host/sessions/revoke-others" && method === "POST") {
      const status = options.sessionsWriteStatus?.("others") ?? 204;
      if (status !== 204) {
        return jsonAnswer(
          { code: "internal", message: "the other sessions could not be ended" },
          status,
        );
      }
      sessions = sessions.filter((session) => session.current);
      return new Response(null, { status: 204 });
    }
    if (path.startsWith("/api/host/sessions/") && method === "DELETE") {
      const id = decodeURIComponent(path.slice("/api/host/sessions/".length));
      const status = options.sessionsWriteStatus?.("session", id) ?? 204;
      if (status !== 204) {
        return jsonAnswer({ code: "internal", message: "the session could not be ended" }, status);
      }
      sessions = sessions.filter((session) => session.id !== id);
      return new Response(null, { status: 204 });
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
    if (path === "/api/host/space-invitations/received" && method === "GET") {
      inboxReads += 1;
      const read = inboxReads;
      const snapshot = current;
      await options.inboxGate?.(read);
      if (!snapshot) throw new Error("the inbox requires an Account");
      if (!snapshot.email_verified) {
        return jsonAnswer(
          { code: "email_unverified", message: "verify your email before reading invitations" },
          403,
        );
      }
      return jsonAnswer({ invitations: options.inbox?.(snapshot) ?? [] });
    }
    if (
      path.startsWith("/api/host/space-invitations/received/") &&
      path.endsWith("/decline") &&
      method === "POST"
    ) {
      return new Response(null, { status: 204 });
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

function sessionsGroup(view: ReturnType<typeof render>): HTMLElement {
  const group = view.container.querySelector<HTMLElement>(
    'section[aria-labelledby="settings-account-sessions"]',
  );
  if (!group) throw new Error("no Sessions group in the view");
  return group;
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

  it("clears the Console when its Session already ended before sign-out", async () => {
    window.history.replaceState(null, "", "/console/spaces");
    mockLifecycle({ current: operator, logoutStatus: 401 });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("button", { name: "Sign out" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("button", { name: "Sign out" })));

    await waitFor(() => expect(view.getByLabelText("Email")).toBeTruthy());
    expect(view.queryByRole("navigation", { name: "Console" })).toBeNull();
  });

  it("leaves the Account page when its Session already ended before sign-out", async () => {
    window.history.replaceState(null, "", "/console/account");
    mockLifecycle({ current: operator, logoutStatus: 401 });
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
    try {
      const view = render(() => <ConsoleApp />);

      await waitFor(() =>
        expect(view.getByRole("button", { name: "Sign out this client" })).toBeTruthy(),
      );
      flush(() => fireEvent.click(view.getByRole("button", { name: "Sign out this client" })));

      await waitFor(() => expect(view.getByLabelText("Email")).toBeTruthy());
      expect(view.queryByRole("button", { name: "Sign out this client" })).toBeNull();
      await waitFor(() => expect(deleted).toContain("/"));
      expect(deleted).toContain("/manifest.webmanifest");
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("drops a cached Space shell when the Console signs out on its origin", async () => {
    window.history.replaceState(null, "", "/console/spaces");
    mockLifecycle({ current: operator });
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
    try {
      const view = render(() => <ConsoleApp />);
      await waitFor(() => expect(view.getByRole("button", { name: "Sign out" })).toBeTruthy());
      flush(() => fireEvent.click(view.getByRole("button", { name: "Sign out" })));

      await waitFor(() => expect(view.getByLabelText("Email")).toBeTruthy());
      await waitFor(() => expect(deleted).toContain("/"));
      expect(deleted).toContain("/manifest.webmanifest");
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("lists Hosted Account sessions and signs out only the chosen id", async () => {
    window.history.replaceState(null, "", "/console/account");
    const { fetchSpy } = mockLifecycle({
      current: member,
      sessions: [
        sessionFixture("host-current", { name: "Mac Chrome", current: true }),
        sessionFixture("host-other", { name: "Mac Chrome", lastSeen: 1_700_000_200_000_000 }),
        sessionFixture("host-cli", {
          kind: "cli",
          name: "studio",
          lastSeen: 1_700_000_300_000_000,
        }),
      ],
    });
    const view = render(() => <ConsoleApp />);

    // The current row has no menu; the duplicate name is numbered around it.
    const trigger = await waitFor(() =>
      view.getByRole("button", { name: "Session actions for Mac Chrome 1" }),
    );
    expect(view.queryByRole("button", { name: "Session actions for Mac Chrome" })).toBeNull();
    expect(view.getByRole("button", { name: "Session actions for studio" })).toBeTruthy();
    expect(view.getByText("Current session")).toBeTruthy();
    expect(
      view.getByRole("heading", { level: 4, name: /Other sessions/ }).textContent?.trim(),
    ).toBe("Other sessions 2");

    flush(() => fireEvent.click(trigger));
    const item = await screen.findByRole("menuitem", { name: "Sign out Mac Chrome 1" });
    flush(() => fireEvent.click(item));

    await waitFor(() => {
      expect(view.queryByRole("button", { name: "Session actions for Mac Chrome 1" })).toBeNull();
      expect(view.getByRole("button", { name: "Session actions for studio" })).toBeTruthy();
    });
    await waitFor(() =>
      expect(within(sessionsGroup(view)).getByRole("status").textContent).toBe(
        "Signed out Mac Chrome 1",
      ),
    );
    expect(
      fetchSpy.mock.calls.some(
        ([url, init]) =>
          String(url) === "/api/host/sessions/host-other" && init?.method === "DELETE",
      ),
    ).toBe(true);
    // The current client stays signed in and listed.
    expect(view.getByText("Current session")).toBeTruthy();
    expect(view.queryByLabelText("Email")).toBeNull();
  });

  it("signs out the other Hosted sessions after confirmation and keeps this one", async () => {
    window.history.replaceState(null, "", "/console/account");
    const { fetchSpy } = mockLifecycle({
      current: member,
      sessions: [
        sessionFixture("host-current", { name: "This browser", current: true }),
        sessionFixture("host-other", { name: "laptop", kind: "cli" }),
        sessionFixture("host-other-2", { name: "Work desktop", kind: "desktop" }),
      ],
    });
    const view = render(() => <ConsoleApp />);
    const trigger = await waitFor(() =>
      view.getByRole("button", { name: "Sign out other sessions" }),
    );
    flush(() => fireEvent.click(trigger));
    const hint = view.container.querySelector(".inline-confirm__hint")?.textContent ?? "";
    expect(hint).toContain("2");
    expect(hint).toContain("stay signed in here");
    const confirm = await view.findByRole("button", { name: "Sign out others" });
    flush(() => fireEvent.click(confirm));

    await waitFor(() =>
      expect(
        fetchSpy.mock.calls.some(
          ([url, init]) =>
            String(url) === "/api/host/sessions/revoke-others" && init?.method === "POST",
        ),
      ).toBe(true),
    );
    await waitFor(() => expect(view.getByText("No other sessions.")).toBeTruthy());
    await waitFor(() =>
      expect(within(sessionsGroup(view)).getByRole("status").textContent).toBe(
        "Signed out 2 other sessions",
      ),
    );
    expect(view.queryByRole("button", { name: /^Session actions for / })).toBeNull();
    expect(view.queryByRole("button", { name: "Sign out other sessions" })).toBeNull();
    expect(view.getByText("Current session")).toBeTruthy();
  });

  it("shows a failed sign-out of other Hosted sessions beside the sessions list", async () => {
    window.history.replaceState(null, "", "/console/account");
    mockLifecycle({
      current: member,
      sessions: [
        sessionFixture("host-current", { name: "This browser", current: true }),
        sessionFixture("host-other", { name: "laptop", kind: "cli" }),
        sessionFixture("host-other-2", { name: "Work desktop", kind: "desktop" }),
      ],
      sessionsWriteStatus: (write) => (write === "others" ? 500 : undefined),
    });
    const view = render(() => <ConsoleApp />);
    const group = await waitFor(() => sessionsGroup(view));

    const trigger = await within(group).findByRole("button", { name: "Sign out other sessions" });
    flush(() => fireEvent.click(trigger));
    const confirm = await within(group).findByRole("button", { name: "Sign out others" });
    flush(() => fireEvent.click(confirm));

    await waitFor(() =>
      expect(within(group).getByRole("alert").textContent).toBe(
        "The Space cannot complete this request.",
      ),
    );
    expect(view.getAllByRole("alert")).toHaveLength(1);
    expect(within(group).queryByRole("status")).toBeNull();
    expect(within(group).getByRole("button", { name: "Session actions for laptop" })).toBeTruthy();
    expect(within(group).getByRole("button", { name: "Sign out others" })).toBeTruthy();
  });

  it("clears the page error after a Sessions read retry succeeds", async () => {
    window.history.replaceState(null, "", "/console/account");
    mockLifecycle({
      current: member,
      sessions: [
        sessionFixture("host-current", { name: "This browser", current: true }),
        sessionFixture("host-laptop", { name: "laptop", kind: "cli" }),
      ],
      sessionsReadStatus: (read) => (read === 1 ? 500 : undefined),
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByText("Sessions could not be read.")).toBeTruthy());
    expect(view.getByText("The Space cannot complete this request.")).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Try again" })));

    await waitFor(() =>
      expect(view.getByRole("button", { name: "Session actions for laptop" })).toBeTruthy(),
    );
    expect(view.queryByText("Sessions could not be read.")).toBeNull();
    expect(view.queryByText("The Space cannot complete this request.")).toBeNull();
    expect(view.getByText("Current session")).toBeTruthy();
  });

  it("keeps a failed Hosted session sign-out beside the sessions list and clears it on success", async () => {
    window.history.replaceState(null, "", "/console/account");
    let refuseLaptop = false;
    mockLifecycle({
      current: member,
      sessions: [
        sessionFixture("host-current", { name: "This browser", current: true }),
        sessionFixture("host-laptop", { name: "laptop", kind: "cli" }),
        sessionFixture("host-studio", { name: "studio", kind: "cli" }),
      ],
      sessionsWriteStatus: (write, id) =>
        write === "session" && id === "host-laptop" && refuseLaptop ? 500 : undefined,
    });
    const view = render(() => <ConsoleApp />);
    const group = await waitFor(() => sessionsGroup(view));

    // Ending studio succeeds and reports success beside the Sessions list.
    const studio = await waitFor(() =>
      view.getByRole("button", { name: "Session actions for studio" }),
    );
    flush(() => fireEvent.click(studio));
    const studioItem = await screen.findByRole("menuitem", { name: "Sign out studio" });
    flush(() => fireEvent.click(studioItem));
    await waitFor(() =>
      expect(within(group).getByRole("status").textContent).toBe("Signed out studio"),
    );
    expect(view.queryByRole("button", { name: "Session actions for studio" })).toBeNull();

    // A refused sign-out keeps its row, stays beside the list, and replaces the
    // success instead of falling to the page banner below the section.
    refuseLaptop = true;
    const laptop = await waitFor(() =>
      view.getByRole("button", { name: "Session actions for laptop" }),
    );
    flush(() => fireEvent.click(laptop));
    const laptopItem = await screen.findByRole("menuitem", { name: "Sign out laptop" });
    flush(() => fireEvent.click(laptopItem));
    await waitFor(() =>
      expect(within(group).getByRole("alert").textContent).toBe(
        "The Space cannot complete this request.",
      ),
    );
    expect(view.getAllByRole("alert")).toHaveLength(1);
    expect(within(group).queryByRole("status")).toBeNull();
    expect(view.getByRole("button", { name: "Session actions for laptop" })).toBeTruthy();

    // Retrying the same session succeeds, clears the error, and reports success.
    refuseLaptop = false;
    flush(() =>
      fireEvent.click(within(group).getByRole("button", { name: "Session actions for laptop" })),
    );
    const retried = await screen.findByRole("menuitem", { name: "Sign out laptop" });
    flush(() => fireEvent.click(retried));
    await waitFor(() => expect(view.getByText("No other sessions.")).toBeTruthy());
    await waitFor(() =>
      expect(within(group).getByRole("status").textContent).toBe("Signed out laptop"),
    );
    expect(within(group).queryByRole("alert")).toBeNull();
  });

  it("renders a Hosted session action failure in the language in effect", async () => {
    window.history.replaceState(null, "", "/console/account");
    mockLifecycle({
      current: member,
      sessions: [
        sessionFixture("host-current", { name: "This browser", current: true }),
        sessionFixture("host-laptop", { name: "laptop", kind: "cli" }),
      ],
      sessionsWriteStatus: (write) => (write === "session" ? 500 : undefined),
    });
    const view = render(() => <ConsoleApp />);
    const group = await waitFor(() => sessionsGroup(view));
    const laptop = await waitFor(() =>
      within(group).getByRole("button", { name: "Session actions for laptop" }),
    );
    flush(() => fireEvent.click(laptop));
    const item = await screen.findByRole("menuitem", { name: "Sign out laptop" });
    flush(() => fireEvent.click(item));
    await waitFor(() =>
      expect(within(group).getByRole("alert").textContent).toBe(
        "The Space cannot complete this request.",
      ),
    );

    flush(() => setLocale("zh-CN"));
    await waitFor(() =>
      expect(within(group).getByRole("alert").textContent).toBe("Space 无法完成这个请求。"),
    );
    flush(() => setLocale("en-US"));
    await waitFor(() =>
      expect(within(group).getByRole("alert").textContent).toBe(
        "The Space cannot complete this request.",
      ),
    );
    expect(view.getAllByRole("alert")).toHaveLength(1);
  });

  it("clears a stale Hosted session error after a successful Sessions refresh", async () => {
    window.history.replaceState(null, "", "/console/account");
    mockLifecycle({
      current: member,
      sessions: [
        sessionFixture("host-current", { name: "This browser", current: true }),
        sessionFixture("host-laptop", { name: "laptop", kind: "cli" }),
      ],
      sessionsWriteStatus: (write) => (write === "session" ? 500 : undefined),
    });
    const view = render(() => <ConsoleApp />);
    const group = await waitFor(() => sessionsGroup(view));
    const laptop = await waitFor(() =>
      within(group).getByRole("button", { name: "Session actions for laptop" }),
    );
    flush(() => fireEvent.click(laptop));
    const item = await screen.findByRole("menuitem", { name: "Sign out laptop" });
    flush(() => fireEvent.click(item));
    await waitFor(() => expect(within(group).getByRole("alert")).toBeTruthy());

    // Changing the email reads the Sessions again without touching the
    // Session action error; the newer list makes that failure stale.
    flush(() => fireEvent.click(view.getByRole("button", { name: "Change email" })));
    const email = await waitFor(() => view.getByLabelText("New email"));
    flush(() => fireEvent.input(email, { target: { value: "new@example.test" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Change email" })));
    await waitFor(() => expect(view.getByText("Email changed.")).toBeTruthy());
    await waitFor(() => expect(within(group).queryByRole("alert")).toBeNull());
    expect(view.queryAllByRole("alert")).toHaveLength(0);
    expect(within(group).getByRole("button", { name: "Session actions for laptop" })).toBeTruthy();
  });

  it("clears a stale Hosted session error when a newer page-level error is shown", async () => {
    window.history.replaceState(null, "", "/console/account");
    mockLifecycle({
      current: member,
      sessions: [
        sessionFixture("host-current", { name: "This browser", current: true }),
        sessionFixture("host-laptop", { name: "laptop", kind: "cli" }),
      ],
      sessionsWriteStatus: (write) => (write === "session" ? 500 : undefined),
      authenticatorStartStatus: 429,
    });
    const view = render(() => <ConsoleApp />);
    const group = await waitFor(() => sessionsGroup(view));
    const laptop = await waitFor(() =>
      within(group).getByRole("button", { name: "Session actions for laptop" }),
    );
    flush(() => fireEvent.click(laptop));
    const item = await screen.findByRole("menuitem", { name: "Sign out laptop" });
    flush(() => fireEvent.click(item));
    await waitFor(() => expect(within(group).getByRole("alert")).toBeTruthy());

    flush(() => fireEvent.click(view.getByRole("button", { name: "Add an Authenticator" })));
    await waitFor(() =>
      expect(view.getByText("Too many sign-in attempts. Wait a few minutes.")).toBeTruthy(),
    );
    expect(within(group).queryByRole("alert")).toBeNull();
  });

  it("keeps focus in the Sessions group across a Hosted sign-out refresh, then moves it to the next client", async () => {
    window.history.replaceState(null, "", "/console/account");
    const gate = deferred();
    mockLifecycle({
      current: member,
      sessions: [
        sessionFixture("host-current", { name: "This browser", current: true }),
        sessionFixture("host-laptop", {
          name: "laptop",
          kind: "cli",
          lastSeen: 1_700_000_300_000_000,
        }),
        sessionFixture("host-studio", {
          name: "studio",
          kind: "cli",
          lastSeen: 1_700_000_200_000_000,
        }),
        sessionFixture("host-tablet", {
          name: "tablet",
          kind: "browser",
          lastSeen: 1_700_000_100_000_000,
        }),
      ],
      sessionsGate: (read) => (read === 2 ? gate.promise : undefined),
    });
    const view = render(() => <ConsoleApp />);
    const group = await waitFor(() => sessionsGroup(view));
    const studio = await waitFor(() =>
      within(group).getByRole("button", { name: "Session actions for studio" }),
    );
    expect(studio.closest("[data-session-id]")?.getAttribute("data-session-id")).toBe(
      "host-studio",
    );

    flush(() => fireEvent.click(studio));
    const item = await screen.findByRole("menuitem", { name: "Sign out studio" });
    flush(() => fireEvent.click(item));
    await waitFor(() =>
      expect(within(sessionsGroup(view)).getByText("Loading sessions…")).toBeTruthy(),
    );
    expect(document.activeElement).toBe(
      within(sessionsGroup(view)).getByRole("heading", { level: 3, name: "Sessions" }),
    );

    gate.resolve();
    await waitFor(() =>
      expect(document.activeElement).toBe(
        within(sessionsGroup(view)).getByRole("button", {
          name: "Session actions for tablet",
        }),
      ),
    );
    expect(within(sessionsGroup(view)).getByRole("status").textContent).toBe("Signed out studio");
  });

  it("lands on the Other sessions heading when the last Hosted other session signs out", async () => {
    window.history.replaceState(null, "", "/console/account");
    const gate = deferred();
    mockLifecycle({
      current: member,
      sessions: [
        sessionFixture("host-current", { name: "This browser", current: true }),
        sessionFixture("host-laptop", { name: "laptop", kind: "cli" }),
      ],
      sessionsGate: (read) => (read === 2 ? gate.promise : undefined),
    });
    const view = render(() => <ConsoleApp />);
    const group = await waitFor(() => sessionsGroup(view));
    const laptop = await waitFor(() =>
      within(group).getByRole("button", { name: "Session actions for laptop" }),
    );
    flush(() => fireEvent.click(laptop));
    const item = await screen.findByRole("menuitem", { name: "Sign out laptop" });
    flush(() => fireEvent.click(item));
    await waitFor(() =>
      expect(within(sessionsGroup(view)).getByText("Loading sessions…")).toBeTruthy(),
    );
    expect(document.activeElement).toBe(
      within(sessionsGroup(view)).getByRole("heading", { level: 3, name: "Sessions" }),
    );

    gate.resolve();
    await waitFor(() => {
      const heading = view.container.querySelector<HTMLElement>("#settings-account-other-sessions");
      expect(heading?.getAttribute("tabindex")).toBe("-1");
      expect(document.activeElement).toBe(heading);
    });
    expect(within(sessionsGroup(view)).getByText("No other sessions.")).toBeTruthy();
  });

  it("focuses Try again when the refresh after a Hosted sign-out fails", async () => {
    window.history.replaceState(null, "", "/console/account");
    mockLifecycle({
      current: member,
      sessions: [
        sessionFixture("host-current", { name: "This browser", current: true }),
        sessionFixture("host-laptop", { name: "laptop", kind: "cli" }),
        sessionFixture("host-studio", { name: "studio", kind: "cli" }),
      ],
      sessionsReadStatus: (read) => (read === 2 ? 500 : undefined),
    });
    const view = render(() => <ConsoleApp />);
    const group = await waitFor(() => sessionsGroup(view));
    const studio = await waitFor(() =>
      within(group).getByRole("button", { name: "Session actions for studio" }),
    );
    flush(() => fireEvent.click(studio));
    const item = await screen.findByRole("menuitem", { name: "Sign out studio" });
    flush(() => fireEvent.click(item));

    const retry = await waitFor(() =>
      within(sessionsGroup(view)).getByRole("button", { name: "Try again" }),
    );
    await waitFor(() => expect(document.activeElement).toBe(retry));
    expect(within(sessionsGroup(view)).getByRole("alert").textContent).toContain(
      "Sessions could not be read.",
    );
  });

  it("does not steal focus the User moved during a Hosted sign-out refresh", async () => {
    window.history.replaceState(null, "", "/console/account");
    const gate = deferred();
    mockLifecycle({
      current: member,
      sessions: [
        sessionFixture("host-current", { name: "This browser", current: true }),
        sessionFixture("host-laptop", { name: "laptop", kind: "cli" }),
        sessionFixture("host-studio", { name: "studio", kind: "cli" }),
      ],
      sessionsGate: (read) => (read === 2 ? gate.promise : undefined),
    });
    const view = render(() => <ConsoleApp />);
    const group = await waitFor(() => sessionsGroup(view));
    const studio = await waitFor(() =>
      within(group).getByRole("button", { name: "Session actions for studio" }),
    );
    flush(() => fireEvent.click(studio));
    const item = await screen.findByRole("menuitem", { name: "Sign out studio" });
    flush(() => fireEvent.click(item));
    await waitFor(() =>
      expect(within(sessionsGroup(view)).getByText("Loading sessions…")).toBeTruthy(),
    );

    const signOutClient = within(sessionsGroup(view)).getByRole("button", {
      name: "Sign out this client",
    });
    signOutClient.focus();
    gate.resolve();
    await waitFor(() =>
      expect(
        within(sessionsGroup(view)).getByRole("button", { name: "Session actions for laptop" }),
      ).toBeTruthy(),
    );
    await nextAnimationFrame();
    expect(document.activeElement).toBe(signOutClient);
  });

  it("ignores a late Sessions read failure that answers after a newer read", async () => {
    window.history.replaceState(null, "", "/console/account");
    const gate = deferred();
    mockLifecycle({
      current: member,
      sessions: [
        sessionFixture("host-current", { name: "This browser", current: true }),
        sessionFixture("host-laptop", { name: "laptop", kind: "cli" }),
        sessionFixture("host-studio", { name: "studio", kind: "cli" }),
      ],
      sessionsGate: (read) => (read === 2 ? gate.promise : undefined),
      sessionsReadStatus: (read) => (read === 2 ? 500 : undefined),
    });
    const view = render(() => <ConsoleApp />);
    const group = await waitFor(() => sessionsGroup(view));
    const studio = await waitFor(() =>
      within(group).getByRole("button", { name: "Session actions for studio" }),
    );
    flush(() => fireEvent.click(studio));
    const item = await screen.findByRole("menuitem", { name: "Sign out studio" });
    flush(() => fireEvent.click(item));
    await waitFor(() => expect(within(group).getByText("Loading sessions…")).toBeTruthy());

    // Another account change starts a newer read, which answers first.
    flush(() => fireEvent.click(view.getByRole("button", { name: "Change email" })));
    const email = await waitFor(() => view.getByLabelText("New email"));
    flush(() => fireEvent.input(email, { target: { value: "new@example.test" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Change email" })));
    await waitFor(() =>
      expect(
        within(group).getByRole("button", { name: "Session actions for laptop" }),
      ).toBeTruthy(),
    );

    // The older read now fails, after the newer one already set the list.
    gate.resolve();
    await new Promise((resolve) => setTimeout(resolve, 0));
    flush();
    expect(within(group).queryByText("Loading sessions…")).toBeNull();
    expect(within(group).queryByText("Sessions could not be read.")).toBeNull();
    expect(view.queryByText("The Space cannot complete this request.")).toBeNull();
    expect(within(group).getByRole("button", { name: "Session actions for laptop" })).toBeTruthy();
    expect(within(group).queryByRole("button", { name: "Session actions for studio" })).toBeNull();
  });

  it("ignores a late Sessions response that answers after a newer read", async () => {
    window.history.replaceState(null, "", "/console/account");
    const gate = deferred();
    const stale = [
      sessionFixture("host-current", { name: "This browser", current: true }),
      sessionFixture("host-laptop", { name: "laptop", kind: "cli" }),
      sessionFixture("host-studio", { name: "studio", kind: "cli" }),
    ];
    mockLifecycle({
      current: member,
      sessions: stale,
      sessionsGate: (read) => (read === 2 ? gate.promise : undefined),
      sessionsAnswer: (read) => (read === 2 ? stale : undefined),
    });
    const view = render(() => <ConsoleApp />);
    const group = await waitFor(() => sessionsGroup(view));
    const studio = await waitFor(() =>
      within(group).getByRole("button", { name: "Session actions for studio" }),
    );
    flush(() => fireEvent.click(studio));
    const item = await screen.findByRole("menuitem", { name: "Sign out studio" });
    flush(() => fireEvent.click(item));
    await waitFor(() => expect(within(group).getByText("Loading sessions…")).toBeTruthy());

    flush(() => fireEvent.click(view.getByRole("button", { name: "Change email" })));
    const email = await waitFor(() => view.getByLabelText("New email"));
    flush(() => fireEvent.input(email, { target: { value: "new@example.test" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Change email" })));
    await waitFor(() =>
      expect(
        within(group).getByRole("button", { name: "Session actions for laptop" }),
      ).toBeTruthy(),
    );

    gate.resolve();
    await new Promise((resolve) => setTimeout(resolve, 0));
    flush();
    expect(within(group).queryByRole("button", { name: "Session actions for studio" })).toBeNull();
    expect(within(group).getByRole("button", { name: "Session actions for laptop" })).toBeTruthy();
    expect(within(group).queryByText("Loading sessions…")).toBeNull();
    expect(view.queryByText("The Space cannot complete this request.")).toBeNull();
  });

  it("keeps a newer page error when a Sessions retry succeeds", async () => {
    window.history.replaceState(null, "", "/console/account");
    mockLifecycle({
      current: member,
      sessions: [
        sessionFixture("host-current", { name: "This browser", current: true }),
        sessionFixture("host-laptop", { name: "laptop", kind: "cli" }),
      ],
      sessionsReadStatus: (read) => (read === 1 ? 500 : undefined),
      authenticatorStartStatus: 429,
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByText("Sessions could not be read.")).toBeTruthy());
    await waitFor(() =>
      expect(view.getByText("The Space cannot complete this request.")).toBeTruthy(),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Add an Authenticator" })));
    await waitFor(() =>
      expect(view.getByText("Too many sign-in attempts. Wait a few minutes.")).toBeTruthy(),
    );

    flush(() => fireEvent.click(view.getByRole("button", { name: "Try again" })));
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Session actions for laptop" })).toBeTruthy(),
    );
    expect(view.queryByText("Sessions could not be read.")).toBeNull();
    expect(view.getByText("Too many sign-in attempts. Wait a few minutes.")).toBeTruthy();
    expect(view.queryByText("The Space cannot complete this request.")).toBeNull();
  });

  it("signs out only this Hosted client", async () => {
    window.history.replaceState(null, "", "/console/account");
    const { fetchSpy } = mockLifecycle({
      current: member,
      sessions: [
        sessionFixture("host-current", { name: "This browser", current: true }),
        sessionFixture("host-other", { name: "laptop", kind: "cli" }),
      ],
    });
    const view = render(() => <ConsoleApp />);
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Sign out this client" })).toBeTruthy(),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Sign out this client" })));

    await waitFor(() => expect(view.getByLabelText("Email")).toBeTruthy());
    const logoutCall = fetchSpy.mock.calls.find(
      ([url, init]) => String(url) === "/api/host/logout" && init?.method === "POST",
    );
    expect(JSON.parse(String(logoutCall?.[1]?.body))).toEqual({ all: false });
    expect(
      fetchSpy.mock.calls.some(
        ([url, init]) => String(url).startsWith("/api/host/sessions/") && init?.method === "DELETE",
      ),
    ).toBe(false);
  });

  it("signs out every Hosted session after confirmation", async () => {
    window.history.replaceState(null, "", "/console/account");
    const { fetchSpy } = mockLifecycle({
      current: member,
      sessions: [
        sessionFixture("host-current", { name: "This browser", current: true }),
        sessionFixture("host-other", { name: "laptop", kind: "cli" }),
      ],
    });
    const view = render(() => <ConsoleApp />);
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Sign out everywhere" })).toBeTruthy(),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Sign out everywhere" })));
    expect(view.container.querySelector(".inline-confirm__hint")?.textContent).toBe(
      "This signs out every client in every Space, including this one.",
    );
    const confirm = await view.findByRole("button", { name: "Sign out everywhere?" });
    flush(() => fireEvent.click(confirm));

    await waitFor(() => expect(view.getByLabelText("Email")).toBeTruthy());
    const logoutCall = fetchSpy.mock.calls.find(
      ([url, init]) => String(url) === "/api/host/logout" && init?.method === "POST",
    );
    expect(JSON.parse(String(logoutCall?.[1]?.body))).toEqual({ all: true });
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
      expect(view.getByText("You have 1 pending Space invitation.")).toBeTruthy(),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "View invitations" })));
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

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Create your Space" })).toBeTruthy(),
    );
    await waitFor(() =>
      expect(view.getByText(/You have 1 pending Space invitation\./)).toBeTruthy(),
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

  it("does not reload an unmounted inbox from the Account page after email verification", async () => {
    window.history.replaceState(null, "", "/console/invitations");
    const { fetchSpy } = mockLifecycle({
      current: { ...member, email_verified: false },
      emailDelivery: true,
      pending: () => 1,
      inbox: () => [receivedInvitation()],
    });
    const inboxCalls = () =>
      fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/space-invitations/received");
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Received invitations" })).toBeTruthy(),
    );
    const link = await waitFor(() =>
      view.getByRole("link", { name: "Verify email in Account & security" }),
    );
    expect(inboxCalls()).toHaveLength(1);

    flush(() => fireEvent.click(link));
    await waitFor(() => expect(window.location.pathname).toBe("/console/account"));
    await verifyEmailOnAccountPage(view);
    await waitFor(() =>
      expect(view.queryByRole("heading", { name: "Verify your email" })).toBeNull(),
    );
    await waitFor(() =>
      expect(
        fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/config").length,
      ).toBeGreaterThanOrEqual(2),
    );
    await new Promise((done) => setTimeout(done, 0));
    flush();
    expect(inboxCalls()).toHaveLength(1);

    flush(() => fireEvent.click(view.getByRole("link", { name: /^Invitations/ })));
    await waitFor(() => expect(window.location.pathname).toBe("/console/invitations"));
    await waitFor(() => expect(view.getByText("Work")).toBeTruthy());
    expect(inboxCalls()).toHaveLength(2);
  });

  it("does not let a late inbox read set an earlier Account's pending badge after a switch", async () => {
    window.history.replaceState(null, "", "/console/invitations");
    const gate = deferred();
    const { fetchSpy } = mockLifecycle({
      current: operator,
      pending: (account) => (account.is_operator ? 2 : 0),
      inboxGate: (read) => (read === 1 ? gate.promise : undefined),
      inbox: () => [
        receivedInvitation(),
        receivedInvitation({ id: "inv-2", space_name: "Home" }),
        receivedInvitation({ id: "inv-3", space_name: "Lab" }),
      ],
    });
    const inboxCalls = () =>
      fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/space-invitations/received");
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(inboxCalls()).toHaveLength(1));
    expect(view.getByRole("link", { name: /^Invitations/ }).textContent).toContain("2");

    flush(() => fireEvent.click(view.getByRole("button", { name: "Sign out" })));
    await waitFor(() => expect(view.getByLabelText("Email")).toBeTruthy());
    await signIn(view, member.email ?? "");
    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.queryByRole("link", { name: /^Invitations/ })).toBeNull();

    gate.resolve();
    await new Promise((done) => setTimeout(done, 0));
    flush();

    expect(view.queryByRole("link", { name: /^Invitations/ })).toBeNull();
    expect(view.baseElement.querySelector(".console__nav-count")).toBeNull();
  });

  it("updates the pending badge from the same Account's inbox", async () => {
    window.history.replaceState(null, "", "/console/invitations");
    const { fetchSpy } = mockLifecycle({
      current: member,
      pending: () => 2,
      inbox: () => [receivedInvitation(), receivedInvitation({ id: "inv-2", space_name: "Home" })],
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByText("Work")).toBeTruthy());
    expect(view.getByText("Home")).toBeTruthy();
    expect(view.getByRole("link", { name: /^Invitations/ }).textContent).toContain("2");

    const decline = view.getAllByRole("button", { name: "Decline" })[0];
    if (!decline) throw new Error("the Decline action is missing");
    flush(() => fireEvent.click(decline));
    await waitFor(() => expect(view.queryByText("Work")).toBeNull());
    await waitFor(() =>
      expect(view.getByRole("link", { name: /^Invitations/ }).textContent).toContain("1"),
    );
    expect(view.getByRole("link", { name: /^Invitations/ }).textContent).not.toContain("2");
    expect(
      fetchSpy.mock.calls.some(
        ([url, init]) =>
          String(url) === "/api/host/space-invitations/received/inv-1/decline" &&
          init?.method === "POST",
      ),
    ).toBe(true);
  });

  it("keeps the first-space card hidden until the new Account's list read succeeds", async () => {
    window.history.replaceState(null, "", "/console/spaces");
    const gate = deferred();
    mockLifecycle({
      current: null,
      spaces: () => [],
      spacesGate: (read) => (read === 1 ? gate.promise : undefined),
    });
    const view = render(() => <ConsoleApp />);

    await signIn(view, member.email ?? "");
    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.queryByText("No Space yet. Create one to get started.")).toBeNull();
    expect(view.queryByRole("button", { name: "Create and start" })).toBeNull();
    expect(view.baseElement.querySelector(".host__create")).toBeNull();

    gate.resolve();
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Create and start" })).toBeTruthy(),
    );
    expect(view.getByLabelText<HTMLInputElement>("Name").value).toBe("Member's Space");
  });

  it("never turns a failed Spaces read into a creatable empty state", async () => {
    window.history.replaceState(null, "", "/console/spaces");
    mockLifecycle({
      current: member,
      spacesFailure: () => new Error("Spaces are unavailable"),
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByText("Spaces are unavailable")).toBeTruthy());
    expect(view.queryByText("No Space yet. Create one to get started.")).toBeNull();
    expect(view.queryByRole("button", { name: "Create and start" })).toBeNull();
    expect(view.baseElement.querySelector(".host__create")).toBeNull();
  });

  it("discards a Spaces listing that answers after an Account switch", async () => {
    window.history.replaceState(null, "", "/console/spaces");
    const gate = deferred();
    const { fetchSpy } = mockLifecycle({
      current: null,
      pending: () => 0,
      spaces: (account) => (account.is_operator ? [operatorSpace] : [memberSpace]),
      spacesGate: (read) => (read === 1 ? gate.promise : undefined),
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByLabelText("Email")).toBeTruthy());
    await signIn(view, operator.email ?? "");
    await waitFor(() =>
      expect(fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/spaces")).toBe(true),
    );
    await waitFor(() => expect(view.getByRole("button", { name: "Sign out" })).toBeTruthy());
    expect(view.queryByRole("button", { name: "Create and start" })).toBeNull();
    expect(view.queryByText("No Space yet. Create one to get started.")).toBeNull();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Sign out" })));
    await waitFor(() => expect(view.getByLabelText("Email")).toBeTruthy());
    await signIn(view, member.email ?? "");
    await waitFor(() => expect(view.getByText("Member Home")).toBeTruthy());
    expect(view.queryByText("Operator Lab")).toBeNull();
    expect(view.queryByRole("button", { name: "Create and start" })).toBeNull();

    gate.resolve();
    await new Promise((done) => setTimeout(done, 0));
    flush();

    expect(view.getByText("Member Home")).toBeTruthy();
    expect(view.queryByText("Operator Lab")).toBeNull();
    expect(view.queryByRole("button", { name: "Create and start" })).toBeNull();
  });

  it("stops the joined Account flow when the post-join config read is superseded", async () => {
    window.history.replaceState(null, "", "/invite#invite-secret");
    const { fetchSpy } = mockLifecycle({
      current: null,
      redeemAccount: member,
      pending: (account) => (account.id === member.id ? 1 : 0),
      configAccount: (read) => (read === 2 ? null : undefined),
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

    await waitFor(() => expect(view.getByLabelText("Email")).toBeTruthy());
    await new Promise((done) => setTimeout(done, 0));
    flush();

    expect(fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/spaces")).toHaveLength(
      0,
    );
    expect(view.baseElement.textContent).not.toContain("Your Account is ready.");
  });
});
