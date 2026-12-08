import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import { dateTimeLabel } from "@/shared/lib/format";
import HostApp from "./HostApp";

interface TestAccount {
  id: string;
  email: string;
  email_verified: boolean;
  display_name: string;
  is_operator: boolean;
  space_quota: number;
}

interface TestAdminAccount extends TestAccount {
  status: string;
}

interface TestAdminSpace {
  id: string;
  owner_account_id: string;
  address: string;
  name: string;
  owner_email: string;
  status: string;
  role?: "owner" | "admin" | "member";
  deleted_at?: number;
}

interface TestSpaceMember {
  account_id: string;
  email: string;
  display_name: string;
  role: string;
  joined_at: number;
}

interface TestSpaceInvitation {
  id: string;
  created_by: string;
  created_at: number;
  expires_at: number;
  used_at: number | null;
  revoked_at: number | null;
  status: "pending" | "used" | "expired" | "revoked";
}

const emptyDepartureImpact = {
  owned_bots: 0,
  shared_bots: 0,
  affected_other_standing_work: 0,
  shared_pages_to_archive: 0,
  private_pages_deleted: 0,
  groups_needing_successor: 0,
};

const locationDescriptor = Object.getOwnPropertyDescriptor(window, "location");
const clipboardDescriptor = Object.getOwnPropertyDescriptor(navigator, "clipboard");

afterEach(() => {
  if (locationDescriptor) {
    Object.defineProperty(window, "location", locationDescriptor);
  } else {
    Reflect.deleteProperty(window, "location");
  }
  if (clipboardDescriptor) {
    Object.defineProperty(navigator, "clipboard", clipboardDescriptor);
  } else {
    Reflect.deleteProperty(navigator, "clipboard");
  }
  cleanup();
  vi.restoreAllMocks();
  window.history.replaceState(null, "", "/");
  setLocale("en-US");
});

function answer(body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { "content-type": "application/json" },
  });
}

function failure(
  status: number,
  message: string,
  code = "refused",
  account?: TestAccount,
): Response {
  return new Response(JSON.stringify({ code, message, ...(account ? { account } : {}) }), {
    status,
    headers: { "content-type": "application/json" },
  });
}

function mockLocationAssign(): ReturnType<typeof vi.fn> {
  const assign = vi.fn();
  Object.defineProperty(window, "location", {
    configurable: true,
    value: {
      href: window.location.href,
      origin: window.location.origin,
      pathname: window.location.pathname,
      search: window.location.search,
      hash: window.location.hash,
      assign,
    },
  });
  return assign;
}

function mockClipboard(): ReturnType<typeof vi.fn> {
  const writeText = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText },
  });
  return writeText;
}

function mockHostApi(options: {
  account?: TestAccount | null;
  loginAccount?: TestAccount;
  redeemAccount?: TestAccount;
  quota: number;
  consumed?: boolean;
  emailVerification?: boolean;
  emailVerificationFailures?: number;
  passwordRequestStatus?: number;
  passwordResetGate?: Promise<void>;
  accounts?: TestAdminAccount[];
  spaces?: TestAdminSpace[];
  spaceDeleteStatus?: number;
  spaceDeleteCode?: string;
  spaceDeleteFailure?: Error;
  spaceDeleteGate?: Promise<void>;
  spaceEnterUrl?: string;
  spaceEnterStatus?: number;
  spaceEnterFailure?: Error;
  spaceEnterGate?: Promise<void>;
  spaceLeaveStatus?: number;
  spaceLeaveFailure?: Error;
  spaceLeaveGate?: Promise<void>;
  spaceLeaveImpact?: unknown;
  spaceLeaveImpactStatuses?: number[];
  spaceLeaveImpactGate?: Promise<void>;
  spaceMembers?: TestSpaceMember[];
  spaceMembersStatus?: number;
  spaceMembersFailure?: Error;
  spaceMembersGate?: Promise<void>;
  spaceMemberRemoveStatus?: number;
  spaceMemberRemoveCode?: string;
  spaceMemberRemoveFailure?: Error;
  spaceMemberRemoveGate?: Promise<void>;
  spaceMemberRemoveImpact?: unknown;
  spaceMemberRemoveImpactStatuses?: number[];
  spaceMemberRemoveImpactGate?: Promise<void>;
  spaceInvitations?: TestSpaceInvitation[];
  spaceInvitationsStatus?: number;
  spaceInvitationsFailure?: Error;
  spaceInvitationsGate?: Promise<void>;
  spaceInviteRevokeStatus?: number;
  spaceInviteRevokeCode?: string;
  spaceInviteRevokeFailure?: Error;
  spaceInviteRevokeGate?: Promise<void>;
  spaceRestoreStatus?: number;
  spaceRestoreFailure?: Error;
  spaceRestoreGate?: Promise<void>;
  spaceInvitationUrl?: string;
  spaceInviteLookupStatus?: number;
  spaceInviteLookup?: {
    space_name: string;
    space_address: string;
    inviter: string;
    role: "member";
  };
  spaceInviteAcceptStatus?: number;
  spaceInviteAcceptStatuses?: number[];
  spaceInviteAcceptUrl?: string;
  spaceInviteVerifyStatus?: number;
  spaceInviteRegisterStatus?: number;
  spaceInviteRegisterCode?: string;
  spaceInviteRegisterAccount?: TestAccount;
  spaceInviteRegisterUrl?: string;
}) {
  let account = options.account ?? null;
  let accounts = options.accounts ?? [];
  let spaces = options.spaces ?? [];
  let members = options.spaceMembers ?? [];
  let spaceInvitations = options.spaceInvitations ?? [];
  let emailVerificationFailures = options.emailVerificationFailures ?? 0;
  const spaceInviteAcceptStatuses = [...(options.spaceInviteAcceptStatuses ?? [])];
  const spaceLeaveImpactStatuses = [...(options.spaceLeaveImpactStatuses ?? [])];
  const spaceMemberRemoveImpactStatuses = [...(options.spaceMemberRemoveImpactStatuses ?? [])];
  return vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = String(input);
    const method = init?.method ?? "GET";
    if (path === "/api/host/config") {
      return answer({
        initialized: true,
        domain: "example.test",
        origin: "http://localhost:3000",
        email_verification: options.emailVerification ?? false,
        account,
      });
    }
    if (path === "/api/host/login") return answer(options.loginAccount);
    if (path === "/api/host/email/verify/request") return answer({ sent: true });
    if (path === "/api/host/email/verify") {
      if (emailVerificationFailures > 0) {
        emailVerificationFailures -= 1;
        return new Response(
          JSON.stringify({
            code: "invalid_argument",
            message: "the email code is not valid or has expired",
          }),
          { status: 400, headers: { "content-type": "application/json" } },
        );
      }
      const current = options.account ?? options.loginAccount;
      if (!current) throw new Error("email verification requires an Account");
      return answer({ ...current, email_verified: true });
    }
    if (path === "/api/host/invitations/verify") {
      return answer({ verification_required: options.emailVerification ?? false });
    }
    if (path === "/api/host/invitations/redeem") {
      return answer(options.redeemAccount ?? options.loginAccount ?? account);
    }
    if (path === "/api/host/password/request") {
      if (options.passwordRequestStatus === 503) {
        return new Response(
          JSON.stringify({ code: "unavailable", message: "email delivery is not configured" }),
          { status: 503, headers: { "content-type": "application/json" } },
        );
      }
      return answer({ sent: true });
    }
    if (path === "/api/host/password/reset") {
      await options.passwordResetGate;
      return new Response(null, { status: 204 });
    }
    if (path === "/api/host/invitations/lookup") {
      return answer({ quota: options.quota });
    }
    if (path === "/api/host/invitations/accept") {
      const accepted = options.loginAccount ?? account;
      return answer({
        account: accepted
          ? { ...accepted, space_quota: Math.max(accepted.space_quota, options.quota) }
          : null,
        consumed: options.consumed ?? true,
      });
    }
    if (path === "/api/host/spaces") return answer({ spaces });
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/enter") && method === "POST") {
      if (options.spaceEnterFailure) throw options.spaceEnterFailure;
      await options.spaceEnterGate;
      if (options.spaceEnterStatus) {
        return failure(
          options.spaceEnterStatus,
          "the Space is not available",
          options.spaceEnterStatus === 404 ? "not_found" : "forbidden",
        );
      }
      const id = decodeURIComponent(path.slice("/api/host/spaces/".length, -"/enter".length));
      return answer({
        url: options.spaceEnterUrl ?? `https://${id}.example.test/__auth?code=handoff-code`,
      });
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/delete")) {
      if (options.spaceDeleteFailure) throw options.spaceDeleteFailure;
      await options.spaceDeleteGate;
      const status = options.spaceDeleteStatus ?? 204;
      if (status === 204) {
        const id = decodeURIComponent(path.slice("/api/host/spaces/".length, -"/delete".length));
        spaces = spaces.filter((entry) => entry.id !== id);
        return new Response(null, { status: 204 });
      }
      return failure(
        status,
        status === 404 ? "the Space does not exist" : "the confirmation does not match",
        options.spaceDeleteCode ?? (status === 404 ? "not_found" : "confirmation_mismatch"),
      );
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/leave-impact")) {
      await options.spaceLeaveImpactGate;
      const status = spaceLeaveImpactStatuses.shift() ?? 200;
      if (status !== 200) return failure(status, "the departure impact is not available");
      return answer(options.spaceLeaveImpact ?? emptyDepartureImpact);
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/leave")) {
      if (options.spaceLeaveFailure) throw options.spaceLeaveFailure;
      await options.spaceLeaveGate;
      const status = options.spaceLeaveStatus ?? 204;
      if (status === 204) {
        const id = decodeURIComponent(path.slice("/api/host/spaces/".length, -"/leave".length));
        spaces = spaces.filter((entry) => entry.id !== id);
        return new Response(null, { status: 204 });
      }
      if (status === 503) {
        const id = decodeURIComponent(path.slice("/api/host/spaces/".length, -"/leave".length));
        spaces = spaces.filter((entry) => entry.id !== id);
        return failure(503, "你已离开，清理将在后台完成", "cleanup_pending");
      }
      return failure(
        status,
        status === 403
          ? "this Account cannot leave this Space"
          : status === 404
            ? "the Space is not available"
            : "the Space could not be left",
        status === 403 ? "forbidden" : status === 404 ? "not_found" : "refused",
      );
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/remove-impact")) {
      await options.spaceMemberRemoveImpactGate;
      const status = spaceMemberRemoveImpactStatuses.shift() ?? 200;
      if (status !== 200) return failure(status, "the departure impact is not available");
      return answer(options.spaceMemberRemoveImpact ?? emptyDepartureImpact);
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/members")) {
      if (options.spaceMembersFailure) throw options.spaceMembersFailure;
      await options.spaceMembersGate;
      if (options.spaceMembersStatus) {
        return failure(options.spaceMembersStatus, "the member list is not available");
      }
      return answer({ members });
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/remove")) {
      if (options.spaceMemberRemoveFailure) throw options.spaceMemberRemoveFailure;
      await options.spaceMemberRemoveGate;
      const status = options.spaceMemberRemoveStatus ?? 204;
      if (status === 204 || status === 503) {
        const id = decodeURIComponent(
          path.slice("/api/host/spaces/".length, -"/remove".length).split("/")[1] ?? "",
        );
        members = members.filter((entry) => entry.account_id !== id);
      }
      if (status === 204) return new Response(null, { status: 204 });
      if (status === 503) {
        return failure(503, "cleanup will finish in the background", "cleanup_pending");
      }
      return failure(
        status,
        status === 403
          ? "only the Space Owner can remove members"
          : status === 404
            ? "the member is no longer available"
            : "the member could not be removed",
        options.spaceMemberRemoveCode ??
          (status === 403 ? "forbidden" : status === 404 ? "not_found" : "refused"),
      );
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/space-invitations")) {
      if (options.spaceInvitationsFailure) throw options.spaceInvitationsFailure;
      await options.spaceInvitationsGate;
      if (options.spaceInvitationsStatus) {
        return failure(options.spaceInvitationsStatus, "the invitation list is not available");
      }
      return answer({ invitations: spaceInvitations });
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/revoke") && method === "POST") {
      if (options.spaceInviteRevokeFailure) throw options.spaceInviteRevokeFailure;
      await options.spaceInviteRevokeGate;
      const status = options.spaceInviteRevokeStatus ?? 204;
      if (status === 204) {
        const id = decodeURIComponent(
          path.slice("/api/host/spaces/".length, -"/revoke".length).split("/")[1] ?? "",
        );
        spaceInvitations = spaceInvitations.map((entry) =>
          entry.id === id
            ? { ...entry, status: "revoked", revoked_at: 1_700_000_002_000_000 }
            : entry,
        );
        return new Response(null, { status: 204 });
      }
      return failure(
        status,
        status === 404
          ? "no such invitation"
          : status === 409
            ? "the invitation is no longer pending"
            : "the invitation could not be revoked",
        options.spaceInviteRevokeCode ??
          (status === 404 ? "not_found" : status === 409 ? "invitation_not_pending" : "refused"),
      );
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/invitations")) {
      return answer({
        url: options.spaceInvitationUrl ?? "http://localhost:3000/space-invite#space-secret",
        invitation: {
          id: "space-invitation-1",
          space_id: "space-1",
          created_by: account?.id ?? "account-1",
          created_at: 1_700_000_000_000_000,
          expires_at: 1_700_000_900_000_000,
          used_at: null,
          used_by: null,
          revoked_at: null,
        },
      });
    }
    if (path === "/api/host/space-invitations/lookup") {
      if (options.spaceInviteLookupStatus) {
        return failure(
          options.spaceInviteLookupStatus,
          "the invitation is not valid or has expired",
        );
      }
      return answer(
        options.spaceInviteLookup ?? {
          space_name: "Work",
          space_address: "work",
          inviter: "Owner",
          role: "member",
        },
      );
    }
    if (path === "/api/host/space-invitations/verify") {
      if (options.spaceInviteVerifyStatus === 409) {
        return failure(
          409,
          "an Account already uses that email; sign in to accept the invitation",
          "account_exists",
        );
      }
      if (options.spaceInviteVerifyStatus) {
        return failure(
          options.spaceInviteVerifyStatus,
          "the invitation is not valid or has expired",
        );
      }
      return answer({ verification_required: options.emailVerification ?? false });
    }
    if (path === "/api/host/space-invitations/register") {
      const status = options.spaceInviteRegisterStatus;
      if (status === 409) {
        const code = options.spaceInviteRegisterCode ?? "name_taken";
        const created = options.spaceInviteRegisterAccount ?? options.loginAccount ?? account;
        if (code === "name_taken" && created) account = created;
        return failure(
          status,
          code === "name_taken"
            ? "choose another name for this Space"
            : "an Account already uses that email; sign in to accept the invitation",
          code,
          code === "name_taken" && created ? created : undefined,
        );
      }
      if (status) {
        return failure(status, "the invitation is not valid or has expired");
      }
      return answer({
        account: options.spaceInviteRegisterAccount ?? options.loginAccount ?? account,
        url: options.spaceInviteRegisterUrl ?? "https://work.example.test/__auth?code=handoff-code",
      });
    }
    if (path === "/api/host/space-invitations/accept") {
      const status = options.spaceInviteAcceptStatus ?? spaceInviteAcceptStatuses.shift();
      if (status === 409) {
        return failure(status, "choose another name for this Space", "name_taken");
      }
      if (status) {
        return failure(status, "the invitation is not valid or has expired");
      }
      return answer({
        url: options.spaceInviteAcceptUrl ?? "https://work.example.test/__auth?code=handoff-code",
      });
    }
    if (path === "/api/host/invitations") return answer({ invitations: [] });
    if (path === "/api/host/admin/accounts") return answer({ accounts });
    if (path.startsWith("/api/host/admin/accounts/") && method === "PATCH") {
      const id = decodeURIComponent(path.slice("/api/host/admin/accounts/".length));
      const current = accounts.find((entry) => entry.id === id);
      if (!current) throw new Error(`Unknown Account: ${id}`);
      const body = JSON.parse(String(init?.body)) as { disabled: boolean };
      const updated = { ...current, status: body.disabled ? "disabled" : "active" };
      accounts = accounts.map((entry) => (entry.id === id ? updated : entry));
      return answer(updated);
    }
    if (path === "/api/host/admin/spaces") return answer({ spaces });
    if (
      path.startsWith("/api/host/admin/spaces/") &&
      path.endsWith("/restore") &&
      method === "POST"
    ) {
      if (options.spaceRestoreFailure) throw options.spaceRestoreFailure;
      await options.spaceRestoreGate;
      const status = options.spaceRestoreStatus ?? 204;
      const id = decodeURIComponent(
        path.slice("/api/host/admin/spaces/".length, -"/restore".length),
      );
      if (status === 204) {
        spaces = spaces.map((entry) =>
          entry.id === id ? { ...entry, status: "active", deleted_at: undefined } : entry,
        );
        return new Response(null, { status: 204 });
      }
      if (status === 404) spaces = spaces.filter((entry) => entry.id !== id);
      return failure(
        status,
        status === 404 ? "the Space is no longer retained" : "the Space could not be restored",
        status === 404 ? "not_found" : "refused",
      );
    }
    if (path.startsWith("/api/host/admin/spaces/") && method === "PATCH") {
      const id = decodeURIComponent(path.slice("/api/host/admin/spaces/".length));
      const current = spaces.find((entry) => entry.id === id);
      if (!current) throw new Error(`Unknown Space: ${id}`);
      const body = JSON.parse(String(init?.body)) as { disabled: boolean };
      const updated = { ...current, status: body.disabled ? "disabled" : "active" };
      spaces = spaces.map((entry) => (entry.id === id ? updated : entry));
      return answer(updated);
    }
    throw new Error(`Unexpected request: ${path}`);
  });
}

function buttonByText(container: HTMLElement, text: string): HTMLButtonElement | undefined {
  return [...container.querySelectorAll("button")].find(
    (button) => button.textContent?.trim() === text,
  );
}

function rowAction(row: HTMLElement, text: string): HTMLButtonElement | undefined {
  const direct = buttonByText(row, text);
  if (direct) return direct;
  const trigger = row.querySelector<HTMLButtonElement>('[aria-haspopup="menu"]');
  if (!trigger) return undefined;
  if (trigger.getAttribute("aria-expanded") !== "true") flush(() => fireEvent.click(trigger));
  return buttonByText(row.ownerDocument.body, text);
}

function rowMenuItem(row: HTMLElement, text: string): HTMLButtonElement | undefined {
  const trigger = row.querySelector<HTMLButtonElement>('[aria-haspopup="menu"]');
  if (!trigger) return undefined;
  if (trigger.getAttribute("aria-expanded") !== "true") flush(() => fireEvent.click(trigger));
  const menu = document.querySelector<HTMLElement>(".action-menu");
  return menu
    ? Array.from(menu.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')).find(
        (known) => known.textContent?.trim() === text,
      )
    : undefined;
}

function required<T>(value: T | null | undefined, message: string): T {
  if (value === null || value === undefined) throw new Error(message);
  return value;
}

function inputBySelector(container: HTMLElement, selector: string): HTMLInputElement {
  return required(
    container.querySelector<HTMLInputElement>(selector),
    `the input ${selector} is missing`,
  );
}

function formWithInput(container: HTMLElement, selector: string): HTMLFormElement {
  return required(
    inputBySelector(container, selector).closest("form"),
    `the form containing ${selector} is missing`,
  );
}

async function submitLogin(container: HTMLElement, account: TestAccount): Promise<void> {
  await waitFor(() =>
    expect(inputBySelector(container, 'input[autocomplete="current-password"]')).toBeTruthy(),
  );
  const form = formWithInput(container, 'input[autocomplete="current-password"]');
  flush(() =>
    fireEvent.input(inputBySelector(form, 'input[autocomplete="email"]'), {
      target: { value: account.email },
    }),
  );
  flush(() =>
    fireEvent.input(inputBySelector(form, 'input[autocomplete="current-password"]'), {
      target: { value: "correct horse battery" },
    }),
  );
  flush(() => fireEvent.submit(form));
}

async function openSpaceRegistration(container: HTMLElement): Promise<HTMLFormElement> {
  await waitFor(() => expect(buttonByText(container, "Create an account")).toBeTruthy());
  flush(() =>
    fireEvent.click(
      required(
        buttonByText(container, "Create an account"),
        "the Create an account action is missing",
      ),
    ),
  );
  return formWithInput(container, 'input[autocomplete="new-password"]');
}

function rowByText(container: HTMLElement, text: string): HTMLTableRowElement {
  const cell = [...container.querySelectorAll("td")].find((entry) =>
    entry.textContent?.includes(text),
  );
  return required(cell?.closest("tr"), `the row for ${text} is missing`);
}

function spaceRowByText(container: HTMLElement, text: string): HTMLLIElement {
  const row = [...container.querySelectorAll<HTMLLIElement>("li.host__space")].find((entry) =>
    entry.textContent?.includes(text),
  );
  return required(row, `the Space row for ${text} is missing`);
}

function spaceMemberRowByEmail(container: HTMLElement, email: string): HTMLLIElement {
  const row = [...container.querySelectorAll<HTMLLIElement>("li.host__space-member")].find(
    (entry) => entry.textContent?.includes(email),
  );
  return required(row, `the member row for ${email} is missing`);
}

function dialogCloseButton(dialog: HTMLElement): HTMLButtonElement {
  return required(
    dialog.querySelector<HTMLButtonElement>(".dialog__close"),
    "the Close action is missing",
  );
}

describe("HostApp invitations", () => {
  const account: TestAccount = {
    id: "account-1",
    email: "owner@example.test",
    email_verified: true,
    display_name: "Owner",
    is_operator: true,
    space_quota: 2,
  };

  it("signs in from an invite, previews the quota, and accepts the response wrapper", async () => {
    window.history.replaceState(null, "", "/invite#token%2F123");
    const fetchSpy = mockHostApi({ account: null, loginAccount: account, quota: 5 });
    const view = render(() => <HostApp />);

    await waitFor(() =>
      expect(buttonByText(view.container, "Already have an account? Sign in")).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(
        required(
          buttonByText(view.container, "Already have an account? Sign in"),
          "the invitation login switch is missing",
        ),
      ),
    );
    const form = view.container.querySelector("form");
    if (!form) throw new Error("the invitation login form is missing");
    flush(() =>
      fireEvent.input(
        required(
          form.querySelector('input[autocomplete="email"]'),
          "the invitation email field is missing",
        ),
        { target: { value: account.email } },
      ),
    );
    flush(() =>
      fireEvent.input(
        required(
          form.querySelector('input[autocomplete="current-password"]'),
          "the invitation password field is missing",
        ),
        { target: { value: "correct horse battery" } },
      ),
    );
    flush(() => fireEvent.submit(form));

    await waitFor(() => expect(view.container.textContent).toContain("Space quota: 2 to 5"));
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/login",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ email: account.email, password: "correct horse battery" }),
      }),
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/invitations/lookup",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ token: "token/123" }),
      }),
    );
    for (const [url] of fetchSpy.mock.calls) {
      expect(String(url)).not.toContain("token");
    }

    await waitFor(() => expect(buttonByText(view.container, "Accept invitation")).toBeTruthy());
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.container, "Accept invitation"), "the Accept action is missing"),
      ),
    );
    await waitFor(() => expect(view.container.textContent).toContain("Invitation accepted."));
    expect(window.location.pathname).toBe("/");
  });

  it("keeps a sufficient invitation valid without an Accept action", async () => {
    window.history.replaceState(null, "", "/invite#token-123");
    mockHostApi({ account: { ...account, space_quota: 7 }, quota: 5 });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.container.textContent).toContain("Space quota: 7 to 7"));
    expect(view.container.textContent).toContain(
      "Your quota is already high enough. This invitation is still valid.",
    );
    expect(buttonByText(view.container, "Accept invitation")).toBeUndefined();
  });

  it("reports when the acceptance response did not consume the invitation", async () => {
    window.history.replaceState(null, "", "/invite#token-123");
    mockHostApi({ account, quota: 5, consumed: false });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(buttonByText(view.container, "Accept invitation")).toBeTruthy());
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.container, "Accept invitation"), "the Accept action is missing"),
      ),
    );
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Your quota is already high enough. The invitation was not consumed.",
      ),
    );
  });

  it("sends an invitation code and redeems with it when email verification is required", async () => {
    window.history.replaceState(null, "", "/invite#invite-secret");
    const fetchSpy = mockHostApi({
      account: null,
      redeemAccount: account,
      quota: 2,
      emailVerification: true,
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(buttonByText(view.container, "Send code")).toBeTruthy());
    const form = required(view.container.querySelector("form"), "the invitation form is missing");
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="email"]'), {
        target: { value: "member@example.test" },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="name"]'), {
        target: { value: "Member" },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="new-password"]'), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.container, "Send code"), "the Send code action is missing"),
      ),
    );

    await waitFor(() =>
      expect(inputBySelector(view.container, 'input[autocomplete="one-time-code"]')).toBeTruthy(),
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/invitations/verify",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ token: "invite-secret", email: "member@example.test" }),
      }),
    );
    expect(view.container.textContent).toContain("Code sent to member@example.test");

    flush(() =>
      fireEvent.input(inputBySelector(view.container, 'input[autocomplete="one-time-code"]'), {
        target: { value: "654321" },
      }),
    );
    flush(() => fireEvent.submit(form));

    await waitFor(() => expect(view.container.textContent).toContain("Your Account is ready."));
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/invitations/redeem",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({
          token: "invite-secret",
          email: "member@example.test",
          display_name: "Member",
          password: "correct horse battery",
          code: "654321",
        }),
      }),
    );
    for (const [url] of fetchSpy.mock.calls) {
      expect(String(url)).not.toContain("invite-secret");
      expect(String(url)).not.toContain("654321");
    }
    expect(window.location.pathname).toBe("/");
    expect(window.location.hash).toBe("");
  });

  it("redeems without a code when email verification is off", async () => {
    window.history.replaceState(null, "", "/invite#invite-secret");
    const fetchSpy = mockHostApi({
      account: null,
      redeemAccount: account,
      quota: 2,
      emailVerification: false,
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(buttonByText(view.container, "Create account")).toBeTruthy());
    expect(buttonByText(view.container, "Send code")).toBeUndefined();
    const form = required(view.container.querySelector("form"), "the invitation form is missing");
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="email"]'), {
        target: { value: "member@example.test" },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="name"]'), {
        target: { value: "Member" },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="new-password"]'), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(form));

    await waitFor(() => expect(view.container.textContent).toContain("Your Account is ready."));
    expect(view.container.querySelector('input[autocomplete="one-time-code"]')).toBeNull();
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/invitations/redeem",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({
          token: "invite-secret",
          email: "member@example.test",
          display_name: "Member",
          password: "correct horse battery",
        }),
      }),
    );
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/invitations/verify"),
    ).toBe(false);
  });
});

describe("HostApp Space invitation management", () => {
  const account: TestAccount = {
    id: "account-1",
    email: "owner@example.test",
    email_verified: true,
    display_name: "Owner",
    is_operator: false,
    space_quota: 2,
  };
  const space: TestAdminSpace = {
    id: "space-1",
    owner_account_id: account.id,
    address: "work",
    name: "Work",
    owner_email: account.email,
    status: "active",
  };
  const token = "space-secret";
  const invitationUrl = "http://localhost:3000/space-invite#space-secret";
  const handoffUrl = "https://work.example.test/__auth?code=handoff-code";

  it("shows a translated error when the generated link is empty", async () => {
    mockHostApi({ account, quota: 1, spaces: [space], spaceInvitationUrl: "" });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const row = spaceRowByText(view.container, space.name);
    flush(() =>
      fireEvent.click(required(buttonByText(row, "Invite"), "the Invite action is missing")),
    );

    await waitFor(() =>
      expect(view.container.textContent).toContain("The deployment could not answer."),
    );
    expect(view.container.textContent).not.toContain("host.error.generic");
  });

  it("generates, selects, copies, and dismisses a Space invitation URL", async () => {
    const writeText = mockClipboard();
    const fetchSpy = mockHostApi({
      account,
      quota: 1,
      spaces: [space],
      spaceInvitationUrl: invitationUrl,
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.container.textContent).toContain("1 of 2 Spaces");
    const row = spaceRowByText(view.container, space.name);
    const invite = required(buttonByText(row, "Invite"), "the Invite action is missing");
    flush(() => fireEvent.click(invite));

    await waitFor(() =>
      expect(inputBySelector(view.container, ".host__space-invite-url").value).toBe(invitationUrl),
    );
    const input = inputBySelector(view.container, ".host__space-invite-url");
    await waitFor(() => expect(document.activeElement).toBe(input));
    expect(view.container.textContent).toContain(
      "This link works once and is shown only now. Copy it before leaving this page.",
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/spaces/space-1/invitations",
      expect.objectContaining({ method: "POST", body: JSON.stringify({}) }),
    );

    flush(() =>
      fireEvent.click(
        required(buttonByText(view.container, "Copy link"), "the Copy action is missing"),
      ),
    );
    await waitFor(() => expect(buttonByText(view.container, "Link copied")).toBeTruthy());
    expect(writeText).toHaveBeenCalledWith(invitationUrl);

    flush(() =>
      fireEvent.click(required(buttonByText(view.container, "Done"), "the Done action is missing")),
    );
    expect(view.container.querySelector(".host__space-invite-url")).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(invite));
  });

  it("shows a member Space without owner actions", async () => {
    const fetchSpy = mockHostApi({
      account: { ...account, id: "member-1", email: "member@example.test" },
      quota: 1,
      spaces: [space],
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const row = spaceRowByText(view.container, space.name);
    expect(row.textContent).toContain("Member");
    expect(
      required(buttonByText(row, "Leave Space"), "the Leave Space action is missing").getAttribute(
        "aria-label",
      ),
    ).toBe(`Leave Space ${space.name}`);
    expect(buttonByText(row, "Invite")).toBeUndefined();
    expect(buttonByText(row, "Members")).toBeUndefined();
    expect(buttonByText(row, "Rename")).toBeUndefined();
    expect(buttonByText(row, "Delete Space")).toBeUndefined();
    // A Member has no administration actions, so there is no ellipsis to open.
    expect(row.querySelector('[aria-haspopup="menu"]')).toBeNull();
    expect(required(buttonByText(row, "Open"), "the Open action is missing").disabled).toBe(false);
    expect(fetchSpy.mock.calls.some(([url]) => String(url).endsWith("/invitations"))).toBe(false);
  });

  it("counts only owned Spaces toward a member's zero quota", async () => {
    mockHostApi({
      account: { ...account, id: "member-1", space_quota: 0 },
      quota: 1,
      spaces: [space],
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.container.textContent).toContain("0 of 0 Spaces");
    expect(spaceRowByText(view.container, space.name).textContent).toContain("Member");
  });

  it("disables owner actions while a Space is paused", async () => {
    mockHostApi({
      account,
      quota: 1,
      spaces: [{ ...space, status: "disabled" }],
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const row = spaceRowByText(view.container, space.name);
    expect(row.textContent).toContain("Paused");
    expect(row.querySelector(".host__badge")?.textContent?.trim()).toBe("Paused");
    for (const name of ["Invite", "Open"]) {
      expect(required(buttonByText(row, name), `the ${name} action is missing`).disabled).toBe(
        true,
      );
    }
    expect(required(rowAction(row, "Rename"), "the Rename action is missing").disabled).toBe(true);
    expect(
      required(rowAction(row, "Delete Space"), "the Delete Space action is missing").disabled,
    ).toBe(false);
    expect(required(rowAction(row, "Members"), "the Members action is missing").disabled).toBe(
      false,
    );
  });

  it("looks up a Space invitation and hands off after the signed-in Account joins", async () => {
    window.history.replaceState(null, "", `/space-invite#${token}`);
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({
      account,
      quota: 1,
      spaceInviteAcceptUrl: handoffUrl,
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(buttonByText(view.container, "Join Space")).toBeTruthy());
    expect(view.container.textContent).toContain("Work");
    expect(view.container.textContent).toContain("work.example.test");
    expect(view.container.textContent).toContain("Owner");
    expect(view.container.textContent).toContain("Member");
    expect(view.container.textContent).toContain("Signed in as owner@example.test");
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/space-invitations/lookup",
      expect.objectContaining({ method: "POST", body: JSON.stringify({ token }) }),
    );

    flush(() =>
      fireEvent.click(
        required(buttonByText(view.container, "Join Space"), "the Join action is missing"),
      ),
    );
    await waitFor(() => expect(assign).toHaveBeenCalledWith(handoffUrl));
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/space-invitations/accept",
      expect.objectContaining({ method: "POST", body: JSON.stringify({ token }) }),
    );
    for (const [url] of fetchSpy.mock.calls) {
      expect(String(url)).not.toContain(token);
      expect(new URL(String(url), "http://localhost").search).toBe("");
    }
  });

  it("signs in from a Space invitation and returns to the Join view", async () => {
    window.history.replaceState(null, "", `/space-invite#${token}`);
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({
      account: null,
      loginAccount: account,
      quota: 1,
      spaceInviteAcceptUrl: handoffUrl,
    });
    const view = render(() => <HostApp />);

    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Sign in with an existing Account, or create an Account to join this Space.",
      ),
    );
    const form = formWithInput(view.container, 'input[autocomplete="current-password"]');
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="email"]'), {
        target: { value: account.email },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="current-password"]'), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(form));

    await waitFor(() => expect(buttonByText(view.container, "Join Space")).toBeTruthy());
    expect(view.container.textContent).toContain("Signed in as owner@example.test");
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/login",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ email: account.email, password: "correct horse battery" }),
      }),
    );

    flush(() =>
      fireEvent.click(
        required(buttonByText(view.container, "Join Space"), "the Join action is missing"),
      ),
    );
    await waitFor(() => expect(assign).toHaveBeenCalledWith(handoffUrl));
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/space-invitations/accept",
      expect.objectContaining({ method: "POST", body: JSON.stringify({ token }) }),
    );
    for (const [url] of fetchSpy.mock.calls) {
      expect(String(url)).not.toContain(token);
      expect(new URL(String(url), "http://localhost").search).toBe("");
    }
  });

  it("creates an Account from a Space invitation without email verification", async () => {
    window.history.replaceState(null, "", `/space-invite#${token}`);
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({
      account: null,
      quota: 1,
      emailVerification: false,
      spaceInviteRegisterAccount: account,
      spaceInviteRegisterUrl: handoffUrl,
    });
    const view = render(() => <HostApp />);

    const form = await openSpaceRegistration(view.container);
    expect(buttonByText(view.container, "Send code")).toBeUndefined();
    expect(view.container.querySelector('input[autocomplete="one-time-code"]')).toBeNull();
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="email"]'), {
        target: { value: "member@example.test" },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="name"]'), {
        target: { value: "Member" },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="new-password"]'), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(form));

    await waitFor(() => expect(assign).toHaveBeenCalledWith(handoffUrl));
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/space-invitations/register",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({
          token,
          email: "member@example.test",
          display_name: "Member",
          password: "correct horse battery",
        }),
      }),
    );
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/space-invitations/verify"),
    ).toBe(false);
    for (const [url] of fetchSpy.mock.calls) {
      expect(String(url)).not.toContain(token);
      expect(new URL(String(url), "http://localhost").search).toBe("");
    }
  });

  it("sends a Space invitation code and validates the password and code", async () => {
    window.history.replaceState(null, "", `/space-invite#${token}`);
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({
      account: null,
      quota: 1,
      emailVerification: true,
      spaceInviteRegisterAccount: account,
      spaceInviteRegisterUrl: handoffUrl,
    });
    const view = render(() => <HostApp />);

    const form = await openSpaceRegistration(view.container);
    const registerCalls = () =>
      fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/space-invitations/register");
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="email"]'), {
        target: { value: "member@example.test" },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="name"]'), {
        target: { value: "Member" },
      }),
    );
    const password = inputBySelector(form, 'input[autocomplete="new-password"]');
    flush(() => fireEvent.input(password, { target: { value: "short" } }));
    flush(() => fireEvent.submit(form));
    expect(view.container.textContent).toContain("Use a password with at least 8 characters.");
    expect(registerCalls()).toHaveLength(0);

    flush(() => fireEvent.input(password, { target: { value: "correct horse battery" } }));
    flush(() => fireEvent.submit(form));
    expect(view.container.textContent).toContain(
      "Request a verification code before creating your Account.",
    );
    expect(registerCalls()).toHaveLength(0);
    expect(view.container.querySelector('input[autocomplete="one-time-code"]')).toBeNull();

    flush(() =>
      fireEvent.click(
        required(buttonByText(view.container, "Send code"), "the Send code action is missing"),
      ),
    );
    await waitFor(() =>
      expect(inputBySelector(view.container, 'input[autocomplete="one-time-code"]')).toBeTruthy(),
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/space-invitations/verify",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ token, email: "member@example.test" }),
      }),
    );
    expect(view.container.textContent).toContain("Code sent to member@example.test");

    const code = inputBySelector(view.container, 'input[autocomplete="one-time-code"]');
    flush(() => fireEvent.input(code, { target: { value: "123" } }));
    flush(() => fireEvent.submit(form));
    expect(view.container.textContent).toContain(
      "Enter the 6-digit verification code from your email.",
    );
    expect(registerCalls()).toHaveLength(0);

    flush(() => fireEvent.input(code, { target: { value: "654321" } }));
    flush(() => fireEvent.submit(form));
    await waitFor(() => expect(assign).toHaveBeenCalledWith(handoffUrl));
    expect(registerCalls()).toHaveLength(1);
    expect(registerCalls()[0]?.[1]?.body).toBe(
      JSON.stringify({
        token,
        email: "member@example.test",
        display_name: "Member",
        password: "correct horse battery",
        code: "654321",
      }),
    );
    for (const [url] of fetchSpy.mock.calls) {
      expect(String(url)).not.toContain(token);
      expect(String(url)).not.toContain("member@example.test");
      expect(String(url)).not.toContain("654321");
      expect(new URL(String(url), "http://localhost").search).toBe("");
    }
  });

  it("returns an existing Account to sign in with the email prefilled", async () => {
    window.history.replaceState(null, "", `/space-invite#${token}`);
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({
      account: null,
      quota: 1,
      spaceInviteRegisterStatus: 409,
      spaceInviteRegisterCode: "account_exists",
    });
    const view = render(() => <HostApp />);

    const form = await openSpaceRegistration(view.container);
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="email"]'), {
        target: { value: account.email },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="name"]'), {
        target: { value: "Member" },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="new-password"]'), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(form));

    await waitFor(() =>
      expect(
        inputBySelector(view.container, 'input[autocomplete="current-password"]'),
      ).toBeTruthy(),
    );
    expect(view.container.textContent).toContain(
      "This email already has an Account. Sign in to accept the invitation.",
    );
    expect(inputBySelector(view.container, 'input[autocomplete="email"]').value).toBe(
      account.email,
    );
    expect(view.container.querySelector('input[autocomplete="new-password"]')).toBeNull();
    expect(assign).not.toHaveBeenCalled();
    expect(
      fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/space-invitations/register"),
    ).toHaveLength(1);
  });

  it("uses the Account from a name conflict to retry acceptance with a local name", async () => {
    window.history.replaceState(null, "", `/space-invite#${token}`);
    const assign = mockLocationAssign();
    const created = { ...account, email: "member@example.test", display_name: "Member" };
    const fetchSpy = mockHostApi({
      account: null,
      quota: 1,
      spaceInviteRegisterStatus: 409,
      spaceInviteRegisterCode: "name_taken",
      spaceInviteRegisterAccount: created,
      spaceInviteAcceptUrl: handoffUrl,
    });
    const view = render(() => <HostApp />);

    const form = await openSpaceRegistration(view.container);
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="email"]'), {
        target: { value: created.email },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="name"]'), {
        target: { value: created.display_name },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="new-password"]'), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(form));

    await waitFor(() =>
      expect(inputBySelector(view.container, "#host-space-invite-name").value).toBe("Member"),
    );
    expect(view.container.textContent).toContain(`Signed in as ${created.email}`);
    expect(buttonByText(view.container, "Sign out")).toBeTruthy();
    expect(view.container.textContent).toContain(
      "This Space already has a member with that name. Choose another name.",
    );
    expect(view.container.querySelector('input[autocomplete="new-password"]')).toBeNull();
    const registerCalls = () =>
      fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/space-invitations/register");
    expect(registerCalls()).toHaveLength(1);

    const name = inputBySelector(view.container, "#host-space-invite-name");
    await waitFor(() => expect(document.activeElement).toBe(name));
    flush(() => fireEvent.input(name, { target: { value: "  Second Member  " } }));
    flush(() => fireEvent.submit(formWithInput(view.container, "#host-space-invite-name")));
    await waitFor(() => expect(assign).toHaveBeenCalledWith(handoffUrl));
    expect(registerCalls()).toHaveLength(1);
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/space-invitations/accept",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ token, display_name: "Second Member" }),
      }),
    );
    for (const [url] of fetchSpy.mock.calls) {
      expect(String(url)).not.toContain(token);
      expect(new URL(String(url), "http://localhost").search).toBe("");
    }
  });

  it("retries a Space name conflict with a local display name", async () => {
    setLocale("zh-CN");
    window.history.replaceState(null, "", `/space-invite#${token}`);
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({
      account: { ...account, display_name: "Member" },
      quota: 1,
      spaceInviteAcceptStatuses: [409],
      spaceInviteAcceptUrl: handoffUrl,
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(buttonByText(view.container, "加入 Space")).toBeTruthy());
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.container, "加入 Space"), "the Join action is missing"),
      ),
    );

    await waitFor(() =>
      expect(inputBySelector(view.container, "#host-space-invite-name").value).toBe("Member"),
    );
    const name = inputBySelector(view.container, "#host-space-invite-name");
    expect(view.container.textContent).toContain("这个 Space 已有同名成员，换一个名字");
    await waitFor(() => expect(document.activeElement).toBe(name));
    expect(assign).not.toHaveBeenCalled();
    const acceptCalls = () =>
      fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/space-invitations/accept");
    expect(acceptCalls()).toHaveLength(1);
    expect(acceptCalls()[0]?.[1]?.body).toBe(JSON.stringify({ token }));

    const form = formWithInput(view.container, "#host-space-invite-name");
    flush(() => fireEvent.input(name, { target: { value: "   " } }));
    flush(() => fireEvent.submit(form));
    expect(view.container.textContent).toContain("请输入 1 到 64 个字符的名称。");
    expect(acceptCalls()).toHaveLength(1);
    await waitFor(() => expect(name.disabled).toBe(false));

    flush(() => fireEvent.input(name, { target: { value: "x".repeat(65) } }));
    flush(() => fireEvent.submit(form));
    expect(view.container.textContent).toContain("请输入 1 到 64 个字符的名称。");
    expect(acceptCalls()).toHaveLength(1);
    await waitFor(() => expect(name.disabled).toBe(false));

    flush(() => fireEvent.input(name, { target: { value: "  Second Member  " } }));
    flush(() => fireEvent.submit(form));
    await waitFor(() => expect(assign).toHaveBeenCalledWith(handoffUrl));
    expect(acceptCalls()).toHaveLength(2);
    expect(acceptCalls()[1]?.[1]?.body).toBe(
      JSON.stringify({ token, display_name: "Second Member" }),
    );
    for (const [url] of fetchSpy.mock.calls) {
      expect(String(url)).not.toContain(token);
    }
  });

  it("reports an invalid or expired token without offering Join", async () => {
    window.history.replaceState(null, "", `/space-invite#${token}`);
    const fetchSpy = mockHostApi({
      account,
      quota: 1,
      spaceInviteLookupStatus: 404,
    });
    const view = render(() => <HostApp />);

    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "This invitation is not valid or has expired. Ask the Space Owner for a new link.",
      ),
    );
    expect(buttonByText(view.container, "Join Space")).toBeUndefined();
    expect(view.container.querySelector("form")).toBeNull();
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/space-invitations/lookup",
      expect.objectContaining({ method: "POST", body: JSON.stringify({ token }) }),
    );
    for (const [url] of fetchSpy.mock.calls) {
      expect(String(url)).not.toContain(token);
      expect(new URL(String(url), "http://localhost").search).toBe("");
    }
  });

  it("keeps the token out of navigation when acceptance rejects an expired invitation", async () => {
    window.history.replaceState(null, "", `/space-invite#${token}`);
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({
      account,
      quota: 1,
      spaceInviteAcceptStatus: 400,
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(buttonByText(view.container, "Join Space")).toBeTruthy());
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.container, "Join Space"), "the Join action is missing"),
      ),
    );

    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "This invitation is not valid or has expired. Ask the Space Owner for a new link.",
      ),
    );
    expect(assign).not.toHaveBeenCalled();
    expect(buttonByText(view.container, "Join Space")).toBeUndefined();
    for (const [url] of fetchSpy.mock.calls) {
      expect(String(url)).not.toContain(token);
      expect(new URL(String(url), "http://localhost").search).toBe("");
    }
  });
});

describe("HostApp Space deletion", () => {
  const account: TestAccount = {
    id: "account-1",
    email: "owner@example.test",
    email_verified: true,
    display_name: "Owner",
    is_operator: false,
    space_quota: 2,
  };
  const space: TestAdminSpace = {
    id: "space-1",
    owner_account_id: account.id,
    address: "work",
    name: "Work",
    owner_email: account.email,
    status: "active",
  };

  function openDeleteDialog(container: HTMLElement) {
    const row = spaceRowByText(container, space.name);
    const action = required(rowAction(row, "Delete Space"), "the Delete Space action is missing");
    const trigger = required(
      row.querySelector<HTMLButtonElement>('[aria-haspopup="menu"]'),
      "the Space actions trigger is missing",
    );
    flush(() => fireEvent.click(action));
    const dialog = required(
      container.querySelector<HTMLElement>('[role="dialog"]'),
      "the Space deletion dialog is missing",
    );
    return { trigger, dialog };
  }

  it("names the Space rename field for the row it renames", async () => {
    mockHostApi({ account, quota: 1, spaces: [space] });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const row = spaceRowByText(view.container, space.name);
    flush(() =>
      fireEvent.click(required(rowAction(row, "Rename"), "the Rename action is missing")),
    );
    const input = required(
      row.querySelector<HTMLInputElement>(".host__rename .input"),
      "the rename field is missing",
    );
    expect(input.getAttribute("aria-label")).toBe(`New name for ${space.name}`);
  });

  it("shows the Owner a named Delete Space action", async () => {
    mockHostApi({ account, quota: 1, spaces: [space] });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const remove = required(
      rowAction(spaceRowByText(view.container, space.name), "Delete Space"),
      "the Delete Space action is missing",
    );
    expect(remove.getAttribute("aria-label")).toBe("Delete Space Work");
    expect(buttonByText(spaceRowByText(view.container, space.name), "Leave Space")).toBeUndefined();
    expect(view.container.querySelector('[role="dialog"]')).toBeNull();
  });

  it("closes the Space actions menu with Escape through the Host's dispatcher", async () => {
    mockHostApi({ account, quota: 1, spaces: [space] });
    const view = render(() => <HostApp />);
    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const row = spaceRowByText(view.container, space.name);
    const trigger = required(
      row.querySelector<HTMLButtonElement>('[aria-haspopup="menu"]'),
      "the actions trigger is missing",
    );
    flush(() => fireEvent.click(trigger));
    expect(document.querySelector(".action-menu")).toBeTruthy();

    // The Host entry has no signed-in route; its own dispatcher must deliver
    // Escape to the shared shortcut layer the menu registered.
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(document.querySelector(".action-menu")).toBeNull());
  });

  it("opens on the name field and returns focus after Cancel and Escape", async () => {
    mockHostApi({ account, quota: 1, spaces: [space] });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const first = openDeleteDialog(view.container);
    expect(first.dialog.getAttribute("aria-modal")).toBe("true");
    expect(first.dialog.textContent).toContain("Delete Work?");
    expect(first.dialog.textContent).toContain("stops the Space immediately");
    expect(first.dialog.textContent).toContain("frees one Space from your quota");
    expect(first.dialog.textContent).toContain("address stays reserved");
    expect(first.dialog.textContent).toContain("an Operator may restore it within 7 days");
    const name = inputBySelector(first.dialog, "#host-space-delete-name");
    await waitFor(() => expect(document.activeElement).toBe(name));

    flush(() =>
      fireEvent.click(
        required(buttonByText(first.dialog, "Cancel"), "the Cancel action is missing"),
      ),
    );
    expect(view.container.querySelector('[role="dialog"]')).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(first.trigger));

    const second = openDeleteDialog(view.container);
    flush(() =>
      fireEvent.keyDown(inputBySelector(second.dialog, "#host-space-delete-name"), {
        key: "Escape",
      }),
    );
    expect(view.container.querySelector('[role="dialog"]')).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(second.trigger));
  });

  it("refuses a mismatched name without sending a request", async () => {
    const fetchSpy = mockHostApi({ account, quota: 1, spaces: [space] });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const { dialog } = openDeleteDialog(view.container);
    const name = inputBySelector(dialog, "#host-space-delete-name");
    flush(() => fireEvent.input(name, { target: { value: "work" } }));
    flush(() => fireEvent.submit(formWithInput(dialog, "#host-space-delete-name")));

    await waitFor(() =>
      expect(dialog.textContent).toContain(
        "The name does not match. Type Work exactly to confirm.",
      ),
    );
    expect(name.getAttribute("aria-invalid")).toBe("true");
    expect(document.activeElement).toBe(name);
    expect(fetchSpy.mock.calls.filter(([url]) => String(url).endsWith("/delete"))).toHaveLength(0);
    expect(view.container.textContent).toContain("1 of 2 Spaces");
  });

  it("deletes the exact named Space, updates quota, and prevents a double submit", async () => {
    let release: (() => void) | undefined;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const fetchSpy = mockHostApi({
      account,
      quota: 1,
      spaces: [space],
      spaceDeleteGate: gate,
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.container.textContent).toContain("1 of 2 Spaces"));
    const { dialog } = openDeleteDialog(view.container);
    const name = inputBySelector(dialog, "#host-space-delete-name");
    flush(() => fireEvent.input(name, { target: { value: space.name } }));
    flush(() => fireEvent.submit(formWithInput(dialog, "#host-space-delete-name")));

    const confirm = required(
      buttonByText(dialog, "Deleting…"),
      "the busy Delete Space action is missing",
    );
    await waitFor(() => expect(confirm.disabled).toBe(true));
    expect(name.disabled).toBe(true);
    release?.();

    await waitFor(() => expect(view.container.querySelector('[role="dialog"]')).toBeNull());
    expect(
      [...view.container.querySelectorAll<HTMLLIElement>("li.host__space")].some((row) =>
        row.textContent?.includes(space.name),
      ),
    ).toBe(false);
    expect(view.container.textContent).toContain("0 of 2 Spaces");
    expect(view.container.textContent).toContain(
      "Work was deleted. An Operator may restore it within 7 days; after that its data is removed.",
    );
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("heading", { name: "Your Spaces" })),
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/spaces/space-1/delete",
      expect.objectContaining({
        method: "POST",
        credentials: "same-origin",
        headers: {
          "content-type": "application/json",
          Origin: window.location.origin,
        },
        body: JSON.stringify({ name: space.name }),
      }),
    );
    expect(fetchSpy.mock.calls.filter(([url]) => String(url).endsWith("/delete"))).toHaveLength(1);
  });

  it("keeps the dialog and confirmation after a server name mismatch", async () => {
    mockHostApi({
      account,
      quota: 1,
      spaces: [space],
      spaceDeleteStatus: 400,
      spaceDeleteCode: "confirmation_mismatch",
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const { dialog } = openDeleteDialog(view.container);
    const name = inputBySelector(dialog, "#host-space-delete-name");
    flush(() => fireEvent.input(name, { target: { value: space.name } }));
    flush(() => fireEvent.submit(formWithInput(dialog, "#host-space-delete-name")));

    await waitFor(() =>
      expect(dialog.textContent).toContain(
        "The name does not match. Type Work exactly to confirm.",
      ),
    );
    expect(view.container.querySelector('[role="dialog"]')).toBe(dialog);
    expect(name.value).toBe(space.name);
    expect(document.activeElement).toBe(name);
    expect(view.container.textContent).toContain("1 of 2 Spaces");
    await waitFor(() =>
      expect(
        required(buttonByText(dialog, "Delete Space"), "the Delete Space action is missing")
          .disabled,
      ).toBe(false),
    );
  });

  it("offers a refresh when the Space no longer exists", async () => {
    mockHostApi({
      account,
      quota: 1,
      spaces: [space],
      spaceDeleteStatus: 404,
      spaceDeleteCode: "not_found",
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const { dialog } = openDeleteDialog(view.container);
    const name = inputBySelector(dialog, "#host-space-delete-name");
    flush(() => fireEvent.input(name, { target: { value: space.name } }));
    flush(() => fireEvent.submit(formWithInput(dialog, "#host-space-delete-name")));

    await waitFor(() =>
      expect(dialog.textContent).toContain(
        "This Space no longer exists. Refresh the page to see your current Spaces.",
      ),
    );
    expect(view.container.querySelector('[role="dialog"]')).toBe(dialog);
    expect(buttonByText(dialog, "Refresh")).toBeTruthy();
    expect(buttonByText(dialog, "Delete Space")).toBeUndefined();
    expect(view.container.textContent).toContain("1 of 2 Spaces");
  });

  it("keeps the dialog and confirmation after a network failure", async () => {
    mockHostApi({
      account,
      quota: 1,
      spaces: [space],
      spaceDeleteFailure: new TypeError("Failed to fetch"),
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const { dialog } = openDeleteDialog(view.container);
    const name = inputBySelector(dialog, "#host-space-delete-name");
    flush(() => fireEvent.input(name, { target: { value: space.name } }));
    flush(() => fireEvent.submit(formWithInput(dialog, "#host-space-delete-name")));

    await waitFor(() =>
      expect(dialog.textContent).toContain("The Space could not be deleted. Try again."),
    );
    expect(view.container.querySelector('[role="dialog"]')).toBe(dialog);
    expect(name.value).toBe(space.name);
    expect(view.container.textContent).toContain("1 of 2 Spaces");
    await waitFor(() =>
      expect(
        required(buttonByText(dialog, "Delete Space"), "the Delete Space action is missing")
          .disabled,
      ).toBe(false),
    );
  });
});

describe("HostApp Space leaving", () => {
  const account: TestAccount = {
    id: "member-1",
    email: "member@example.test",
    email_verified: true,
    display_name: "Member",
    is_operator: false,
    space_quota: 2,
  };
  const space: TestAdminSpace = {
    id: "space-1",
    owner_account_id: "owner-1",
    address: "work",
    name: "Work",
    owner_email: "owner@example.test",
    status: "active",
  };

  function openLeaveDialog(container: HTMLElement) {
    const trigger = required(
      buttonByText(spaceRowByText(container, space.name), "Leave Space"),
      "the Leave Space action is missing",
    );
    flush(() => fireEvent.click(trigger));
    const dialog = required(
      container.querySelector<HTMLElement>('[role="dialog"]'),
      "the Space leaving dialog is missing",
    );
    return { trigger, dialog };
  }

  it("opens on Cancel, traps focus, and returns focus after Cancel and Escape", async () => {
    mockHostApi({ account, quota: 1, spaces: [space] });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const first = openLeaveDialog(view.container);
    expect(first.dialog.getAttribute("aria-modal")).toBe("true");
    expect(first.dialog.textContent).toContain("Leave Work?");
    expect(first.dialog.textContent).toContain("access to this Space immediately");
    expect(first.dialog.textContent).toContain("personal Bots, work, credentials, and Computers");
    expect(first.dialog.textContent).toContain("Shared Pages move to the Space Owner");
    expect(first.dialog.textContent).toContain("new invitation to return");
    const cancel = required(buttonByText(first.dialog, "Cancel"), "the Cancel action is missing");
    const confirm = required(
      buttonByText(first.dialog, "Leave Space"),
      "the confirmation action is missing",
    );
    expect(confirm.classList.contains("btn--danger")).toBe(true);
    await waitFor(() => expect(document.activeElement).toBe(cancel));

    confirm.focus();
    flush(() => fireEvent.keyDown(confirm, { key: "Tab" }));
    expect(document.activeElement).toBe(
      required(first.dialog.querySelector(".dialog__close"), "the Close action is missing"),
    );

    flush(() => fireEvent.click(cancel));
    expect(view.container.querySelector('[role="dialog"]')).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(first.trigger));

    const second = openLeaveDialog(view.container);
    flush(() =>
      fireEvent.keyDown(required(buttonByText(second.dialog, "Cancel"), "Cancel is missing"), {
        key: "Escape",
      }),
    );
    expect(view.container.querySelector('[role="dialog"]')).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(second.trigger));
  });

  it("leaves the exact Space, keeps quota unchanged, and prevents a double submit", async () => {
    let release: (() => void) | undefined;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const fetchSpy = mockHostApi({
      account,
      quota: 1,
      spaces: [space],
      spaceLeaveGate: gate,
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.container.textContent).toContain("0 of 2 Spaces"));
    const { dialog } = openLeaveDialog(view.container);
    const form = required(dialog.querySelector("form"), "the leaving form is missing");
    flush(() => fireEvent.submit(form));

    const confirm = required(
      buttonByText(dialog, "Leaving…"),
      "the busy Leave Space action is missing",
    );
    await waitFor(() => expect(confirm.disabled).toBe(true));
    expect(dialog.getAttribute("aria-busy")).toBe("true");
    flush(() => fireEvent.keyDown(confirm, { key: "Escape" }));
    expect(view.container.querySelector('[role="dialog"]')).toBe(dialog);
    flush(() => fireEvent.submit(form));
    expect(fetchSpy.mock.calls.filter(([url]) => String(url).endsWith("/leave"))).toHaveLength(1);
    release?.();

    await waitFor(() => expect(view.container.querySelector('[role="dialog"]')).toBeNull());
    expect(
      [...view.container.querySelectorAll<HTMLLIElement>("li.host__space")].some((row) =>
        row.textContent?.includes(space.name),
      ),
    ).toBe(false);
    expect(view.container.textContent).toContain("0 of 2 Spaces");
    expect(view.container.textContent).toContain("Work was removed from Your Spaces.");
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("heading", { name: "Your Spaces" })),
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/spaces/space-1/leave",
      expect.objectContaining({
        method: "POST",
        credentials: "same-origin",
        headers: { Origin: window.location.origin },
        body: undefined,
      }),
    );
  });

  it("loads a count-only Leave impact without disabling confirmation", async () => {
    let release: (() => void) | undefined;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const fetchSpy = mockHostApi({
      account,
      quota: 1,
      spaces: [space],
      spaceLeaveImpactGate: gate,
      spaceLeaveImpact: {
        owned_bots: 2,
        shared_bots: 1,
        affected_other_standing_work: 3,
        shared_pages_to_archive: 4,
        private_pages_deleted: 5,
        groups_needing_successor: 6,
        private_titles: ["Private payroll title"],
        bot_names: ["Secret Bot"],
      },
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.container.textContent).toContain("0 of 2 Spaces"));
    const { dialog } = openLeaveDialog(view.container);
    const loading = required(
      dialog.querySelector<HTMLElement>('[role="status"]'),
      "the impact loading status is missing",
    );
    expect(loading.textContent).toContain("Loading impact…");
    expect(required(buttonByText(dialog, "Leave Space"), "Leave Space is missing").disabled).toBe(
      false,
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/spaces/space-1/leave-impact",
      expect.objectContaining({ method: "GET", credentials: "same-origin", body: undefined }),
    );
    release?.();

    await waitFor(() => expect(dialog.textContent).toContain("Leaving will affect:"));
    for (const summary of [
      "Owned Bots: 2",
      "Shared Bots other Members use: 1",
      "Standing Work items other Members created on those Bots affected: 3",
      "Shared Pages to archive as read-only: 4",
      "Private Pages to delete: 5",
      "Groups needing an in-Group successor: 6",
    ]) {
      expect(dialog.textContent).toContain(summary);
    }
    expect(dialog.querySelector('[role="status"]')?.textContent).toContain("Leaving will affect:");
    expect(dialog.textContent).not.toContain("Private payroll title");
    expect(dialog.textContent).not.toContain("Secret Bot");
  });

  it("keeps Leave available when impact loading fails and retries the preview", async () => {
    const fetchSpy = mockHostApi({
      account,
      quota: 1,
      spaces: [space],
      spaceLeaveImpactStatuses: [503],
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.container.textContent).toContain("0 of 2 Spaces"));
    const { dialog } = openLeaveDialog(view.container);
    await waitFor(() => expect(dialog.textContent).toContain("The impact is unknown."));
    expect(required(buttonByText(dialog, "Leave Space"), "Leave Space is missing").disabled).toBe(
      false,
    );

    flush(() => fireEvent.click(required(buttonByText(dialog, "Try again"), "Retry is missing")));
    await waitFor(() =>
      expect(dialog.textContent).toContain("No Bots, Pages, or Groups will be affected."),
    );
    expect(
      fetchSpy.mock.calls.filter(([url]) => String(url).endsWith("/leave-impact")),
    ).toHaveLength(2);

    flush(() =>
      fireEvent.click(required(buttonByText(dialog, "Leave Space"), "Leave Space is missing")),
    );
    await waitFor(() => expect(view.container.querySelector('[role="dialog"]')).toBeNull());
    expect(view.container.textContent).toContain("Work was removed from Your Spaces.");
  });

  it("treats cleanup_pending as a successful leave and removes the row", async () => {
    mockHostApi({ account, quota: 1, spaces: [space], spaceLeaveStatus: 503 });
    const view = render(() => <HostApp />);
    await waitFor(() => expect(view.container.textContent).toContain("0 of 2 Spaces"));
    const { dialog } = openLeaveDialog(view.container);
    const form = required(dialog.querySelector("form"), "the leaving form is missing");
    flush(() => fireEvent.submit(form));
    await waitFor(() => expect(view.container.querySelector('[role="dialog"]')).toBeNull());
    expect(
      [...view.container.querySelectorAll<HTMLLIElement>("li.host__space")].some((row) =>
        row.textContent?.includes(space.name),
      ),
    ).toBe(false);
    expect(view.container.textContent).toContain(
      "You left; cleanup will finish in the background.",
    );
  });

  const failures: Array<{
    name: string;
    options: { spaceLeaveStatus?: number; spaceLeaveFailure?: Error };
    message: string;
    clearsConfirmation?: boolean;
  }> = [
    {
      name: "403",
      options: { spaceLeaveStatus: 403 },
      message: "This Account cannot leave this Space.",
    },
    {
      name: "404",
      options: { spaceLeaveStatus: 404 },
      message: "This Space is no longer available. Refresh the page and try again.",
    },
    {
      name: "network failure",
      options: { spaceLeaveFailure: new TypeError("Failed to fetch") },
      message: "The Space could not be left. Try again.",
    },
  ];

  it.each(failures)("keeps the dialog and Space after a $name", async ({ options, message }) => {
    const fetchSpy = mockHostApi({ account, quota: 1, spaces: [space], ...options });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const { dialog } = openLeaveDialog(view.container);
    const form = required(dialog.querySelector("form"), "the leaving form is missing");
    flush(() => fireEvent.submit(form));

    await waitFor(() => expect(dialog.textContent).toContain(message));
    expect(view.container.querySelector('[role="dialog"]')).toBe(dialog);
    expect(spaceRowByText(view.container, space.name).textContent).toContain("Work");
    expect(view.container.textContent).toContain("0 of 2 Spaces");
    const confirm = required(
      buttonByText(dialog, "Leave Space"),
      "the Leave Space action is missing",
    );
    await waitFor(() => expect(confirm.disabled).toBe(false));
    expect(document.activeElement).toBe(confirm);
    expect(fetchSpy.mock.calls.filter(([url]) => String(url).endsWith("/leave"))).toHaveLength(1);
  });

  it("localizes the member action and confirmation in Chinese", async () => {
    setLocale("zh-CN");
    mockHostApi({ account, quota: 1, spaces: [space] });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "你的 Spaces" })).toBeTruthy());
    const leave = required(
      buttonByText(spaceRowByText(view.container, space.name), "离开 Space"),
      "the localized Leave Space action is missing",
    );
    expect(leave.getAttribute("aria-label")).toBe("离开 Space Work");
    flush(() => fireEvent.click(leave));
    const dialog = required(
      view.container.querySelector<HTMLElement>('[role="dialog"]'),
      "the localized leaving dialog is missing",
    );
    expect(dialog.textContent).toContain("离开 Work？");
    expect(dialog.textContent).toContain("个人 Bot、工作、凭据和 Computer");
    expect(dialog.textContent).toContain("共享 Page 将移交给 Space 所有者");
    expect(dialog.textContent).toContain("新的邀请才能回来");
    await waitFor(() => expect(dialog.textContent).toContain("离开将影响："));
    expect(dialog.textContent).toContain("不会影响任何 Bot、页面或群组");
  });
});

describe("HostApp Space members", () => {
  const account: TestAccount = {
    id: "account-1",
    email: "owner@example.test",
    email_verified: true,
    display_name: "Owner",
    is_operator: false,
    space_quota: 2,
  };
  const space: TestAdminSpace = {
    id: "space-1",
    owner_account_id: account.id,
    address: "work",
    name: "Work",
    owner_email: account.email,
    status: "active",
  };
  const ownerMember: TestSpaceMember = {
    account_id: account.id,
    email: account.email,
    display_name: account.display_name,
    role: "owner",
    joined_at: 1_700_000_000_000_000,
  };
  const member: TestSpaceMember = {
    account_id: "member-1",
    email: "member@example.test",
    display_name: "Member",
    role: "member",
    joined_at: 1_700_000_001_000_000,
  };

  function openMembersDialog(container: HTMLElement) {
    const row = spaceRowByText(container, space.name);
    const action = required(rowAction(row, "Members"), "the Members action is missing");
    const trigger = required(
      row.querySelector<HTMLButtonElement>('[aria-haspopup="menu"]'),
      "the Space actions trigger is missing",
    );
    flush(() => fireEvent.click(action));
    const dialog = required(
      container.querySelector<HTMLElement>('[role="dialog"]'),
      "the Space members dialog is missing",
    );
    return { trigger, dialog };
  }

  async function openLoadedMembersDialog(container: HTMLElement) {
    const opened = openMembersDialog(container);
    await waitFor(() => expect(opened.dialog.textContent).toContain(member.email));
    return opened;
  }

  it("shows the Owner a named Members action without loading the roster early", async () => {
    const fetchSpy = mockHostApi({
      account,
      quota: 1,
      spaces: [space],
      spaceMembers: [ownerMember, member],
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const members = required(
      rowAction(spaceRowByText(view.container, space.name), "Members"),
      "the Members action is missing",
    );
    expect(members.getAttribute("aria-label")).toBe("Manage members of Work");
    expect(members.disabled).toBe(false);
    expect(fetchSpy.mock.calls.some(([url]) => String(url).endsWith("/members"))).toBe(false);
  });

  it("lets an Admin manage Members and invitations without Owner-only controls", async () => {
    const adminAccount = { ...account, id: "admin-1", display_name: "Admin" };
    const adminSpace = {
      ...space,
      owner_account_id: "owner-1",
      owner_email: "owner@example.test",
      role: "admin" as const,
    };
    const fetchSpy = mockHostApi({ account: adminAccount, quota: 1, spaces: [adminSpace] });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const row = spaceRowByText(view.container, adminSpace.name);
    expect(rowAction(row, "Members")).not.toBeNull();
    expect(rowAction(row, "Invitations")).not.toBeNull();
    expect(buttonByText(row, "Invite")).not.toBeNull();
    expect(buttonByText(row, "Rename")).toBeUndefined();
    expect(buttonByText(row, "Delete")).toBeUndefined();
    expect(buttonByText(row, "Leave")).not.toBeNull();
    expect(row.textContent).toContain("Admin");

    const invitations = required(
      rowAction(row, "Invitations"),
      "the Invitations action is missing",
    );
    fireEvent.click(invitations);
    await waitFor(() =>
      expect(
        fetchSpy.mock.calls.some(([url]) =>
          String(url).endsWith("/api/host/spaces/space-1/space-invitations"),
        ),
      ).toBe(true),
    );
    fireEvent.click(
      required(
        view.container.querySelector<HTMLButtonElement>('button[aria-label="Close invitations"]'),
        "the close invitations action is missing",
      ),
    );
    await waitFor(() =>
      expect(view.container.querySelector('button[aria-label="Close invitations"]')).toBeNull(),
    );

    const members = required(rowAction(row, "Members"), "the Members action is missing");
    fireEvent.click(members);
    await waitFor(() =>
      expect(
        fetchSpy.mock.calls.some(([url]) =>
          String(url).endsWith("/api/host/spaces/space-1/members"),
        ),
      ).toBe(true),
    );

    const invite = buttonByText(row, "Invite");
    expect(invite).not.toBeNull();
    fireEvent.click(invite as HTMLButtonElement);
    await waitFor(() =>
      expect(
        fetchSpy.mock.calls.some(
          ([url, init]) =>
            String(url).endsWith("/api/host/spaces/space-1/invitations") && init?.method === "POST",
        ),
      ).toBe(true),
    );
  });

  it("loads the roster, traps focus, and cancels removal before closing on Escape", async () => {
    let release: (() => void) | undefined;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const fetchSpy = mockHostApi({
      account,
      quota: 1,
      spaces: [space],
      spaceMembers: [ownerMember, member],
      spaceMembersGate: gate,
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const { trigger, dialog } = openMembersDialog(view.container);
    expect(dialog.getAttribute("role")).toBe("dialog");
    expect(dialog.getAttribute("aria-modal")).toBe("true");
    expect(dialog.textContent).toContain("Members of Work");
    expect(dialog.textContent).toContain("Loading members…");
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/spaces/space-1/members",
      expect.objectContaining({ method: "GET", credentials: "same-origin", body: undefined }),
    );
    release?.();

    await waitFor(() => expect(dialog.textContent).toContain(member.email));
    const ownerRow = spaceMemberRowByEmail(dialog, account.email);
    expect(ownerRow.textContent).toContain("Owner");
    expect(buttonByText(ownerRow, "Remove")).toBeUndefined();
    const memberRow = spaceMemberRowByEmail(dialog, member.email);
    expect(memberRow.textContent).toContain("Member");
    const remove = required(buttonByText(memberRow, "Remove"), "the Remove action is missing");
    expect(remove.getAttribute("aria-label")).toBe("Remove member@example.test from Work");
    const close = dialogCloseButton(dialog);
    expect(close.getAttribute("aria-label")).toBe("Close members");
    await waitFor(() => expect(document.activeElement).toBe(close));

    remove.focus();
    flush(() => fireEvent.keyDown(remove, { key: "Tab" }));
    expect(document.activeElement).toBe(close);

    flush(() => fireEvent.click(remove));
    const cancel = required(buttonByText(dialog, "Cancel"), "the Cancel action is missing");
    await waitFor(() => expect(document.activeElement).toBe(cancel));
    expect(dialog.textContent).toContain("access to Work immediately");
    expect(dialog.textContent).toContain("personal Bots, work, credentials, and Computers");
    expect(dialog.textContent).toContain("Shared Pages move to the Space Owner");
    expect(dialog.textContent).toContain("cannot be undone");
    expect(dialog.textContent).toContain("new invitation to return");

    flush(() => fireEvent.keyDown(cancel, { key: "Escape" }));
    expect(view.container.querySelector('[role="dialog"]')).toBe(dialog);
    await waitFor(() => expect(document.activeElement).toBe(remove));
    flush(() => fireEvent.keyDown(remove, { key: "Escape" }));
    expect(view.container.querySelector('[role="dialog"]')).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("loads a count-only removal impact without disabling confirmation", async () => {
    let release: (() => void) | undefined;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const fetchSpy = mockHostApi({
      account,
      quota: 1,
      spaces: [space],
      spaceMembers: [ownerMember, member],
      spaceMemberRemoveImpactGate: gate,
      spaceMemberRemoveImpact: {
        owned_bots: 2,
        shared_bots: 1,
        affected_other_standing_work: 3,
        shared_pages_to_archive: 4,
        private_pages_deleted: 5,
        groups_needing_successor: 6,
        private_titles: ["Private payroll title"],
        bot_names: ["Secret Bot"],
      },
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const { dialog } = await openLoadedMembersDialog(view.container);
    flush(() =>
      fireEvent.click(
        required(
          buttonByText(spaceMemberRowByEmail(dialog, member.email), "Remove"),
          "the Remove action is missing",
        ),
      ),
    );
    const loading = required(
      dialog.querySelector<HTMLElement>('[role="status"]'),
      "the impact loading status is missing",
    );
    expect(loading.textContent).toContain("Loading impact…");
    expect(
      required(buttonByText(dialog, "Confirm remove"), "Confirm remove is missing").disabled,
    ).toBe(false);
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/spaces/space-1/members/member-1/remove-impact",
      expect.objectContaining({ method: "GET", credentials: "same-origin", body: undefined }),
    );
    release?.();

    await waitFor(() => expect(dialog.textContent).toContain("Removing this member will affect:"));
    for (const summary of [
      "Owned Bots: 2",
      "Shared Bots other Members use: 1",
      "Standing Work items other Members created on those Bots affected: 3",
      "Shared Pages to archive as read-only: 4",
      "Private Pages to delete: 5",
      "Groups needing an in-Group successor: 6",
    ]) {
      expect(dialog.textContent).toContain(summary);
    }
    expect(dialog.querySelector('[role="status"]')?.textContent).toContain(
      "Removing this member will affect:",
    );
    expect(dialog.textContent).not.toContain("Private payroll title");
    expect(dialog.textContent).not.toContain("Secret Bot");
  });

  it("keeps removal available when impact loading fails and retries the preview", async () => {
    const fetchSpy = mockHostApi({
      account,
      quota: 1,
      spaces: [space],
      spaceMembers: [ownerMember, member],
      spaceMemberRemoveImpactStatuses: [503],
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const { dialog } = await openLoadedMembersDialog(view.container);
    flush(() =>
      fireEvent.click(
        required(
          buttonByText(spaceMemberRowByEmail(dialog, member.email), "Remove"),
          "the Remove action is missing",
        ),
      ),
    );
    await waitFor(() => expect(dialog.textContent).toContain("The impact is unknown."));
    expect(
      required(buttonByText(dialog, "Confirm remove"), "Confirm remove is missing").disabled,
    ).toBe(false);

    flush(() => fireEvent.click(required(buttonByText(dialog, "Try again"), "Retry is missing")));
    await waitFor(() =>
      expect(dialog.textContent).toContain("No Bots, Pages, or Groups will be affected."),
    );
    expect(
      fetchSpy.mock.calls.filter(([url]) => String(url).endsWith("/remove-impact")),
    ).toHaveLength(2);

    flush(() =>
      fireEvent.click(
        required(buttonByText(dialog, "Confirm remove"), "Confirm remove is missing"),
      ),
    );
    await waitFor(() => expect(dialog.textContent).not.toContain(member.email));
    expect(view.container.textContent).toContain("member@example.test was removed from Work.");
  });

  it("removes the exact member with Origin, prevents a double submit, and announces success", async () => {
    let release: (() => void) | undefined;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const fetchSpy = mockHostApi({
      account,
      quota: 1,
      spaces: [space],
      spaceMembers: [ownerMember, member],
      spaceMemberRemoveGate: gate,
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const { dialog } = await openLoadedMembersDialog(view.container);
    flush(() =>
      fireEvent.click(
        required(
          buttonByText(spaceMemberRowByEmail(dialog, member.email), "Remove"),
          "the Remove action is missing",
        ),
      ),
    );
    const confirm = required(
      buttonByText(dialog, "Confirm remove"),
      "the Confirm remove action is missing",
    );
    flush(() => fireEvent.click(confirm));

    const busy = required(buttonByText(dialog, "Removing…"), "the busy Remove action is missing");
    await waitFor(() => expect(busy.disabled).toBe(true));
    expect(dialog.getAttribute("aria-busy")).toBe("true");
    expect(dialogCloseButton(dialog).disabled).toBe(true);
    flush(() => fireEvent.keyDown(busy, { key: "Escape" }));
    expect(view.container.querySelector('[role="dialog"]')).toBe(dialog);
    flush(() => fireEvent.click(busy));
    expect(fetchSpy.mock.calls.filter(([url]) => String(url).endsWith("/remove"))).toHaveLength(1);
    release?.();

    await waitFor(() => expect(dialog.textContent).not.toContain(member.email));
    expect(view.container.querySelector('[role="dialog"]')).toBe(dialog);
    expect(view.container.textContent).toContain("member@example.test was removed from Work.");
    await waitFor(() => expect(document.activeElement === dialogCloseButton(dialog)).toBe(true));
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/spaces/space-1/members/member-1/remove",
      expect.objectContaining({
        method: "POST",
        credentials: "same-origin",
        headers: { Origin: window.location.origin },
        body: undefined,
      }),
    );
    expect(fetchSpy.mock.calls.filter(([url]) => String(url).endsWith("/remove"))).toHaveLength(1);
  });

  it("treats cleanup_pending as a successful removal and keeps the dialog open", async () => {
    mockHostApi({
      account,
      quota: 1,
      spaces: [space],
      spaceMembers: [ownerMember, member],
      spaceMemberRemoveStatus: 503,
      spaceMemberRemoveCode: "cleanup_pending",
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const { dialog } = await openLoadedMembersDialog(view.container);
    flush(() =>
      fireEvent.click(
        required(
          buttonByText(spaceMemberRowByEmail(dialog, member.email), "Remove"),
          "the Remove action is missing",
        ),
      ),
    );
    flush(() =>
      fireEvent.click(
        required(buttonByText(dialog, "Confirm remove"), "the Confirm remove action is missing"),
      ),
    );

    await waitFor(() => expect(dialog.textContent).not.toContain(member.email));
    expect(view.container.querySelector('[role="dialog"]')).toBe(dialog);
    expect(view.container.textContent).toContain(
      "member@example.test was removed from Work; cleanup will finish in the background.",
    );
  });

  const failures: Array<{
    name: string;
    options: { spaceMemberRemoveStatus?: number; spaceMemberRemoveFailure?: Error };
    message: string;
  }> = [
    {
      name: "403",
      options: { spaceMemberRemoveStatus: 403 },
      message: "Only the Space Owner or an Admin can remove a Member.",
    },
    {
      name: "404",
      options: { spaceMemberRemoveStatus: 404 },
      message: "This member is no longer available. Refresh the page and try again.",
    },
    {
      name: "network failure",
      options: { spaceMemberRemoveFailure: new TypeError("Failed to fetch") },
      message: "The member could not be removed. Try again.",
    },
  ];

  it.each(failures)("keeps the dialog and member after a $name", async ({ options, message }) => {
    const fetchSpy = mockHostApi({
      account,
      quota: 1,
      spaces: [space],
      spaceMembers: [ownerMember, member],
      ...options,
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const { dialog } = await openLoadedMembersDialog(view.container);
    flush(() =>
      fireEvent.click(
        required(
          buttonByText(spaceMemberRowByEmail(dialog, member.email), "Remove"),
          "the Remove action is missing",
        ),
      ),
    );
    flush(() =>
      fireEvent.click(
        required(buttonByText(dialog, "Confirm remove"), "the Confirm remove action is missing"),
      ),
    );

    await waitFor(() => expect(dialog.textContent).toContain(message));
    expect(view.container.querySelector('[role="dialog"]')).toBe(dialog);
    expect(spaceMemberRowByEmail(dialog, member.email).textContent).toContain(member.email);
    expect(view.container.textContent).not.toContain("was removed from Work");
    const confirm = required(
      buttonByText(dialog, "Confirm remove"),
      "the Confirm remove action is missing",
    );
    await waitFor(() => expect(confirm.disabled).toBe(false));
    expect(document.activeElement).toBe(confirm);
    expect(fetchSpy.mock.calls.filter(([url]) => String(url).endsWith("/remove"))).toHaveLength(1);
  });

  it("localizes the member roster and removal confirmation in Chinese", async () => {
    setLocale("zh-CN");
    mockHostApi({
      account,
      quota: 1,
      spaces: [space],
      spaceMembers: [ownerMember, member],
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "你的 Spaces" })).toBeTruthy());
    const members = required(
      rowAction(spaceRowByText(view.container, space.name), "成员"),
      "the localized Members action is missing",
    );
    expect(members.getAttribute("aria-label")).toBe("管理 Work 的成员");
    flush(() => fireEvent.click(members));
    const dialog = required(
      view.container.querySelector<HTMLElement>('[role="dialog"]'),
      "the localized Space members dialog is missing",
    );
    await waitFor(() => expect(dialog.textContent).toContain(member.email));
    expect(dialog.textContent).toContain("Work 的成员");
    expect(spaceMemberRowByEmail(dialog, account.email).textContent).toContain("所有者");
    flush(() =>
      fireEvent.click(
        required(
          buttonByText(spaceMemberRowByEmail(dialog, member.email), "移除"),
          "the localized Remove action is missing",
        ),
      ),
    );
    expect(dialog.textContent).toContain("立即撤销 member@example.test 对 Work 的访问");
    expect(dialog.textContent).toContain("个人 Bot、工作、凭据和 Computer");
    expect(dialog.textContent).toContain("共享 Page 将移交给 Space 所有者");
    expect(dialog.textContent).toContain("无法撤销");
    expect(dialog.textContent).toContain("新的邀请才能回来");
    await waitFor(() => expect(dialog.textContent).toContain("移除这名成员将影响："));
    expect(dialog.textContent).toContain("不会影响任何 Bot、页面或群组");
  });
});

describe("HostApp Space invitations", () => {
  const account: TestAccount = {
    id: "account-1",
    email: "owner@example.test",
    email_verified: true,
    display_name: "Owner",
    is_operator: false,
    space_quota: 2,
  };
  const space: TestAdminSpace = {
    id: "space-1",
    owner_account_id: account.id,
    address: "work",
    name: "Work",
    owner_email: account.email,
    status: "active",
  };
  const createdAt = 1_700_000_000_000_000;
  const expiresAt = 1_700_000_900_000_000;
  const pending: TestSpaceInvitation = {
    id: "invitation-pending",
    created_by: account.id,
    created_at: createdAt,
    expires_at: expiresAt,
    used_at: null,
    revoked_at: null,
    status: "pending",
  };
  const used: TestSpaceInvitation = {
    ...pending,
    id: "invitation-used",
    used_at: createdAt + 1_000_000,
    status: "used",
  };
  const expired: TestSpaceInvitation = {
    ...pending,
    id: "invitation-expired",
    expires_at: createdAt + 1_000_000,
    status: "expired",
  };
  const revoked: TestSpaceInvitation = {
    ...pending,
    id: "invitation-revoked",
    revoked_at: createdAt + 2_000_000,
    status: "revoked",
  };

  function invitationRow(container: HTMLElement, id: string): HTMLLIElement {
    return required(
      [...container.querySelectorAll<HTMLLIElement>("li.host__space-invitation")].find((row) =>
        row.textContent?.includes(id),
      ),
      `the invitation row ${id} is missing`,
    );
  }

  function openInvitationsDialog(container: HTMLElement) {
    const row = spaceRowByText(container, space.name);
    const action = required(rowAction(row, "Invitations"), "the Invitations action is missing");
    const trigger = required(
      row.querySelector<HTMLButtonElement>('[aria-haspopup="menu"]'),
      "the Space actions trigger is missing",
    );
    flush(() => fireEvent.click(action));
    const dialog = required(
      container.querySelector<HTMLElement>('[role="dialog"]'),
      "the Space invitations dialog is missing",
    );
    return { trigger, dialog };
  }

  async function openLoadedInvitationsDialog(container: HTMLElement) {
    const opened = openInvitationsDialog(container);
    await waitFor(() => expect(opened.dialog.textContent).toContain(pending.id));
    return opened;
  }

  it("shows the Owner a named Invitations action and loads metadata without tokens", async () => {
    const fetchSpy = mockHostApi({
      account,
      quota: 2,
      spaces: [space],
      spaceInvitations: [pending, used, expired, revoked],
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const action = required(
      rowAction(spaceRowByText(view.container, space.name), "Invitations"),
      "the Invitations action is missing",
    );
    expect(action.getAttribute("aria-label")).toBe("Manage invitations of Work");
    expect(fetchSpy.mock.calls.some(([url]) => String(url).endsWith("/space-invitations"))).toBe(
      false,
    );

    const { dialog } = await openLoadedInvitationsDialog(view.container);
    expect(dialog.textContent).toContain("Invitations of Work");
    expect(invitationRow(dialog, pending.id).textContent).toContain("Pending");
    expect(invitationRow(dialog, used.id).textContent).toContain("Used");
    expect(invitationRow(dialog, expired.id).textContent).toContain("Expired");
    expect(invitationRow(dialog, revoked.id).textContent).toContain("Revoked");
    const created = dateTimeLabel(new Date(createdAt / 1_000).toISOString(), "en-US");
    const expires = dateTimeLabel(new Date(expiresAt / 1_000).toISOString(), "en-US");
    expect(invitationRow(dialog, pending.id).textContent).toContain(`Created ${created}`);
    expect(invitationRow(dialog, pending.id).textContent).toContain(`Expires ${expires}`);
    expect(dialog.textContent).not.toContain("space-secret");
    expect(dialog.textContent).not.toContain("token");
    expect(dialog.querySelector("input")).toBeNull();
    expect(buttonByText(invitationRow(dialog, used.id), "Revoke")).toBeUndefined();
    expect(buttonByText(invitationRow(dialog, expired.id), "Revoke")).toBeUndefined();
    expect(buttonByText(invitationRow(dialog, revoked.id), "Revoke")).toBeUndefined();
    await waitFor(() =>
      expect(document.activeElement).toBe(
        required(
          [...dialog.querySelectorAll<HTMLButtonElement>("button")].find(
            (button) => button.getAttribute("aria-label") === "Close invitations",
          ),
          "the close action is missing",
        ),
      ),
    );
  });

  it("does not offer invitation management to a non-Owner", async () => {
    const member: TestAccount = {
      ...account,
      id: "member-account",
      email: "member@example.test",
      display_name: "Member",
    };
    mockHostApi({
      account: member,
      quota: 1,
      spaces: [{ ...space, owner_account_id: account.id }],
      spaceInvitations: [pending],
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(rowAction(spaceRowByText(view.container, space.name), "Invitations")).toBeUndefined();
  });

  it("confirms revoke, sends Origin once, and keeps the revoked row visible", async () => {
    let release: (() => void) | undefined;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const fetchSpy = mockHostApi({
      account,
      quota: 2,
      spaces: [space],
      spaceInvitations: [pending, used],
      spaceInviteRevokeGate: gate,
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const { dialog } = await openLoadedInvitationsDialog(view.container);
    const revoke = required(
      buttonByText(invitationRow(dialog, pending.id), "Revoke"),
      "the Revoke action is missing",
    );
    flush(() => fireEvent.click(revoke));
    const cancel = required(buttonByText(dialog, "Cancel"), "the Cancel action is missing");
    await waitFor(() => expect(document.activeElement).toBe(cancel));
    expect(dialog.textContent).toContain("The link stops working immediately");
    expect(dialog.textContent).toContain("cannot be undone");
    const confirm = required(
      buttonByText(dialog, "Confirm revoke"),
      "the Confirm revoke action is missing",
    );
    flush(() => fireEvent.click(confirm));
    const busy = required(buttonByText(dialog, "Revoking…"), "the busy revoke action is missing");
    expect(busy.disabled).toBe(true);
    expect(dialog.getAttribute("aria-busy")).toBe("true");
    flush(() => fireEvent.click(busy));
    expect(fetchSpy.mock.calls.filter(([url]) => String(url).endsWith("/revoke"))).toHaveLength(1);
    release?.();

    await waitFor(() => expect(invitationRow(dialog, pending.id).textContent).toContain("Revoked"));
    expect(buttonByText(invitationRow(dialog, pending.id), "Revoke")).toBeUndefined();
    expect(view.container.textContent).toContain("Invitation invitation-pending was revoked.");
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/spaces/space-1/space-invitations/invitation-pending/revoke",
      expect.objectContaining({
        method: "POST",
        credentials: "same-origin",
        headers: { Origin: window.location.origin },
        body: undefined,
      }),
    );
  });

  it("shows loading, empty, and failed states with a retry", async () => {
    let release: (() => void) | undefined;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const fetchSpy = mockHostApi({
      account,
      quota: 2,
      spaces: [space],
      spaceInvitations: [],
      spaceInvitationsGate: gate,
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const { dialog } = openInvitationsDialog(view.container);
    expect(dialog.textContent).toContain("Loading invitations…");
    release?.();
    await waitFor(() =>
      expect(dialog.textContent).toContain("No invitations yet. Use Invite to create one."),
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/spaces/space-1/space-invitations",
      expect.objectContaining({ method: "GET", credentials: "same-origin", body: undefined }),
    );

    cleanup();
    vi.restoreAllMocks();
    const failedFetch = mockHostApi({
      account,
      quota: 2,
      spaces: [space],
      spaceInvitationsFailure: new TypeError("Failed to fetch"),
    });
    const failedView = render(() => <HostApp />);
    await waitFor(() =>
      expect(failedView.getByRole("heading", { name: "Your Spaces" })).toBeTruthy(),
    );
    const failed = openInvitationsDialog(failedView.container);
    await waitFor(() =>
      expect(failed.dialog.textContent).toContain("Invitations could not be loaded. Try again."),
    );
    flush(() =>
      fireEvent.click(
        required(buttonByText(failed.dialog, "Try again"), "the retry action is missing"),
      ),
    );
    await waitFor(() =>
      expect(
        failedFetch.mock.calls.filter(([url]) => String(url).endsWith("/space-invitations")),
      ).toHaveLength(2),
    );
  });

  const failures: Array<{
    name: string;
    options: {
      spaceInviteRevokeStatus?: number;
      spaceInviteRevokeFailure?: Error;
    };
    message: string;
    clearsConfirmation?: boolean;
  }> = [
    {
      name: "403",
      options: { spaceInviteRevokeStatus: 403 },
      message: "Only the Space Owner or an Admin can revoke invitations.",
    },
    {
      name: "404",
      options: { spaceInviteRevokeStatus: 404 },
      message: "This invitation is no longer available. The list has been refreshed.",
      clearsConfirmation: true,
    },
    {
      name: "409",
      options: { spaceInviteRevokeStatus: 409 },
      message: "This invitation is no longer pending. The list has been refreshed.",
      clearsConfirmation: true,
    },
    {
      name: "network failure",
      options: { spaceInviteRevokeFailure: new TypeError("Failed to fetch") },
      message: "The invitation could not be revoked. Try again.",
    },
  ];

  it.each(failures)(
    "keeps the dialog and row after a $name",
    async ({ options, message, clearsConfirmation }) => {
      mockHostApi({
        account,
        quota: 2,
        spaces: [space],
        spaceInvitations: [pending],
        ...options,
      });
      const view = render(() => <HostApp />);

      await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
      const { dialog } = await openLoadedInvitationsDialog(view.container);
      flush(() =>
        fireEvent.click(
          required(
            buttonByText(invitationRow(dialog, pending.id), "Revoke"),
            "the Revoke action is missing",
          ),
        ),
      );
      flush(() =>
        fireEvent.click(
          required(buttonByText(dialog, "Confirm revoke"), "the Confirm revoke action is missing"),
        ),
      );

      await waitFor(() => expect(dialog.textContent).toContain(message));
      expect(view.container.querySelector('[role="dialog"]')).toBe(dialog);
      expect(invitationRow(dialog, pending.id).textContent).toContain("Pending");
      expect(view.container.textContent).not.toContain("was revoked");
      if (clearsConfirmation) {
        expect(buttonByText(dialog, "Confirm revoke")).toBeUndefined();
        expect(document.activeElement?.getAttribute("aria-label")).toBe("Close invitations");
        return;
      }
      const confirm = required(
        buttonByText(dialog, "Confirm revoke"),
        "the Confirm revoke action is missing",
      );
      await waitFor(() => expect(confirm.disabled).toBe(false));
      expect(document.activeElement).toBe(confirm);
    },
  );

  it("localizes invitation states and revocation in Chinese", async () => {
    setLocale("zh-CN");
    mockHostApi({
      account,
      quota: 2,
      spaces: [space],
      spaceInvitations: [pending, revoked],
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "你的 Spaces" })).toBeTruthy());
    const action = required(
      rowMenuItem(spaceRowByText(view.container, space.name), "邀请"),
      "the localized Invitations action is missing",
    );
    expect(action.getAttribute("aria-label")).toBe("管理 Work 的邀请");
    flush(() => fireEvent.click(action));
    const dialog = required(
      view.container.querySelector<HTMLElement>('[role="dialog"]'),
      "the localized invitations dialog is missing",
    );
    await waitFor(() => expect(dialog.textContent).toContain(pending.id));
    expect(dialog.textContent).toContain("Work 的邀请");
    expect(invitationRow(dialog, pending.id).textContent).toContain("待使用");
    expect(invitationRow(dialog, revoked.id).textContent).toContain("已撤销");
    expect(invitationRow(dialog, pending.id).textContent).toContain("创建于");
    expect(invitationRow(dialog, pending.id).textContent).toContain("过期时间");
    flush(() =>
      fireEvent.click(
        required(
          buttonByText(invitationRow(dialog, pending.id), "撤销"),
          "the localized Revoke action is missing",
        ),
      ),
    );
    expect(dialog.textContent).toContain("链接将立即失效");
    expect(dialog.textContent).toContain("无法恢复");
  });
});

describe("HostApp password reset", () => {
  it("requests a code, resets the password, and keeps credentials out of the URL", async () => {
    window.history.replaceState(null, "", "/reset");
    const fetchSpy = mockHostApi({ account: null, quota: 1, emailVerification: true });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(buttonByText(view.container, "Send code")).toBeTruthy());
    const requestForm = formWithInput(view.container, 'input[autocomplete="email"]');
    flush(() =>
      fireEvent.input(inputBySelector(requestForm, 'input[autocomplete="email"]'), {
        target: { value: "member@example.test" },
      }),
    );
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.container, "Send code"), "the Send code action is missing"),
      ),
    );

    await waitFor(() =>
      expect(inputBySelector(view.container, 'input[autocomplete="one-time-code"]')).toBeTruthy(),
    );
    expect(view.container.textContent).toContain(
      "If this email exists, a verification code has been sent.",
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/password/request",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ email: "member@example.test" }),
      }),
    );

    const resetForm = formWithInput(view.container, 'input[autocomplete="one-time-code"]');
    flush(() =>
      fireEvent.input(inputBySelector(resetForm, 'input[autocomplete="one-time-code"]'), {
        target: { value: "654321" },
      }),
    );
    const passwords = resetForm.querySelectorAll<HTMLInputElement>('input[type="password"]');
    flush(() =>
      fireEvent.input(required(passwords[0], "the new password field is missing"), {
        target: { value: "a replacement password" },
      }),
    );
    flush(() =>
      fireEvent.input(required(passwords[1], "the password confirmation is missing"), {
        target: { value: "a different password" },
      }),
    );
    flush(() => fireEvent.submit(resetForm));
    expect(view.container.textContent).toContain("The passwords do not match.");
    expect(fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/password/reset")).toBe(
      false,
    );

    flush(() =>
      fireEvent.input(required(passwords[1], "the password confirmation is missing"), {
        target: { value: "a replacement password" },
      }),
    );
    flush(() => fireEvent.submit(resetForm));

    await waitFor(() =>
      expect(view.getByRole("link", { name: "Back to sign in" }).getAttribute("href")).toBe("/"),
    );
    expect(view.container.textContent).toContain("Your password has been reset.");
    expect(view.container.querySelector("input")).toBeNull();
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/password/reset",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({
          email: "member@example.test",
          code: "654321",
          password: "a replacement password",
        }),
      }),
    );
    for (const [url] of fetchSpy.mock.calls) {
      expect(String(url)).not.toContain("member@example.test");
      expect(String(url)).not.toContain("654321");
      expect(new URL(String(url), "http://localhost").search).toBe("");
    }
  });

  it("keeps reset progress when the route leaves and returns", async () => {
    window.history.replaceState(null, "", "/reset");
    mockHostApi({ account: null, quota: 1, emailVerification: true });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(buttonByText(view.container, "Send code")).toBeTruthy());
    const requestForm = formWithInput(view.container, 'input[autocomplete="email"]');
    const emailInput = inputBySelector(requestForm, 'input[autocomplete="email"]');
    flush(() => fireEvent.input(emailInput, { target: { value: "member@example.test" } }));
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.container, "Send code"), "the Send code action is missing"),
      ),
    );
    await waitFor(() =>
      expect(inputBySelector(view.container, 'input[autocomplete="one-time-code"]')).toBeTruthy(),
    );
    const codeInput = inputBySelector(view.container, 'input[autocomplete="one-time-code"]');
    flush(() => fireEvent.input(codeInput, { target: { value: "654321" } }));

    window.history.pushState(null, "", "/");
    flush(() => window.dispatchEvent(new PopStateEvent("popstate")));
    await waitFor(() =>
      expect(view.container.querySelector('input[autocomplete="one-time-code"]')).toBeNull(),
    );

    window.history.pushState(null, "", "/reset");
    flush(() => window.dispatchEvent(new PopStateEvent("popstate")));
    await waitFor(() =>
      expect(inputBySelector(view.container, 'input[autocomplete="one-time-code"]')).toBeTruthy(),
    );
    expect(inputBySelector(view.container, 'input[autocomplete="one-time-code"]').value).toBe(
      "654321",
    );
    expect(inputBySelector(view.container, 'input[autocomplete="email"]').value).toBe(
      "member@example.test",
    );
  });

  it("focuses the back link when a reset completes after leaving and returning", async () => {
    window.history.replaceState(null, "", "/reset");
    let release: (() => void) | undefined;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    mockHostApi({ account: null, quota: 1, emailVerification: true, passwordResetGate: gate });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(buttonByText(view.container, "Send code")).toBeTruthy());
    const requestForm = formWithInput(view.container, 'input[autocomplete="email"]');
    flush(() =>
      fireEvent.input(inputBySelector(requestForm, 'input[autocomplete="email"]'), {
        target: { value: "member@example.test" },
      }),
    );
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.container, "Send code"), "the Send code action is missing"),
      ),
    );
    await waitFor(() =>
      expect(inputBySelector(view.container, 'input[autocomplete="one-time-code"]')).toBeTruthy(),
    );
    const resetForm = formWithInput(view.container, 'input[autocomplete="one-time-code"]');
    flush(() =>
      fireEvent.input(inputBySelector(resetForm, 'input[autocomplete="one-time-code"]'), {
        target: { value: "654321" },
      }),
    );
    const passwords = resetForm.querySelectorAll<HTMLInputElement>('input[type="password"]');
    flush(() =>
      fireEvent.input(required(passwords[0], "the new password field is missing"), {
        target: { value: "a replacement password" },
      }),
    );
    flush(() =>
      fireEvent.input(required(passwords[1], "the password confirmation is missing"), {
        target: { value: "a replacement password" },
      }),
    );
    flush(() => fireEvent.submit(resetForm));

    window.history.pushState(null, "", "/");
    flush(() => window.dispatchEvent(new PopStateEvent("popstate")));
    await waitFor(() =>
      expect(view.container.querySelector('input[autocomplete="one-time-code"]')).toBeNull(),
    );
    window.history.pushState(null, "", "/reset");
    flush(() => window.dispatchEvent(new PopStateEvent("popstate")));
    await waitFor(() =>
      expect(inputBySelector(view.container, 'input[autocomplete="one-time-code"]')).toBeTruthy(),
    );
    release?.();

    await waitFor(() =>
      expect(view.container.textContent).toContain("Your password has been reset."),
    );
    const back = view.getByRole("link", { name: "Back to sign in" });
    await waitFor(() => expect(document.activeElement).toBe(back));
  });

  it("reports unconfigured email delivery without claiming a code was sent", async () => {
    window.history.replaceState(null, "", "/reset");
    mockHostApi({ account: null, quota: 1, passwordRequestStatus: 503 });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(buttonByText(view.container, "Send code")).toBeTruthy());
    const form = formWithInput(view.container, 'input[autocomplete="email"]');
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="email"]'), {
        target: { value: "member@example.test" },
      }),
    );
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.container, "Send code"), "the Send code action is missing"),
      ),
    );

    await waitFor(() =>
      expect(view.container.textContent).toContain("Email delivery is not configured"),
    );
    expect(view.container.textContent).not.toContain("If this email exists");
    expect(view.container.querySelector('input[autocomplete="one-time-code"]')).toBeNull();
  });

  it("links from sign in to password reset", async () => {
    mockHostApi({ account: null, quota: 1 });
    const view = render(() => <HostApp />);

    await waitFor(() =>
      expect(view.getByRole("link", { name: "Forgot password?" }).getAttribute("href")).toBe(
        "/reset",
      ),
    );
  });
});

describe("HostApp Space return", () => {
  beforeEach(() => window.sessionStorage.clear());

  const account: TestAccount = {
    id: "account-1",
    email: "owner@example.test",
    email_verified: true,
    display_name: "Owner",
    is_operator: true,
    space_quota: 2,
  };
  const space: TestAdminSpace = {
    id: "space-1",
    owner_account_id: account.id,
    address: "work",
    name: "Work",
    owner_email: account.email,
    status: "active",
  };
  const handoffUrl = "https://work.example.test/__auth?code=handoff-code";

  it("returns to the requested Space after sign-in before loading account lists", async () => {
    window.history.replaceState(null, "", "/login?space=space-1");
    const assign = mockLocationAssign();
    let releaseEnter = () => {};
    const enterGate = new Promise<void>((resolve) => {
      releaseEnter = resolve;
    });
    const fetchSpy = mockHostApi({
      account: null,
      loginAccount: account,
      quota: 1,
      spaces: [space],
      spaceEnterUrl: handoffUrl,
      spaceEnterGate: enterGate,
    });
    const view = render(() => <HostApp />);

    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "After you sign in, you will return to the Space you opened.",
      ),
    );
    await submitLogin(view.container, account);

    await waitFor(() =>
      expect(
        fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/spaces/space-1/enter"),
      ).toBe(true),
    );
    expect(assign).not.toHaveBeenCalled();
    expect(fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/invitations")).toBe(
      false,
    );

    releaseEnter();
    await waitFor(() => expect(assign).toHaveBeenCalledWith(handoffUrl));
    expect(fetchSpy.mock.calls.map(([url]) => String(url))).toEqual([
      "/api/host/config",
      "/api/host/login",
      "/api/host/spaces",
      "/api/host/spaces/space-1/enter",
    ]);
  });

  it("enters the requested Space directly when the Account is already signed in", async () => {
    window.history.replaceState(null, "", "/login?space=space-1");
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({
      account,
      quota: 1,
      spaces: [space],
      spaceEnterUrl: handoffUrl,
    });
    render(() => <HostApp />);

    await waitFor(() => expect(assign).toHaveBeenCalledWith(handoffUrl));
    expect(fetchSpy.mock.calls.map(([url]) => String(url))).toEqual([
      "/api/host/config",
      "/api/host/spaces",
      "/api/host/spaces/space-1/enter",
    ]);
  });

  it("shows an error and loads Your Spaces when the requested Space is unavailable", async () => {
    window.history.replaceState(null, "", "/login?space=space-1");
    const fetchSpy = mockHostApi({ account, quota: 1, spaces: [] });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.getByRole("alert").textContent).toContain(
      "This Space is not available to your Account.",
    );
    expect(window.location.search).toBe("");
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/spaces/space-1/enter"),
    ).toBe(false);
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/invitations",
      expect.objectContaining({ method: "GET" }),
    );
  });

  it("stops when a return was just attempted and the page came back", async () => {
    window.history.replaceState(null, "", "/login?space=space-1");
    window.sessionStorage.setItem("neha.return.space-1", String(Date.now()));
    const fetchSpy = mockHostApi({ account, quota: 1, spaces: [space] });
    const view = render(() => <HostApp />);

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
    const fetchSpy = mockHostApi({ account, quota: 1, spaces: [space] });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.getByRole("alert").textContent).toContain(
      "The Space could not finish signing you in.",
    );
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/spaces/space-1/enter"),
    ).toBe(false);
    expect(window.location.search).toBe("");
  });

  it("loads Your Spaces normally after sign-in without a Space return parameter", async () => {
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({
      account: null,
      loginAccount: account,
      quota: 1,
      spaces: [space],
    });
    const view = render(() => <HostApp />);

    await submitLogin(view.container, account);
    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    await waitFor(() =>
      expect(spaceRowByText(view.container, space.name).textContent).toContain(space.address),
    );
    expect(assign).not.toHaveBeenCalled();
    expect(fetchSpy.mock.calls.some(([url]) => String(url).endsWith("/enter"))).toBe(false);
  });
});

describe("HostApp email verification", () => {
  const unverified: TestAccount = {
    id: "account-verify",
    email: "owner@example.test",
    email_verified: false,
    display_name: "Owner",
    is_operator: false,
    space_quota: 2,
  };

  it("verifies an unverified Account after sign-in and hides the prompt", async () => {
    const fetchSpy = mockHostApi({
      account: null,
      loginAccount: unverified,
      quota: 1,
      emailVerification: true,
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("link", { name: "Forgot password?" })).toBeTruthy());
    const loginForm = formWithInput(view.container, 'input[autocomplete="current-password"]');
    flush(() =>
      fireEvent.input(inputBySelector(loginForm, 'input[autocomplete="email"]'), {
        target: { value: unverified.email },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(loginForm, 'input[autocomplete="current-password"]'), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(loginForm));

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Verify your email" })).toBeTruthy(),
    );
    expect(view.container.textContent).toContain(
      "Verify your email to reset your password. Until then, password reset is unavailable.",
    );
    const sendCode = required(
      buttonByText(view.container, "Send code"),
      "the Send code action is missing",
    );
    await waitFor(() => expect(sendCode.disabled).toBe(false));
    flush(() => fireEvent.click(sendCode));

    await waitFor(() =>
      expect(inputBySelector(view.container, 'input[autocomplete="one-time-code"]')).toBeTruthy(),
    );
    const codeInput = inputBySelector(view.container, 'input[autocomplete="one-time-code"]');
    await waitFor(() => expect(document.activeElement).toBe(codeInput));
    expect(view.container.textContent).toContain(
      "Code sent to owner@example.test. Enter it to verify your email.",
    );
    const requestCall = fetchSpy.mock.calls.find(
      ([url]) => String(url) === "/api/host/email/verify/request",
    );
    expect(requestCall?.[1]?.method).toBe("POST");
    expect(requestCall?.[1]?.body).toBeUndefined();

    flush(() => fireEvent.input(codeInput, { target: { value: "654321" } }));
    const verifyForm = formWithInput(view.container, 'input[autocomplete="one-time-code"]');
    const verify = required(buttonByText(view.container, "Verify"), "the Verify action is missing");
    await waitFor(() => expect(verify.disabled).toBe(false));
    flush(() => fireEvent.submit(verifyForm));

    await waitFor(() => expect(view.container.textContent).toContain("Your email is verified."));
    expect(view.queryByRole("heading", { name: "Verify your email" })).toBeNull();
    expect(view.container.querySelector('input[autocomplete="one-time-code"]')).toBeNull();
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/email/verify",
      expect.objectContaining({ method: "POST", body: JSON.stringify({ code: "654321" }) }),
    );
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("heading", { name: "Your Spaces" })),
    );
    for (const [url] of fetchSpy.mock.calls) {
      expect(String(url)).not.toContain("654321");
      expect(new URL(String(url), "http://localhost").search).toBe("");
    }
  });

  it("does not prompt an Account whose email is already verified", async () => {
    mockHostApi({
      account: { ...unverified, email_verified: true },
      quota: 1,
      emailVerification: true,
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.queryByRole("heading", { name: "Verify your email" })).toBeNull();
    expect(buttonByText(view.container, "Send code")).toBeUndefined();
  });

  it("does not prompt or request a code when email verification is not configured", async () => {
    const fetchSpy = mockHostApi({ account: unverified, quota: 1, emailVerification: false });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.queryByRole("heading", { name: "Verify your email" })).toBeNull();
    expect(buttonByText(view.container, "Send code")).toBeUndefined();
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url).startsWith("/api/host/email/verify")),
    ).toBe(false);
  });

  it("keeps the form open after a rejected code and localizes the recovery in Chinese", async () => {
    setLocale("zh-CN");
    const fetchSpy = mockHostApi({
      account: unverified,
      quota: 1,
      emailVerification: true,
      emailVerificationFailures: 1,
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "验证邮箱" })).toBeTruthy());
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.container, "发送验证码"), "the Send code action is missing"),
      ),
    );
    await waitFor(() =>
      expect(inputBySelector(view.container, 'input[autocomplete="one-time-code"]')).toBeTruthy(),
    );
    const codeInput = inputBySelector(view.container, 'input[autocomplete="one-time-code"]');
    flush(() => fireEvent.input(codeInput, { target: { value: "000000" } }));
    const verifyForm = formWithInput(view.container, 'input[autocomplete="one-time-code"]');
    const verify = required(buttonByText(view.container, "验证"), "the Verify action is missing");
    await waitFor(() => expect(verify.disabled).toBe(false));
    flush(() => fireEvent.submit(verifyForm));

    await waitFor(() =>
      expect(view.container.textContent).toContain("验证码无效或已过期。请重新发送验证码后再试。"),
    );
    expect(inputBySelector(view.container, 'input[autocomplete="one-time-code"]')).toBe(codeInput);
    const resend = required(
      buttonByText(view.container, "重新发送验证码"),
      "the Resend code action is missing",
    );
    await waitFor(() => expect(resend.disabled).toBe(false));
    flush(() => fireEvent.click(resend));
    await waitFor(() =>
      expect(
        fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/email/verify/request")
          .length,
      ).toBe(2),
    );
    await waitFor(() => {
      expect(codeInput.disabled).toBe(false);
      expect(codeInput.value).toBe("");
    });
    flush(() => fireEvent.input(codeInput, { target: { value: "654321" } }));
    await waitFor(() => expect(verify.disabled).toBe(false));
    flush(() => fireEvent.submit(verifyForm));

    await waitFor(() => expect(view.container.textContent).toContain("邮箱已验证。"));
    expect(view.queryByRole("heading", { name: "验证邮箱" })).toBeNull();
  });
});

describe("HostApp administration", () => {
  const operator: TestAccount = {
    id: "operator-1",
    email: "operator@example.test",
    email_verified: true,
    display_name: "Operator",
    is_operator: true,
    space_quota: 3,
  };
  const member: TestAdminAccount = {
    id: "account-2",
    email: "member@example.test",
    email_verified: true,
    display_name: "Member",
    is_operator: false,
    space_quota: 2,
    status: "active",
  };

  it("shows Operators three keyboard-navigable Admin tabs", async () => {
    window.history.replaceState(null, "", "/admin");
    const fetchSpy = mockHostApi({ account: operator, quota: 1 });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Invitations" })).toBeTruthy());
    const tabs = [...view.container.querySelectorAll<HTMLButtonElement>('[role="tab"]')];
    expect(tabs.map((tab) => tab.textContent?.trim())).toEqual([
      "Invitations",
      "Accounts",
      "Spaces",
    ]);
    expect(tabs[0]?.getAttribute("aria-selected")).toBe("true");
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/admin/accounts",
      expect.objectContaining({ method: "GET" }),
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/admin/spaces",
      expect.objectContaining({ method: "GET" }),
    );

    flush(() =>
      fireEvent.keyDown(required(tabs[0], "the Invitations tab is missing"), { key: "ArrowRight" }),
    );
    await waitFor(() => expect(tabs[1]?.getAttribute("aria-selected")).toBe("true"));
    expect(document.activeElement).toBe(tabs[1]);
    flush(() =>
      fireEvent.keyDown(required(tabs[1], "the Accounts tab is missing"), { key: "End" }),
    );
    await waitFor(() => expect(tabs[2]?.getAttribute("aria-selected")).toBe("true"));
    expect(document.activeElement).toBe(tabs[2]);
  });

  it("refuses a non-Operator without requesting Admin data", async () => {
    window.history.replaceState(null, "", "/admin");
    const fetchSpy = mockHostApi({
      account: { ...member, id: "member-1", email: "viewer@example.test" },
      quota: 1,
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.container.textContent).toContain("Operator access required"));
    expect(view.container.textContent).toContain("Your Spaces");
    expect(view.container.querySelector('[role="tab"]')).toBeNull();
    for (const [url] of fetchSpy.mock.calls) {
      expect(String(url)).not.toContain("/api/host/admin/");
    }
  });

  it("confirms Account disable and resume PATCHes and updates the row", async () => {
    window.history.replaceState(null, "", "/admin");
    const fetchSpy = mockHostApi({
      account: operator,
      quota: 1,
      accounts: [
        { ...operator, status: "active" },
        {
          id: "operator-2",
          email: "other-operator@example.test",
          email_verified: true,
          display_name: "Other Operator",
          is_operator: true,
          space_quota: 1,
          status: "active",
        },
        member,
      ],
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Accounts" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Accounts" })));
    await waitFor(() => expect(view.container.textContent).toContain(member.email));

    const protectedRow = rowByText(view.container, operator.email);
    expect(protectedRow.querySelector("button")).toBeNull();
    expect(protectedRow.textContent).toContain("This is your Account");
    const otherOperatorRow = rowByText(view.container, "other-operator@example.test");
    expect(otherOperatorRow.querySelector("button")).toBeNull();
    expect(otherOperatorRow.textContent).toContain("Operator Accounts cannot be disabled");

    const row = rowByText(view.container, member.email);
    const disable = required(row.querySelector("button"), "the Disable action is missing");
    flush(() => fireEvent.click(disable));
    const confirmDisable = required(
      buttonByText(row, "Confirm disable"),
      "the disable confirmation is missing",
    );
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url).includes("/api/host/admin/accounts/")),
    ).toBe(false);

    flush(() => fireEvent.click(confirmDisable));
    await waitFor(() =>
      expect(rowByText(view.container, member.email).textContent).toContain("Disabled"),
    );
    expect(view.container.textContent).toContain("member@example.test was disabled.");
    expect(fetchSpy).toHaveBeenCalledWith(
      `/api/host/admin/accounts/${member.id}`,
      expect.objectContaining({ method: "PATCH", body: JSON.stringify({ disabled: true }) }),
    );

    const resume = required(
      rowByText(view.container, member.email).querySelector("button"),
      "the Resume action is missing",
    );
    flush(() => fireEvent.click(resume));
    const confirmResume = required(
      buttonByText(rowByText(view.container, member.email), "Confirm resume"),
      "the resume confirmation is missing",
    );
    flush(() => fireEvent.click(confirmResume));
    await waitFor(() =>
      expect(rowByText(view.container, member.email).textContent).toContain("Active"),
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      `/api/host/admin/accounts/${member.id}`,
      expect.objectContaining({ method: "PATCH", body: JSON.stringify({ disabled: false }) }),
    );
  });

  it("clears an armed Account action after visiting another Admin tab", async () => {
    window.history.replaceState(null, "", "/admin");
    mockHostApi({ account: operator, quota: 1, accounts: [member] });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Accounts" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Accounts" })));
    await waitFor(() => expect(view.container.textContent).toContain(member.email));
    const disable = required(
      rowByText(view.container, member.email).querySelector("button"),
      "the Disable action is missing",
    );
    flush(() => fireEvent.click(disable));
    expect(rowByText(view.container, member.email).querySelector(".inline-confirm")).not.toBeNull();

    flush(() => fireEvent.click(view.getByRole("tab", { name: "Spaces" })));
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Accounts" })));
    await waitFor(() => expect(view.container.textContent).toContain(member.email));
    const again = required(
      rowByText(view.container, member.email).querySelector("button"),
      "the Disable action is missing",
    );
    expect(again.textContent?.trim()).toBe("Disable");
  });

  it("confirms Space disable and resume PATCHes and updates the row", async () => {
    window.history.replaceState(null, "", "/admin");
    const space: TestAdminSpace = {
      id: "space-1",
      owner_account_id: member.id,
      address: "work",
      name: "Work",
      owner_email: member.email,
      status: "active",
    };
    const fetchSpy = mockHostApi({
      account: operator,
      quota: 1,
      accounts: [member],
      spaces: [space],
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Spaces" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Spaces" })));
    await waitFor(() => expect(view.container.textContent).toContain("work.example.test"));

    const row = rowByText(view.container, space.name);
    const disable = required(row.querySelector("button"), "the Disable action is missing");
    flush(() => fireEvent.click(disable));
    const confirmDisable = required(
      buttonByText(row, "Confirm disable"),
      "the disable confirmation is missing",
    );
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url).includes("/api/host/admin/spaces/")),
    ).toBe(false);

    flush(() => fireEvent.click(confirmDisable));
    await waitFor(() =>
      expect(rowByText(view.container, space.name).textContent).toContain("Disabled"),
    );
    expect(view.container.textContent).toContain("Work was disabled.");
    expect(fetchSpy).toHaveBeenCalledWith(
      `/api/host/admin/spaces/${space.id}`,
      expect.objectContaining({ method: "PATCH", body: JSON.stringify({ disabled: true }) }),
    );

    const resume = required(
      rowByText(view.container, space.name).querySelector("button"),
      "the Resume action is missing",
    );
    flush(() => fireEvent.click(resume));
    const confirmResume = required(
      buttonByText(rowByText(view.container, space.name), "Confirm resume"),
      "the resume confirmation is missing",
    );
    flush(() => fireEvent.click(confirmResume));
    await waitFor(() =>
      expect(rowByText(view.container, space.name).textContent).toContain("Active"),
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      `/api/host/admin/spaces/${space.id}`,
      expect.objectContaining({ method: "PATCH", body: JSON.stringify({ disabled: false }) }),
    );
  });

  it("shows deleted Spaces with their deletion time and only a Restore action", async () => {
    window.history.replaceState(null, "", "/admin");
    const deletedAt = new Date(2026, 11, 4, 1, 2, 3).getTime() * 1_000;
    const deleted: TestAdminSpace = {
      id: "space-deleted",
      owner_account_id: member.id,
      address: "deleted",
      name: "Deleted Space",
      owner_email: member.email,
      status: "deleted",
      deleted_at: deletedAt,
    };
    const active: TestAdminSpace = {
      ...deleted,
      id: "space-active",
      address: "active",
      name: "Active Space",
      status: "active",
      deleted_at: undefined,
    };
    const disabled: TestAdminSpace = {
      ...deleted,
      id: "space-disabled",
      address: "disabled",
      name: "Disabled Space",
      status: "disabled",
      deleted_at: undefined,
    };
    mockHostApi({ account: operator, quota: 1, spaces: [deleted, active, disabled] });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Spaces" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Spaces" })));
    await waitFor(() => expect(view.container.textContent).toContain(deleted.name));

    const deletedRow = rowByText(view.container, deleted.name);
    expect(deletedRow.querySelector(".host__status")?.textContent?.trim()).toBe("Deleted");
    const deletedTime = new Intl.DateTimeFormat("en-US", {
      dateStyle: "medium",
      timeStyle: "short",
      hourCycle: "h23",
    }).format(new Date(deletedAt / 1_000));
    expect(deletedRow.textContent).toContain(`Deleted ${deletedTime}`);
    expect(
      required(buttonByText(deletedRow, "Restore"), "the Restore action is missing").getAttribute(
        "aria-label",
      ),
    ).toBe(`Restore Space ${deleted.name}`);
    for (const action of ["Disable", "Resume", "Pause"]) {
      expect(buttonByText(deletedRow, action)).toBeUndefined();
    }

    const activeRow = rowByText(view.container, active.name);
    expect(buttonByText(activeRow, "Disable")).toBeTruthy();
    expect(buttonByText(activeRow, "Restore")).toBeUndefined();
    const disabledRow = rowByText(view.container, disabled.name);
    expect(buttonByText(disabledRow, "Resume")).toBeTruthy();
    expect(buttonByText(disabledRow, "Restore")).toBeUndefined();
  });

  it("confirms Space restoration with Origin and prevents concurrent Space actions", async () => {
    window.history.replaceState(null, "", "/admin");
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const deleted: TestAdminSpace = {
      id: "space-deleted",
      owner_account_id: member.id,
      address: "deleted",
      name: "Deleted Space",
      owner_email: member.email,
      status: "deleted",
      deleted_at: new Date(2026, 11, 4, 1, 2, 3).getTime() * 1_000,
    };
    const active: TestAdminSpace = {
      ...deleted,
      id: "space-active",
      address: "active",
      name: "Active Space",
      status: "active",
      deleted_at: undefined,
    };
    const fetchSpy = mockHostApi({
      account: operator,
      quota: 1,
      spaces: [deleted, active],
      spaceRestoreGate: gate,
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Spaces" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Spaces" })));
    await waitFor(() => expect(view.container.textContent).toContain(deleted.name));

    const restore = required(
      buttonByText(rowByText(view.container, deleted.name), "Restore"),
      "the Restore action is missing",
    );
    flush(() => fireEvent.click(restore));
    const confirmRestore = required(
      buttonByText(rowByText(view.container, deleted.name), "Confirm restore"),
      "the restore confirmation is missing",
    );
    const hintId = required(
      confirmRestore.getAttribute("aria-describedby"),
      "the restoration consequence is not described",
    );
    expect(document.getElementById(hintId)?.textContent).toContain(
      "Restoring invalidates old sessions, invitations, and Worker credentials. Everyone must sign in again, and every Local Computer must pair again.",
    );
    expect(fetchSpy.mock.calls.some(([url]) => String(url).endsWith("/restore"))).toBe(false);

    flush(() => fireEvent.click(confirmRestore));
    await waitFor(() =>
      expect(fetchSpy).toHaveBeenCalledWith(
        `/api/host/admin/spaces/${deleted.id}/restore`,
        expect.objectContaining({
          method: "POST",
          headers: expect.objectContaining({ Origin: window.location.origin }),
        }),
      ),
    );
    const busyRestore = required(
      rowByText(view.container, deleted.name).querySelector<HTMLButtonElement>(
        ".inline-confirm .btn--primary",
      ),
      "the busy restore confirmation is missing",
    );
    await waitFor(() => expect(busyRestore.getAttribute("aria-busy")).toBe("true"));
    expect(busyRestore.disabled).toBe(true);
    const activeDisable = required(
      buttonByText(rowByText(view.container, active.name), "Disable"),
      "the busy Space action is missing",
    );
    expect(activeDisable.disabled).toBe(true);
    expect(
      fetchSpy.mock.calls.some(
        ([url, init]) =>
          String(url).includes("/api/host/admin/spaces/") && init?.method === "PATCH",
      ),
    ).toBe(false);
    flush(() => fireEvent.click(confirmRestore));
    expect(fetchSpy.mock.calls.filter(([url]) => String(url).endsWith("/restore"))).toHaveLength(1);

    release();
    await waitFor(() =>
      expect(
        rowByText(view.container, deleted.name).querySelector(".host__status")?.textContent?.trim(),
      ).toBe("Active"),
    );
    const restoredRow = rowByText(view.container, deleted.name);
    expect(buttonByText(restoredRow, "Restore")).toBeUndefined();
    expect(buttonByText(restoredRow, "Disable")).toBeTruthy();
    expect(restoredRow.querySelector(".host__delete-time")).toBeNull();
    expect(view.container.textContent).toContain(`${deleted.name} was restored.`);
  });

  it("reports expired retention after a restore 404 and refreshes Admin Spaces", async () => {
    window.history.replaceState(null, "", "/admin");
    const deleted: TestAdminSpace = {
      id: "space-deleted",
      owner_account_id: member.id,
      address: "deleted",
      name: "Deleted Space",
      owner_email: member.email,
      status: "deleted",
      deleted_at: new Date(2026, 11, 4, 1, 2, 3).getTime() * 1_000,
    };
    const fetchSpy = mockHostApi({
      account: operator,
      quota: 1,
      spaces: [deleted],
      spaceRestoreStatus: 404,
    });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Spaces" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Spaces" })));
    await waitFor(() => expect(view.container.textContent).toContain(deleted.name));
    const restore = required(
      buttonByText(rowByText(view.container, deleted.name), "Restore"),
      "the Restore action is missing",
    );
    flush(() => fireEvent.click(restore));
    flush(() =>
      fireEvent.click(
        required(
          buttonByText(rowByText(view.container, deleted.name), "Confirm restore"),
          "the restore confirmation is missing",
        ),
      ),
    );

    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "The retention period has passed or this Space has been cleared.",
      ),
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      `/api/host/admin/spaces/${deleted.id}/restore`,
      expect.objectContaining({ method: "POST" }),
    );
    expect(
      fetchSpy.mock.calls.filter(
        ([url, init]) =>
          String(url) === "/api/host/admin/spaces" && (init?.method ?? "GET") === "GET",
      ),
    ).toHaveLength(2);
    await waitFor(() => expect(view.container.textContent).not.toContain(deleted.name));
    expect(buttonByText(view.container, "Restore")).toBeUndefined();
  });

  it("keeps invitation management on Your Spaces and links to Admin", async () => {
    mockHostApi({ account: operator, quota: 1 });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.container.textContent).toContain("Generate invitation"));
    const admin = required(
      view.container.querySelector('a[href="/admin"]'),
      "the Admin link is missing",
    );
    expect(admin.textContent?.trim()).toBe("Admin");
  });
});

describe("HostApp joining a Space from Your Spaces", () => {
  const account: TestAccount = {
    id: "owner-join",
    email: "owner@example.test",
    email_verified: true,
    display_name: "Owner",
    is_operator: false,
    space_quota: 2,
  };
  const space: TestAdminSpace = {
    id: "space-join",
    owner_account_id: account.id,
    address: "work",
    name: "Work",
    owner_email: account.email,
    status: "active",
  };

  function joinField(view: ReturnType<typeof render>): HTMLInputElement {
    return inputBySelector(view.container, 'input[name="invitation_link"]');
  }

  function submitJoin(view: ReturnType<typeof render>, value: string) {
    const field = joinField(view);
    flush(() => fireEvent.input(field, { target: { value } }));
    const form = required(field.closest("form"), "the Join form is missing");
    flush(() => fireEvent.submit(form));
  }

  it("shows Join a Space to an Account with no quota and hides the failing form", async () => {
    mockHostApi({ account: { ...account, space_quota: 0 }, quota: 1 });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.getByRole("heading", { name: "Join a Space" })).toBeTruthy();
    expect(joinField(view)).toBeTruthy();
    expect(view.container.querySelector(".host__create form")).toBeNull();
    expect(view.container.textContent).toContain("You have no Space quota right now.");
    expect(view.container.textContent).toContain(
      "No Space yet. Paste an invitation link below to join one.",
    );
  });

  it("hides a create that a full quota would refuse", async () => {
    mockHostApi({ account: { ...account, space_quota: 1 }, quota: 1, spaces: [space] });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.container.querySelector(".host__create form")).toBeNull();
    expect(view.container.textContent).toContain("You have used all 1 of your 1 Spaces.");
  });

  it("keeps the create form while the quota has room", async () => {
    mockHostApi({ account, quota: 1, spaces: [space] });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.container.querySelector(".host__create form")).not.toBeNull();
    expect(view.container.querySelector(".host__join-space")).not.toBeNull();
  });

  it("opens this deployment's Space invitation in place", async () => {
    const fetchSpy = mockHostApi({ account, quota: 1, spaces: [space] });
    const view = render(() => <HostApp />);
    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());

    submitJoin(view, "/space-invite#secret");

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Join this Space" })).toBeTruthy(),
    );
    expect(window.location.pathname).toBe("/space-invite");
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/space-invitations/lookup",
      expect.objectContaining({ method: "POST", body: JSON.stringify({ token: "secret" }) }),
    );
    // The route is a state of this page: the deployment was not read again.
    expect(fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/config")).toHaveLength(
      1,
    );
  });

  it("opens an Account invitation for the signed-in Account in place", async () => {
    const fetchSpy = mockHostApi({ account, quota: 3 });
    const view = render(() => <HostApp />);
    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());

    submitJoin(view, "http://localhost:3000/invite#account-secret");

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Accept your invitation" })).toBeTruthy(),
    );
    expect(window.location.pathname).toBe("/invite");
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/invitations/lookup",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ token: "account-secret" }),
      }),
    );
  });

  it("refuses a link from another origin without leaving Your Spaces", async () => {
    const fetchSpy = mockHostApi({ account, quota: 1, spaces: [space] });
    const view = render(() => <HostApp />);
    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());

    submitJoin(view, "https://evil.example/space-invite#secret");

    expect(window.location.pathname).toBe("/");
    expect(view.container.textContent).toContain(
      "Paste a Space or Account invitation link from localhost:3000.",
    );
    expect(joinField(view).getAttribute("aria-invalid")).toBe("true");
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/space-invitations/lookup"),
    ).toBe(false);
  });
});
