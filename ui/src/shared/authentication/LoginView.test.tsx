import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError, api, type DeploymentConfig } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import LoginView from "./LoginView";

const baseConfig: DeploymentConfig = {
  initialized: true,
  ux_mode: "multi",
  address_mode: "subdomain",
  require_email: true,
  email_delivery: false,
  passkey_enabled: false,
  default_space_id: null,
  root_origin: "https://neha.test",
  registration_mode: "invite_only",
  default_space_quota: 1,
  email_otp_enabled: false,
  domain: "neha.test",
  origin: "https://neha.test",
  email_verification: false,
  account: null,
};

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("LoginView device code", () => {
  it("shows the one-time code in the grouped form the reader types", () => {
    const view = render(() => (
      <LoginView config={baseConfig} deviceCode="abcd2345" onAuthed={() => {}} />
    ));
    expect(view.container.textContent).toContain("(code ABCD-2345)");
  });
});

describe("LoginView admission and Email OTP", () => {
  it("hides open registration and email OTP when invite_only without email delivery", () => {
    const view = render(() => <LoginView config={baseConfig} onAuthed={() => {}} />);

    expect(view.queryByRole("button", { name: "Create an account" })).toBeNull();
    expect(view.queryByRole("button", { name: "Sign in with email code" })).toBeNull();
    expect(view.queryByRole("button", { name: "Continue with email code" })).toBeNull();
  });

  it("completes Email OTP sign-up and follows the returned personal Space URL", async () => {
    const openConfig: DeploymentConfig = {
      ...baseConfig,
      email_delivery: true,
      registration_mode: "open",
      email_otp_enabled: true,
    };
    const requestCode = vi.spyOn(api, "requestLoginCode").mockResolvedValue({ sent: true });
    const verifyCode = vi.spyOn(api, "verifyLoginCode").mockResolvedValue({
      id: "a1",
      email: "ada@example.test",
      username: null,
      email_verified: true,
      display_name: "ada",
      is_operator: false,
      space_quota: 1,
      status: "active",
      created_at: 0,
      created: true,
      url: "https://ada.neha.test/__auth#handoff",
    });
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const onAuthed = vi.fn();

    const view = render(() => <LoginView config={openConfig} onAuthed={onAuthed} />);

    flush(() => fireEvent.click(view.getByRole("button", { name: "Continue with email code" })));
    flush(() =>
      fireEvent.input(view.getByLabelText("Email"), { target: { value: "ada@example.test" } }),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Send code" })));

    await waitFor(() => expect(requestCode).toHaveBeenCalledWith("ada@example.test"));
    const codeInput = await view.findByLabelText("Verification code");

    flush(() => fireEvent.input(codeInput, { target: { value: "654321" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Continue" })));

    await waitFor(() => expect(verifyCode).toHaveBeenCalledWith("ada@example.test", "654321"));
    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith("https://ada.neha.test/__auth#handoff"),
    );
    expect(onAuthed).not.toHaveBeenCalled();
  });

  it("supports password open registration when registration_mode is open", async () => {
    const openConfig: DeploymentConfig = {
      ...baseConfig,
      ux_mode: "single",
      address_mode: "single_origin",
      require_email: false,
      registration_mode: "open",
    };
    const registerOpen = vi.spyOn(api, "registerOpen").mockResolvedValue({
      id: "a2",
      email: null,
      username: "grace",
      email_verified: false,
      display_name: "Grace",
      is_operator: false,
      space_quota: 0,
      status: "active",
      created_at: 0,
    });
    const onAuthed = vi.fn();

    const view = render(() => <LoginView config={openConfig} onAuthed={onAuthed} />);

    flush(() => fireEvent.click(view.getByRole("button", { name: "Create an account" })));
    flush(() => fireEvent.input(view.getByLabelText("Username"), { target: { value: "grace" } }));
    flush(() =>
      fireEvent.input(view.getByLabelText("Display name (optional)"), {
        target: { value: "Grace" },
      }),
    );
    flush(() =>
      fireEvent.input(view.getByLabelText("Password"), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Create account" })));

    await waitFor(() =>
      expect(registerOpen).toHaveBeenCalledWith({
        username: "grace",
        display_name: "Grace",
        password: "correct horse battery",
      }),
    );
    await waitFor(() => expect(onAuthed).toHaveBeenCalledOnce());
  });

  it("explains duplicate email or username during open registration and avoids Username fallback when config is null", async () => {
    const nullView = render(() => <LoginView config={null} onAuthed={() => {}} />);
    expect(nullView.getByLabelText("Email or username")).toBeTruthy();
    cleanup();

    const openConfig: DeploymentConfig = {
      ...baseConfig,
      registration_mode: "open",
    };
    vi.spyOn(api, "registerOpen").mockRejectedValueOnce(
      new ApiError(403, "forbidden", "that email is already registered"),
    );

    const view = render(() => <LoginView config={openConfig} onAuthed={() => {}} />);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Create an account" })));
    flush(() =>
      fireEvent.input(view.getByLabelText("Email"), { target: { value: "ada@example.test" } }),
    );
    flush(() =>
      fireEvent.input(view.getByLabelText("Password"), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Create account" })));

    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toContain("already registered"),
    );
  });
});
