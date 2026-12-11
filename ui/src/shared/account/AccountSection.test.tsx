import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AccountSection, createAccountSectionState } from "@/shared/account";
import { api, type DeploymentConfig, type HostMe } from "@/shared/api";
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

function renderSection() {
  return render(() => (
    <AccountSection
      shown
      hideTitle
      state={createAccountSectionState()}
      account={{ id: "account-1", display_name: "Ada", is_admin: false, role: "member" }}
      identity="ada@example.test"
      operator={false}
      deployment={deployment}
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

beforeEach(() => {
  setLocale("en-US");
  vi.spyOn(api, "hostMe").mockResolvedValue(identity);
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
