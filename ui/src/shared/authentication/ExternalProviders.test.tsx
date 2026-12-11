import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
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

beforeEach(() => {
  setLocale("en-US");
  assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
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
  });

  it("navigates to the start route with only the query values it was given", () => {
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

    expect(assign).toHaveBeenCalledWith(
      `${window.location.origin}/api/host/oauth/github/start?return_to=%2Fyour-spaces%3Ftab%3D1&invite=invite-1&space_invite=space%20invite%2F1`,
    );
  });

  it("leaves the start route bare when no return or invitation applies", () => {
    const view = render(() => <ExternalProviders providers={providers} />);

    flush(() =>
      fireEvent.click(
        view.getByRole<HTMLButtonElement>("button", { name: "Continue with Google" }),
      ),
    );

    expect(assign).toHaveBeenCalledWith(`${window.location.origin}/api/host/oauth/google/start`);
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
