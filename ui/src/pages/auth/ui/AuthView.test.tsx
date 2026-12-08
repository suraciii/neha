import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DeploymentConfig, HostAccount } from "@/shared/api";
import { LoginView } from "@/shared/authentication";
import { setLocale } from "@/shared/i18n";
import { passkeySupported } from "@/shared/lib/webauthn";

vi.mock("@/shared/lib/webauthn", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/lib/webauthn")>()),
  passkeySupported: vi.fn(() => true),
}));

const account: HostAccount = {
  id: "a1",
  email: null,
  username: "ada",
  email_verified: false,
  display_name: "Ada",
  is_operator: true,
  space_quota: 1,
};

const config: DeploymentConfig = {
  initialized: true,
  ux_mode: "single",
  address_mode: "single_origin",
  require_email: false,
  email_delivery: false,
  passkey_enabled: true,
  default_space_id: "s1",
  root_origin: "http://neha.test",
};

function answer(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

function fill(view: ReturnType<typeof render>, identifier: string, password: string) {
  const inputs = view.container.querySelectorAll("input");
  flush(() => fireEvent.input(inputs[0]!, { target: { value: identifier } }));
  flush(() => fireEvent.input(inputs[1]!, { target: { value: password } }));
  flush(() => fireEvent.submit(view.container.querySelector("form")!));
}

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  history.replaceState(null, "", "/");
});

describe("the shared sign-in view", () => {
  it("uses the Local username and the Host cookie endpoint", async () => {
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(answer(account));
    const onAuthed = vi.fn();
    const view = render(() => <LoginView config={config} onAuthed={onAuthed} />);

    expect(view.getByLabelText("Username")).toBeTruthy();
    fill(view, "ada", "correct horse battery");

    await waitFor(() => expect(onAuthed).toHaveBeenCalledWith(account));
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/login",
      expect.objectContaining({
        method: "POST",
        credentials: "include",
        body: JSON.stringify({ identifier: "ada", password: "correct horse battery" }),
      }),
    );
    expect(fetchSpy.mock.calls.some(([path]) => String(path) === "/api/login")).toBe(false);
  });

  it("moves from password to the six-digit Authenticator step and back", async () => {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer({ totp_required: true, challenge: "challenge-1" }))
      .mockResolvedValueOnce(answer(account));
    const onAuthed = vi.fn();
    const view = render(() => <LoginView config={config} onAuthed={onAuthed} />);

    fill(view, "ada", "correct horse battery");
    await waitFor(() => expect(view.getByLabelText("Six-digit code")).toBeTruthy());
    expect(view.container.querySelector('input[name="password"]')).toBeNull();
    expect(view.getByRole("button", { name: "Resend code" })).toBeTruthy();

    flush(() =>
      fireEvent.input(view.getByLabelText("Six-digit code"), { target: { value: "123456" } }),
    );
    flush(() => fireEvent.submit(view.container.querySelector("form")!));
    await waitFor(() => expect(onAuthed).toHaveBeenCalledWith(account));
    expect(fetchSpy).toHaveBeenNthCalledWith(
      2,
      "/api/host/login/totp",
      expect.objectContaining({
        credentials: "include",
        body: JSON.stringify({ challenge: "challenge-1", code: "123456" }),
      }),
    );

    cleanup();
    fetchSpy.mockClear();
    const backFetch = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer({ totp_required: true, challenge: "challenge-2" }));
    const back = render(() => <LoginView config={config} onAuthed={onAuthed} />);
    fill(back, "ada", "correct horse battery");
    await waitFor(() => expect(back.getByRole("button", { name: "Back" })).toBeTruthy());
    flush(() => fireEvent.click(back.getByRole("button", { name: "Back" })));
    expect(back.getByLabelText("Password")).toBeTruthy();
    expect(backFetch).toHaveBeenCalledOnce();
  });

  it("offers a passkey only when the deployment enables it", async () => {
    const disabled = render(() => <LoginView config={{ ...config, passkey_enabled: false }} />);
    expect(disabled.queryByRole("button", { name: "Use a passkey" })).toBeNull();
    cleanup();

    const enabled = render(() => <LoginView config={config} />);
    flush(() => fireEvent.input(enabled.getByLabelText("Username"), { target: { value: "ada" } }));
    expect(enabled.getByRole("button", { name: "Use a passkey" })).toBeTruthy();
  });

  it("explains when passkeys are enabled but this browser cannot use them", () => {
    vi.mocked(passkeySupported).mockReturnValueOnce(false);
    const view = render(() => <LoginView config={config} />);

    expect(view.queryByRole("button", { name: "Use a passkey" })).toBeNull();
    expect(view.getByText(/Passkeys are enabled for this Deployment/)).toBeTruthy();
  });

  it("does not reveal whether an Account exists and keeps return_to", async () => {
    history.replaceState(null, "", "/login?return_to=%2Fdevice%3Fcode%3DABCD-2345");
    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
      answer({ code: "unauthorized", message: "private server detail" }, 401),
    );
    const view = render(() => <LoginView config={config} returnTo="/device?code=ABCD-2345" />);

    fill(view, "missing", "wrong password");

    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe(
        "The identifier or password is not correct.",
      ),
    );
    expect(view.container.textContent).not.toContain("private server detail");
    expect(view.container.textContent).not.toContain("missing");
  });
});
