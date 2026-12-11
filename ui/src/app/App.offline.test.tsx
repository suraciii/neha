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
      origin: location.origin,
      email_verification: false,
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
    sessionStorage.clear();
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
      origin: location.origin,
      email_verification: false,
      deployment_mode: "local",
      account: null,
    });
    vi.spyOn(api, "me").mockRejectedValue(new TypeError("Failed to fetch"));
    const view = render(() => <App />);

    await waitFor(() => expect(view.container.querySelector(".offline")).toBeTruthy());
    expect(view.container.textContent).toContain("may be offline or asleep");
    expect(view.container.textContent).toContain("Wake it");
    sessionStorage.clear();
  });
});
