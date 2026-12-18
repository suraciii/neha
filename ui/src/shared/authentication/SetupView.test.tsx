import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DeploymentConfig, HostAccount } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { fragmentToken } from "./model";
import SetupView from "./SetupView";

const account: HostAccount = {
  id: "a1",
  email: null,
  username: "ada",
  email_verified: false,
  display_name: "Ada",
  is_operator: true,
  space_quota: 1,
  status: "active",
  created_at: 0,
};

const config: DeploymentConfig = {
  initialized: false,
  ux_mode: "single",
  address_mode: "single_origin",
  require_email: false,
  email_delivery: false,
  email_otp_enabled: false,
  registration_mode: "invite_only",
  default_space_quota: 0,
  passkey_enabled: false,
  default_space_id: null,
  root_origin: "http://neha.test",
  domain: "neha.test",
  password_login: true,
  external_providers: [],
  account: null,
};

function answer(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

beforeEach(() => {
  setLocale("en-US");
  history.replaceState({}, "", "/setup#setup-secret");
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  history.replaceState({}, "", "/");
});

describe("one-step setup", () => {
  it("creates a Local Account with username and password from the fragment", async () => {
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(answer(account));
    const onAuthed = vi.fn();
    const token = fragmentToken();
    expect(token).toBe("setup-secret");
    const view = render(() => <SetupView config={config} token={token} onAuthed={onAuthed} />);

    expect(view.queryByLabelText("Email")).toBeNull();
    flush(() => fireEvent.input(view.getByLabelText("Username"), { target: { value: "ada" } }));
    flush(() =>
      fireEvent.input(view.container.querySelector('input[name="password"]')!, {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(view.container.querySelector("form")!));

    await waitFor(() => expect(onAuthed).toHaveBeenCalledWith(account));
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/setup",
      expect.objectContaining({
        method: "POST",
        credentials: "include",
        body: JSON.stringify({
          token: "setup-secret",
          username: "ada",
          password: "correct horse battery",
        }),
      }),
    );
    expect(location.hash).toBe("");
  });

  it("uses email, display name, and password for Hosted setup", async () => {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(
        answer({ ...account, email: "ada@example.test", username: null, email_verified: true }),
      );
    const onAuthed = vi.fn();
    const view = render(() => (
      <SetupView
        config={{ ...config, require_email: true, email_delivery: true }}
        token="setup-secret"
        onAuthed={onAuthed}
      />
    ));

    expect(view.queryByLabelText("Username")).toBeNull();
    flush(() =>
      fireEvent.input(view.getByLabelText("Email"), { target: { value: "ada@example.test" } }),
    );
    flush(() => fireEvent.input(view.getByLabelText("Display name"), { target: { value: "Ada" } }));
    flush(() =>
      fireEvent.input(view.container.querySelector('input[name="password"]')!, {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(view.container.querySelector("form")!));

    await waitFor(() => expect(onAuthed).toHaveBeenCalledOnce());
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/setup",
      expect.objectContaining({
        body: JSON.stringify({
          token: "setup-secret",
          email: "ada@example.test",
          display_name: "Ada",
          password: "correct horse battery",
        }),
      }),
    );
  });

  it("uses Deployment copy for a multi-Space Hosted setup", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
      answer({ totp_required: true, challenge: "challenge-1" }),
    );
    const view = render(() => (
      <SetupView
        config={{ ...config, ux_mode: "multi", require_email: true, email_delivery: true }}
        token="setup-secret"
        onAuthed={vi.fn()}
      />
    ));

    expect(view.getByRole("heading", { name: "Set up this Deployment" })).toBeTruthy();
    expect(
      view.getByText("Create the first Account and finish setting up this Deployment."),
    ).toBeTruthy();
    expect(view.getByRole("button", { name: "Create Account and finish setup" })).toBeTruthy();

    flush(() =>
      fireEvent.input(view.getByLabelText("Email"), { target: { value: "ada@example.test" } }),
    );
    flush(() => fireEvent.input(view.getByLabelText("Display name"), { target: { value: "Ada" } }));
    const passwordInput = view.container.querySelector<HTMLInputElement>('input[name="password"]');
    if (!passwordInput) throw new Error("missing password input");
    flush(() => fireEvent.input(passwordInput, { target: { value: "correct horse battery" } }));
    const form = view.container.querySelector("form");
    if (!form) throw new Error("missing setup form");
    flush(() => fireEvent.submit(form));

    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe(
        "This Deployment is already set up. Sign in instead.",
      ),
    );
  });

  it("accepts a visible token on a bare multi-Space setup URL", async () => {
    history.replaceState({}, "", "/setup");
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(
        answer({ ...account, email: "ada@example.test", username: null, email_verified: true }),
      );
    const onAuthed = vi.fn();
    const view = render(() => (
      <SetupView
        config={{ ...config, ux_mode: "multi", require_email: true }}
        token=""
        onAuthed={onAuthed}
      />
    ));

    const tokenInput = view.getByLabelText("Setup token") as HTMLInputElement;
    expect(tokenInput.name).toBe("setup_token");
    // The token field and its missing-token prompt submit with the form, so
    // Enter and the submit button read the same token.
    expect(tokenInput.closest("form")).not.toBeNull();
    expect(view.getByRole("alert").closest("form")).not.toBeNull();
    flush(() =>
      fireEvent.input(view.getByLabelText("Setup token"), { target: { value: "setup-secret" } }),
    );
    flush(() =>
      fireEvent.input(view.getByLabelText("Email"), { target: { value: "ada@example.test" } }),
    );
    flush(() => fireEvent.input(view.getByLabelText("Display name"), { target: { value: "Ada" } }));
    flush(() =>
      fireEvent.input(view.container.querySelector('input[name="password"]')!, {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(view.container.querySelector("form")!));

    await waitFor(() => expect(onAuthed).toHaveBeenCalledOnce());
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/setup",
      expect.objectContaining({
        body: JSON.stringify({
          token: "setup-secret",
          email: "ada@example.test",
          display_name: "Ada",
          password: "correct horse battery",
        }),
      }),
    );
  });

  it("shows a safe error without echoing the fragment token", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
      answer({ code: "invalid_argument", message: "bad token setup-secret" }, 400),
    );
    const view = render(() => (
      <SetupView config={config} token="setup-secret" onAuthed={vi.fn()} />
    ));
    flush(() => fireEvent.input(view.getByLabelText("Username"), { target: { value: "ada" } }));
    flush(() =>
      fireEvent.input(view.container.querySelector('input[name="password"]')!, {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(view.container.querySelector("form")!));

    await waitFor(() => expect(view.getByRole("alert")).toBeTruthy());
    expect(view.getByRole("alert").textContent).not.toContain("setup-secret");
    expect(view.container.textContent).not.toContain("bad token");
  });

  it("shows a token input on a bare single-Space setup URL without a fragment", async () => {
    history.replaceState({}, "", "/setup");
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(
        answer({ ...account, email: "ada@example.test", username: null, email_verified: false }),
      );
    const onAuthed = vi.fn();
    const view = render(() => (
      <SetupView
        config={{ ...config, ux_mode: "single", require_email: true }}
        token=""
        onAuthed={onAuthed}
      />
    ));

    expect(view.getByLabelText("Setup token")).toBeTruthy();
    expect(
      view.container.querySelector('input[name="setup_token"]')?.closest("form"),
    ).not.toBeNull();
    flush(() =>
      fireEvent.input(view.getByLabelText("Setup token"), { target: { value: "pasted-token" } }),
    );
    flush(() =>
      fireEvent.input(view.getByLabelText("Email"), { target: { value: "ada@example.test" } }),
    );
    flush(() => fireEvent.input(view.getByLabelText("Display name"), { target: { value: "Ada" } }));
    flush(() =>
      fireEvent.input(view.container.querySelector('input[name="password"]')!, {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(view.container.querySelector("form")!));

    await waitFor(() => expect(onAuthed).toHaveBeenCalledOnce());
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/setup",
      expect.objectContaining({
        body: JSON.stringify({
          token: "pasted-token",
          email: "ada@example.test",
          display_name: "Ada",
          password: "correct horse battery",
        }),
      }),
    );
  });

  it("tracks a reactive token prop until the user edits the token field", () => {
    const [token, setToken] = createSignal("");
    const view = render(() => (
      <SetupView
        config={{ ...config, ux_mode: "multi", require_email: true }}
        token={token()}
        onAuthed={vi.fn()}
      />
    ));
    const input = view.getByLabelText("Setup token") as HTMLInputElement;
    expect(input.value).toBe("");

    flush(() => setToken("from-bootstrap"));
    expect(input.value).toBe("from-bootstrap");

    flush(() => fireEvent.input(input, { target: { value: "typed-by-user" } }));
    expect(input.value).toBe("typed-by-user");

    flush(() => setToken("late-prop-update"));
    expect(input.value).toBe("typed-by-user");
  });
});
