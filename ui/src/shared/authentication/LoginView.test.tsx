import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, type MockInstance, vi } from "vitest";
import type { DeploymentConfig, HostAccount } from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import { setLocale } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import { deploymentConfigOf } from "@/test/builders";
import LoginView from "./LoginView";

// The sign-in page names the browser only to label its Get the app link; a
// test says which browser, and every other browser answer stays live.
const client = vi.hoisted(() => ({ userAgent: "" }));
vi.mock("@/shared/lib/browser", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/lib/browser")>();
  return {
    ...actual,
    currentClientEnvironment: () =>
      actual.clientEnvironmentFrom({
        userAgent: client.userAgent || navigator.userAgent,
        navigatorPlatform: /iPhone/.test(client.userAgent) ? "iPhone" : navigator.platform,
        maxTouchPoints: /iPhone/.test(client.userAgent) ? 5 : (navigator.maxTouchPoints ?? 0),
        standalone: actual.isStandalone(),
        desktopShell: actual.isDesktopShell(),
      }),
  };
});

const baseConfig: DeploymentConfig = deploymentConfigOf({
  ux_mode: "multi",
  address_mode: "subdomain",
  require_email: true,
  default_space_id: null,
  default_space_quota: 1,
  initial_credit_enabled: false,
});

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  history.replaceState(null, "", "/");
});

describe("LoginView device code", () => {
  it("shows the one-time code in the grouped form the reader types", () => {
    const view = render(() => (
      <LoginView config={baseConfig} deviceCode="abcd2345" onAuthed={() => {}} />
    ));
    expect(view.container.textContent).toContain("(code ABCD-2345)");
  });
});

describe("LoginView entry head", () => {
  it("uses the shared page header with the Brand and the language switch", () => {
    const view = render(() => <LoginView config={baseConfig} onAuthed={() => {}} />);
    const head = view.getByRole("banner");
    expect(within(head).getByRole("link").getAttribute("href")).toBe("/console");
    expect(within(head).getByRole("combobox", { name: "Language" })).toBeTruthy();
    cleanup();

    const single = render(() => (
      <LoginView
        config={{ ...baseConfig, ux_mode: "single", address_mode: "single_origin" }}
        onAuthed={() => {}}
      />
    ));
    expect(within(single.getByRole("banner")).getByRole("link").getAttribute("href")).toBe("/");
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

    // Open registration with email codes enabled opens on the code entry.
    flush(() =>
      fireEvent.input(view.getByLabelText("Email"), { target: { value: "ada@example.test" } }),
    );
    flush(() =>
      fireEvent.click(view.getByRole<HTMLButtonElement>("button", { name: "Send code" })),
    );

    await waitFor(() => expect(requestCode).toHaveBeenCalledWith("ada@example.test"));
    const codeInput = await view.findByLabelText("Verification code");

    flush(() => fireEvent.input(codeInput, { target: { value: "654321" } }));
    flush(() => fireEvent.click(view.getByRole<HTMLButtonElement>("button", { name: "Continue" })));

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

    flush(() =>
      fireEvent.click(view.getByRole<HTMLButtonElement>("button", { name: "Create an account" })),
    );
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
    flush(() =>
      fireEvent.click(view.getByRole<HTMLButtonElement>("button", { name: "Create account" })),
    );

    await waitFor(() =>
      expect(registerOpen).toHaveBeenCalledWith({
        username: "grace",
        display_name: "Grace",
        password: "correct horse battery",
      }),
    );
    await waitFor(() => expect(onAuthed).toHaveBeenCalledOnce());
  });

  it("never offers open registration on a Local Deployment", () => {
    const localConfig: DeploymentConfig = {
      ...baseConfig,
      ux_mode: "single",
      address_mode: "single_origin",
      deployment_mode: "local",
      require_email: false,
      registration_mode: "open",
    };

    const view = render(() => <LoginView config={localConfig} onAuthed={() => {}} />);
    expect(view.queryByRole("button", { name: "Create an account" })).toBeNull();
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
    flush(() =>
      fireEvent.click(view.getByRole<HTMLButtonElement>("button", { name: "Create an account" })),
    );
    flush(() =>
      fireEvent.input(view.getByLabelText("Email"), { target: { value: "ada@example.test" } }),
    );
    flush(() =>
      fireEvent.input(view.getByLabelText("Password"), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() =>
      fireEvent.click(view.getByRole<HTMLButtonElement>("button", { name: "Create account" })),
    );

    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toContain("already registered"),
    );
  });
});

describe("LoginView email-code entry", () => {
  const otpConfig: DeploymentConfig = {
    ...baseConfig,
    email_delivery: true,
    email_otp_enabled: true,
  };

  it("opens the email-code entry first when open registration and email codes are on", () => {
    const view = render(() => (
      <LoginView config={{ ...otpConfig, registration_mode: "open" }} onAuthed={() => {}} />
    ));

    expect(view.getByRole("heading", { name: "Continue with email" })).toBeTruthy();
    expect(view.queryByLabelText("Password")).toBeNull();
    expect(
      view.getByRole<HTMLButtonElement>("button", { name: "Sign in with password" }),
    ).toBeTruthy();
  });

  it("keeps the password entry for invite-only, email-code-less, and invitation sign-ins", () => {
    const inviteOnly = render(() => <LoginView config={otpConfig} onAuthed={() => {}} />);
    expect(inviteOnly.getByRole("heading", { name: "Sign in to Neha" })).toBeTruthy();
    expect(inviteOnly.getByLabelText("Password")).toBeTruthy();
    cleanup();

    const otpOff = render(() => (
      <LoginView
        config={{ ...baseConfig, registration_mode: "open", email_otp_enabled: false }}
        onAuthed={() => {}}
      />
    ));
    expect(otpOff.getByLabelText("Password")).toBeTruthy();
    cleanup();

    const invited = render(() => (
      <LoginView
        config={{ ...otpConfig, registration_mode: "open" }}
        invitationToken="space-secret"
        onAuthed={() => {}}
      />
    ));
    expect(invited.getByLabelText("Password")).toBeTruthy();
    expect(
      invited.getByRole<HTMLButtonElement>("button", { name: "Sign in with email code" }),
    ).toBeTruthy();
  });

  it("lets an existing Account sign in with an email code to accept a Space invitation", async () => {
    history.replaceState(null, "", "/login?join=1#space-secret");
    const requestCode = vi.spyOn(api, "requestLoginCode").mockResolvedValue({ sent: true });
    const verifyCode = vi.spyOn(api, "verifyLoginCode").mockResolvedValue({
      id: "a1",
      email: "ada@example.test",
      username: null,
      email_verified: true,
      display_name: "Ada",
      is_operator: false,
      space_quota: 1,
      status: "active",
      created_at: 0,
    });
    const acceptInvite = vi
      .spyOn(api, "acceptSpaceInvitation")
      .mockResolvedValue({ url: "https://team.example.test/__auth?code=handoff" });
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});

    const view = render(() => (
      <LoginView config={otpConfig} invitationToken="space-secret" onAuthed={() => {}} />
    ));
    flush(() =>
      fireEvent.click(
        view.getByRole<HTMLButtonElement>("button", { name: "Sign in with email code" }),
      ),
    );
    flush(() =>
      fireEvent.input(view.getByLabelText("Email"), { target: { value: "ada@example.test" } }),
    );
    const form = view.container.querySelector("form");
    if (!form) throw new Error("expected login form");
    flush(() => fireEvent.submit(form));

    await waitFor(() => expect(requestCode).toHaveBeenCalledWith("ada@example.test"));
    const codeInput = await view.findByLabelText("Verification code");
    expect(window.location.hash).toBe("#space-secret");

    flush(() => fireEvent.input(codeInput, { target: { value: "123456" } }));
    flush(() => fireEvent.submit(form));

    await waitFor(() => expect(verifyCode).toHaveBeenCalledWith("ada@example.test", "123456"));
    await waitFor(() => expect(acceptInvite).toHaveBeenCalledWith("space-secret"));
    await waitFor(() => expect(window.location.hash).toBe(""));
    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith("https://team.example.test/__auth?code=handoff"),
    );
  });

  it("clears the fragment when signing in with a passkey on an OTP-first passwordless deployment", async () => {
    history.replaceState(null, "", "/invite#account-secret");
    const passkeyStart = vi
      .spyOn(api, "passkeyLoginStart")
      .mockResolvedValue({ challenge: "c1", options: {} as PublicKeyCredentialRequestOptions });
    vi.spyOn(api, "passkeyLoginFinish").mockResolvedValue({
      id: "a1",
      email: "ada@example.test",
      username: null,
      email_verified: true,
      display_name: "Ada",
      is_operator: false,
      space_quota: 1,
      status: "active",
      created_at: 0,
    });
    const originalCreds = navigator.credentials;
    Object.defineProperty(navigator, "credentials", {
      configurable: true,
      value: {
        get: vi.fn().mockResolvedValue({
          id: "cred-1",
          rawId: new Uint8Array([1]).buffer,
          type: "public-key",
          response: {
            authenticatorData: new Uint8Array([1]).buffer,
            clientDataJSON: new Uint8Array([1]).buffer,
            signature: new Uint8Array([1]).buffer,
            userHandle: null,
          },
          getClientExtensionResults: () => ({}),
        }),
      },
    });
    const originalPublicKey = globalThis.PublicKeyCredential;
    const originalSecureContext = window.isSecureContext;
    Object.defineProperty(window, "isSecureContext", {
      configurable: true,
      value: true,
    });
    Object.defineProperty(globalThis, "PublicKeyCredential", {
      configurable: true,
      value: function PublicKeyCredential() {},
    });
    const onAuthed = vi.fn();
    try {
      const view = render(() => (
        <LoginView
          config={{
            ...otpConfig,
            password_login: false,
            passkey_enabled: true,
          }}
          accountInvitationToken="account-secret"
          clearFragmentOnSubmit
          onAuthed={onAuthed}
        />
      ));
      flush(() =>
        fireEvent.input(view.getByLabelText("Email"), { target: { value: "ada@example.test" } }),
      );
      flush(() => fireEvent.click(view.getByRole("button", { name: "Use a passkey" })));
      await waitFor(() => expect(passkeyStart).toHaveBeenCalledWith("ada@example.test"));
      await waitFor(() => expect(window.location.hash).toBe(""));
      await waitFor(() => expect(onAuthed).toHaveBeenCalledTimes(1));
    } finally {
      Object.defineProperty(navigator, "credentials", {
        configurable: true,
        value: originalCreds,
      });
      Object.defineProperty(window, "isSecureContext", {
        configurable: true,
        value: originalSecureContext,
      });
      Object.defineProperty(globalThis, "PublicKeyCredential", {
        configurable: true,
        value: originalPublicKey,
      });
    }
  });

  it("counts the resend down for a minute and restarts it when the email changes", async () => {
    const requestCode = vi.spyOn(api, "requestLoginCode").mockResolvedValue({ sent: true });
    const view = render(() => <LoginView config={otpConfig} onAuthed={() => {}} />);
    flush(() =>
      fireEvent.click(
        view.getByRole<HTMLButtonElement>("button", { name: "Sign in with email code" }),
      ),
    );
    flush(() =>
      fireEvent.input(view.getByLabelText("Email"), { target: { value: "ada@example.test" } }),
    );

    vi.useFakeTimers();
    try {
      flush(() => fireEvent.submit(view.container.querySelector("form")!));
      await vi.advanceTimersByTimeAsync(0);
      flush();

      expect(requestCode).toHaveBeenCalledWith("ada@example.test");
      expect(
        view.getByRole<HTMLButtonElement>("button", { name: "Resend verification code (60s)" })
          .disabled,
      ).toBe(true);

      vi.advanceTimersByTime(1_000);
      flush();
      expect(
        view.getByRole<HTMLButtonElement>("button", { name: "Resend verification code (59s)" })
          .disabled,
      ).toBe(true);

      vi.advanceTimersByTime(59_000);
      flush();
      expect(
        view.getByRole<HTMLButtonElement>("button", { name: "Resend verification code" }).disabled,
      ).toBe(false);

      flush(() =>
        fireEvent.click(
          view.getByRole<HTMLButtonElement>("button", { name: "Resend verification code" }),
        ),
      );
      await vi.advanceTimersByTimeAsync(0);
      flush();
      expect(requestCode).toHaveBeenCalledTimes(2);
      expect(
        view.getByRole<HTMLButtonElement>("button", { name: "Resend verification code (60s)" })
          .disabled,
      ).toBe(true);

      vi.advanceTimersByTime(10_000);
      flush();
      expect(
        view.getByRole<HTMLButtonElement>("button", { name: "Resend verification code (50s)" }),
      ).toBeTruthy();

      // A new address is a new code, so its own full window starts.
      flush(() =>
        fireEvent.input(view.getByLabelText("Email"), { target: { value: "grace@example.test" } }),
      );
      expect(view.getByRole<HTMLButtonElement>("button", { name: "Send code" }).disabled).toBe(
        false,
      );
      flush(() => fireEvent.submit(view.container.querySelector("form")!));
      await vi.advanceTimersByTimeAsync(0);
      flush();
      expect(requestCode).toHaveBeenLastCalledWith("grace@example.test");
      expect(
        view.getByRole<HTMLButtonElement>("button", { name: "Resend verification code (60s)" }),
      ).toBeTruthy();
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("LoginView email-code registration", () => {
  const registerConfig: DeploymentConfig = {
    ...baseConfig,
    ux_mode: "single",
    address_mode: "single_origin",
    email_delivery: true,
    email_otp_enabled: true,
    registration_mode: "open",
  };

  it("keeps the verification send beside the email field and requires the code before creating the account", async () => {
    const requestCode = vi.spyOn(api, "requestLoginCode").mockResolvedValue({ sent: true });
    const view = render(() => <LoginView config={registerConfig} onAuthed={() => {}} />);

    // Open registration with email codes leads with the code entry; move
    // through password mode into email-code registration.
    flush(() => fireEvent.click(view.getByRole("button", { name: "Sign in with password" })));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Create an account" })));

    const email = view.getByLabelText("Email") as HTMLInputElement;
    const send = view.getByRole<HTMLButtonElement>("button", { name: "Send verification code" });
    expect(email.closest(".auth__email-row")?.contains(send)).toBe(true);
    expect(send.className).toContain("btn--soft");
    expect(send.disabled).toBe(true);
    expect(
      view.getByText("Request a verification code for this email before creating your account."),
    ).toBeTruthy();
    expect(view.getByRole<HTMLButtonElement>("button", { name: "Create account" }).disabled).toBe(
      true,
    );

    flush(() => fireEvent.input(email, { target: { value: "ada@example.test" } }));
    expect(send.disabled).toBe(false);
    flush(() => fireEvent.click(send));
    await waitFor(() => expect(requestCode).toHaveBeenCalledWith("ada@example.test"));
    await waitFor(() => expect(view.getByLabelText("Verification code")).toBeTruthy());
    const resend = view.getByRole<HTMLButtonElement>("button", {
      name: /Resend verification code/,
    });
    expect(resend.className).toContain("btn--quiet");
    expect(view.getByRole<HTMLButtonElement>("button", { name: "Create account" }).disabled).toBe(
      false,
    );

    // Editing the address starts over, so the first-send emphasis returns and
    // account creation waits for a code again.
    flush(() => fireEvent.input(email, { target: { value: "grace@example.test" } }));
    expect(view.queryByLabelText("Verification code")).toBeNull();
    expect(
      view.getByRole<HTMLButtonElement>("button", { name: "Send verification code" }).className,
    ).toContain("btn--soft");
    expect(view.getByRole<HTMLButtonElement>("button", { name: "Create account" }).disabled).toBe(
      true,
    );
  });
});

describe("LoginView external sign-in", () => {
  const providers = [
    { id: "google", kind: "google", display_name: "Google" },
    { id: "acme", kind: "oidc", display_name: "Acme SSO" },
  ];
  const externalConfig: DeploymentConfig = { ...baseConfig, external_providers: providers };
  const providerUrl = "https://accounts.google.test/o/oauth2/auth?state=abc";

  function startSpy(): MockInstance<typeof api.startExternalSignIn> {
    return vi.spyOn(api, "startExternalSignIn").mockResolvedValue({ url: providerUrl });
  }

  it("lists the configured providers in order above the password form", () => {
    const view = render(() => <LoginView config={externalConfig} onAuthed={() => {}} />);

    const labels = Array.from(view.container.querySelectorAll(".auth__provider, form .btn")).map(
      (button) => button.textContent?.trim(),
    );
    expect(labels).toEqual(["Continue with Google", "Sign in with Acme SSO", "Sign in"]);
  });

  it("shows no provider button when the Deployment configures none", () => {
    const view = render(() => <LoginView config={baseConfig} onAuthed={() => {}} />);

    expect(view.queryByRole("button", { name: /Continue with|Sign in with Acme/ })).toBeNull();
    expect(view.container.querySelectorAll(".auth__provider").length).toBe(0);
  });

  it("opens a passwordless Deployment on its email code instead of an empty password form", async () => {
    const config: DeploymentConfig = {
      ...externalConfig,
      password_login: false,
      registration_mode: "open",
      email_delivery: true,
      email_otp_enabled: true,
    };
    const requestCode = vi.spyOn(api, "requestLoginCode").mockResolvedValue({ sent: true });
    const view = render(() => <LoginView config={config} onAuthed={() => {}} />);

    expect(view.queryByLabelText("Password")).toBeNull();
    expect(view.queryByRole("button", { name: "Sign in" })).toBeNull();
    expect(view.queryByRole("button", { name: "Create an account" })).toBeNull();
    expect(view.queryByText("Forgot password?")).toBeNull();
    // The page opens on the method it actually has, not on the hint and empty
    // password form a password Deployment would show.
    expect(view.getByRole("heading", { name: "Sign in with email code" })).toBeTruthy();
    expect(view.getByText("Enter your email to receive a one-time 6-digit code.")).toBeTruthy();
    expect(view.queryByText("Use the account that already belongs to this Space.")).toBeNull();
    expect(view.getByRole("button", { name: "Continue with Google" })).toBeTruthy();

    flush(() =>
      fireEvent.input(view.getByLabelText("Email"), { target: { value: "ada@example.test" } }),
    );
    flush(() =>
      fireEvent.click(view.getByRole<HTMLButtonElement>("button", { name: "Send code" })),
    );

    await waitFor(() => expect(requestCode).toHaveBeenCalledWith("ada@example.test"));
    await waitFor(() =>
      expect(
        view.getByText("A 6-digit code has been sent if this email can sign in."),
      ).toBeTruthy(),
    );
  });

  it("shows only the providers when password sign-in is off and no code is offered", () => {
    const view = render(() => (
      <LoginView
        config={{
          ...externalConfig,
          password_login: false,
          email_delivery: true,
          email_otp_enabled: false,
        }}
        onAuthed={() => {}}
      />
    ));

    expect(view.queryByLabelText("Password")).toBeNull();
    expect(view.queryByRole("button", { name: "Sign in" })).toBeNull();
    expect(view.queryByRole("button", { name: "Sign in with email code" })).toBeNull();
    expect(view.queryByText("Forgot password?")).toBeNull();
    expect(view.getByRole("button", { name: "Continue with Google" })).toBeTruthy();
  });

  it("does not claim there is no sign-in method while an emailed code is available", () => {
    const view = render(() => (
      <LoginView
        config={{
          ...baseConfig,
          password_login: false,
          email_delivery: true,
          email_otp_enabled: true,
        }}
        onAuthed={() => {}}
      />
    ));

    expect(view.queryByRole("alert")).toBeNull();
    expect(view.getByRole("button", { name: "Send code" })).toBeTruthy();
    expect(view.getByLabelText("Email")).toBeTruthy();
  });

  it("says the Deployment offers no sign-in method when nothing can sign in", () => {
    const view = render(() => (
      <LoginView config={{ ...baseConfig, password_login: false }} onAuthed={() => {}} />
    ));

    expect(view.getByRole("heading", { name: "Sign in to Neha" })).toBeTruthy();
    expect(view.getByRole("alert").textContent).toContain("no sign-in method available");
    expect(view.queryByLabelText("Password")).toBeNull();
  });

  it("explains a callback failure in the active language", () => {
    setLocale("zh-CN");
    history.replaceState(null, "", "/login?oauth_error=verify_first");

    const view = render(() => (
      <LoginView config={{ ...externalConfig, email_delivery: true }} onAuthed={() => {}} />
    ));

    expect(view.getByRole("alert").textContent).toContain("尚未验证");
  });

  const oauthCases: [string, string][] = [
    ["cancelled", "Sign-in was cancelled before it finished. Try again."],
    ["expired", "Sign-in timed out. Try again — another tab may have finished this sign-in."],
    [
      "refused",
      "The identity provider refused this sign-in. Use another account, or another way to sign in.",
    ],
    ["unavailable", "The identity provider cannot be reached right now. Try again in a moment."],
    [
      "unverified",
      "The identity provider has not confirmed your email address. Confirm it with the provider, then try again.",
    ],
    [
      "verify_first",
      "That email already belongs to an Account that has not verified it. Sign in the way you did before, verify the email, then link this provider from Account & security.",
    ],
    [
      "domain",
      "That email domain is not allowed for this provider. Use your work account, or ask the Operator to add the domain.",
    ],
    [
      "taken",
      "This external account is already linked to another Account. Sign in with that Account, or unlink it there first.",
    ],
    [
      "invitation",
      "The invitation is no longer valid or was already used. Ask for a new invitation link.",
    ],
    [
      "allows_no_sign_up",
      "This Deployment does not offer self sign-up. Ask its Operator for an invitation, or sign in with an existing Account.",
    ],
    [
      "setup_required",
      "This Deployment has not finished setup. Open its setup page to create the first Operator.",
    ],
    ["failed", "Sign-in did not finish. Try again, or use another way to sign in."],
    ["something_new", "Sign-in did not finish. Try again, or use another way to sign in."],
  ];

  for (const [code, message] of oauthCases) {
    it(`explains the ${code} callback result and drops it from the address`, () => {
      history.replaceState(null, "", `/login?oauth_error=${code}&return_to=%2Fyour-spaces`);

      const view = render(() => (
        <LoginView
          config={{ ...externalConfig, email_delivery: code === "verify_first" }}
          onAuthed={() => {}}
        />
      ));

      expect(view.getByRole("alert").textContent).toBe(message);
      expect(window.location.search).toBe("?return_to=%2Fyour-spaces");
    });
  }

  it("carries the page's return target into the provider start", async () => {
    history.replaceState(null, "", "/login?return_to=%2Fdevice%3Fcode%3DABCD");
    const start = startSpy();
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const view = render(() => <LoginView config={externalConfig} onAuthed={() => {}} />);

    flush(() =>
      fireEvent.click(
        view.getByRole<HTMLButtonElement>("button", { name: "Continue with Google" }),
      ),
    );

    await vi.waitFor(() =>
      expect(assign).toHaveBeenCalledWith(
        `${window.location.origin}/api/host/oauth/google/start?return_to=%2Fdevice%3Fcode%3DABCD`,
      ),
    );
    expect(start).not.toHaveBeenCalled();
  });

  it("ignores an invitation carried only in the query", async () => {
    // An invitation is read from the POST body, so a stale link's query value
    // must not put the token back on the wire in any form.
    history.replaceState(null, "", "/login?invite=from-query&space_invite=from-query");
    const start = startSpy();
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const view = render(() => <LoginView config={externalConfig} onAuthed={() => {}} />);

    flush(() =>
      fireEvent.click(
        view.getByRole<HTMLButtonElement>("button", { name: "Continue with Google" }),
      ),
    );

    await vi.waitFor(() =>
      expect(assign).toHaveBeenCalledWith(`${window.location.origin}/api/host/oauth/google/start`),
    );
    expect(start).not.toHaveBeenCalled();
  });

  it("carries an Account invitation held by the view into the provider start", async () => {
    const start = startSpy();
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const view = render(() => (
      <LoginView
        config={externalConfig}
        accountInvitationToken="account-secret"
        onAuthed={() => {}}
      />
    ));

    flush(() =>
      fireEvent.click(
        view.getByRole<HTMLButtonElement>("button", { name: "Continue with Google" }),
      ),
    );

    await vi.waitFor(() =>
      expect(start).toHaveBeenCalledWith({ providerId: "google", invite: "account-secret" }),
    );
    await vi.waitFor(() => expect(assign).toHaveBeenCalledWith(providerUrl));
  });
});

describe("LoginView Space invitation", () => {
  const account: HostAccount = {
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
  const handoff = "https://space.neha.test/__auth#handoff";

  function signIn(view: ReturnType<typeof render>) {
    flush(() =>
      fireEvent.input(view.getByLabelText("Email"), { target: { value: "ada@example.test" } }),
    );
    flush(() =>
      fireEvent.input(view.getByLabelText("Password"), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(view.container.querySelector("form")!));
  }

  it("returns to the pending approval after accepting the invitation", async () => {
    history.replaceState(null, "", "/login?join=1&device=ABCD-EFGH#space-secret");
    vi.spyOn(api, "login").mockResolvedValue(account);
    const accept = vi.spyOn(api, "acceptSpaceInvitation").mockResolvedValue({ url: handoff });
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const view = render(() => (
      <LoginView config={baseConfig} invitationToken="space-secret" onAuthed={() => {}} />
    ));

    signIn(view);

    await waitFor(() => expect(accept).toHaveBeenCalledWith("space-secret"));
    await waitFor(() => expect(assign).toHaveBeenCalledWith("/device?code=ABCD-EFGH"));
    expect(assign).not.toHaveBeenCalledWith(handoff);
  });

  it("opens the Space handoff when no approval is pending", async () => {
    history.replaceState(null, "", "/login?join=1#space-secret");
    vi.spyOn(api, "login").mockResolvedValue(account);
    vi.spyOn(api, "acceptSpaceInvitation").mockResolvedValue({ url: handoff });
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const view = render(() => (
      <LoginView config={baseConfig} invitationToken="space-secret" onAuthed={() => {}} />
    ));

    signIn(view);

    await waitFor(() => expect(assign).toHaveBeenCalledWith(handoff));
    expect(assign).not.toHaveBeenCalledWith(expect.stringContaining("/device?code="));
  });
});

describe("LoginView Get the app entry", () => {
  const apk = "https://neha.test/downloads/Neha-2026.12.1-release.apk";

  it("shows monochrome platform icon buttons on desktop when native packages exist", async () => {
    const view = render(() => (
      <LoginView
        config={{ ...baseConfig, client_downloads: { source: "hosted", android_apk: apk } }}
        onAuthed={() => {}}
      />
    ));

    const androidButton = view.getByRole("button", { name: "Get the Android app" });
    expect(androidButton.closest("form")).toBeNull();
    expect(view.queryByRole("button", { name: "Get the desktop or Android app" })).toBeNull();
    expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull();
    flush(() => fireEvent.click(androidButton));
    await waitFor(() => expect(view.baseElement.querySelector('[role="dialog"]')).toBeTruthy());
    expect(view.baseElement.querySelector(`[role="dialog"] a[href="${apk}"]`)).toBeTruthy();
  });

  it("falls back to the quiet text link when only a releases page is offered", async () => {
    const releases = "https://github.com/suraciii/neha/releases";
    const view = render(() => (
      <LoginView
        config={{
          ...baseConfig,
          client_downloads: { source: "official", releases_url: releases },
        }}
        onAuthed={() => {}}
      />
    ));

    const link = view.getByRole("button", { name: "Get the desktop or Android app" });
    expect(link.className).toContain("auth__link");
    expect(link.closest("form")).toBeNull();
    flush(() => fireEvent.click(link));
    await waitFor(() => expect(view.baseElement.querySelector('[role="dialog"]')).toBeTruthy());
    expect(view.baseElement.querySelector(`[role="dialog"] a[href="${releases}"]`)).toBeTruthy();
  });

  it("names the Home Screen step on an iPhone that has not added the page", async () => {
    client.userAgent =
      "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1";
    try {
      const view = render(() => (
        <LoginView
          config={{ ...baseConfig, client_downloads: { source: "hosted", android_apk: apk } }}
          onAuthed={() => {}}
        />
      ));
      const link = view.getByRole("button", { name: "Add to Home Screen" });
      expect(view.queryByRole("button", { name: "Get the desktop or Android app" })).toBeNull();
      flush(() => fireEvent.click(link));
      await waitFor(() =>
        expect(view.baseElement.querySelector('[role="dialog"]')?.textContent).toContain(
          "Tap the Share button at the bottom of the browser.",
        ),
      );
    } finally {
      client.userAgent = "";
    }
  });

  it("keeps the form without the link when the Deployment offers nothing to install", () => {
    const view = render(() => (
      <LoginView config={{ ...baseConfig, client_downloads_disabled: true }} onAuthed={() => {}} />
    ));
    expect(view.getByRole("button", { name: "Sign in" })).toBeTruthy();
    expect(view.queryByRole("button", { name: "Get the desktop or Android app" })).toBeNull();
    expect(view.queryByRole("button", { name: "Get the Android app" })).toBeNull();
    expect(view.queryByRole("button", { name: "Add to Home Screen" })).toBeNull();
  });

  it("allows 1-tap discoverable passkey sign-in without entering an identifier first", async () => {
    const passkeyStart = vi
      .spyOn(api, "passkeyLoginStart")
      .mockResolvedValue({ challenge: "disc-1", options: {} as PublicKeyCredentialRequestOptions });
    vi.spyOn(api, "passkeyLoginFinish").mockResolvedValue({
      id: "a1",
      email: null,
      username: "ada",
      email_verified: false,
      display_name: "Ada",
      is_operator: false,
      space_quota: 1,
      status: "active",
      created_at: 0,
    });
    const originalCreds = navigator.credentials;
    Object.defineProperty(navigator, "credentials", {
      configurable: true,
      value: {
        get: vi.fn().mockResolvedValue({
          id: "cred-1",
          rawId: new Uint8Array([1]).buffer,
          type: "public-key",
          response: {
            authenticatorData: new Uint8Array([1]).buffer,
            clientDataJSON: new Uint8Array([1]).buffer,
            signature: new Uint8Array([1]).buffer,
            userHandle: new Uint8Array([1]).buffer,
          },
          getClientExtensionResults: () => ({}),
        }),
      },
    });
    const originalPublicKey = globalThis.PublicKeyCredential;
    const originalSecureContext = window.isSecureContext;
    Object.defineProperty(window, "isSecureContext", { configurable: true, value: true });
    Object.defineProperty(globalThis, "PublicKeyCredential", {
      configurable: true,
      value: function PublicKeyCredential() {},
    });
    const onAuthed = vi.fn();
    try {
      const view = render(() => (
        <LoginView
          config={{ ...baseConfig, require_email: false, passkey_enabled: true }}
          onAuthed={onAuthed}
        />
      ));
      const button = view.getByRole<HTMLButtonElement>("button", { name: "Use a passkey" });
      expect(button.disabled).toBe(false);
      flush(() => fireEvent.click(button));
      await waitFor(() => expect(passkeyStart).toHaveBeenCalledWith(undefined));
      await waitFor(() => expect(onAuthed).toHaveBeenCalledTimes(1));
    } finally {
      Object.defineProperty(navigator, "credentials", { configurable: true, value: originalCreds });
      Object.defineProperty(window, "isSecureContext", {
        configurable: true,
        value: originalSecureContext,
      });
      Object.defineProperty(globalThis, "PublicKeyCredential", {
        configurable: true,
        value: originalPublicKey,
      });
    }
  });

  it("reveals an optional identifier for non-resident passkeys when password login is off and submits it on Enter", async () => {
    const passkeyStart = vi
      .spyOn(api, "passkeyLoginStart")
      .mockResolvedValue({ challenge: "nr-1", options: {} as PublicKeyCredentialRequestOptions });
    vi.spyOn(api, "passkeyLoginFinish").mockResolvedValue({
      id: "a1",
      email: null,
      username: "octocat",
      email_verified: false,
      display_name: "Octo",
      is_operator: false,
      space_quota: 1,
      status: "active",
      created_at: 0,
    });
    const originalCreds = navigator.credentials;
    Object.defineProperty(navigator, "credentials", {
      configurable: true,
      value: {
        get: vi.fn().mockResolvedValue({
          id: "cred-1",
          rawId: new Uint8Array([1]).buffer,
          type: "public-key",
          response: {
            authenticatorData: new Uint8Array([1]).buffer,
            clientDataJSON: new Uint8Array([1]).buffer,
            signature: new Uint8Array([1]).buffer,
            userHandle: new Uint8Array([1]).buffer,
          },
          getClientExtensionResults: () => ({}),
        }),
      },
    });
    const originalPublicKey = globalThis.PublicKeyCredential;
    const originalSecureContext = window.isSecureContext;
    Object.defineProperty(window, "isSecureContext", { configurable: true, value: true });
    Object.defineProperty(globalThis, "PublicKeyCredential", {
      configurable: true,
      value: function PublicKeyCredential() {},
    });
    const onAuthed = vi.fn();
    try {
      const view = render(() => (
        <LoginView
          config={{
            ...baseConfig,
            password_login: false,
            passkey_enabled: true,
            external_providers: [{ id: "github", kind: "github", display_name: "GitHub" }],
          }}
          onAuthed={onAuthed}
        />
      ));
      // 1-tap discoverable passkey stays front-and-center by default without an input field.
      expect(view.queryByLabelText("Email")).toBeNull();
      const disclose = view.getByRole<HTMLButtonElement>("button", {
        name: "Enter email or username for passkey",
      });
      flush(() => fireEvent.click(disclose));

      const input = view.getByLabelText("Email") as HTMLInputElement;
      expect(input.required).toBe(false);
      // External providers may create username-only Accounts even when require_email is true.
      expect(input.type).toBe("text");
      expect(input.getAttribute("autocomplete")).toBe("username");

      flush(() => fireEvent.input(input, { target: { value: "octocat" } }));
      flush(() => fireEvent.submit(view.container.querySelector("form")!));

      await waitFor(() => expect(passkeyStart).toHaveBeenCalledWith("octocat"));
      await waitFor(() => expect(onAuthed).toHaveBeenCalledTimes(1));
    } finally {
      Object.defineProperty(navigator, "credentials", { configurable: true, value: originalCreds });
      Object.defineProperty(window, "isSecureContext", {
        configurable: true,
        value: originalSecureContext,
      });
      Object.defineProperty(globalThis, "PublicKeyCredential", {
        configurable: true,
        value: originalPublicKey,
      });
    }
  });

  it("uses type=text for password login when require_email is true and external providers exist", () => {
    const withExternal = render(() => (
      <LoginView
        config={{
          ...baseConfig,
          require_email: true,
          registration_mode: "open",
          external_providers: [{ id: "github", kind: "github", display_name: "GitHub" }],
        }}
        onAuthed={() => {}}
      />
    ));
    const loginInput = withExternal.getByLabelText("Email") as HTMLInputElement;
    expect(loginInput.type).toBe("text");
    expect(loginInput.getAttribute("autocomplete")).toBe("username");

    // Open registration still requires an email address when require_email is true.
    flush(() =>
      fireEvent.click(
        withExternal.getByRole<HTMLButtonElement>("button", { name: "Create an account" }),
      ),
    );
    const registerInput = withExternal.getByLabelText("Email") as HTMLInputElement;
    expect(registerInput.type).toBe("email");
    expect(registerInput.getAttribute("autocomplete")).toBe("email");
    cleanup();

    const emailOnly = render(() => (
      <LoginView config={{ ...baseConfig, require_email: true }} onAuthed={() => {}} />
    ));
    const strictInput = emailOnly.getByLabelText("Email") as HTMLInputElement;
    expect(strictInput.type).toBe("email");
    expect(strictInput.getAttribute("autocomplete")).toBe("email");
  });

  it("renders GitHub external login above the form with a divider and guides linking without a mailer", () => {
    history.replaceState(null, "", "/login?oauth_error=verify_first");
    const view = render(() => (
      <LoginView
        config={{
          ...baseConfig,
          email_delivery: false,
          external_providers: [{ id: "github", kind: "github", display_name: "GitHub" }],
        }}
        onAuthed={() => {}}
      />
    ));
    const githubButton = view.getByRole("button", { name: "Continue with GitHub" });
    const form = view.container.querySelector("form")!;
    expect(
      githubButton.compareDocumentPosition(form) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(view.container.querySelector(".auth__divider")?.textContent).toBe("or");
    expect(view.getByRole("alert").textContent).toContain("Sign in with your password first");
  });
});

describe("LoginView legacy totp_required compatibility", () => {
  it("advances to the authenticator step on totp_required and falls back to /api/host/login/totp on 404", async () => {
    const onAuthed = vi.fn();
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(
        new Response(JSON.stringify({ totp_required: true, challenge: "legacy-challenge" }), {
          status: 200,
          headers: { "content-type": "application/json" },
        }),
      )
      .mockResolvedValueOnce(
        new Response(JSON.stringify({ code: "not_found", message: "no such endpoint" }), {
          status: 404,
          headers: { "content-type": "application/json" },
        }),
      )
      .mockResolvedValueOnce(
        new Response(
          JSON.stringify({
            id: "0195a000-0000-7000-8000-000000000001",
            email: "ada@example.test",
            username: null,
            email_verified: true,
            display_name: "Ada",
            is_operator: false,
            space_quota: 1,
            has_password: true,
            has_authenticator: true,
            passkey_count: 0,
          }),
          {
            status: 200,
            headers: { "content-type": "application/json" },
          },
        ),
      );
    const view = render(() => <LoginView config={baseConfig} onAuthed={onAuthed} />);

    flush(() =>
      fireEvent.input(view.getByLabelText("Email"), { target: { value: "ada@example.test" } }),
    );
    const passwordInput = view.container.querySelector<HTMLInputElement>('input[name="password"]');
    if (!passwordInput) throw new Error("missing password input");
    flush(() => fireEvent.input(passwordInput, { target: { value: "correct horse battery" } }));
    const form = view.container.querySelector("form");
    if (!form) throw new Error("missing login form");
    flush(() => fireEvent.submit(form));

    await waitFor(() => expect(view.container.querySelector('input[name="totp"]')).toBeTruthy());
    const totpInput = view.container.querySelector<HTMLInputElement>('input[name="totp"]');
    if (!totpInput) throw new Error("missing totp input");
    flush(() => fireEvent.input(totpInput, { target: { value: "123456" } }));
    flush(() => fireEvent.submit(form));

    await waitFor(() => expect(onAuthed).toHaveBeenCalledOnce());
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/login/authenticator",
      expect.objectContaining({ method: "POST" }),
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/login/totp",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ challenge: "legacy-challenge", code: "123456" }),
      }),
    );
  });
});
