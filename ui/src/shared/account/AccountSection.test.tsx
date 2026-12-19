import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, type MockInstance, vi } from "vitest";
import { AccountSection, createAccountSectionState } from "@/shared/account";
import {
  ApiError,
  type AuthenticatorSetup,
  api,
  type DeploymentConfig,
  type ExternalProviderView,
  type HostMe,
  type LinkedIdentityView,
  type Session,
  type User,
} from "@/shared/api";
import { DEFAULT_SPACE_EXPORT_FILE_NAME } from "@/shared/desktop";
import { setLocale } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";

const deployment: DeploymentConfig = {
  initialized: true,
  ux_mode: "single",
  address_mode: "single_origin",
  require_email: true,
  email_delivery: true,
  email_otp_enabled: false,
  registration_mode: "invite_only",
  default_space_quota: 1,
  initial_credit_enabled: false,
  passkey_enabled: false,
  default_space_id: null,
  root_origin: "http://neha.test",
  domain: "neha.test",
  password_login: true,
  external_providers: [],
  account: null,
};

const identity: HostMe = {
  id: "account-1",
  email: "ada@example.test",
  username: null,
  email_verified: false,
  display_name: "Ada",
  is_operator: false,
  space_quota: 1,
  status: "active",
  created_at: 0,
  has_authenticator: false,
  has_password: false,
  has_passkey: false,
};

type SectionProps = Parameters<typeof AccountSection>[0];

function renderSection(
  overrides: Partial<DeploymentConfig> = {},
  extra: Partial<SectionProps> = {},
  liveHostIdentity?: () => HostMe | null,
  liveShown?: () => boolean,
) {
  return render(() => (
    <AccountSection
      shown={liveShown ? liveShown() : true}
      hideTitle
      state={createAccountSectionState()}
      account={{ id: "account-1", display_name: "Ada", is_admin: false, role: "member" }}
      identity="ada@example.test"
      operator={false}
      deployment={{ ...deployment, ...overrides }}
      users={[]}
      sessions={[]}
      sessionsStatus="ready"
      busy={false}
      error={null}
      onAuthenticatorStart={async () => null}
      onAuthenticatorConfirm={async () => false}
      onAuthenticatorRemove={async () => false}
      onRevokeSession={async () => false}
      onRevokeOtherSessions={async () => false}
      onRefreshSessions={async () => {}}
      onSignOut={() => {}}
      onSessionExpired={() => {}}
      onEnterDeviceCode={() => {}}
      onSignOutEverywhere={async () => false}
      onChangePassword={async () => false}
      onNote={() => {}}
      {...extra}
      hostIdentity={liveHostIdentity ? liveHostIdentity() : extra.hostIdentity}
    />
  ));
}

// Lets the microtask chains a settled answer starts run before a test reads the view.
async function settle() {
  for (let turn = 0; turn < 4; turn += 1) await Promise.resolve();
  flush();
}

// The change-email panel, whether it shows its closed form or its fields.
function emailPanel(view: ReturnType<typeof renderSection>): HTMLElement {
  const heading = Array.from(view.container.querySelectorAll<HTMLElement>("h3, h4")).find(
    (known) => known.textContent === "Change email",
  );
  const panel = heading?.closest<HTMLElement>(".panel__form");
  if (!panel) throw new Error("no Change email panel in the view");
  return panel;
}

// Opens the panel and answers its first field, which everything else builds on.
async function openEmailChange(
  view: ReturnType<typeof renderSection>,
  email = "new@example.test",
): Promise<HTMLElement> {
  const open = await view.findByRole("button", { name: "Change email" });
  flush(() => fireEvent.click(open));
  const panel = emailPanel(view);
  const field = (await within(panel).findByLabelText("New email")) as HTMLInputElement;
  flush(() => fireEvent.input(field, { target: { value: email } }));
  return panel;
}

let hostMe: MockInstance<typeof api.hostMe>;
let identitiesSpy: MockInstance<typeof api.identities>;

beforeEach(() => {
  setLocale("en-US");
  hostMe = vi.spyOn(api, "hostMe").mockResolvedValue(identity);
  identitiesSpy = vi.spyOn(api, "identities").mockResolvedValue({ identities: [] });
  // The Account section also reads passkeys; leaving that read pending would
  // keep an unrelated loading status in the view.
  vi.spyOn(api, "passkeys").mockResolvedValue([]);
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  history.replaceState(null, "", "/");
  delete (window as { nehaDesktop?: unknown }).nehaDesktop;
});

// Stands in for the Desktop Space page's preload bridge, whose presence is
// what tells the client it runs inside the app.
function installDesktopBridge(): void {
  (window as Window).nehaDesktop = { openSpaces: vi.fn() } as unknown as Window["nehaDesktop"];
}

const soloLocalDeployment: Partial<DeploymentConfig> = {
  require_email: false,
  email_delivery: false,
  deployment_mode: "local",
  address_mode: "single_origin",
  connect_enabled: false,
};

function sessionFixtures(): Session[] {
  const seen = { createdAt: 1_700_000_000_000_000, lastSeen: 1_700_000_001_000_000 };
  return [
    { id: "s1", kind: "browser", name: "This browser", current: true, ...seen },
    { id: "s2", kind: "cli", name: "laptop", current: false, ...seen },
    { id: "s3", kind: "desktop", name: "Work desktop", current: false, ...seen },
  ];
}

describe("AccountSection email verification", () => {
  it("keeps the code input to six digits", async () => {
    const request = vi.spyOn(api, "requestEmailVerification").mockResolvedValue({ sent: true });
    const view = renderSection();

    const send = await view.findByRole("button", { name: "Send code" });
    flush(() => fireEvent.click(send));
    await waitFor(() => expect(request).toHaveBeenCalledOnce());

    const input = (await view.findByLabelText("Verification code")) as HTMLInputElement;
    expect(input.maxLength).toBe(6);
    expect(input.getAttribute("pattern")).toBe("[0-9]{6}");

    flush(() => fireEvent.input(input, { target: { value: "1a2b3c4d5e6f7" } }));
    expect(input.value).toBe("123456");
  });

  it("offers a resend that counts down for a minute after the code is requested", async () => {
    const request = vi.spyOn(api, "requestEmailVerification").mockResolvedValue({ sent: true });
    const view = renderSection();

    const send = await view.findByRole("button", { name: "Send code" });
    vi.useFakeTimers();
    try {
      flush(() => fireEvent.click(send));
      await vi.advanceTimersByTimeAsync(0);
      flush();
      expect(request).toHaveBeenCalledOnce();

      expect(
        view.getByRole<HTMLButtonElement>("button", { name: "Resend code (60s)" }).disabled,
      ).toBe(true);

      vi.advanceTimersByTime(1_000);
      flush();
      expect(
        view.getByRole<HTMLButtonElement>("button", { name: "Resend code (59s)" }).disabled,
      ).toBe(true);

      vi.advanceTimersByTime(59_000);
      flush();
      expect(view.getByRole<HTMLButtonElement>("button", { name: "Resend code" }).disabled).toBe(
        false,
      );
    } finally {
      vi.useRealTimers();
    }
  });

  it("reports a send failure and mentions initial credit when enabled on account verification", async () => {
    vi.spyOn(api, "requestEmailVerification").mockRejectedValueOnce(
      new ApiError(400, "invalid_argument", "the email could not be sent"),
    );
    const view = renderSection({ initial_credit_enabled: true });

    expect(
      await view.findByText(
        "Verify your email to reset your password and claim your initial Deployment credit. Until then, both stay unavailable.",
      ),
    ).toBeTruthy();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Send code" })));
    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe("The code could not be sent. Try again."),
    );
  });

  it("reports a verified email to its page after re-reading the identity", async () => {
    vi.spyOn(api, "requestEmailVerification").mockResolvedValue({ sent: true });
    const verify = vi.spyOn(api, "verifyEmail").mockImplementation(async () => {
      const verified = { ...identity, email_verified: true };
      hostMe.mockResolvedValue(verified);
      return verified;
    });
    const onEmailVerified = vi.fn();
    const view = renderSection({}, { onEmailVerified });

    const send = await view.findByRole("button", { name: "Send code" });
    flush(() => fireEvent.click(send));
    const code = (await view.findByLabelText("Verification code")) as HTMLInputElement;
    flush(() => fireEvent.input(code, { target: { value: "123456" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Verify" })));

    await waitFor(() => expect(onEmailVerified).toHaveBeenCalledOnce());
    expect(verify).toHaveBeenCalledWith("123456");
    await waitFor(() =>
      expect(view.queryByRole("heading", { name: "Verify your email" })).toBeNull(),
    );
  });
});

describe("AccountSection external sign-in", () => {
  const google: ExternalProviderView = { id: "google", kind: "google", display_name: "Google" };
  const github: ExternalProviderView = { id: "github", kind: "github", display_name: "GitHub" };
  const linkedGoogle = (overrides: Partial<LinkedIdentityView> = {}): LinkedIdentityView => ({
    id: "link-1",
    provider_id: "google",
    kind: "google",
    display_name: "Google",
    email: "ada@gmail.test",
    created_at: 0,
    ...overrides,
  });
  // The one-time value a link callback leaves for the page to spend.
  const LINK_TOKEN = "a".repeat(43);

  it("shows nothing when the Deployment configures no provider and nothing is linked", async () => {
    const view = renderSection();
    await waitFor(() => expect(hostMe).toHaveBeenCalledOnce());
    // The links are still read: a provider the Operator removed must not hide
    // the account that linked it while the provider existed.
    await waitFor(() => expect(identitiesSpy).toHaveBeenCalledOnce());

    expect(view.queryByText("External sign-in")).toBeNull();
    expect(view.queryByRole("button", { name: /^Link/ })).toBeNull();
  });

  it("keeps a link that outlived its provider removable", async () => {
    identitiesSpy.mockResolvedValue({ identities: [linkedGoogle()] });
    const unlink = vi.spyOn(api, "unlinkIdentity").mockResolvedValue(undefined);
    const view = renderSection();

    const trigger = await view.findByRole("button", { name: "Unlink Google" });
    expect(view.getByText("ada@gmail.test")).toBeTruthy();
    // No provider is offered to link, so only the cleanup remains.
    expect(view.queryByRole("button", { name: "Link Google" })).toBeNull();

    flush(() => fireEvent.click(trigger));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Unlink" })));
    await waitFor(() => expect(unlink).toHaveBeenCalledWith("link-1"));
  });

  it("offers one Link button for each provider that is not linked yet", async () => {
    const view = renderSection({ external_providers: [google, github] });

    expect(await view.findByRole("button", { name: "Link Google" })).toBeTruthy();
    expect(await view.findByRole("button", { name: "Link GitHub" })).toBeTruthy();
    expect(view.getAllByRole("button", { name: /^Link / })).toHaveLength(2);
  });

  it("shows a linked provider's address and its unlink action", async () => {
    identitiesSpy.mockResolvedValue({ identities: [linkedGoogle()] });
    const view = renderSection({ external_providers: [google, github] });

    expect(await view.findByText("ada@gmail.test")).toBeTruthy();
    expect(view.getByRole("button", { name: "Unlink Google" })).toBeTruthy();
    expect(view.queryByRole("button", { name: "Link Google" })).toBeNull();
    expect(view.getByRole("button", { name: "Link GitHub" })).toBeTruthy();
  });

  it("arms an unlink on the first press and deletes on the second", async () => {
    identitiesSpy.mockResolvedValue({ identities: [linkedGoogle()] });
    const unlink = vi.spyOn(api, "unlinkIdentity").mockResolvedValue(undefined);
    const view = renderSection({ external_providers: [google] });

    const trigger = await view.findByRole("button", { name: "Unlink Google" });
    flush(() => fireEvent.click(trigger));
    expect(unlink).not.toHaveBeenCalled();
    expect(view.getByRole("button", { name: "Cancel" })).toBeTruthy();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Unlink" })));
    await waitFor(() => expect(unlink).toHaveBeenCalledWith("link-1"));
    await waitFor(() => expect(view.getByRole("status").textContent).toBe("Unlinked Google."));
    expect(view.queryByText("ada@gmail.test")).toBeNull();
    // The provider is still configured, so its row stays and offers Link again.
    expect(view.getByRole("button", { name: "Link Google" })).toBeTruthy();
  });

  it("keeps the last sign-in method and names the step that replaces it", async () => {
    identitiesSpy.mockResolvedValue({ identities: [linkedGoogle()] });
    vi.spyOn(api, "unlinkIdentity").mockRejectedValue(
      new ApiError(400, "last_sign_in_method", "that is the only way this Account can sign in"),
    );
    const view = renderSection({ external_providers: [google] });

    const trigger = await view.findByRole("button", { name: "Unlink Google" });
    flush(() => fireEvent.click(trigger));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Unlink" })));

    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe(
        "This is the only way this Account can sign in. Set a password first, then unlink.",
      ),
    );
    // The refusal changed nothing: the provider is still linked.
    expect(view.getByRole("button", { name: "Unlink Google" })).toBeTruthy();
    expect(view.getByText("ada@gmail.test")).toBeTruthy();
  });

  const lastSignInCases: Array<[string, Partial<DeploymentConfig>, string]> = [
    ["a passkey is offered", { password_login: false, passkey_enabled: true }, "Add a passkey"],
    [
      "no other way is offered",
      { password_login: false, passkey_enabled: false },
      "Link another external identity",
    ],
  ];

  for (const [when, overrides, next] of lastSignInCases) {
    it(`names how to replace the last sign-in method when ${when}`, async () => {
      identitiesSpy.mockResolvedValue({ identities: [linkedGoogle()] });
      vi.spyOn(api, "unlinkIdentity").mockRejectedValue(
        new ApiError(400, "last_sign_in_method", "that is the only way this Account can sign in"),
      );
      const view = renderSection({ external_providers: [google], ...overrides });

      const trigger = await view.findByRole("button", { name: "Unlink Google" });
      flush(() => fireEvent.click(trigger));
      flush(() => fireEvent.click(view.getByRole("button", { name: "Unlink" })));

      await waitFor(() =>
        expect(view.getByRole("alert").textContent).toBe(
          `This is the only way this Account can sign in. ${next} first, then unlink.`,
        ),
      );
    });
  }

  it("hands the browser to the provider to link it", async () => {
    const link = vi.spyOn(api, "linkIdentity").mockResolvedValue({
      url: "https://accounts.google.com/o/oauth2/v2/auth?state=abc",
    });
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const view = renderSection({ external_providers: [google] });

    const button = await view.findByRole("button", { name: "Link Google" });
    flush(() => fireEvent.click(button));

    await waitFor(() => expect(link).toHaveBeenCalledWith("google"));
    expect(assign).toHaveBeenCalledWith("https://accounts.google.com/o/oauth2/v2/auth?state=abc");
  });

  it("reports a refused link request in place", async () => {
    vi.spyOn(api, "linkIdentity").mockRejectedValue(
      new ApiError(403, "external_sign_in_refused", "the provider refused the sign-in"),
    );
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const view = renderSection({ external_providers: [google] });

    const button = await view.findByRole("button", { name: "Link Google" });
    flush(() => fireEvent.click(button));

    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe("Could not link Google. Try again."),
    );
    expect(assign).not.toHaveBeenCalled();
  });

  it("says the linked accounts are loading before they arrive", async () => {
    let resolveLoad!: (answer: Awaited<ReturnType<typeof api.identities>>) => void;
    identitiesSpy.mockReturnValue(
      new Promise((done) => {
        resolveLoad = done;
      }),
    );
    const view = renderSection({ external_providers: [google] });

    expect(await view.findByText("Loading linked accounts…")).toBeTruthy();
    resolveLoad({ identities: [] });
    await waitFor(() => expect(view.queryByText("Loading linked accounts…")).toBeNull());
    expect(view.getByRole("button", { name: "Link Google" })).toBeTruthy();
  });

  it("explains the callback failure with the sign-in page's copy and drops the address value", async () => {
    history.replaceState(null, "", "/account?oauth_error=taken&keep=1");
    const view = renderSection({ external_providers: [google] });

    const message = await view.findByText(
      "This external account is already linked to another Account. Sign in with that Account, or unlink it there first.",
    );
    expect(message.closest('[role="alert"]')).toBeTruthy();
    expect(window.location.search).toBe("?keep=1");
  });

  it("finishes the link the callback left and re-reads the list", async () => {
    history.replaceState(null, "", `/account?oauth_pending=${LINK_TOKEN}&keep=1`);
    identitiesSpy.mockResolvedValue({ identities: [linkedGoogle()] });
    const complete = vi
      .spyOn(api, "completeIdentityLink")
      .mockResolvedValue({ provider_id: "google" });
    const view = renderSection({ external_providers: [google] });

    const status = await view.findByText("Linked Google.");
    expect(status.getAttribute("role")).toBe("status");
    // The same-origin finish carries the token the callback could not spend.
    expect(complete).toHaveBeenCalledWith(LINK_TOKEN);
    // The list is read again, so the link that just landed is on screen.
    expect(await view.findByText("ada@gmail.test")).toBeTruthy();
    expect(identitiesSpy).toHaveBeenCalledOnce();
    expect(window.location.search).toBe("?keep=1");
  });

  it("names an external account another Account already linked", async () => {
    history.replaceState(null, "", `/account?oauth_pending=${LINK_TOKEN}`);
    const complete = vi
      .spyOn(api, "completeIdentityLink")
      .mockRejectedValue(new ApiError(409, "identity_taken", "already linked elsewhere"));
    const view = renderSection({ external_providers: [google] });

    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe(
        "This external account is already linked to another Account. Sign in with that Account, or unlink it there first.",
      ),
    );
    expect(complete).toHaveBeenCalledWith(LINK_TOKEN);
    expect(window.location.search).toBe("");
  });

  it("says a spent link has to start over", async () => {
    history.replaceState(null, "", `/account?oauth_pending=${LINK_TOKEN}`);
    vi.spyOn(api, "completeIdentityLink").mockRejectedValue(
      new ApiError(403, "external_sign_in_refused", "the link expired; start again"),
    );
    const view = renderSection({ external_providers: [google] });

    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe("The link expired. Start again."),
    );
    expect(window.location.search).toBe("");
  });
});

describe("AccountSection email change", () => {
  it("stays hidden on a deployment without email", async () => {
    const withoutEmail = renderSection({ require_email: false });
    await waitFor(() => expect(hostMe).toHaveBeenCalledOnce());
    expect(withoutEmail.queryByText("Change email")).toBeNull();

    cleanup();
    const local = renderSection({ require_email: true, deployment_mode: "local" });
    await waitFor(() => expect(hostMe).toHaveBeenCalledTimes(2));
    expect(local.queryByText("Change email")).toBeNull();
  });

  it("sends the current password and keeps the code to six digits", async () => {
    hostMe.mockResolvedValue({ ...identity, has_password: true });
    const request = vi
      .spyOn(api, "requestEmailChange")
      .mockResolvedValue({ sent: true, account: null });
    const view = renderSection();
    const panel = await openEmailChange(view);

    const password = within(panel).getByLabelText("Current password");
    flush(() => fireEvent.input(password, { target: { value: "hunter22" } }));
    flush(() => fireEvent.click(within(panel).getByRole("button", { name: "Send code" })));
    await waitFor(() => expect(request).toHaveBeenCalledOnce());
    expect(request).toHaveBeenCalledWith({ email: "new@example.test", password: "hunter22" });

    const code = (await within(panel).findByLabelText("Verification code")) as HTMLInputElement;
    expect(code.maxLength).toBe(6);
    expect(code.getAttribute("pattern")).toBe("[0-9]{6}");

    flush(() => fireEvent.input(code, { target: { value: "1a2b3c4d5e6f7" } }));
    expect(code.value).toBe("123456");
  });

  it("confirms the code and re-reads the Account", async () => {
    const current = { ...identity };
    const me = hostMe.mockImplementation(async () => current);
    vi.spyOn(api, "requestEmailChange").mockResolvedValue({ sent: true, account: null });
    const confirm = vi.spyOn(api, "confirmEmailChange").mockImplementation(async ({ email }) => {
      Object.assign(current, { email, email_verified: true });
      return current;
    });
    const changed = vi.fn();
    const refreshSessions = vi.fn(async () => {});
    const view = renderSection({}, { onEmailChanged: changed, onRefreshSessions: refreshSessions });
    const panel = await openEmailChange(view);

    flush(() => fireEvent.click(within(panel).getByRole("button", { name: "Send code" })));
    const code = (await within(panel).findByLabelText("Verification code")) as HTMLInputElement;
    flush(() => fireEvent.input(code, { target: { value: "123456" } }));
    flush(() => fireEvent.click(within(panel).getByRole("button", { name: "Confirm change" })));

    await waitFor(() =>
      expect(confirm).toHaveBeenCalledWith({ email: "new@example.test", code: "123456" }),
    );
    await waitFor(() => expect(me).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(view.container.textContent).toContain("new@example.test"));
    expect(view.getByText("Email changed.")).toBeTruthy();
    // The page above the shared section reads this to refresh its own header.
    await waitFor(() => expect(changed).toHaveBeenCalled());
    expect(changed.mock.calls[0]?.[0]).toMatchObject({ email: "new@example.test" });
    // The change ended the Account's other Sessions, so the list is re-read.
    await waitFor(() => expect(refreshSessions).toHaveBeenCalledOnce());
  });

  it("names an email another Account already uses", async () => {
    vi.spyOn(api, "requestEmailChange").mockRejectedValue(
      new ApiError(409, "email_taken", "an Account already uses that email"),
    );
    const view = renderSection();
    const panel = await openEmailChange(view);

    flush(() => fireEvent.click(within(panel).getByRole("button", { name: "Send code" })));
    await waitFor(() =>
      expect(within(panel).getByRole("alert").textContent).toBe(
        "Another Account already uses that email.",
      ),
    );
  });

  it("changes the address at once when the deployment cannot send email", async () => {
    const current = { ...identity };
    hostMe.mockImplementation(async () => current);
    const request = vi.spyOn(api, "requestEmailChange").mockImplementation(async () => {
      const changed = { ...identity, email: "new@example.test", email_verified: true };
      Object.assign(current, changed);
      return { sent: false, account: changed };
    });
    const view = renderSection({ email_delivery: false });
    const panel = await openEmailChange(view);

    flush(() => fireEvent.click(within(panel).getByRole("button", { name: "Change email" })));
    await waitFor(() => expect(request).toHaveBeenCalledOnce());
    await waitFor(() => expect(view.container.textContent).toContain("new@example.test"));
    expect(within(panel).queryByLabelText("Verification code")).toBeNull();
    expect(view.getByText("Email changed.")).toBeTruthy();
  });

  it("asks for an Authenticator code only when one is enabled", async () => {
    hostMe.mockResolvedValue({ ...identity, email_verified: true, has_authenticator: true });
    const view = renderSection();
    const panel = await openEmailChange(view);
    const code = (await within(panel).findByLabelText("Authenticator code")) as HTMLInputElement;
    expect(code.maxLength).toBe(6);

    cleanup();
    hostMe.mockResolvedValue({ ...identity, email_verified: true, has_authenticator: false });
    const second = renderSection();
    const secondPanel = await openEmailChange(second);
    expect(within(secondPanel).queryByLabelText("Authenticator code")).toBeNull();
  });

  it("asks for an Authenticator code after enrolling one on the same page", async () => {
    let current: HostMe = { ...identity, email_verified: true, has_authenticator: false };
    const me = hostMe.mockImplementation(async () => current);
    const users: User[] = [
      { id: "account-1", display_name: "Ada", role: "member", authenticator: false },
    ];
    const start = async (): Promise<AuthenticatorSetup> => ({
      uri: "otpauth://totp/Neha:ada@example.test?secret=JBSWY3DPEHPK3PXP",
      secret: "JBSWY3DPEHPK3PXP",
      algorithm: "SHA1",
      digits: 6,
      period: 30,
    });
    const confirm = vi.fn(async (_code: string) => {
      current = { ...current, has_authenticator: true };
      return true;
    });
    const view = renderSection(
      {},
      { users, onAuthenticatorStart: start, onAuthenticatorConfirm: confirm },
    );

    flush(() => fireEvent.click(view.getByRole("button", { name: "Add an Authenticator" })));
    const enrollment = (await view.findByLabelText(
      "Enter the six-digit code to confirm",
    )) as HTMLInputElement;
    flush(() => fireEvent.input(enrollment, { target: { value: "123456" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Confirm" })));
    await waitFor(() => expect(confirm).toHaveBeenCalledWith("123456"));
    await waitFor(() => expect(me).toHaveBeenCalledTimes(2));

    // The email form reads the section's own identity, so the enrollment must
    // refresh it or the form would never ask for the factor the server requires.
    const panel = await openEmailChange(view);
    const code = (await within(panel).findByLabelText("Authenticator code")) as HTMLInputElement;
    expect(code.maxLength).toBe(6);
  });

  it("stops asking for an Authenticator code after removing one on the same page", async () => {
    let current: HostMe = { ...identity, email_verified: true, has_authenticator: true };
    const me = hostMe.mockImplementation(async () => current);
    const users: User[] = [
      { id: "account-1", display_name: "Ada", role: "member", authenticator: true },
    ];
    const remove = vi.fn(async (_code: string) => {
      current = { ...current, has_authenticator: false };
      return true;
    });
    const view = renderSection({}, { users, onAuthenticatorRemove: remove });

    flush(() => fireEvent.click(view.getByRole("button", { name: "Remove" })));
    const removal = (await view.findByLabelText(
      "Enter a code to remove the Authenticator",
    )) as HTMLInputElement;
    flush(() => fireEvent.input(removal, { target: { value: "123456" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Confirm" })));
    await waitFor(() => expect(remove).toHaveBeenCalledWith("123456"));
    await waitFor(() => expect(me).toHaveBeenCalledTimes(2));

    const panel = await openEmailChange(view);
    expect(within(panel).queryByLabelText("Authenticator code")).toBeNull();
  });

  it("waits for a code only when the answer says one was sent", async () => {
    const request = vi.spyOn(api, "requestEmailChange");
    request.mockResolvedValueOnce({ sent: true, account: null });
    const view = renderSection();
    const panel = await openEmailChange(view);

    flush(() => fireEvent.click(within(panel).getByRole("button", { name: "Send code" })));
    await waitFor(() => expect(request).toHaveBeenCalledOnce());
    expect(await within(panel).findByLabelText("Verification code")).toBeTruthy();
    expect(view.queryByText("Email changed.")).toBeNull();

    cleanup();
    const current = { ...identity };
    hostMe.mockImplementation(async () => current);
    request.mockImplementation(async () => {
      const changed = { ...identity, email: "new@example.test", email_verified: true };
      Object.assign(current, changed);
      return { sent: false, account: changed };
    });
    const second = renderSection({ email_delivery: false });
    const secondPanel = await openEmailChange(second);

    flush(() => fireEvent.click(within(secondPanel).getByRole("button", { name: "Change email" })));
    await waitFor(() => expect(second.container.textContent).toContain("new@example.test"));
    expect(within(secondPanel).queryByLabelText("Verification code")).toBeNull();
    expect(second.getByText("Email changed.")).toBeTruthy();
  });

  it("names the same address only for email_unchanged", async () => {
    const request = vi.spyOn(api, "requestEmailChange");
    request.mockRejectedValueOnce(
      new ApiError(400, "email_unchanged", "that is already your email"),
    );
    const view = renderSection();
    const panel = await openEmailChange(view);

    flush(() => fireEvent.click(within(panel).getByRole("button", { name: "Send code" })));
    await waitFor(() =>
      expect(within(panel).getByRole("alert").textContent).toBe("That is already your email."),
    );

    cleanup();
    // Any other refusal, such as a mailer that could not deliver the code,
    // reaches the form as invalid_argument and is a failed change.
    request.mockRejectedValueOnce(
      new ApiError(400, "invalid_argument", "the mailer refused the message"),
    );
    const second = renderSection();
    const secondPanel = await openEmailChange(second);

    flush(() => fireEvent.click(within(secondPanel).getByRole("button", { name: "Send code" })));
    await waitFor(() =>
      expect(within(secondPanel).getByRole("alert").textContent).toBe(
        "The email could not be changed. Try again.",
      ),
    );
  });

  it("maps invalid_authenticator_code distinctly and requires a fresh Authenticator code to resend", async () => {
    hostMe.mockResolvedValue({ ...identity, email_verified: true, has_authenticator: true });
    const request = vi.spyOn(api, "requestEmailChange");
    request
      .mockRejectedValueOnce(
        new ApiError(400, "invalid_authenticator_code", "the authenticator code is not correct"),
      )
      .mockResolvedValueOnce({ sent: true, account: null })
      .mockResolvedValueOnce({ sent: true, account: null });

    const view = renderSection();
    const panel = await openEmailChange(view);
    const totpInput = (await within(panel).findByLabelText(
      "Authenticator code",
    )) as HTMLInputElement;

    flush(() => fireEvent.input(totpInput, { target: { value: "111111" } }));
    flush(() => fireEvent.click(within(panel).getByRole("button", { name: "Send code" })));
    await waitFor(() =>
      expect(within(panel).getByRole("alert").textContent).toBe(
        "The Authenticator code is not correct. Enter the current 6-digit code.",
      ),
    );

    vi.useFakeTimers();
    try {
      flush(() => fireEvent.input(totpInput, { target: { value: "222222" } }));
      flush(() => fireEvent.click(within(panel).getByRole("button", { name: "Send code" })));
      await vi.advanceTimersByTimeAsync(0);
      flush();
      expect(request).toHaveBeenCalledTimes(2);
      expect(request).toHaveBeenLastCalledWith({ email: "new@example.test", totp: "222222" });

      // The consumed Authenticator step is cleared so resend cannot reuse it.
      expect(totpInput.value).toBe("");
      expect(
        within(panel).getByText("Enter a new Authenticator code before resending."),
      ).toBeTruthy();

      vi.advanceTimersByTime(60_000);
      flush();
      const resend = within(panel).getByRole<HTMLButtonElement>("button", { name: "Send code" });
      expect(resend.disabled).toBe(true);

      flush(() => fireEvent.input(totpInput, { target: { value: "333333" } }));
      expect(resend.disabled).toBe(false);

      flush(() => fireEvent.click(resend));
      await vi.advanceTimersByTimeAsync(0);
      flush();
      expect(request).toHaveBeenCalledTimes(3);
      expect(request).toHaveBeenLastCalledWith({ email: "new@example.test", totp: "333333" });
      expect(totpInput.value).toBe("");
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("AccountSection password sign-in policy", () => {
  it("hides the password form when the Deployment turns password sign-in off", async () => {
    hostMe.mockResolvedValue({ ...identity, has_password: true });
    const on = renderSection();
    await waitFor(() => expect(on.getByRole("button", { name: "Change password" })).toBeTruthy());
    cleanup();

    const off = renderSection({ password_login: false });
    await waitFor(() => expect(hostMe).toHaveBeenCalledTimes(2));
    expect(off.queryByRole("button", { name: "Change password" })).toBeNull();
    expect(off.queryByRole("button", { name: "Set password" })).toBeNull();
    expect(off.queryByText("Password")).toBeNull();
    expect(off.container.querySelector('input[name="current_password"]')).toBeNull();
  });
});

describe("AccountSection console surface", () => {
  it("renders inline security on the Console page while preserving real subdomain address_mode", async () => {
    vi.spyOn(api, "passkeys").mockResolvedValue([]);
    const view = renderSection(
      {
        ux_mode: "multi",
        address_mode: "subdomain",
        deployment_mode: "local",
        connect_enabled: false,
      },
      { surface: "console" },
    );

    await waitFor(() => expect(hostMe).toHaveBeenCalledOnce());
    // The Console page is the Account's single home, so it manages the
    // credential inline rather than pointing at a Deployment root.
    expect(view.getByText("Sessions")).toBeTruthy();
    // Passkeys are managed on request: the row opens the list and its actions.
    flush(() => fireEvent.click(view.getByRole("button", { name: "Manage passkeys" })));
    await waitFor(() => expect(view.getByText("No passkey yet.")).toBeTruthy());
    // Because deployment.address_mode stays "subdomain" (never spoofed to
    // "single_origin"), PhoneConnectSection does not misclassify it as a
    // SingleOrigin Local deployment with remote access off.
    expect(view.queryByText(/Remote access is off/)).toBeNull();
  });
});

describe("AccountSection Local loopback mode", () => {
  it("hides public-auth controls in a loopback-only Local Space and restores them with Remote Access", async () => {
    const passkeys = vi.spyOn(api, "passkeys").mockResolvedValue([]);
    const identities = vi.spyOn(api, "identities").mockResolvedValue({ identities: [] });
    hostMe.mockResolvedValue({ ...identity, has_password: true });

    const loopback = renderSection(
      {
        deployment_mode: "local",
        address_mode: "single_origin",
        connect_enabled: false,
      },
      { operator: true },
    );
    await waitFor(() => expect(hostMe).toHaveBeenCalledOnce());
    expect(passkeys).not.toHaveBeenCalled();
    expect(identities).not.toHaveBeenCalled();
    expect(loopback.queryByText("Operator")).toBeNull();
    expect(loopback.queryByRole("button", { name: "Add a passkey" })).toBeNull();
    expect(loopback.queryByRole("heading", { name: "Authenticator" })).toBeNull();
    expect(loopback.queryByRole("heading", { name: "Change password" })).toBeNull();
    expect(loopback.getByText("Sessions")).toBeTruthy();
    expect(loopback.getByText(/Remote access is off/)).toBeTruthy();
    cleanup();

    const remote = renderSection(
      {
        deployment_mode: "local",
        address_mode: "single_origin",
        connect_enabled: true,
      },
      { operator: true },
    );
    await waitFor(() => expect(hostMe).toHaveBeenCalledTimes(2));
    expect(remote.queryByText("Operator")).toBeNull();
    flush(() => fireEvent.click(remote.getByRole("button", { name: "Manage passkeys" })));
    await waitFor(() => expect(remote.getByText("No passkey yet.")).toBeTruthy());
    expect(remote.getByRole("button", { name: "Change password" })).toBeTruthy();
  });

  it("keeps solo Local credential factors in a quiet fold under devices even without Remote Access", async () => {
    hostMe.mockResolvedValue({ ...identity, has_password: false });
    const view = renderSection(
      {
        require_email: false,
        email_delivery: false,
        deployment_mode: "local",
        address_mode: "single_origin",
        connect_enabled: false,
      },
      { soloLocal: true },
    );
    await waitFor(() => expect(hostMe).toHaveBeenCalledOnce());

    // The devices group leads, Sessions follows, and the credential factors sit
    // beneath them in a closed fold.
    const groups = Array.from(
      view.container.querySelectorAll<HTMLElement>(".settings-account__group"),
    );
    expect(groups).toHaveLength(3);
    expect(groups[0]?.textContent).toContain("Connect a new device");
    expect(groups[1]?.textContent).toContain("Sessions");
    const fold = groups[2]?.querySelector<HTMLDetailsElement>("details.disclosure");
    expect(fold).toBeTruthy();
    expect(fold?.querySelector("summary")?.textContent).toContain("Password & sign-in");
    expect(fold?.open).toBe(false);
    expect(view.queryByRole("heading", { name: "Sign-in and security" })).toBeNull();

    flush(() => {
      if (fold) fireEvent.click(fold.querySelector("summary") as HTMLElement);
    });
    expect(fold?.open).toBe(true);
    const setPassword = view.getByRole("button", { name: "Set password" });
    flush(() => fireEvent.click(setPassword));
    // A passwordless account sets its first password without a current one.
    expect(view.container.querySelector('input[name="new_password"]')).toBeTruthy();
    expect(view.container.querySelector('input[name="current_password"]')).toBeNull();
    expect(view.container.textContent).toContain(
      "Set a password so you can sign in from another browser with this username and password.",
    );
  });
});

describe("AccountSection sign-out self-lockout guard", () => {
  it("keeps sign-out hidden while the identity is pending or its read fails", async () => {
    installDesktopBridge();
    let rejectMe!: (reason?: unknown) => void;
    const pendingMe = new Promise<HostMe>((_resolve, reject) => {
      rejectMe = reject;
    });
    const read = vi.spyOn(api, "hostMe").mockReturnValue(pendingMe);
    const view = renderSection(soloLocalDeployment, {
      soloLocal: true,
      sessions: sessionFixtures(),
      sessionsStatus: "ready",
    });

    await waitFor(() => expect(read).toHaveBeenCalledOnce());
    expect(view.queryByRole("button", { name: "Sign out this client" })).toBeNull();
    expect(view.queryByRole("button", { name: "Sign out everywhere" })).toBeNull();
    expect(
      view.getByText(
        "Set a password or passkey under Password & sign-in before signing out this client.",
      ),
    ).toBeTruthy();

    rejectMe(new ApiError(500, "internal", "read failed"));
    await settle();
    expect(view.queryByRole("button", { name: "Sign out this client" })).toBeNull();
    expect(view.queryByRole("button", { name: "Sign out everywhere" })).toBeNull();
    expect(read).toHaveBeenCalledOnce();
  });

  it("keeps sign-out hidden when the shell has no identity yet", () => {
    installDesktopBridge();
    const view = renderSection(soloLocalDeployment, {
      soloLocal: true,
      hostIdentity: null,
      sessions: sessionFixtures(),
      sessionsStatus: "ready",
    });

    expect(hostMe).not.toHaveBeenCalled();
    expect(view.queryByRole("button", { name: "Sign out this client" })).toBeNull();
    expect(view.queryByRole("button", { name: "Sign out everywhere" })).toBeNull();
    expect(
      view.getByText(
        "Set a password or passkey under Password & sign-in before signing out this client.",
      ),
    ).toBeTruthy();
  });

  it("retries an unknown identity when the pane shows again, but not a known one", async () => {
    installDesktopBridge();
    hostMe
      .mockRejectedValueOnce(new ApiError(500, "internal", "read failed"))
      .mockResolvedValue({ ...identity, has_password: true });
    const [shown, setShown] = createSignal(true);
    const view = renderSection(
      soloLocalDeployment,
      { soloLocal: true, sessions: sessionFixtures() },
      undefined,
      () => shown(),
    );

    await waitFor(() => expect(hostMe).toHaveBeenCalledOnce());
    expect(view.queryByRole("button", { name: "Sign out this client" })).toBeNull();

    // The failed read left no identity; showing the pane again reads it once.
    setShown(false);
    flush();
    setShown(true);
    flush();
    await waitFor(() => expect(hostMe).toHaveBeenCalledTimes(2));
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Sign out this client" })).toBeTruthy(),
    );

    // The known identity is not re-read on every show.
    setShown(false);
    flush();
    setShown(true);
    flush();
    await settle();
    expect(hostMe).toHaveBeenCalledTimes(2);
    expect(view.getByRole("button", { name: "Sign out this client" })).toBeTruthy();
  });

  it("keeps the known identity when a credential refresh fails", async () => {
    installDesktopBridge();
    hostMe
      .mockResolvedValueOnce({ ...identity, has_password: true })
      .mockRejectedValueOnce(new ApiError(500, "internal", "read failed"));
    const onChangePassword = vi.fn(async () => true);
    const view = renderSection(soloLocalDeployment, { soloLocal: true, onChangePassword });
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Sign out this client" })).toBeTruthy(),
    );

    const fold = view.container.querySelector<HTMLDetailsElement>(
      "details.settings-account__login-methods",
    );
    if (!fold) throw new Error("no login methods fold");
    flush(() => fireEvent.click(fold.querySelector("summary") as HTMLElement));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Change password" })));
    const current = view.container.querySelector<HTMLInputElement>(
      'input[name="current_password"]',
    );
    const next = view.container.querySelector<HTMLInputElement>('input[name="new_password"]');
    const again = view.container.querySelector<HTMLInputElement>(
      'input[name="new_password_again"]',
    );
    if (!current || !next || !again) throw new Error("no password fields");
    flush(() => fireEvent.input(current, { target: { value: "old password" } }));
    flush(() => fireEvent.input(next, { target: { value: "new password" } }));
    flush(() => fireEvent.input(again, { target: { value: "new password" } }));
    fireEvent.submit(current.closest("form") as HTMLFormElement);

    await waitFor(() =>
      expect(onChangePassword).toHaveBeenCalledWith("old password", "new password"),
    );
    await waitFor(() => expect(hostMe).toHaveBeenCalledTimes(2));
    await settle();
    expect(view.getByRole("button", { name: "Sign out this client" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Sign out everywhere" })).toBeTruthy();
    expect(
      view.queryByText(
        "Set a password or passkey under Password & sign-in before signing out this client.",
      ),
    ).toBeNull();
  });

  it("hides sign-out live after removing the last passkey", async () => {
    installDesktopBridge();
    let me = { ...identity, has_password: false, has_passkey: true };
    const read = vi.spyOn(api, "hostMe").mockImplementation(async () => ({ ...me }));
    let keys = [{ id: "pk1", createdAt: 1_700_000_000_000, name: "Work key" }];
    vi.spyOn(api, "passkeys").mockImplementation(async () => keys.map((key) => ({ ...key })));
    const removePasskey = vi.spyOn(api, "removePasskey").mockImplementation(async (id) => {
      keys = keys.filter((key) => key.id !== id);
      me = { ...me, has_passkey: false };
    });
    const view = renderSection(soloLocalDeployment, {
      soloLocal: true,
      sessions: sessionFixtures(),
    });
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Sign out this client" })).toBeTruthy(),
    );

    const fold = view.container.querySelector<HTMLDetailsElement>(
      "details.settings-account__login-methods",
    );
    if (!fold) throw new Error("no login methods fold");
    flush(() => fireEvent.click(fold.querySelector("summary") as HTMLElement));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Manage passkeys" })));
    await waitFor(() => expect(view.getByText("Work key")).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("button", { name: "Remove" })));
    await waitFor(() => expect(view.getByRole("button", { name: "Remove passkey?" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("button", { name: "Remove passkey?" })));

    await waitFor(() => expect(removePasskey).toHaveBeenCalledWith("pk1"));
    await waitFor(() =>
      expect(view.queryByRole("button", { name: "Sign out this client" })).toBeNull(),
    );
    expect(view.queryByRole("button", { name: "Sign out everywhere" })).toBeNull();
    expect(
      view.getByText(
        "Set a password or passkey under Password & sign-in before signing out this client.",
      ),
    ).toBeTruthy();
    expect(read).toHaveBeenCalledTimes(2);
  });

  it("hides the self-lockout sign-outs on a passwordless Desktop solo Space and keeps other-session revocation", async () => {
    installDesktopBridge();
    const view = renderSection(soloLocalDeployment, {
      soloLocal: true,
      sessions: sessionFixtures(),
      sessionsStatus: "ready",
    });

    await waitFor(() =>
      expect(view.queryByRole("button", { name: "Sign out this client" })).toBeNull(),
    );
    expect(view.queryByRole("button", { name: "Sign out everywhere" })).toBeNull();
    expect(
      view.getByText(
        "Set a password or passkey under Password & sign-in before signing out this client.",
      ),
    ).toBeTruthy();
    // Ending the other sessions is still safe and stays available.
    expect(view.getByRole("button", { name: "Sign out other sessions" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Session actions for laptop" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Session actions for Work desktop" })).toBeTruthy();
    // A Desktop session names its client kind in the User's words.
    expect(view.container.textContent).toContain("Desktop app ·");
  });

  it("returns the sign-out controls once a password or passkey exists without re-reading the shell's identity", async () => {
    installDesktopBridge();
    const [current, setCurrent] = createSignal<HostMe>({
      ...identity,
      has_password: false,
      has_passkey: false,
    });
    const view = renderSection(soloLocalDeployment, { soloLocal: true }, () => current());

    expect(view.queryByRole("button", { name: "Sign out this client" })).toBeNull();
    expect(view.queryByRole("button", { name: "Sign out everywhere" })).toBeNull();
    // The shell already read this identity; the section does not duplicate it.
    expect(hostMe).not.toHaveBeenCalled();

    flush(() => setCurrent({ ...current(), has_password: true }));
    expect(view.getByRole("button", { name: "Sign out this client" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Sign out everywhere" })).toBeTruthy();
    expect(
      view.queryByText(
        "Set a password or passkey under Password & sign-in before signing out this client.",
      ),
    ).toBeNull();

    flush(() => setCurrent({ ...current(), has_password: false, has_passkey: true }));
    expect(view.getByRole("button", { name: "Sign out this client" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Sign out everywhere" })).toBeTruthy();
  });

  it("keeps sign-out available in an external browser, a shared Local Space, and a Hosted Space", () => {
    const passwordless = { ...identity, has_password: false, has_passkey: false };
    const browser = renderSection(soloLocalDeployment, {
      soloLocal: true,
      hostIdentity: passwordless,
    });
    expect(browser.getByRole("button", { name: "Sign out this client" })).toBeTruthy();
    expect(browser.getByRole("button", { name: "Sign out everywhere" })).toBeTruthy();
    browser.unmount();

    installDesktopBridge();
    const multiMember = renderSection(soloLocalDeployment, {
      soloLocal: false,
      hostIdentity: passwordless,
    });
    expect(multiMember.getByRole("button", { name: "Sign out this client" })).toBeTruthy();
    expect(multiMember.getByRole("button", { name: "Sign out everywhere" })).toBeTruthy();
    multiMember.unmount();

    const hosted = renderSection({}, { soloLocal: false, hostIdentity: passwordless });
    expect(hosted.getByRole("button", { name: "Sign out this client" })).toBeTruthy();
    expect(hosted.getByRole("button", { name: "Sign out everywhere" })).toBeTruthy();
  });

  it("keeps sign-out available for an unknown identity outside a Desktop personal Local Space", () => {
    const browser = renderSection(soloLocalDeployment, {
      soloLocal: true,
      hostIdentity: null,
    });
    expect(browser.getByRole("button", { name: "Sign out this client" })).toBeTruthy();
    expect(browser.getByRole("button", { name: "Sign out everywhere" })).toBeTruthy();
    browser.unmount();

    installDesktopBridge();
    const multiMember = renderSection(soloLocalDeployment, {
      soloLocal: false,
      hostIdentity: null,
    });
    expect(multiMember.getByRole("button", { name: "Sign out this client" })).toBeTruthy();
    expect(multiMember.getByRole("button", { name: "Sign out everywhere" })).toBeTruthy();
    multiMember.unmount();

    const hosted = renderSection({}, { soloLocal: false, hostIdentity: null });
    expect(hosted.getByRole("button", { name: "Sign out this client" })).toBeTruthy();
    expect(hosted.getByRole("button", { name: "Sign out everywhere" })).toBeTruthy();
  });

  it("names the Devices & security title and omits the redundant role in a solo Local Space", () => {
    installDesktopBridge();
    const owner = { id: "account-1", display_name: "Ada", is_admin: true, role: "owner" as const };
    const view = renderSection(soloLocalDeployment, {
      soloLocal: true,
      hideTitle: false,
      account: owner,
      hostIdentity: identity,
    });
    expect(view.getByRole("heading", { level: 2, name: "Devices & security" })).toBeTruthy();
    expect(view.queryByRole("heading", { level: 2, name: "Account & security" })).toBeNull();
    expect(view.container.querySelector(".settings-section__meta")?.textContent?.trim()).toBe(
      "Ada",
    );
    view.unmount();

    const shared = renderSection(
      {},
      {
        soloLocal: false,
        hideTitle: false,
        account: owner,
        identity: null,
        hostIdentity: identity,
      },
    );
    expect(shared.getByRole("heading", { level: 2, name: "Account & security" })).toBeTruthy();
    expect(shared.container.querySelector(".settings-section__meta")?.textContent?.trim()).toBe(
      "Ada · Space Owner",
    );
  });
});

describe("AccountSection local data export", () => {
  function installExportBridge(answer: unknown): ReturnType<typeof vi.fn> {
    const saveSpaceExportAs =
      typeof answer === "function"
        ? vi.fn(answer as () => Promise<unknown>)
        : vi.fn(async () => answer);
    (window as Window).nehaDesktop = {
      openSpaces: vi.fn(),
      saveSpaceExportAs,
    } as unknown as Window["nehaDesktop"];
    return saveSpaceExportAs;
  }

  it("shows the export action only on a Local deployment with the desktop bridge", () => {
    const browser = renderSection(soloLocalDeployment, { soloLocal: true });
    expect(browser.queryByRole("button", { name: "Export local data" })).toBeNull();
    browser.unmount();

    installDesktopBridge();
    const oldShell = renderSection(soloLocalDeployment, { soloLocal: true });
    expect(oldShell.queryByRole("button", { name: "Export local data" })).toBeNull();
    oldShell.unmount();

    installExportBridge({ ok: true });
    const hosted = renderSection({}, { soloLocal: false });
    expect(hosted.queryByRole("button", { name: "Export local data" })).toBeNull();
    hosted.unmount();

    const localSolo = renderSection(soloLocalDeployment, { soloLocal: true });
    expect(localSolo.getByRole("button", { name: "Export local data" })).toBeTruthy();
    localSolo.unmount();

    const localShared = renderSection(soloLocalDeployment, { soloLocal: false });
    expect(localShared.getByRole("button", { name: "Export local data" })).toBeTruthy();
  });

  it("keeps the export disabled while pending and reports the chosen path", async () => {
    let resolveAnswer!: (value: unknown) => void;
    const answer = new Promise((resolve) => {
      resolveAnswer = resolve;
    });
    const save = installExportBridge(answer);
    const view = renderSection(soloLocalDeployment, { soloLocal: true });
    const button = view.getByRole("button", { name: "Export local data" }) as HTMLButtonElement;

    flush(() => fireEvent.click(button));
    await waitFor(() => expect(save).toHaveBeenCalledWith(DEFAULT_SPACE_EXPORT_FILE_NAME));
    expect(button.disabled).toBe(true);
    expect((view.getByRole("button", { name: "Working…" }) as HTMLButtonElement).disabled).toBe(
      true,
    );

    resolveAnswer({ ok: true, path: "/Users/ada/neha-space-export.tar.gz" });
    const status = await view.findByRole("status");
    expect(status.textContent).toBe("Exported to /Users/ada/neha-space-export.tar.gz");
    await waitFor(() =>
      expect(
        (view.getByRole("button", { name: "Export local data" }) as HTMLButtonElement).disabled,
      ).toBe(false),
    );
  });

  it("keeps a cancel quiet and reports plain success and gentle failure", async () => {
    const save = installExportBridge({ ok: true, canceled: true });
    const cancelled = renderSection(soloLocalDeployment, { soloLocal: true });
    flush(() => fireEvent.click(cancelled.getByRole("button", { name: "Export local data" })));
    await waitFor(() => expect(save).toHaveBeenCalledOnce());
    await waitFor(() =>
      expect(cancelled.getByRole("button", { name: "Export local data" })).toBeTruthy(),
    );
    expect(cancelled.queryByRole("status")).toBeNull();
    expect(cancelled.queryByRole("alert")).toBeNull();
    expect(
      (cancelled.getByRole("button", { name: "Export local data" }) as HTMLButtonElement).disabled,
    ).toBe(false);
    cancelled.unmount();

    installExportBridge({ ok: true });
    const plain = renderSection(soloLocalDeployment, { soloLocal: true });
    flush(() => fireEvent.click(plain.getByRole("button", { name: "Export local data" })));
    expect((await plain.findByRole("status")).textContent).toBe("Exported");
    plain.unmount();

    installExportBridge({ ok: false, error: "The Space data could not be exported." });
    const failed = renderSection(soloLocalDeployment, { soloLocal: true });
    flush(() => fireEvent.click(failed.getByRole("button", { name: "Export local data" })));
    expect((await failed.findByRole("alert")).textContent).toContain(
      "The export did not finish. Try again.",
    );
    expect(failed.queryByRole("status")).toBeNull();
    failed.unmount();

    installExportBridge(async () => {
      throw new Error("ipc down");
    });
    const broken = renderSection(soloLocalDeployment, { soloLocal: true });
    flush(() => fireEvent.click(broken.getByRole("button", { name: "Export local data" })));
    expect((await broken.findByRole("alert")).textContent).toContain(
      "The export did not finish. Try again.",
    );
  });
});
