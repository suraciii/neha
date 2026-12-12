import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { describe, expect, it, vi } from "vitest";
import type { Account } from "@/shared/api";
import { api } from "@/shared/api";
import { space } from "@/test/fakeSpace";
import { element, useView } from "@/test/view";
import App from "./App";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

describe("an unreachable Space", () => {
  useView();

  it("keeps the shell and offers a retry instead of the sign-in form", async () => {
    localStorage.clear();
    vi.spyOn(api, "spaceBootstrap").mockResolvedValue({
      ux_mode: "single",
      address_mode: "single_origin",
      deployment_mode: "standalone",
      root_origin: location.origin,
    });
    vi.spyOn(api, "deploymentConfig").mockResolvedValue({
      initialized: true,
      ux_mode: "single",
      address_mode: "single_origin",
      require_email: false,
      email_delivery: false,
      email_otp_enabled: false,
      registration_mode: "invite_only",
      default_space_quota: 0,
      passkey_enabled: false,
      default_space_id: "s1",
      root_origin: location.origin,
      domain: "neha.test",
      password_login: true,
      external_providers: [],
      account: null,
    });
    vi.spyOn(api, "me")
      .mockRejectedValueOnce(new TypeError("Failed to fetch"))
      .mockResolvedValue(space.account as Account);
    const view = render(() => <App />);

    await waitFor(() => expect(view.container.querySelector(".offline")).toBeTruthy());
    expect(view.container.querySelector(".auth")).toBeNull();

    fireEvent.click(element(view, ".offline button"));
    await waitFor(() => expect(view.container.querySelector(".app")).toBeTruthy());
    expect(view.container.querySelector(".offline")).toBeNull();
  });

  it("names the computer a Local Space runs on", async () => {
    history.replaceState({}, "", "/");
    localStorage.clear();
    vi.spyOn(api, "spaceBootstrap").mockResolvedValue({
      ux_mode: "single",
      address_mode: "single_origin",
      deployment_mode: "local",
      root_origin: location.origin,
    });
    vi.spyOn(api, "deploymentConfig").mockResolvedValue({
      initialized: true,
      ux_mode: "single",
      address_mode: "single_origin",
      require_email: false,
      email_delivery: false,
      email_otp_enabled: false,
      registration_mode: "invite_only",
      default_space_quota: 0,
      passkey_enabled: false,
      default_space_id: "s1",
      root_origin: location.origin,
      domain: "neha.test",
      password_login: true,
      external_providers: [],
      deployment_mode: "local",
      account: null,
    });
    vi.spyOn(api, "me").mockRejectedValue(new TypeError("Failed to fetch"));
    const view = render(() => <App />);

    await waitFor(() => expect(view.container.querySelector(".offline")).toBeTruthy());
    expect(view.container.textContent).toContain("may be offline or asleep");
    expect(view.container.textContent).toContain("Wake it");
    localStorage.clear();
  });

  it("remembers a Local Space across a cold start that only has localStorage", async () => {
    // A phone's installed client starts a new tab with an empty session store;
    // only the persistent, non-sensitive mode survives.
    history.replaceState({}, "", "/");
    localStorage.clear();
    sessionStorage.clear();
    localStorage.setItem("neha.deploymentMode", "local");
    vi.spyOn(api, "spaceBootstrap").mockRejectedValue(new TypeError("Failed to fetch"));
    vi.spyOn(api, "deploymentConfig").mockRejectedValue(new TypeError("Failed to fetch"));
    vi.spyOn(api, "me").mockRejectedValue(new TypeError("Failed to fetch"));
    const view = render(() => <App />);

    await waitFor(() => expect(view.container.querySelector(".offline")).toBeTruthy());
    expect(sessionStorage.getItem("neha.deploymentMode")).toBeNull();
    expect(view.container.textContent).toContain("may be offline or asleep");
    expect(view.container.textContent).toContain("Wake it");
    localStorage.clear();
  });
});
