import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { api } from "@/shared/http";

import { setLocale } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import JoinView, { type JoinViewProps } from "./JoinView";

/** The props a join route needs before it renders its verification form. */
function joinProps(): JoinViewProps {
  const [email, setEmail] = createSignal("member@example.test");
  return {
    inviteToken: "invitation-token",
    account: null,
    config: { email_delivery: true },
    busy: false,
    email: email(),
    displayName: "Member",
    password: "correct horse battery staple",
    inviteCode: "",
    inviteCodeSent: true,
    inviteQuota: 3,
    inviteQuotaTarget: null,
    inviteQuotaEnough: true,
    inviteQuotaFailed: false,
    sendingCode: null,
    setDisplayName: () => {},
    setPassword: () => {},
    setInviteCode: () => {},
    setCodeInput: () => {},
    updateInviteEmail: setEmail,
    sendInviteCode: async () => true,
    acceptInvitation: () => {},
    redeemInvitation: () => {},
    switchInviteMode: () => {},
  };
}

function renderJoin(written: { value: string }) {
  const props = joinProps();
  const [code, setCode] = createSignal("");
  const view = render(() => (
    <JoinView
      {...props}
      inviteCode={code()}
      setInviteCode={(value) => {
        written.value = value;
        setCode(value);
      }}
    />
  ));
  return view;
}

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  history.replaceState(null, "", "/");
});

describe("JoinView verification code", () => {
  it("keeps the invitation code to six digits", () => {
    const written = { value: "" };
    const view = renderJoin(written);
    const input = view.container.querySelector("#host-invite-code") as HTMLInputElement;
    expect(input).not.toBeNull();
    expect(input.maxLength).toBe(6);
    expect(input.getAttribute("pattern")).toBe("[0-9]{6}");

    flush(() => fireEvent.input(input, { target: { value: "1a2b3c4d5e6f7" } }));

    // The field itself strips and caps the edit, so a composition that stores
    // what it is given still shows six digits.
    expect(written.value).toBe("123456");
    expect(input.value).toBe("123456");
  });

  it("starts the resend cooldown only when sending succeeds", async () => {
    const sendInviteCode = vi.fn<() => Promise<boolean>>();
    sendInviteCode.mockResolvedValueOnce(false).mockResolvedValueOnce(true);
    const props = joinProps();
    const view = render(() => <JoinView {...props} sendInviteCode={sendInviteCode} />);

    const button = view.getByRole<HTMLButtonElement>("button", { name: "Resend code" });
    flush(() => fireEvent.click(button));
    await waitFor(() => expect(sendInviteCode).toHaveBeenCalledTimes(1));
    await Promise.resolve();
    flush();
    expect(button.disabled).toBe(false);
    expect(button.textContent).toBe("Resend code");

    flush(() => fireEvent.click(button));
    await waitFor(() => expect(sendInviteCode).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(button.disabled).toBe(true));
    expect(button.textContent).toMatch(/^Resend code \(\d+s\)$/);
  });
});

describe("JoinView external sign-in", () => {
  const withProviders: JoinViewProps["config"] = {
    email_delivery: true,
    external_providers: [{ id: "google", kind: "google", display_name: "Google" }],
  };

  const providerUrl = "https://accounts.google.test/o/oauth2/auth?state=abc";

  it("leads with external sign-in and separates the email form in invited-user language", () => {
    const props = joinProps();
    const view = render(() => <JoinView {...props} config={withProviders} />);
    const provider = view.getByRole("button", { name: "Continue with Google" });
    const divider = view.getByText("or continue with email");
    const email = view.getByLabelText("Email");

    expect(view.getByRole("heading", { name: "Accept your invitation" })).toBeTruthy();
    expect(view.queryByText("Join this deployment")).toBeNull();
    expect(provider.compareDocumentPosition(divider) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(
      0,
    );
    expect(divider.compareDocumentPosition(email) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
  });

  it("uses the same invited-user title and email divider in Chinese", () => {
    setLocale("zh-CN");
    const props = joinProps();
    const view = render(() => <JoinView {...props} config={withProviders} />);

    expect(view.getByRole("heading", { name: "接受你的邀请" })).toBeTruthy();
    expect(view.getByText("或使用邮箱注册")).toBeTruthy();
    expect(view.queryByText("加入这个部署")).toBeNull();
  });

  it("carries the Account invitation into the provider start", async () => {
    const start = vi.spyOn(api, "startExternalSignIn").mockResolvedValue({ url: providerUrl });
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const props = joinProps();
    // The Host App mounts JoinView only in its create-account mode; the login
    // mode is a LoginView of its own. This is the real mount shape.
    const view = render(() => <JoinView {...props} config={withProviders} />);

    expect(view.getByLabelText("Password")).toBeTruthy();
    flush(() =>
      fireEvent.click(
        view.getByRole<HTMLButtonElement>("button", { name: "Continue with Google" }),
      ),
    );

    await vi.waitFor(() =>
      expect(start).toHaveBeenCalledWith({
        providerId: "google",
        invite: "invitation-token",
      }),
    );
    await vi.waitFor(() => expect(assign).toHaveBeenCalledWith(providerUrl));
  });

  it("keeps the invitation on a refused return so the sign-in can be retried", async () => {
    history.replaceState(null, "", "/invite?oauth_error=cancelled#invitation-token");
    const start = vi.spyOn(api, "startExternalSignIn").mockResolvedValue({ url: providerUrl });
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const props = joinProps();
    const view = render(() => <JoinView {...props} config={withProviders} />);

    // The failure is explained in place, and the token still reaches the retry.
    expect(view.getByRole("alert").textContent).toContain(
      "Sign-in was cancelled before it finished",
    );
    flush(() =>
      fireEvent.click(
        view.getByRole<HTMLButtonElement>("button", { name: "Continue with Google" }),
      ),
    );
    await vi.waitFor(() =>
      expect(start).toHaveBeenCalledWith({
        providerId: "google",
        invite: "invitation-token",
      }),
    );
    await vi.waitFor(() => expect(assign).toHaveBeenCalledWith(providerUrl));
  });

  it("explains a failure when the callback returns without the invitation token", () => {
    history.replaceState(null, "", "/invite?oauth_error=allows_no_sign_up");
    const props = joinProps();
    const view = render(() => <JoinView {...props} inviteToken="" config={withProviders} />);

    expect(view.getByRole("alert").textContent).toContain("does not offer self sign-up");
    expect(window.location.search).toBe("");
  });

  it("offers only external sign-in when password sign-in is off", async () => {
    const start = vi.spyOn(api, "startExternalSignIn").mockResolvedValue({ url: providerUrl });
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const props = joinProps();
    const config = { ...withProviders, password_login: false };
    const view = render(() => <JoinView {...props} config={config} />);

    expect(view.queryByLabelText("Password")).toBeNull();
    expect(view.queryByRole("button", { name: "Create account" })).toBeNull();
    expect(view.queryByRole("button", { name: "Send code" })).toBeNull();
    expect(
      view.getByText(
        "This Deployment signs people in with an identity provider. Choose yours to accept this invitation.",
      ),
    ).toBeTruthy();
    flush(() =>
      fireEvent.click(
        view.getByRole<HTMLButtonElement>("button", { name: "Continue with Google" }),
      ),
    );
    await vi.waitFor(() =>
      expect(start).toHaveBeenCalledWith({
        providerId: "google",
        invite: "invitation-token",
      }),
    );
    await vi.waitFor(() => expect(assign).toHaveBeenCalledWith(providerUrl));
    cleanup();

    // An Account that is already signed in still accepts the invitation; the
    // Deployment's password policy does not take that action away.
    const signedIn = render(() => (
      <JoinView
        {...joinProps()}
        account={{ email: "member@example.test", space_quota: 1 }}
        inviteQuotaEnough={false}
        inviteQuota={null}
        config={config}
      />
    ));
    expect(signedIn.getByRole("button", { name: "Accept invitation" })).toBeTruthy();
  });

  it("shows the quota preview for a signed-out visitor and blocks dead-end invalid links", () => {
    const valid = render(() => (
      <JoinView {...joinProps()} inviteQuota={3} inviteLookupStatus="ready" />
    ));
    expect(valid.getByText("Includes a quota to create up to 3 Spaces.")).toBeTruthy();
    expect(valid.getByLabelText("Email")).toBeTruthy();
    cleanup();

    const invalid = render(() => (
      <JoinView {...joinProps()} inviteQuota={null} inviteLookupStatus="invalid" />
    ));
    expect(invalid.getByRole("alert").textContent).toContain("no longer valid");
    expect(invalid.queryByLabelText("Email")).toBeNull();
    expect(invalid.getByRole("link", { name: "Back to Your Spaces" })).toBeTruthy();
    cleanup();

    const retry = vi.fn();
    const errored = render(() => (
      <JoinView
        {...joinProps()}
        inviteQuota={null}
        inviteLookupStatus="error"
        inviteQuotaFailed
        retryInviteLookup={retry}
      />
    ));
    expect(errored.getByRole("alert").textContent).toContain("could not be checked");
    flush(() => fireEvent.click(errored.getByRole("button", { name: "Try again" })));
    expect(retry).toHaveBeenCalledTimes(1);
  });

  it("links back to /console on subdomain deployments and / on single-origin deployments", () => {
    const missingSubdomain = render(() => (
      <JoinView
        {...joinProps()}
        inviteToken=""
        config={{ email_delivery: true, address_mode: "subdomain" }}
      />
    ));
    expect(
      missingSubdomain.getByRole("link", { name: "Back to Your Spaces" }).getAttribute("href"),
    ).toBe("/console");
    cleanup();

    const invalidSubdomain = render(() => (
      <JoinView
        {...joinProps()}
        inviteQuota={null}
        inviteLookupStatus="invalid"
        config={{ email_delivery: true, address_mode: "subdomain" }}
      />
    ));
    expect(
      invalidSubdomain.getByRole("link", { name: "Back to Your Spaces" }).getAttribute("href"),
    ).toBe("/console");
    cleanup();

    const missingSingleOrigin = render(() => (
      <JoinView
        {...joinProps()}
        inviteToken=""
        config={{ email_delivery: true, address_mode: "single_origin" }}
      />
    ));
    expect(
      missingSingleOrigin.getByRole("link", { name: "Back to Your Spaces" }).getAttribute("href"),
    ).toBe("/");
  });
  it("shows the in-app browser notice above the invite form in WeChat and hides it in standard browsers", () => {
    const originalUserAgent = Object.getOwnPropertyDescriptor(navigator, "userAgent");
    const setUA = (value: string) =>
      Object.defineProperty(navigator, "userAgent", { configurable: true, value });
    try {
      setUA(
        "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148 MicroMessenger/8.0.49",
      );
      const wechat = render(() => <JoinView {...joinProps()} />);
      const notice = wechat.getByText(/You are in an in-app browser/);
      const email = wechat.getByLabelText("Email");
      expect(notice.compareDocumentPosition(email) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
      cleanup();

      setUA(
        "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1",
      );
      const safari = render(() => <JoinView {...joinProps()} />);
      expect(safari.queryByText(/You are in an in-app browser/)).toBeNull();
    } finally {
      if (originalUserAgent) Object.defineProperty(navigator, "userAgent", originalUserAgent);
    }
  });

  it("renders username fields without email verification when require_email is false", () => {
    const view = render(() => (
      <JoinView
        {...joinProps()}
        inviteQuota={2}
        inviteLookupStatus="ready"
        config={{
          require_email: false,
          email_delivery: false,
          password_login: true,
          external_providers: [{ id: "github", kind: "github", display_name: "GitHub" }],
        }}
      />
    ));
    expect(view.getByLabelText("Username")).toBeTruthy();
    expect(view.queryByLabelText("Email")).toBeNull();
    expect(view.queryByRole("button", { name: "Send code" })).toBeNull();
    expect(view.getByText("or continue with username")).toBeTruthy();
    expect(view.getByRole<HTMLButtonElement>("button", { name: "Create account" }).disabled).toBe(
      false,
    );
    cleanup();

    const signedIn = render(() => (
      <JoinView
        {...joinProps()}
        account={{ email: null, username: "ada", space_quota: 0 }}
        inviteQuota={2}
        inviteQuotaTarget={2}
        inviteQuotaEnough={false}
        inviteLookupStatus="ready"
        config={{ require_email: false }}
      />
    ));
    expect(signedIn.getByText("Signed in as ada")).toBeTruthy();
  });
});
