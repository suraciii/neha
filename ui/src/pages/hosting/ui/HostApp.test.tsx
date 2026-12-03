import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import HostApp from "./HostApp";

interface TestAccount {
  id: string;
  email: string;
  display_name: string;
  is_operator: boolean;
  space_quota: number;
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  window.history.replaceState(null, "", "/");
  setLocale("en-US");
});

function answer(body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { "content-type": "application/json" },
  });
}

function mockHostApi(options: {
  account?: TestAccount | null;
  loginAccount?: TestAccount;
  quota: number;
  consumed?: boolean;
}) {
  const account = options.account ?? null;
  return vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
    const path = String(input);
    if (path === "/api/host/config") {
      return answer({
        initialized: true,
        domain: "example.test",
        origin: "http://localhost:3000",
        account,
      });
    }
    if (path === "/api/host/login") return answer(options.loginAccount);
    if (path === "/api/host/invitations/lookup") {
      return answer({ quota: options.quota });
    }
    if (path === "/api/host/invitations/accept") {
      const accepted = options.loginAccount ?? account;
      return answer({
        account: accepted
          ? { ...accepted, space_quota: Math.max(accepted.space_quota, options.quota) }
          : null,
        consumed: options.consumed ?? true,
      });
    }
    if (path === "/api/host/spaces") return answer({ spaces: [] });
    if (path === "/api/host/invitations") return answer({ invitations: [] });
    throw new Error(`Unexpected request: ${path}`);
  });
}

function buttonByText(container: HTMLElement, text: string): HTMLButtonElement | undefined {
  return [...container.querySelectorAll("button")].find(
    (button) => button.textContent?.trim() === text,
  );
}

function required<T>(value: T | null | undefined, message: string): T {
  if (value === null || value === undefined) throw new Error(message);
  return value;
}

describe("HostApp invitations", () => {
  const account: TestAccount = {
    id: "account-1",
    email: "owner@example.test",
    display_name: "Owner",
    is_operator: true,
    space_quota: 2,
  };

  it("signs in from an invite, previews the quota, and accepts the response wrapper", async () => {
    window.history.replaceState(null, "", "/invite#token%2F123");
    const fetchSpy = mockHostApi({ account: null, loginAccount: account, quota: 5 });
    const view = render(() => <HostApp />);

    await waitFor(() =>
      expect(buttonByText(view.container, "Already have an account? Sign in")).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(
        required(
          buttonByText(view.container, "Already have an account? Sign in"),
          "the invitation login switch is missing",
        ),
      ),
    );
    const form = view.container.querySelector("form");
    if (!form) throw new Error("the invitation login form is missing");
    flush(() =>
      fireEvent.input(
        required(
          form.querySelector('input[autocomplete="email"]'),
          "the invitation email field is missing",
        ),
        { target: { value: account.email } },
      ),
    );
    flush(() =>
      fireEvent.input(
        required(
          form.querySelector('input[autocomplete="current-password"]'),
          "the invitation password field is missing",
        ),
        { target: { value: "correct horse battery" } },
      ),
    );
    flush(() => fireEvent.submit(form));

    await waitFor(() => expect(view.container.textContent).toContain("Space quota: 2 to 5"));
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/login",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ email: account.email, password: "correct horse battery" }),
      }),
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/invitations/lookup",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ token: "token/123" }),
      }),
    );
    for (const [url] of fetchSpy.mock.calls) {
      expect(String(url)).not.toContain("token");
    }

    await waitFor(() => expect(buttonByText(view.container, "Accept invitation")).toBeTruthy());
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.container, "Accept invitation"), "the Accept action is missing"),
      ),
    );
    await waitFor(() => expect(view.container.textContent).toContain("Invitation accepted."));
    expect(window.location.pathname).toBe("/");
  });

  it("keeps a sufficient invitation valid without an Accept action", async () => {
    window.history.replaceState(null, "", "/invite#token-123");
    mockHostApi({ account: { ...account, space_quota: 7 }, quota: 5 });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(view.container.textContent).toContain("Space quota: 7 to 7"));
    expect(view.container.textContent).toContain(
      "Your quota is already high enough. This invitation is still valid.",
    );
    expect(buttonByText(view.container, "Accept invitation")).toBeUndefined();
  });

  it("reports when the acceptance response did not consume the invitation", async () => {
    window.history.replaceState(null, "", "/invite#token-123");
    mockHostApi({ account, quota: 5, consumed: false });
    const view = render(() => <HostApp />);

    await waitFor(() => expect(buttonByText(view.container, "Accept invitation")).toBeTruthy());
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.container, "Accept invitation"), "the Accept action is missing"),
      ),
    );
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Your quota is already high enough. The invitation was not consumed.",
      ),
    );
  });
});
