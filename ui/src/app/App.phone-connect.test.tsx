// The desktop shell's two ways into "Connect phone…": the Local Space URL's
// `#connect-phone` fragment on a fresh load, and its menu event on a page that
// is already open. Both land in Settings → Personal → Account with the Connect
// phone dialog open; a signed-out page ignores the request.
import { render, screen, waitFor } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { type Account, ApiError, api, type DeploymentConfig } from "@/shared/api";
import { space } from "@/test/fakeSpace";
import { useView } from "@/test/view";
import App from "./App";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

const config: DeploymentConfig = {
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
  root_origin: "https://space.test",
  domain: "space.test",
  password_login: true,
  external_providers: [],
  deployment_mode: "local",
  connect_enabled: true,
  external_origin: "https://phone.space.test",
  space_name: "Work Studio",
  account: null,
};

const paired = {
  nonce: "nonce-1",
  connect_url: "https://phone.space.test/connect?pair=nonce-1",
  expires_in: 300,
};

// The settings the Account pane reads when it opens, so the test never reaches
// for the network.
function quietSettingsReads(): void {
  vi.spyOn(api, "sessions").mockResolvedValue([]);
  vi.spyOn(api, "passkeys").mockResolvedValue([]);
  vi.spyOn(api, "hostMe").mockRejectedValue(new Error("no host identity"));
}

function signedIn(): void {
  vi.spyOn(api, "me").mockResolvedValue(space.account as Account);
}

beforeEach(() => {
  history.replaceState({}, "", "/");
  vi.spyOn(api, "spaceBootstrap").mockResolvedValue({
    ux_mode: "single",
    address_mode: "single_origin",
    deployment_mode: "local",
    root_origin: config.root_origin,
  });
  vi.spyOn(api, "deploymentConfig").mockResolvedValue(config);
  vi.spyOn(api, "connectPair").mockResolvedValue(paired);
  quietSettingsReads();
});

afterEach(() => {
  delete (window as { nehaDesktop?: unknown }).nehaDesktop;
  history.replaceState({}, "", "/");
});

describe("the desktop Connect phone entry", () => {
  useView();

  it("opens Settings at Account and the dialog from #connect-phone", async () => {
    history.replaceState({}, "", "/#connect-phone");
    signedIn();
    const view = render(() => <App />);

    await waitFor(() => expect(view.baseElement.querySelector("form.composer")).toBeTruthy());
    // The fragment is consumed at boot, so a refresh opens the plain Space.
    expect(location.hash).toBe("");
    await waitFor(() => expect(screen.getByRole("dialog", { name: "Connect phone" })).toBeTruthy());
    await waitFor(() =>
      expect(screen.getByRole("img", { name: "Connection QR code" })).toBeTruthy(),
    );
    // The pane underneath is the Account section, where the entry lives.
    expect(view.baseElement.textContent).toContain("Signed-in devices");
  });

  it("opens the same dialog from the shell's menu event on an open Space", async () => {
    let request: (() => void) | undefined;
    (window as Window).nehaDesktop = {
      openSpaces: vi.fn(),
      getSpaceLabel: vi.fn().mockResolvedValue("Local Space"),
      hostedRoot: vi.fn().mockResolvedValue(null),
      openYourSpaces: vi.fn().mockResolvedValue({ ok: true }),
      onSpaceAttention: vi.fn(() => () => {}),
      onOpenPhoneConnect: vi.fn((callback: () => void) => {
        request = callback;
        return () => {};
      }),
    };
    signedIn();
    const view = render(() => <App />);

    await waitFor(() => expect(view.baseElement.querySelector("form.composer")).toBeTruthy());
    await waitFor(() => expect(request).toBeTruthy());
    request?.();

    await waitFor(() => expect(screen.getByRole("dialog", { name: "Connect phone" })).toBeTruthy());
    expect(screen.getByRole("img", { name: "Connection QR code" })).toBeTruthy();
  });

  it("ignores the deep link on a signed-out page", async () => {
    history.replaceState({}, "", "/#connect-phone");
    vi.spyOn(api, "me").mockRejectedValue(new ApiError(401, "unauthorized", "signed out"));
    const view = render(() => <App />);

    await waitFor(() => expect(view.baseElement.querySelector(".auth")).toBeTruthy());
    // Ignoring the request still spends the fragment, so a refresh is quiet too.
    expect(location.hash).toBe("");
    expect(screen.queryByRole("dialog")).toBeNull();
  });
});
