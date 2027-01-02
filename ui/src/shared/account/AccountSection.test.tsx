import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, type MockInstance, vi } from "vitest";
import { AccountSection, createAccountSectionState, type SessionsStatus } from "@/shared/account";
import type {
  AuthenticatorSetup,
  DeploymentConfig,
  ExternalProviderView,
  HostMe,
  LinkedIdentityView,
  Session,
  User,
} from "@/shared/api";
import { DEFAULT_SPACE_EXPORT_FILE_NAME } from "@/shared/desktop";
import { ApiError, api } from "@/shared/http";
import { setLocale, t } from "@/shared/i18n";
import { dateTimeLabel } from "@/shared/lib/format";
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

const LOCKED_OUT_COPY =
  "Set a password or passkey under Password & sign-in before signing out this client.";
const LOCKED_OUT_UNKNOWN_COPY =
  "This Account’s password or passkey could not be confirmed yet. Reopen this page or try again before signing out this client.";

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

async function nextAnimationFrame(): Promise<void> {
  await new Promise<void>((resolve) => {
    if (typeof requestAnimationFrame === "function") requestAnimationFrame(() => resolve());
    else setTimeout(resolve, 0);
  });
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
        "Verify your email to reset your password and claim your initial Credits. Until then, both stay unavailable.",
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
      .mockResolvedValue({ provider_id: "google", verified_email: false });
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

  it("offers external sign-in verification at the top when mail delivery is off and starts the link", async () => {
    const github: ExternalProviderView = { id: "github", kind: "github", display_name: "GitHub" };
    identitiesSpy.mockResolvedValue({ identities: [] });
    const start = vi
      .spyOn(api, "linkIdentity")
      .mockResolvedValue({ url: "https://github.com/login/oauth/authorize" });
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const view = renderSection({ email_delivery: false, external_providers: [github] });

    const button = await view.findByRole("button", { name: "Link GitHub to verify" });
    expect(view.getByText(/This deployment does not send verification emails/)).toBeTruthy();
    expect(identitiesSpy).toHaveBeenCalledOnce();

    fireEvent.click(button);
    await waitFor(() => expect(start).toHaveBeenCalledWith("github"));
    expect(assign).toHaveBeenCalledWith("https://github.com/login/oauth/authorize");
  });

  it("explains an email mismatch when every configured external provider is already linked with a different email", async () => {
    identitiesSpy.mockResolvedValue({ identities: [linkedGoogle()] });
    const view = renderSection({ email_delivery: false, external_providers: [google] });

    expect(
      await view.findByText(/Your linked sign-in uses a different email, so it cannot verify/),
    ).toBeTruthy();
    expect(view.queryByRole("button", { name: /Link Google to verify/ })).toBeNull();
  });

  it("instructs unlinking and re-linking when a linked provider already matches the unverified email", async () => {
    identitiesSpy.mockResolvedValue({
      identities: [linkedGoogle({ email: "ADA@EXAMPLE.TEST" })],
    });
    const view = renderSection({ email_delivery: false, external_providers: [google] });

    expect(
      await view.findByText(
        /Your linked sign-in already uses ada@example.test, but it has not verified this email yet/,
      ),
    ).toBeTruthy();
    expect(view.queryByText(/uses a different email/)).toBeNull();
  });

  it("keeps provider verify actions when loading linked identities fails and surfaces link errors above the fold", async () => {
    const github: ExternalProviderView = { id: "github", kind: "github", display_name: "GitHub" };
    identitiesSpy.mockRejectedValueOnce(new Error("offline"));
    vi.spyOn(api, "linkIdentity").mockRejectedValueOnce(new Error("down"));
    const view = renderSection({ email_delivery: false, external_providers: [github] });

    const button = await view.findByRole("button", { name: "Link GitHub to verify" });
    await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(false));
    expect(view.queryByText(/uses a different email/)).toBeNull();

    fireEvent.click(button);
    await waitFor(() => {
      const alerts = view
        .getAllByRole("alert")
        .filter((el) => el.textContent?.includes("Could not link GitHub"));
      expect(alerts).toHaveLength(1);
    });
  });

  it("keeps the verification success banner and invitation shortcut when linking verifies the email, and clears it on email change", async () => {
    const github: ExternalProviderView = { id: "github", kind: "github", display_name: "GitHub" };
    history.replaceState(null, "", `/account?oauth_pending=${LINK_TOKEN}`);
    let current: HostMe = { ...identity, email_verified: false };
    hostMe.mockImplementation(async () => ({ ...current }));
    identitiesSpy.mockResolvedValue({
      identities: [
        {
          id: "id-gh",
          provider_id: "github",
          kind: "github",
          display_name: "GitHub",
          email: "ada@example.test",
          created_at: 1,
        },
      ],
    });
    vi.spyOn(api, "completeIdentityLink").mockImplementation(async () => {
      current = { ...current, email_verified: true };
      return { provider_id: "github", verified_email: true };
    });
    const onEmailVerified = vi.fn();
    const onOpenInvitations = vi.fn();
    const view = renderSection(
      { email_delivery: false, external_providers: [github] },
      { onEmailVerified, pendingInvitationsCount: 2, onOpenInvitations },
    );

    const status = await view.findByText("Linked GitHub and verified your email.");
    expect(status.closest('[role="status"]')).toBeTruthy();
    expect(onEmailVerified).toHaveBeenCalledOnce();
    expect(view.queryByText("Verify your email")).toBeNull();

    const invitationsButton = view.getByRole("button", { name: "View invitations" });
    fireEvent.click(invitationsButton);
    expect(onOpenInvitations).toHaveBeenCalledOnce();

    // Changing email to a new unverified address clears the old verification banner.
    vi.spyOn(api, "requestEmailChange").mockResolvedValueOnce({
      sent: false,
      account: { ...current, email: "new@example.test", email_verified: false },
    });
    current = { ...current, email: "new@example.test", email_verified: false };
    flush(() => fireEvent.click(view.getByRole("button", { name: "Change email" })));
    const newEmailInput = await view.findByLabelText("New email");
    flush(() =>
      fireEvent.input(newEmailInput, {
        target: { value: "new@example.test" },
      }),
    );
    flush(() => fireEvent.submit(newEmailInput.closest("form") as HTMLFormElement));

    await waitFor(() =>
      expect(view.queryByText("Linked GitHub and verified your email.")).toBeNull(),
    );
    expect(await view.findByText("Verify your email")).toBeTruthy();
  });

  it("omits View invitations when verified via external link with zero pending invitations, and never leaks busy across remounts", async () => {
    const github: ExternalProviderView = { id: "github", kind: "github", display_name: "GitHub" };
    history.replaceState(null, "", `/account?oauth_pending=${LINK_TOKEN}`);
    let resolveComplete!: (value: { provider_id: string; verified_email: boolean }) => void;
    vi.spyOn(api, "completeIdentityLink").mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveComplete = resolve;
        }),
    );
    identitiesSpy.mockResolvedValue({ identities: [] });
    const [shown, setShown] = createSignal(true);
    const onEmailVerified = vi.fn();
    const view = renderSection(
      { email_delivery: false, external_providers: [github] },
      { onEmailVerified, pendingInvitationsCount: 0, onOpenInvitations: vi.fn() },
      undefined,
      shown,
    );

    // Unmount while completeIdentityLink is still in flight, then remount.
    await waitFor(() => expect(api.completeIdentityLink).toHaveBeenCalledOnce());
    flush(() => setShown(false));
    resolveComplete({ provider_id: "github", verified_email: true });
    await settle();
    expect(onEmailVerified).not.toHaveBeenCalled();

    flush(() => setShown(true));
    const verifyButton = await view.findByRole("button", { name: "Link GitHub to verify" });
    await waitFor(() => expect((verifyButton as HTMLButtonElement).disabled).toBe(false));

    // A fresh completed verification with pendingInvitationsCount=0 omits View invitations.
    cleanup();
    history.replaceState(null, "", `/account?oauth_pending=${LINK_TOKEN}`);
    vi.spyOn(api, "completeIdentityLink").mockResolvedValueOnce({
      provider_id: "github",
      verified_email: true,
    });
    hostMe.mockResolvedValueOnce({ ...identity, email_verified: false });
    hostMe.mockRejectedValueOnce(new Error("transient refresh failure"));
    const second = renderSection(
      { email_delivery: false, external_providers: [github] },
      { onEmailVerified, pendingInvitationsCount: 0, onOpenInvitations: vi.fn() },
    );

    expect(await second.findByText("Linked GitHub and verified your email.")).toBeTruthy();
    expect(second.queryByText("Verify your email")).toBeNull();
    expect(second.queryByRole("button", { name: "View invitations" })).toBeNull();
  });

  it("does not trigger email verification when linking returns verified_email false on an unverified Account", async () => {
    history.replaceState(null, "", `/account?oauth_pending=${LINK_TOKEN}`);
    identitiesSpy.mockResolvedValue({ identities: [linkedGoogle()] });
    vi.spyOn(api, "completeIdentityLink").mockResolvedValueOnce({
      provider_id: "google",
      verified_email: false,
    });
    const onEmailVerified = vi.fn();
    const view = renderSection(
      { email_delivery: false, external_providers: [google] },
      { onEmailVerified },
    );

    expect(await view.findByText("Linked Google.")).toBeTruthy();
    expect(view.queryByText(/and verified your email/)).toBeNull();
    expect(onEmailVerified).not.toHaveBeenCalled();
    expect(await view.findByText("Verify your email")).toBeTruthy();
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

  it("clears oauth_pending synchronously so unmount/remount while completion is in flight does not replay the token", async () => {
    history.replaceState(null, "", `/account?oauth_pending=${LINK_TOKEN}`);
    let resolveComplete!: (value: { provider_id: string; verified_email: boolean }) => void;
    const complete = vi.spyOn(api, "completeIdentityLink").mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveComplete = resolve;
        }),
    );
    identitiesSpy.mockResolvedValue({ identities: [] });
    const [shown, setShown] = createSignal(true);
    const view = renderSection(
      { email_delivery: false, external_providers: [google] },
      {},
      undefined,
      shown,
    );

    await waitFor(() => expect(complete).toHaveBeenCalledTimes(1));
    expect(window.location.search).toBe("");

    // Unmount and remount BEFORE completeIdentityLink resolves.
    flush(() => setShown(false));
    flush(() => setShown(true));
    await settle();

    // Token was already cleared synchronously, so remount must not replay it.
    expect(complete).toHaveBeenCalledTimes(1);
    expect(view.queryByRole("alert")).toBeNull();

    resolveComplete({ provider_id: "google", verified_email: true });
    await settle();
    expect(complete).toHaveBeenCalledTimes(1);
    expect(view.queryByText("The link expired. Start again.")).toBeNull();
  });
});

describe("AccountSection email change", () => {
  it("hides email change for email-less or Local Accounts, and shows it for email-bearing Hosted Accounts even when require_email is false", async () => {
    hostMe.mockResolvedValueOnce({ ...identity, email: null, username: "octocat" });
    const withoutEmail = renderSection({ require_email: false });
    await waitFor(() => expect(hostMe).toHaveBeenCalledOnce());
    await settle();
    expect(withoutEmail.queryByText("Change email")).toBeNull();

    cleanup();
    const local = renderSection({ require_email: true, deployment_mode: "local" });
    await waitFor(() => expect(hostMe).toHaveBeenCalledTimes(2));
    await settle();
    expect(local.queryByText("Change email")).toBeNull();

    cleanup();
    const emailBearingHosted = renderSection({ require_email: false });
    expect(await emailBearingHosted.findByRole("button", { name: "Change email" })).toBeTruthy();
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
      expect(request).toHaveBeenLastCalledWith({
        email: "new@example.test",
        authenticator: "222222",
      });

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
      expect(request).toHaveBeenLastCalledWith({
        email: "new@example.test",
        authenticator: "333333",
      });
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

  it("keeps the root Console's immediate global sign-out confirmation", async () => {
    const onSignOutEverywhere = vi.fn(async () => true);
    const view = renderSection(
      { ux_mode: "multi", address_mode: "subdomain" },
      { surface: "console", sessions: sessionFixtures(), onSignOutEverywhere },
    );

    expect(view.queryByRole("button", { name: "Sign out everywhere in Account" })).toBeNull();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Sign out everywhere" })));
    const confirm = view.getByRole("button", { name: "Sign out everywhere?" });
    expect(view.container.querySelector(".inline-confirm__hint")?.textContent).toBe(
      "This signs out every client in every Space, including this one.",
    );
    expect(onSignOutEverywhere).not.toHaveBeenCalled();

    flush(() => fireEvent.click(confirm));
    await waitFor(() => expect(onSignOutEverywhere).toHaveBeenCalledOnce());
  });
});

describe("AccountSection subdomain sign-out", () => {
  it("offers an honest Account-page action without confirming or signing out", async () => {
    const onSignOutEverywhere = vi.fn(async () => false);
    const logout = vi.spyOn(api, "logout").mockResolvedValue({ signed_out: false });
    const view = renderSection(
      { ux_mode: "multi", address_mode: "subdomain", root_origin: "https://neha.test" },
      { sessions: sessionFixtures(), onSignOutEverywhere },
    );

    const action = view.getByRole("button", { name: "Sign out everywhere in Account" });
    expect(
      view.getByText(
        "Sessions cover every Space on this account. Continue to the Account page to sign out everywhere.",
      ),
    ).toBeTruthy();
    expect(view.queryByRole("button", { name: "Sign out everywhere" })).toBeNull();
    expect(view.queryByRole("button", { name: "Sign out everywhere?" })).toBeNull();
    expect(view.container.querySelector(".inline-confirm")).toBeNull();
    expect(
      view.queryByText("This signs out every client in every Space, including this one."),
    ).toBeNull();

    flush(() => fireEvent.click(action));
    await waitFor(() => expect(onSignOutEverywhere).toHaveBeenCalledOnce());
    expect(logout).not.toHaveBeenCalled();
    expect(view.container.querySelector(".banner--error")).toBeNull();
    expect(view.getByRole("button", { name: "Sign out everywhere in Account" })).toBeTruthy();
    expect(view.queryByRole("button", { name: "Sign out everywhere?" })).toBeNull();

    flush(() => setLocale("zh-CN"));
    expect(view.getByRole("button", { name: "在账号页退出所有会话" })).toBeTruthy();
    expect(
      view.getByText("所有 Space 共用同一账号，需前往账号页确认退出；跳转前当前会话仍保持登录。"),
    ).toBeTruthy();
    expect(view.queryByRole("button", { name: "全部退出" })).toBeNull();
  });

  it.each([
    {
      name: "single-origin Hosted",
      deployment: {
        deployment_mode: "standalone",
        address_mode: "single_origin",
      } as Partial<DeploymentConfig>,
    },
    { name: "Local", deployment: soloLocalDeployment },
  ])(
    "keeps the original immediate sign-out confirmation for $name",
    async ({ deployment: config }) => {
      const onSignOutEverywhere = vi.fn(async () => true);
      const view = renderSection(config, {
        sessions: sessionFixtures(),
        onSignOutEverywhere,
      });

      expect(view.queryByRole("button", { name: "Sign out everywhere in Account" })).toBeNull();
      flush(() => fireEvent.click(view.getByRole("button", { name: "Sign out everywhere" })));
      expect(onSignOutEverywhere).not.toHaveBeenCalled();
      flush(() => fireEvent.click(view.getByRole("button", { name: "Sign out everywhere?" })));
      await waitFor(() => expect(onSignOutEverywhere).toHaveBeenCalledOnce());
    },
  );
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

  it("opens the Connect phone subview on a direct-only Space the shell asked for", async () => {
    const mint = vi.spyOn(api, "directPair").mockResolvedValue({
      code: "neha-connect/1:AQDtSSjGKNHCxurpAziQWZVhKVknOlxj-TY2wUYUrIc30QE",
      expires_in: 600,
      pair_id: "pair-1",
    });
    const webPair = vi.spyOn(api, "connectPair");
    vi.spyOn(api, "directPairState").mockResolvedValue({ state: "waiting", expires_in: 590 });
    const onHead = vi.fn();
    const view = renderSection(
      { ...soloLocalDeployment, direct_access: true },
      { onHead, autoOpenPhoneConnect: true },
    );
    await settle();

    // The pane replaces the Account body the way the web pairing does, and
    // mints a direct code rather than asking for a web address.
    expect(view.container.querySelector(".phone-connect-page")).toBeTruthy();
    expect(view.container.querySelector(".settings-account__group")).toBeNull();
    expect(mint).toHaveBeenCalledOnce();
    expect(webPair).not.toHaveBeenCalled();
    expect(onHead).toHaveBeenCalled();
    expect(view.queryByText(/Remote access is off/)).toBeNull();
  });

  it("passes the Channels shortcut into the inline Connect phone subview", async () => {
    vi.spyOn(api, "directPair").mockResolvedValue({
      code: "neha-connect/1:AQDtSSjGKNHCxurpAziQWZVhKVknOlxj-TY2wUYUrIc30QE",
      expires_in: 600,
      pair_id: "pair-1",
    });
    vi.spyOn(api, "directPairState").mockResolvedValue({ state: "waiting", expires_in: 590 });
    const onOpenChannels = vi.fn();
    const view = renderSection(
      { ...soloLocalDeployment, direct_access: true },
      { onHead: vi.fn(), onOpenChannels },
    );

    flush(() => fireEvent.click(view.getByRole("button", { name: /Connect phone/ })));
    await settle();
    expect(view.container.querySelector(".phone-connect-page")).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Chat on WeChat or Telegram" })));

    expect(onOpenChannels).toHaveBeenCalledOnce();
    expect(view.container.querySelector(".phone-connect-page")).toBeNull();
    expect(view.getByRole("button", { name: /Connect phone/ })).toBeTruthy();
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
    expect(view.getByText(LOCKED_OUT_UNKNOWN_COPY)).toBeTruthy();
    expect(view.queryByText(LOCKED_OUT_COPY)).toBeNull();

    rejectMe(new ApiError(500, "internal", "read failed"));
    await settle();
    expect(view.queryByRole("button", { name: "Sign out this client" })).toBeNull();
    expect(view.queryByRole("button", { name: "Sign out everywhere" })).toBeNull();
    expect(view.getByText(LOCKED_OUT_UNKNOWN_COPY)).toBeTruthy();
    expect(view.queryByText(LOCKED_OUT_COPY)).toBeNull();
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
    expect(view.getByText(LOCKED_OUT_UNKNOWN_COPY)).toBeTruthy();
    expect(view.queryByText(LOCKED_OUT_COPY)).toBeNull();
  });

  it("separates an unconfirmed identity from an Account with no password or passkey", () => {
    installDesktopBridge();
    const sessions = sessionFixtures();
    const unknown = renderSection(soloLocalDeployment, {
      soloLocal: true,
      hostIdentity: {
        ...identity,
        has_password: undefined as unknown as boolean,
        has_passkey: false,
      },
      sessions,
      sessionsStatus: "ready",
    });
    expect(unknown.getByText(LOCKED_OUT_UNKNOWN_COPY)).toBeTruthy();
    expect(unknown.queryByText(LOCKED_OUT_COPY)).toBeNull();
    expect(unknown.queryByRole("button", { name: "Sign out this client" })).toBeNull();
    flush(() => setLocale("zh-CN"));
    expect(
      unknown.getByText(
        "暂时无法确认此账号是否有密码或通行密钥。请重新打开此页或稍后重试，再退出本机登录。",
      ),
    ).toBeTruthy();
    expect(
      unknown.queryByText("先在下方“密码与登录方式”设置密码或通行密钥后，才可退出本机登录。"),
    ).toBeNull();
    unknown.unmount();
    flush(() => setLocale("en-US"));

    const absent = renderSection(soloLocalDeployment, {
      soloLocal: true,
      hostIdentity: { ...identity, has_password: false, has_passkey: false },
      sessions,
      sessionsStatus: "ready",
    });
    expect(absent.getByText(LOCKED_OUT_COPY)).toBeTruthy();
    expect(absent.queryByText(LOCKED_OUT_UNKNOWN_COPY)).toBeNull();
    flush(() => setLocale("zh-CN"));
    expect(
      absent.getByText("先在下方“密码与登录方式”设置密码或通行密钥后，才可退出本机登录。"),
    ).toBeTruthy();
    expect(
      absent.queryByText(
        "暂时无法确认此账号是否有密码或通行密钥。请重新打开此页或稍后重试，再退出本机登录。",
      ),
    ).toBeNull();
    absent.unmount();
    flush(() => setLocale("en-US"));

    // A confirmed factor restores the exits even if the shell's coarse lockout
    // boolean has not caught up.
    const present = renderSection(soloLocalDeployment, {
      soloLocal: true,
      hostIdentity: { ...identity, has_password: true },
      lockedOutIfSignedOut: true,
      sessions,
      sessionsStatus: "ready",
    });
    expect(present.getByRole("button", { name: "Sign out this client" })).toBeTruthy();
    expect(present.getByRole("button", { name: "Sign out everywhere" })).toBeTruthy();
    expect(present.queryByText(LOCKED_OUT_COPY)).toBeNull();
    expect(present.queryByText(LOCKED_OUT_UNKNOWN_COPY)).toBeNull();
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

    await waitFor(() => expect(view.getByText(LOCKED_OUT_COPY)).toBeTruthy());
    expect(view.queryByText(LOCKED_OUT_UNKNOWN_COPY)).toBeNull();
    expect(view.queryByRole("button", { name: "Sign out this client" })).toBeNull();
    expect(view.queryByRole("button", { name: "Sign out everywhere" })).toBeNull();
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

describe("AccountSection sessions", () => {
  const SIGNED_IN = 1_700_000_000_000_000;
  const LAST_SEEN = 1_700_000_100_000_000;

  type View = ReturnType<typeof render>;

  function otherSession(id: string, index: number, overrides: Partial<Session> = {}): Session {
    return {
      id,
      kind: index % 2 === 0 ? "browser" : "cli",
      name: `Client ${index + 1}`,
      createdAt: SIGNED_IN - (index + 1) * 1_000_000,
      lastSeen: LAST_SEEN - (index + 1) * 1_000_000,
      current: false,
      ...overrides,
    };
  }

  function currentFixture(overrides: Partial<Session> = {}): Session {
    return {
      id: "this-client",
      kind: "browser",
      name: "iPhone Safari",
      createdAt: SIGNED_IN,
      lastSeen: LAST_SEEN,
      current: true,
      ...overrides,
    };
  }

  function renderSessions(options: {
    sessions: Session[];
    sessionsStatus?: SessionsStatus;
    busy?: boolean;
    surface?: "console" | "local-space";
    soloLocal?: boolean;
    sessionError?: string | null;
    onRevokeSession?: (
      session: string,
      controls: {
        setSessions: (sessions: Session[]) => void;
        setStatus: (status: SessionsStatus) => void;
      },
    ) => Promise<boolean>;
    onRevokeOtherSessions?: () => Promise<boolean>;
  }) {
    const [sessions, setSessions] = createSignal(options.sessions);
    const [status, setStatus] = createSignal<SessionsStatus>(options.sessionsStatus ?? "ready");
    const customRevoke = options.onRevokeSession;
    const onRevokeSession = vi.fn(
      customRevoke
        ? (session: string) =>
            customRevoke(session, {
              setSessions: (next) => setSessions(next),
              setStatus,
            })
        : async (session: string) => {
            setSessions((known) => known.filter((row) => row.id !== session));
            return true;
          },
    );
    const onRevokeOtherSessions = vi.fn(
      options.onRevokeOtherSessions ??
        (async () => {
          setSessions((known) => known.filter((row) => row.current));
          return true;
        }),
    );
    const onNote = vi.fn();
    const onRefreshSessions = vi.fn(async () => {});
    const onSignOut = vi.fn();
    const onSignOutEverywhere = vi.fn(async () => true);
    const view = render(() => (
      <AccountSection
        shown
        hideTitle
        surface={options.surface ?? "console"}
        soloLocal={options.soloLocal}
        state={createAccountSectionState()}
        account={{ id: "account-1", display_name: "Ada", is_admin: false, role: "member" }}
        identity="ada@example.test"
        operator={false}
        deployment={deployment}
        users={[]}
        sessions={sessions()}
        sessionsStatus={status()}
        busy={options.busy ?? false}
        error={null}
        sessionError={options.sessionError ?? null}
        hostIdentity={identity}
        lockedOutIfSignedOut={false}
        onAuthenticatorStart={async () => null}
        onAuthenticatorConfirm={async () => false}
        onAuthenticatorRemove={async () => false}
        onRevokeSession={onRevokeSession}
        onRevokeOtherSessions={onRevokeOtherSessions}
        onRefreshSessions={onRefreshSessions}
        onSignOut={onSignOut}
        onSessionExpired={() => {}}
        onEnterDeviceCode={() => {}}
        onSignOutEverywhere={onSignOutEverywhere}
        onChangePassword={async () => false}
        onNote={onNote}
      />
    ));
    return {
      view,
      setSessions,
      setStatus,
      onNote,
      onRefreshSessions,
      onRevokeSession,
      onRevokeOtherSessions,
      onSignOut,
      onSignOutEverywhere,
    };
  }

  function sessionsGroup(view: View): HTMLElement {
    const group = view.container.querySelector<HTMLElement>(
      'section[aria-labelledby="settings-account-sessions"]',
    );
    if (!group) throw new Error("no Sessions group in the view");
    return group;
  }

  function currentRow(view: View): HTMLElement | null {
    return sessionsGroup(view).querySelector<HTMLElement>(
      'section[aria-labelledby="settings-account-current-session"] .settings-account__session',
    );
  }

  function otherRows(view: View): HTMLElement[] {
    return Array.from(
      sessionsGroup(view).querySelectorAll<HTMLElement>(
        "#settings-account-sessions-list .settings-account__session",
      ),
    );
  }

  function timeLabel(microseconds: number): string {
    return dateTimeLabel(new Date(Math.floor(microseconds / 1_000)).toISOString());
  }

  function signedInLabel(microseconds: number): string {
    return t("settings.account.session.signedIn", { time: timeLabel(microseconds) });
  }

  function lastSeenLabel(microseconds: number): string {
    return t("settings.account.session.lastSeen", { time: timeLabel(microseconds) });
  }

  it("leads with the current session's status and a zero other count", () => {
    const { view } = renderSessions({ sessions: [currentFixture()] });
    const group = sessionsGroup(view);
    const row = currentRow(view);
    if (!row) throw new Error("no current session row");

    expect(row.textContent).toContain("iPhone Safari");
    expect(row.textContent).toContain(`Browser · ${signedInLabel(SIGNED_IN)}`);
    // The current row is status only; Sign out this client lives in the footer.
    expect(within(row).queryByRole("button")).toBeNull();
    expect(within(group).getByRole("heading", { level: 4, name: "Current session" })).toBeTruthy();
    expect(group.querySelector("#settings-account-other-sessions")?.textContent?.trim()).toBe(
      "Other sessions 0",
    );
    expect(within(group).getByText("No other sessions.")).toBeTruthy();
    expect(within(group).queryByRole("button", { name: "Sign out other sessions" })).toBeNull();
    expect(within(group).getByRole("button", { name: "Sign out this client" })).toBeTruthy();
    expect(within(group).getByRole("button", { name: "Sign out everywhere" })).toBeTruthy();
  });

  it("names unnamed sessions by their client kind and keeps the kind under a named session", () => {
    const { view } = renderSessions({
      sessions: [
        currentFixture({ name: "", kind: "desktop" }),
        otherSession("other-1", 0, { name: "Work desktop", kind: "desktop" }),
        otherSession("other-2", 1, { name: "", kind: "cli" }),
      ],
    });

    expect(currentRow(view)?.textContent).toContain("Desktop app");
    const [named, unnamed] = otherRows(view);
    expect(named?.textContent).toContain("Work desktop");
    expect(named?.textContent).toContain(`Desktop app · ${lastSeenLabel(LAST_SEEN - 1_000_000)}`);
    expect(unnamed?.textContent).toContain("Terminal");
    expect(unnamed?.textContent).toContain(lastSeenLabel(LAST_SEEN - 2_000_000));
    expect(unnamed?.textContent).not.toContain("Terminal · Terminal");
  });

  it("offers a single-session menu with its sign-in time for one other session, but no group action", async () => {
    const { view } = renderSessions({
      sessions: [currentFixture(), otherSession("other-1", 0, { name: "laptop", kind: "cli" })],
    });
    const group = sessionsGroup(view);
    const [row] = otherRows(view);
    if (!row) throw new Error("no other session row");

    expect(row.textContent).toContain("laptop");
    expect(row.textContent).toContain(`Terminal · ${lastSeenLabel(LAST_SEEN - 1_000_000)}`);
    // Only one other session: ending all of them is not offered.
    expect(within(group).queryByRole("button", { name: "Sign out other sessions" })).toBeNull();
    flush(() => setLocale("zh-CN"));
    expect(
      within(sessionsGroup(view)).getByRole("heading", { level: 4, name: "当前会话" }),
    ).toBeTruthy();
    expect(sessionsGroup(view).textContent).toContain("登录于");
    expect(sessionsGroup(view).textContent).toContain("上次使用");
    expect(
      sessionsGroup(view).querySelector("#settings-account-other-sessions")?.textContent?.trim(),
    ).toBe("其他会话 1");
    flush(() => setLocale("en-US"));
    flush(() =>
      fireEvent.click(within(row).getByRole("button", { name: "Session actions for laptop" })),
    );
    const menu = await screen.findByRole("menu");
    expect(menu.textContent).toContain(signedInLabel(SIGNED_IN - 1_000_000));
  });

  it("shows three of four other sessions and expands them on request", () => {
    const { view } = renderSessions({
      sessions: [
        currentFixture(),
        ...[0, 1, 2, 3].map((index) => otherSession(`other-${index}`, index)),
      ],
    });
    const group = sessionsGroup(view);

    expect(otherRows(view)).toHaveLength(3);
    expect(group.querySelector("#settings-account-other-sessions")?.textContent?.trim()).toBe(
      "Other sessions 4",
    );
    flush(() => fireEvent.click(within(group).getByRole("button", { name: "Show more (1)" })));
    expect(otherRows(view)).toHaveLength(4);
    expect(
      within(otherRows(view)[3] as HTMLElement).getByRole("button", {
        name: "Session actions for Client 4",
      }),
    ).toBeTruthy();
    flush(() =>
      fireEvent.click(within(group).getByRole("button", { name: "Show fewer sessions" })),
    );
    expect(otherRows(view)).toHaveLength(3);
  });

  it("shows every session and offers no group action when no row is marked current", async () => {
    const { view, onRevokeSession } = renderSessions({
      sessions: [
        otherSession("other-1", 0, { name: "Firefox", kind: "browser" }),
        otherSession("other-2", 1, { name: "laptop", kind: "cli" }),
      ],
    });
    const group = sessionsGroup(view);

    // Without a current mark the section must not invent one.
    expect(group.querySelector("#settings-account-current-session")).toBeNull();
    expect(within(group).queryByText("Current session")).toBeNull();
    expect(otherRows(view)).toHaveLength(2);
    expect(within(group).queryByRole("button", { name: "Sign out other sessions" })).toBeNull();
    flush(() => fireEvent.click(within(otherRows(view)[0] as HTMLElement).getByRole("button")));
    const item = await screen.findByRole("menuitem", { name: "Sign out Firefox" });
    flush(() => fireEvent.click(item));
    await waitFor(() => expect(onRevokeSession).toHaveBeenCalledWith("other-1"));
  });

  it("keeps identical session numbers stable after one signs out, avoids a literal collision, and revokes by id", async () => {
    const current = currentFixture({
      name: "Mac Chrome",
      createdAt: SIGNED_IN - 2_000_000,
      lastSeen: LAST_SEEN - 2_000_000,
    });
    const older = otherSession("old-2", 1, {
      name: "Mac Chrome",
      createdAt: SIGNED_IN - 3_000_000,
      lastSeen: LAST_SEEN - 3_000_000,
    });
    const literal = otherSession("literal", 2, {
      name: "Mac Chrome 1",
      createdAt: SIGNED_IN - 1_000_000,
      lastSeen: LAST_SEEN - 1_000_000,
    });
    const { view, setSessions, onRevokeSession } = renderSessions({
      sessions: [
        otherSession("old-1", 0, {
          name: "Mac Chrome",
          createdAt: SIGNED_IN - 4_000_000,
          lastSeen: LAST_SEEN - 4_000_000,
        }),
        older,
        current,
        literal,
      ],
    });
    const group = sessionsGroup(view);

    // The current row keeps its plain name and has no menu.
    expect(currentRow(view)?.textContent).toContain("Mac Chrome");
    expect(within(currentRow(view) as HTMLElement).queryByRole("button")).toBeNull();
    // The older "Mac Chrome" rows number around the literal "Mac Chrome 1" name.
    for (const label of ["Mac Chrome 1", "Mac Chrome 2", "Mac Chrome 3"]) {
      expect(
        within(group).getByRole("button", { name: `Session actions for ${label}` }),
      ).toBeTruthy();
    }
    flush(() =>
      fireEvent.click(
        within(group).getByRole("button", { name: "Session actions for Mac Chrome 2" }),
      ),
    );
    const menu = await screen.findByRole("menu");
    expect(menu.textContent).toContain(signedInLabel(SIGNED_IN - 4_000_000));
    flush(() =>
      fireEvent.click(within(menu).getByRole("menuitem", { name: "Sign out Mac Chrome 2" })),
    );

    await waitFor(() => expect(onRevokeSession).toHaveBeenCalledWith("old-1"));
    await waitFor(() => expect(otherRows(view)).toHaveLength(2));
    // Ending Mac Chrome 2 leaves Mac Chrome 3 where it was; the vacated number
    // is not handed to a remaining row.
    expect(
      within(group).getByRole("button", { name: "Session actions for Mac Chrome 3" }),
    ).toBeTruthy();
    expect(
      within(group).queryByRole("button", { name: "Session actions for Mac Chrome 2" }),
    ).toBeNull();
    expect(currentRow(view)?.textContent).toContain("Mac Chrome");
    expect(within(group).getByRole("status").textContent).toBe("Signed out Mac Chrome 2");

    // A duplicate that joins later receives a fresh number, never the vacated one.
    flush(() =>
      setSessions([
        older,
        current,
        literal,
        otherSession("old-3", 3, {
          name: "Mac Chrome",
          createdAt: SIGNED_IN - 5_000_000,
          lastSeen: LAST_SEEN - 5_000_000,
        }),
      ]),
    );
    await waitFor(() =>
      expect(
        within(group).getByRole("button", { name: "Session actions for Mac Chrome 4" }),
      ).toBeTruthy(),
    );
    expect(
      within(group).getByRole("button", { name: "Session actions for Mac Chrome 3" }),
    ).toBeTruthy();
    expect(
      within(group).queryByRole("button", { name: "Session actions for Mac Chrome 2" }),
    ).toBeNull();
  });

  it("lays identical session numbers out again from the current list on a fresh mount", () => {
    const current = currentFixture({
      name: "Mac Chrome",
      createdAt: SIGNED_IN - 2_000_000,
      lastSeen: LAST_SEEN - 2_000_000,
    });
    const older = otherSession("old-2", 1, {
      name: "Mac Chrome",
      createdAt: SIGNED_IN - 3_000_000,
      lastSeen: LAST_SEEN - 3_000_000,
    });
    const literal = otherSession("literal", 2, {
      name: "Mac Chrome 1",
      createdAt: SIGNED_IN - 1_000_000,
      lastSeen: LAST_SEEN - 1_000_000,
    });
    const first = renderSessions({
      sessions: [
        otherSession("old-1", 0, {
          name: "Mac Chrome",
          createdAt: SIGNED_IN - 4_000_000,
          lastSeen: LAST_SEEN - 4_000_000,
        }),
        older,
        current,
        literal,
      ],
    });
    const group = sessionsGroup(first.view);
    expect(
      within(group).getByRole("button", { name: "Session actions for Mac Chrome 3" }),
    ).toBeTruthy();
    first.view.unmount();

    // Reopening the Account page starts from the list then present, so the
    // remaining duplicate closes the gap the ended session left.
    const second = renderSessions({ sessions: [older, current, literal] });
    const next = sessionsGroup(second.view);
    expect(
      within(next).getByRole("button", { name: "Session actions for Mac Chrome 2" }),
    ).toBeTruthy();
    expect(
      within(next).queryByRole("button", { name: "Session actions for Mac Chrome 3" }),
    ).toBeNull();
  });

  it("keeps unnamed duplicate numbers when the language changes", () => {
    const { view } = renderSessions({
      sessions: [
        currentFixture({ name: "This browser" }),
        otherSession("browser-1", 0, { name: "", kind: "browser" }),
        otherSession("browser-2", 1, { name: "", kind: "browser" }),
      ],
    });
    const group = sessionsGroup(view);

    expect(
      within(group).getByRole("button", { name: "Session actions for Browser 1" }),
    ).toBeTruthy();
    expect(
      within(group).getByRole("button", { name: "Session actions for Browser 2" }),
    ).toBeTruthy();
    flush(() => setLocale("zh-CN"));
    expect(within(group).getByRole("button", { name: "管理 浏览器 1 的会话" })).toBeTruthy();
    expect(within(group).getByRole("button", { name: "管理 浏览器 2 的会话" })).toBeTruthy();
    expect(within(group).queryByRole("button", { name: "管理 浏览器 3 的会话" })).toBeNull();
    flush(() => setLocale("en-US"));
    expect(
      within(group).getByRole("button", { name: "Session actions for Browser 1" }),
    ).toBeTruthy();
    expect(
      within(group).getByRole("button", { name: "Session actions for Browser 2" }),
    ).toBeTruthy();
    expect(
      within(group).queryByRole("button", { name: "Session actions for Browser 3" }),
    ).toBeNull();
  });

  it("ends only the chosen other session from its menu with no second confirmation", async () => {
    const { view, setStatus, onRevokeSession, onNote } = renderSessions({
      sessions: [
        currentFixture(),
        otherSession("other-1", 0, { name: "laptop", kind: "cli" }),
        otherSession("other-2", 1, { name: "Work desktop", kind: "desktop" }),
      ],
    });

    flush(() =>
      fireEvent.click(
        within(sessionsGroup(view)).getByRole("button", { name: "Session actions for laptop" }),
      ),
    );
    const item = await screen.findByRole("menuitem", { name: "Sign out laptop" });
    flush(() => fireEvent.click(item));

    await waitFor(() => expect(onRevokeSession).toHaveBeenCalledWith("other-1"));
    await waitFor(() => expect(otherRows(view)).toHaveLength(1));
    expect(otherRows(view)[0]?.textContent).toContain("Work desktop");
    expect(currentRow(view)?.textContent).toContain("iPhone Safari");
    expect(screen.queryByRole("button", { name: "Sign out others" })).toBeNull();
    const group = sessionsGroup(view);
    await waitFor(() =>
      expect(within(group).getByRole("status").textContent).toBe("Signed out laptop"),
    );
    expect(onNote).toHaveBeenCalledWith(null);
    expect(onNote).not.toHaveBeenCalledWith("settings.account.session.signOut.done");
    // The success belongs to the action, not to the list's loading state.
    flush(() => setStatus("loading"));
    expect(within(group).getByText("Signed out laptop")).toBeTruthy();
    flush(() => setStatus("ready"));
    expect(within(group).getByRole("status").textContent).toBe("Signed out laptop");
    // A newer error replaces the success.
    flush(() => setStatus("error"));
    expect(within(group).queryByText("Signed out laptop")).toBeNull();
  });

  it("keeps the session and reports no success when its sign-out fails", async () => {
    const { view, onRevokeSession, onNote } = renderSessions({
      sessions: [currentFixture(), otherSession("other-1", 0, { name: "laptop", kind: "cli" })],
      onRevokeSession: async () => false,
    });

    flush(() =>
      fireEvent.click(
        within(sessionsGroup(view)).getByRole("button", { name: "Session actions for laptop" }),
      ),
    );
    const item = await screen.findByRole("menuitem", { name: "Sign out laptop" });
    flush(() => fireEvent.click(item));

    await waitFor(() => expect(onRevokeSession).toHaveBeenCalledWith("other-1"));
    await settle();
    expect(otherRows(view)).toHaveLength(1);
    expect(onNote).toHaveBeenCalledWith(null);
    expect(onNote).not.toHaveBeenCalledWith("settings.account.session.signOut.done");
    expect(within(sessionsGroup(view)).queryByRole("status")).toBeNull();
    expect(document.activeElement).toBe(
      within(sessionsGroup(view)).getByRole("heading", { level: 3, name: "Sessions" }),
    );
  });

  it("requires confirmation to sign out two other sessions and keeps the current one", async () => {
    const { view, onRevokeOtherSessions, onNote } = renderSessions({
      sessions: [currentFixture(), otherSession("other-1", 0), otherSession("other-2", 1)],
    });
    const group = sessionsGroup(view);

    flush(() =>
      fireEvent.click(within(group).getByRole("button", { name: "Sign out other sessions" })),
    );
    const hint = group.querySelector(".inline-confirm__hint")?.textContent ?? "";
    expect(hint).toContain("2");
    expect(hint).toContain("across Spaces");
    expect(hint).toContain("stay signed in here");
    expect(onRevokeOtherSessions).not.toHaveBeenCalled();

    // Cancel writes nothing and restores the trigger.
    flush(() => fireEvent.click(within(group).getByRole("button", { name: "Cancel" })));
    expect(onRevokeOtherSessions).not.toHaveBeenCalled();
    expect(within(group).getByRole("button", { name: "Sign out other sessions" })).toBeTruthy();

    flush(() =>
      fireEvent.click(within(group).getByRole("button", { name: "Sign out other sessions" })),
    );
    await within(group).findByRole("button", { name: "Sign out others" });
    flush(() => fireEvent.click(within(group).getByRole("button", { name: "Sign out others" })));

    await waitFor(() => expect(onRevokeOtherSessions).toHaveBeenCalledOnce());
    await waitFor(() => expect(otherRows(view)).toHaveLength(0));
    expect(currentRow(view)?.textContent).toContain("iPhone Safari");
    expect(within(group).getByText("No other sessions.")).toBeTruthy();
    await waitFor(() =>
      expect(within(group).getByRole("status").textContent).toBe("Signed out 2 other sessions"),
    );
    expect(onNote).toHaveBeenCalledWith(null);
    expect(onNote).not.toHaveBeenCalledWith("settings.account.signOut.others.done");
  });

  it("keeps the list and the confirmation when signing out other sessions is refused", async () => {
    const { view, onRevokeOtherSessions, onNote } = renderSessions({
      sessions: [currentFixture(), otherSession("other-1", 0), otherSession("other-2", 1)],
      onRevokeOtherSessions: async () => false,
    });
    const group = sessionsGroup(view);

    flush(() =>
      fireEvent.click(within(group).getByRole("button", { name: "Sign out other sessions" })),
    );
    await within(group).findByRole("button", { name: "Sign out others" });
    flush(() => fireEvent.click(within(group).getByRole("button", { name: "Sign out others" })));

    await waitFor(() => expect(onRevokeOtherSessions).toHaveBeenCalledOnce());
    await settle();
    expect(otherRows(view)).toHaveLength(2);
    expect(within(group).getByRole("button", { name: "Sign out others" })).toBeTruthy();
    expect(onNote).not.toHaveBeenCalledWith("settings.account.signOut.others.done");
    expect(within(group).queryByRole("status")).toBeNull();
  });

  it("shows a session action failure inside the sessions group without claiming success", () => {
    const { view } = renderSessions({
      sessions: [currentFixture(), otherSession("other-1", 0, { name: "laptop", kind: "cli" })],
      sessionError: "The Space cannot complete this request.",
    });
    const group = sessionsGroup(view);

    expect(within(group).getByRole("alert").textContent).toBe(
      "The Space cannot complete this request.",
    );
    expect(within(group).queryByRole("status")).toBeNull();
    expect(within(group).getByRole("button", { name: "Session actions for laptop" })).toBeTruthy();
  });

  it("re-checks the count and eligibility while the other-session confirmation is open", async () => {
    const { view, setSessions, onRevokeOtherSessions } = renderSessions({
      sessions: [currentFixture(), otherSession("other-1", 0), otherSession("other-2", 1)],
    });
    const group = sessionsGroup(view);
    const hint = () => group.querySelector(".inline-confirm__hint")?.textContent ?? "";

    flush(() =>
      fireEvent.click(within(group).getByRole("button", { name: "Sign out other sessions" })),
    );
    expect(hint()).toContain("2");

    // A newer list with one more other session updates the confirmation count.
    flush(() =>
      setSessions([
        currentFixture(),
        otherSession("other-1", 0),
        otherSession("other-2", 1),
        otherSession("other-3", 2),
      ]),
    );
    await waitFor(() => expect(hint()).toContain("3"));
    expect(onRevokeOtherSessions).not.toHaveBeenCalled();

    // Dropping below two other sessions withdraws both the action and the
    // open confirmation without calling the Space.
    flush(() => setSessions([currentFixture(), otherSession("other-1", 0)]));
    await waitFor(() =>
      expect(within(group).queryByRole("button", { name: "Sign out others" })).toBeNull(),
    );
    expect(within(group).queryByRole("button", { name: "Sign out other sessions" })).toBeNull();
    expect(onRevokeOtherSessions).not.toHaveBeenCalled();

    // Restoring the list starts closed: the User confirms the new set again.
    flush(() =>
      setSessions([currentFixture(), otherSession("other-1", 0), otherSession("other-2", 1)]),
    );
    await waitFor(() =>
      expect(within(group).getByRole("button", { name: "Sign out other sessions" })).toBeTruthy(),
    );
    expect(within(group).queryByRole("button", { name: "Sign out others" })).toBeNull();
  });

  it("reads a loading or failed list without claiming it is empty or inventing a current session", async () => {
    const { view, setStatus, onRefreshSessions } = renderSessions({
      sessions: [currentFixture(), otherSession("other-1", 0)],
      sessionsStatus: "loading",
    });
    const group = sessionsGroup(view);

    expect(group.textContent).toContain("Loading sessions…");
    expect(otherRows(view)).toHaveLength(0);
    expect(currentRow(view)).toBeNull();
    expect(within(group).queryByText("No other sessions.")).toBeNull();

    flush(() => setStatus("error"));
    expect(group.textContent).toContain("Sessions could not be read.");
    expect(within(group).queryByText("No other sessions.")).toBeNull();
    expect(group.querySelector("#settings-account-current-session")).toBeNull();
    expect(within(group).queryByRole("button", { name: "Sign out other sessions" })).toBeNull();
    flush(() => fireEvent.click(within(group).getByRole("button", { name: "Try again" })));
    await waitFor(() => expect(onRefreshSessions).toHaveBeenCalledOnce());

    flush(() => setStatus("ready"));
    await waitFor(() => expect(otherRows(view)).toHaveLength(1));
    expect(within(group).getByRole("heading", { level: 4, name: "Current session" })).toBeTruthy();
  });

  it("keeps other sessions usable while the personal Local desktop protection hides the two exits", async () => {
    installDesktopBridge();
    const [host, setHost] = createSignal<HostMe>({
      ...identity,
      has_password: true,
      has_passkey: false,
    });
    const onRevokeSession = vi.fn(async () => true);
    const view = renderSection(
      soloLocalDeployment,
      {
        soloLocal: true,
        sessions: [
          currentFixture(),
          otherSession("other-1", 0, { name: "laptop", kind: "cli" }),
          otherSession("other-2", 1, { name: "Work desktop", kind: "desktop" }),
        ],
        sessionsStatus: "ready",
        onRevokeSession,
      },
      () => host(),
    );

    expect(view.getByRole("button", { name: "Sign out this client" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Sign out everywhere" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Sign out other sessions" })).toBeTruthy();

    // Losing the last credential swaps both exits for the recovery note without
    // disabling the other sessions or their own sign-out controls.
    flush(() => setHost({ ...identity, has_password: false, has_passkey: false }));
    expect(view.queryByRole("button", { name: "Sign out this client" })).toBeNull();
    expect(view.queryByRole("button", { name: "Sign out everywhere" })).toBeNull();
    expect(
      view.getByText(
        "Set a password or passkey under Password & sign-in before signing out this client.",
      ),
    ).toBeTruthy();
    expect(view.getByRole("button", { name: "Sign out other sessions" })).toBeTruthy();
    const menu = view.getByRole("button", { name: "Session actions for laptop" });
    expect((menu as HTMLButtonElement).disabled).toBe(false);
    flush(() => fireEvent.click(menu));
    const item = await screen.findByRole("menuitem", { name: "Sign out laptop" });
    flush(() => fireEvent.click(item));
    await waitFor(() => expect(onRevokeSession).toHaveBeenCalledWith("other-1"));

    // Confirming a passkey restores both exits live.
    flush(() => setHost({ ...identity, has_password: false, has_passkey: true }));
    expect(view.getByRole("button", { name: "Sign out this client" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Sign out everywhere" })).toBeTruthy();
  });

  it("disables the session controls while a write is in flight", () => {
    const { view } = renderSessions({
      sessions: [
        currentFixture(),
        otherSession("other-1", 0, { name: "laptop", kind: "cli" }),
        otherSession("other-2", 1, { name: "Work desktop", kind: "desktop" }),
      ],
      busy: true,
    });
    const group = sessionsGroup(view);

    expect(
      (
        within(group).getByRole("button", {
          name: "Session actions for laptop",
        }) as HTMLButtonElement
      ).disabled,
    ).toBe(true);
    expect(
      (within(group).getByRole("button", { name: "Sign out other sessions" }) as HTMLButtonElement)
        .disabled,
    ).toBe(true);
    expect(
      (within(group).getByRole("button", { name: "Sign out this client" }) as HTMLButtonElement)
        .disabled,
    ).toBe(true);
    expect(
      (within(group).getByRole("button", { name: "Sign out everywhere" }) as HTMLButtonElement)
        .disabled,
    ).toBe(true);
  });

  it("renders the same session group on the Hosted Console and Local Settings", () => {
    const sessions = [
      currentFixture(),
      otherSession("other-1", 0, { name: "laptop", kind: "cli" }),
      otherSession("other-2", 1, { name: "Work desktop", kind: "desktop" }),
    ];
    const hosted = renderSection({}, { surface: "console", sessions, sessionsStatus: "ready" });
    expect(hosted.getByRole("heading", { level: 4, name: "Current session" })).toBeTruthy();
    expect(hosted.getByRole("button", { name: "Session actions for laptop" })).toBeTruthy();
    expect(hosted.getByRole("button", { name: "Sign out other sessions" })).toBeTruthy();
    hosted.unmount();

    const local = renderSection(soloLocalDeployment, {
      surface: "local-space",
      soloLocal: true,
      sessions,
      sessionsStatus: "ready",
    });
    expect(local.getByRole("heading", { level: 4, name: "Current session" })).toBeTruthy();
    expect(local.getByRole("button", { name: "Session actions for laptop" })).toBeTruthy();
    expect(local.getByRole("button", { name: "Sign out other sessions" })).toBeTruthy();
  });

  it("keeps the keyboard on the Sessions heading while reloading, then moves it to the next client", async () => {
    const rows = [
      currentFixture(),
      otherSession("other-1", 0, { name: "laptop", kind: "cli" }),
      otherSession("other-2", 1, { name: "Work desktop", kind: "desktop" }),
      otherSession("other-3", 2, { name: "tablet", kind: "browser" }),
    ];
    let finish!: (revoked: boolean) => void;
    const rendered = renderSessions({
      sessions: rows,
      onRevokeSession: (id, controls) => {
        controls.setStatus("loading");
        controls.setSessions(rows.filter((row) => row.id !== id));
        return new Promise<boolean>((resolve) => {
          finish = resolve;
        });
      },
    });
    const { view } = rendered;
    const group = sessionsGroup(view);
    const row = within(group)
      .getByRole("button", { name: "Session actions for Work desktop" })
      .closest<HTMLElement>("[data-session-id]");
    expect(row?.dataset.sessionId).toBe("other-2");

    flush(() =>
      fireEvent.click(
        within(group).getByRole("button", { name: "Session actions for Work desktop" }),
      ),
    );
    const item = await screen.findByRole("menuitem", { name: "Sign out Work desktop" });
    flush(() => fireEvent.click(item));

    await waitFor(() =>
      expect(within(sessionsGroup(view)).getByText("Loading sessions…")).toBeTruthy(),
    );
    expect(document.activeElement).toBe(
      within(sessionsGroup(view)).getByRole("heading", { level: 3, name: "Sessions" }),
    );

    finish(true);
    flush(() => rendered.setStatus("ready"));
    await waitFor(() =>
      expect(document.activeElement).toBe(
        within(sessionsGroup(view)).getByRole("button", { name: "Session actions for tablet" }),
      ),
    );
    expect(within(sessionsGroup(view)).getByRole("status").textContent).toBe(
      "Signed out Work desktop",
    );
  });

  it("lands on the Other sessions heading when the last other session signs out", async () => {
    const rows = [currentFixture(), otherSession("other-1", 0, { name: "laptop", kind: "cli" })];
    let finish!: (revoked: boolean) => void;
    const rendered = renderSessions({
      sessions: rows,
      onRevokeSession: (id, controls) => {
        controls.setStatus("loading");
        controls.setSessions(rows.filter((row) => row.id !== id));
        return new Promise<boolean>((resolve) => {
          finish = resolve;
        });
      },
    });
    const { view } = rendered;
    flush(() =>
      fireEvent.click(
        within(sessionsGroup(view)).getByRole("button", { name: "Session actions for laptop" }),
      ),
    );
    const item = await screen.findByRole("menuitem", { name: "Sign out laptop" });
    flush(() => fireEvent.click(item));

    finish(true);
    flush(() => rendered.setStatus("ready"));
    await waitFor(() => {
      const heading = view.container.querySelector<HTMLElement>("#settings-account-other-sessions");
      expect(heading?.getAttribute("tabindex")).toBe("-1");
      expect(document.activeElement).toBe(heading);
    });
  });

  it("falls back to the Sessions heading when the list has no session left to focus", async () => {
    const rows = [otherSession("only", 0, { name: "laptop", kind: "cli" })];
    const rendered = renderSessions({
      sessions: rows,
      onRevokeSession: async (id, controls) => {
        controls.setStatus("loading");
        controls.setSessions(rows.filter((row) => row.id !== id));
        controls.setStatus("ready");
        return true;
      },
    });
    const { view } = rendered;
    flush(() =>
      fireEvent.click(
        within(sessionsGroup(view)).getByRole("button", { name: "Session actions for laptop" }),
      ),
    );
    const item = await screen.findByRole("menuitem", { name: "Sign out laptop" });
    flush(() => fireEvent.click(item));

    await waitFor(() =>
      expect(document.activeElement).toBe(
        within(sessionsGroup(view)).getByRole("heading", { level: 3, name: "Sessions" }),
      ),
    );
    expect(within(sessionsGroup(view)).getByText("No other sessions.")).toBeTruthy();
  });

  it("moves focus to Try again when the refresh after a sign-out fails", async () => {
    const rows = [currentFixture(), otherSession("other-1", 0, { name: "laptop", kind: "cli" })];
    const rendered = renderSessions({
      sessions: rows,
      onRevokeSession: async (_id, controls) => {
        controls.setStatus("loading");
        controls.setStatus("error");
        return true;
      },
    });
    const { view } = rendered;
    const group = sessionsGroup(view);
    flush(() =>
      fireEvent.click(within(group).getByRole("button", { name: "Session actions for laptop" })),
    );
    const item = await screen.findByRole("menuitem", { name: "Sign out laptop" });
    flush(() => fireEvent.click(item));

    await waitFor(() =>
      expect(document.activeElement).toBe(
        within(sessionsGroup(view)).getByRole("button", { name: "Try again" }),
      ),
    );
    expect(within(sessionsGroup(view)).getByRole("alert").textContent).toContain(
      "Sessions could not be read.",
    );
    expect(within(sessionsGroup(view)).queryByRole("status")).toBeNull();
  });

  it("does not steal focus the User moved while a sign-out refresh is loading", async () => {
    const rows = [
      currentFixture(),
      otherSession("other-1", 0, { name: "laptop", kind: "cli" }),
      otherSession("other-2", 1, { name: "tablet", kind: "browser" }),
    ];
    let finish!: (revoked: boolean) => void;
    const rendered = renderSessions({
      sessions: rows,
      onRevokeSession: (id, controls) => {
        controls.setStatus("loading");
        controls.setSessions(rows.filter((row) => row.id !== id));
        return new Promise<boolean>((resolve) => {
          finish = resolve;
        });
      },
    });
    const { view } = rendered;
    flush(() =>
      fireEvent.click(
        within(sessionsGroup(view)).getByRole("button", { name: "Session actions for laptop" }),
      ),
    );
    const item = await screen.findByRole("menuitem", { name: "Sign out laptop" });
    flush(() => fireEvent.click(item));

    const signOutClient = within(sessionsGroup(view)).getByRole("button", {
      name: "Sign out this client",
    }) as HTMLButtonElement;
    signOutClient.focus();
    finish(true);
    flush(() => rendered.setStatus("ready"));
    await waitFor(() =>
      expect(
        within(sessionsGroup(view)).getByRole("button", { name: "Session actions for tablet" }),
      ).toBeTruthy(),
    );
    await nextAnimationFrame();
    expect(document.activeElement).toBe(signOutClient);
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
