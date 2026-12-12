import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DeploymentConfig } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import ResetView from "./ResetView";

const config: DeploymentConfig = {
  initialized: true,
  ux_mode: "single",
  address_mode: "single_origin",
  require_email: true,
  email_delivery: true,
  email_otp_enabled: true,
  registration_mode: "invite_only",
  default_space_quota: 0,
  passkey_enabled: false,
  default_space_id: "s1",
  root_origin: "http://neha.test",
  domain: "neha.test",
  password_login: true,
  external_providers: [],
  account: null,
};

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("password reset", () => {
  it("shows a request failure beside the request form", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
      new Response(JSON.stringify({ code: "internal", message: "private detail" }), {
        status: 500,
        headers: { "content-type": "application/json" },
      }),
    );
    const view = render(() => <ResetView config={config} />);
    flush(() =>
      fireEvent.input(view.getByLabelText("Email"), { target: { value: "ada@example.test" } }),
    );
    flush(() => fireEvent.submit(view.container.querySelector("form")!));

    await waitFor(() => expect(view.getByRole("alert")).toBeTruthy());
    expect(view.getByRole("alert").textContent).not.toContain("private detail");
    expect(view.container.querySelector('input[name="code"]')).toBeNull();
  });

  it("explains that Local reset is unavailable instead of showing a dead form", () => {
    const view = render(() => (
      <ResetView config={{ ...config, require_email: false, email_delivery: false }} />
    ));

    expect(
      view.getByText("Password reset is unavailable here. Ask the Operator to reset it for you."),
    ).toBeTruthy();
    expect(view.container.querySelector("form")).toBeNull();
  });

  it("names external sign-in instead of offering a password the Deployment does not accept", () => {
    const view = render(() => <ResetView config={{ ...config, password_login: false }} />);

    expect(
      view.getByText(
        "This Deployment signs people in with an identity provider, so password reset is unavailable.",
      ),
    ).toBeTruthy();
    expect(view.getByRole("link", { name: "Back to sign in" }).getAttribute("href")).toBe("/login");
    expect(view.container.querySelector("form")).toBeNull();
  });
});
