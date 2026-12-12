import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, type MockInstance, vi } from "vitest";
import { AccountSection, createAccountSectionState } from "@/shared/account";
import {
  ApiError,
  type AuthenticatorSetup,
  api,
  type DeploymentConfig,
  type HostMe,
  type User,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";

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
};

type SectionProps = Parameters<typeof AccountSection>[0];

function renderSection(
  overrides: Partial<DeploymentConfig> = {},
  extra: Partial<SectionProps> = {},
) {
  return render(() => (
    <AccountSection
      shown
      hideTitle
      state={createAccountSectionState()}
      account={{ id: "account-1", display_name: "Ada", is_admin: false, role: "member" }}
      identity="ada@example.test"
      operator={false}
      deployment={{ ...deployment, ...overrides }}
      yourSpacesUrl={null}
      accountUrl={null}
      users={[]}
      sessions={[]}
      sessionsStatus="ready"
      busy={false}
      error={null}
      onAuthenticatorStart={async () => null}
      onAuthenticatorConfirm={async () => false}
      onAuthenticatorRemove={async () => false}
      onRevokeSession={async () => false}
      onRefreshSessions={async () => {}}
      onSignOut={() => {}}
      onSessionExpired={() => {}}
      onEnterDeviceCode={() => {}}
      onSignOutEverywhere={async () => false}
      onChangePassword={async () => false}
      onNote={() => {}}
      {...extra}
    />
  ));
}

// The change-email panel, whether it shows its closed form or its fields.
function emailPanel(view: ReturnType<typeof renderSection>): HTMLElement {
  const heading = Array.from(view.container.querySelectorAll<HTMLElement>("h3")).find(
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

beforeEach(() => {
  setLocale("en-US");
  hostMe = vi.spyOn(api, "hostMe").mockResolvedValue(identity);
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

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

describe("AccountSection host-root surface", () => {
  it("renders inline security on host-root while preserving real subdomain address_mode", async () => {
    vi.spyOn(api, "passkeys").mockResolvedValue([]);
    const view = renderSection(
      {
        ux_mode: "multi",
        address_mode: "subdomain",
        deployment_mode: "local",
        connect_enabled: false,
      },
      {
        surface: "host-root",
        yourSpacesUrl: "http://neha.test/your-spaces",
        accountUrl: "http://neha.test/account",
      },
    );

    await waitFor(() => expect(hostMe).toHaveBeenCalledOnce());
    // Host-root renders inline account security and suppresses subdomain redirect links.
    expect(view.getByText("Sessions")).toBeTruthy();
    expect(view.getByRole("button", { name: "Add a passkey" })).toBeTruthy();
    expect(view.queryByRole("link", { name: "Manage Account" })).toBeNull();
    expect(view.queryByRole("link", { name: "Open Your Spaces" })).toBeNull();
    // Because deployment.address_mode stays "subdomain" (never spoofed to
    // "single_origin"), PhoneConnectSection does not misclassify it as a
    // SingleOrigin Local deployment with remote access off.
    expect(view.queryByText(/Remote access is off/)).toBeNull();
  });
});
