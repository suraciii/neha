import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, type MockInstance, vi } from "vitest";
import { AccountSection, createAccountSectionState } from "@/shared/account";
import { ApiError, api, type DeploymentConfig, type HostAccount, type HostMe } from "@/shared/api";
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
  origin: "http://neha.test",
  email_verification: true,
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

function renderSection(
  overrides: Partial<DeploymentConfig> = {},
  extra: { onEmailChanged?: (account: HostAccount) => void } = {},
) {
  return render(() => (
    <AccountSection
      shown
      hideTitle
      {...extra}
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
});

describe("AccountSection email change", () => {
  it("stays hidden on a deployment without email", async () => {
    const withoutEmail = renderSection({ require_email: false });
    await waitFor(() => expect(hostMe).toHaveBeenCalledOnce());
    expect(withoutEmail.queryByText("Change email")).toBeNull();

    cleanup();
    const local = renderSection({ require_email: true, mode: "local" });
    await waitFor(() => expect(hostMe).toHaveBeenCalledTimes(2));
    expect(local.queryByText("Change email")).toBeNull();
  });

  it("sends the current password and keeps the code to six digits", async () => {
    hostMe.mockResolvedValue({ ...identity, has_password: true });
    const request = vi.spyOn(api, "requestEmailChange").mockResolvedValue({ sent: true });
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
    vi.spyOn(api, "requestEmailChange").mockResolvedValue({ sent: true });
    const confirm = vi.spyOn(api, "confirmEmailChange").mockImplementation(async ({ email }) => {
      Object.assign(current, { email, email_verified: true });
      return current;
    });
    const changed = vi.fn();
    const view = renderSection({}, { onEmailChanged: changed });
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
      return { account: changed };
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
});
