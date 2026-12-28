import { cleanup, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { DeploymentConfig, HostAccount } from "@/shared/api";
import { api } from "@/shared/http";
import { setLocale } from "@/shared/i18n";
import { type ClientEnvironment, clientEnvironmentFrom } from "@/shared/lib/browser";
import ConnectView from "./ConnectView";
import InAppBrowserNotice from "./InAppBrowserNotice";
import LoginView from "./LoginView";
import SpaceInviteView from "./SpaceInviteView";

const envState = vi.hoisted(() => ({
  current: null as ClientEnvironment | null,
}));

vi.mock("@/shared/lib/browser", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/lib/browser")>();
  return {
    ...actual,
    currentClientEnvironment: () => envState.current ?? actual.currentClientEnvironment(),
  };
});

const IPHONE_WECHAT =
  "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148 MicroMessenger/8.0.49";
const ANDROID_WECHAT =
  "Mozilla/5.0 (Linux; Android 14; Pixel 8 Build/UQ1A; wv) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/126.0.0.0 Mobile Safari/537.36 MicroMessenger/8.0.49";
const DESKTOP_WECHAT =
  "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) MicroMessenger/3.8.5";
const IPHONE_SAFARI =
  "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";

const CONFIG: DeploymentConfig = {
  initialized: true,
  ux_mode: "single",
  address_mode: "single_origin",
  require_email: false,
  email_delivery: false,
  email_otp_enabled: false,
  passkey_enabled: false,
  default_space_id: "s1",
  root_origin: "https://space.test",
  registration_mode: "invite_only",
  default_space_quota: 0,
  domain: "space.test",
  password_login: true,
  external_providers: [],
  account: null,
};

const SIGNED_IN: HostAccount = {
  id: "a1",
  email: null,
  username: "ada",
  email_verified: false,
  display_name: "Ada",
  is_operator: false,
  space_quota: 0,
  status: "active",
  created_at: 0,
};

function setEnv(
  userAgent: string,
  navigatorPlatform: string,
  maxTouchPoints: number,
  standalone = false,
) {
  envState.current = clientEnvironmentFrom({
    userAgent,
    navigatorPlatform,
    maxTouchPoints,
    standalone,
    desktopShell: false,
  });
}

afterEach(() => {
  cleanup();
  envState.current = null;
  flush(() => setLocale("en-US"));
});

describe("in-app browser pre-auth notice", () => {
  it("shows platform-specific guidance for iOS, Android, and desktop in-app browsers", () => {
    setEnv(IPHONE_WECHAT, "iPhone", 5);
    const ios = render(() => <InAppBrowserNotice />);
    expect(ios.container.textContent).toContain("Open in Safari");
    cleanup();

    setEnv(ANDROID_WECHAT, "Linux armv8l", 5);
    const android = render(() => <InAppBrowserNotice />);
    expect(android.container.textContent).toContain("Open in Browser");
    cleanup();

    setEnv(DESKTOP_WECHAT, "MacIntel", 0);
    const desktop = render(() => <InAppBrowserNotice />);
    expect(desktop.container.textContent).toContain("default browser");
  });

  it("stays silent in system browsers and inside an installed PWA", () => {
    setEnv(IPHONE_SAFARI, "iPhone", 5, false);
    const safari = render(() => <InAppBrowserNotice />);
    expect(safari.queryByRole("status")).toBeNull();
    expect(safari.container.textContent).toBe("");
    cleanup();

    setEnv(IPHONE_WECHAT, "iPhone", 5, true);
    const standalone = render(() => <InAppBrowserNotice />);
    expect(standalone.queryByRole("status")).toBeNull();
    expect(standalone.container.textContent).toBe("");
  });

  it("appears on LoginView and signed-out ConnectView, and hides once ConnectView is signed in", () => {
    setEnv(ANDROID_WECHAT, "Linux armv8l", 5);
    const login = render(() => <LoginView config={CONFIG} />);
    expect(login.container.textContent).toContain("Open in Browser");
    cleanup();

    const connectSignedOut = render(() => (
      <ConnectView config={CONFIG} pair="nonce-1" onAuthed={() => {}} />
    ));
    expect(connectSignedOut.container.textContent).toContain("Open in Browser");
    cleanup();

    const connectSignedIn = render(() => (
      <ConnectView config={{ ...CONFIG, account: SIGNED_IN }} pair="nonce-1" onAuthed={() => {}} />
    ));
    expect(connectSignedIn.container.textContent).not.toContain("Open in Browser");
    cleanup();

    vi.spyOn(api, "spaceInvitationLookup").mockResolvedValue({
      space_name: "Team",
      space_address: "team.space.test",
      inviter: "Ada",
      role: "member",
    });
    const invite = render(() => <SpaceInviteView config={CONFIG} token="tok-1" />);
    expect(invite.container.textContent).toContain("Open in Browser");
  });
});
