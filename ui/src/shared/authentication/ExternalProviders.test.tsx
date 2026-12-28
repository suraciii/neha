import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, type MockInstance, vi } from "vitest";
import { ApiError, api } from "@/shared/http";

import { setLocale } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import ExternalProviders from "./ExternalProviders";

const providers = [
  { id: "google", kind: "google", display_name: "Google" },
  { id: "github", kind: "github", display_name: "GitHub" },
  { id: "microsoft", kind: "microsoft", display_name: "Microsoft" },
  { id: "acme", kind: "oidc", display_name: "Acme SSO" },
];

let assign: ReturnType<typeof vi.fn>;
let start: MockInstance<typeof api.startExternalSignIn>;

beforeEach(() => {
  setLocale("en-US");
  assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
  start = vi
    .spyOn(api, "startExternalSignIn")
    .mockResolvedValue({ url: "https://accounts.google.test/o/oauth2/auth?state=abc" });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  history.replaceState(null, "", "/");
});

describe("ExternalProviders", () => {
  it("lists the providers in the Deployment's order with one mark each", () => {
    const view = render(() => <ExternalProviders providers={providers} />);

    const names = view
      .getAllByRole<HTMLButtonElement>("button")
      .map((button) => button.textContent?.trim());
    expect(names).toEqual([
      "Continue with Google",
      "Continue with GitHub",
      "Continue with Microsoft",
      "Sign in with Acme SSO",
    ]);
    expect(view.container.querySelectorAll("svg[aria-hidden='true']").length).toBe(4);
    // The three brand providers draw the shared brand mark; a custom OIDC
    // provider keeps the neutral shield.
    expect(view.container.querySelectorAll("svg.provider-mark__svg").length).toBe(3);
    expect(view.container.querySelector('use[href="/sprite.svg#i-shield"]')).toBeTruthy();
  });

  it("hands the browser to the GET start route when no invitation applies", async () => {
    const view = render(() => (
      <ExternalProviders providers={providers} returnTo="/your-spaces?tab=1" />
    ));

    flush(() =>
      fireEvent.click(
        view.getByRole<HTMLButtonElement>("button", { name: "Continue with GitHub" }),
      ),
    );

    await vi.waitFor(() =>
      expect(assign).toHaveBeenCalledWith(
        `${window.location.origin}/api/host/oauth/github/start?return_to=%2Fyour-spaces%3Ftab%3D1`,
      ),
    );
    expect(start).not.toHaveBeenCalled();
  });

  it("asks the start route for the provider address when an invitation applies", async () => {
    const view = render(() => (
      <ExternalProviders
        providers={providers}
        returnTo="/your-spaces?tab=1"
        invite="invite-1"
        spaceInvite="space invite/1"
      />
    ));

    flush(() =>
      fireEvent.click(
        view.getByRole<HTMLButtonElement>("button", { name: "Continue with GitHub" }),
      ),
    );

    await vi.waitFor(() =>
      expect(start).toHaveBeenCalledWith({
        providerId: "github",
        returnTo: "/your-spaces?tab=1",
        invite: "invite-1",
        spaceInvite: "space invite/1",
      }),
    );
    // The provider address comes back in an answer, never in the address bar
    // that carried the token.
    await vi.waitFor(() =>
      expect(assign).toHaveBeenCalledWith("https://accounts.google.test/o/oauth2/auth?state=abc"),
    );
  });

  it("explains a start the Control Plane refused and keeps the button usable", async () => {
    start.mockRejectedValueOnce(new ApiError(403, "taken", "that identity is taken"));
    const view = render(() => <ExternalProviders providers={providers} invite="invite-1" />);

    flush(() =>
      fireEvent.click(
        view.getByRole<HTMLButtonElement>("button", { name: "Continue with Google" }),
      ),
    );

    await vi.waitFor(() =>
      expect(view.getByRole("alert").textContent).toContain(
        "This external account is already linked to another Account",
      ),
    );
    expect(assign).not.toHaveBeenCalled();
    expect(
      view.getByRole<HTMLButtonElement>("button", { name: "Continue with Google" }).disabled,
    ).toBe(false);
  });

  it("leaves the start route bare when no return or invitation applies", async () => {
    const view = render(() => <ExternalProviders providers={providers} />);

    flush(() =>
      fireEvent.click(
        view.getByRole<HTMLButtonElement>("button", { name: "Continue with Google" }),
      ),
    );

    await vi.waitFor(() =>
      expect(assign).toHaveBeenCalledWith(`${window.location.origin}/api/host/oauth/google/start`),
    );
  });

  it("renders nothing when the Deployment configures no provider", () => {
    const view = render(() => <ExternalProviders providers={[]} />);

    expect(view.queryByRole("button")).toBeNull();
    expect(view.container.textContent).toBe("");
  });

  it("keeps every button inert while a sign-in is already running", () => {
    const view = render(() => <ExternalProviders providers={providers} disabled />);

    for (const button of view.getAllByRole<HTMLButtonElement>("button")) {
      expect(button.disabled).toBe(true);
    }
    flush(() =>
      fireEvent.click(
        view.getByRole<HTMLButtonElement>("button", { name: "Continue with Google" }),
      ),
    );
    expect(assign).not.toHaveBeenCalled();
  });

  it("names brand and custom providers in the active language", () => {
    setLocale("zh-CN");
    const view = render(() => <ExternalProviders providers={providers} />);

    expect(view.getByRole("button", { name: "使用 Google 继续" })).toBeTruthy();
    expect(view.getByRole("button", { name: "使用 Acme SSO 登录" })).toBeTruthy();
  });
});
