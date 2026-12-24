import { cleanup, fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { DeploymentConfig } from "@/shared/api";
import RosterAccountMenu from "./RosterAccountMenu";

// An iPhone that already added the Space to its Home Screen: the dialog's
// primary block is the installed state, whose notification link is a quick
// jump into Settings.
const IPHONE =
  "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";

vi.mock("@/shared/lib/browser", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/lib/browser")>();
  return {
    ...actual,
    currentClientEnvironment: () =>
      actual.clientEnvironmentFrom({
        userAgent: IPHONE,
        navigatorPlatform: "iPhone",
        maxTouchPoints: 5,
        standalone: true,
        desktopShell: false,
      }),
  };
});

const HOSTED: DeploymentConfig = {
  root_origin: "https://neha.test",
  deployment_mode: "standalone",
  address_mode: "single_origin",
  connect_enabled: true,
  client_downloads: {
    source: "hosted",
    android_apk: "https://neha.test/downloads/Neha-2026.12.1-release.apk",
  },
} as DeploymentConfig;

// A variable, not a literal: the prop is the account's role name, not an ARIA role.
const ROLE = "Owner";

function renderMenu(overrides: Partial<Parameters<typeof RosterAccountMenu>[0]> = {}) {
  return render(() => (
    <RosterAccountMenu
      accountName="Ada"
      role={ROLE}
      deployment={HOSTED}
      onSettings={() => {}}
      onSignOut={() => {}}
      {...overrides}
    />
  ));
}

async function openGetApps() {
  flush(() => fireEvent.click(document.querySelector(".roster__account") as HTMLElement));
  await waitFor(() => expect(document.querySelector(".action-menu")).toBeTruthy());
  flush(() => fireEvent.click(screen.getByRole("menuitem", { name: "Get the app" })));
}

afterEach(() => {
  cleanup();
});

describe("the account menu's Get the app quick jumps", () => {
  it("closes the dialog before the notification settings it opens", async () => {
    const onOpenNotifications = vi.fn();
    renderMenu({ onOpenNotifications });

    await openGetApps();
    await waitFor(() => expect(screen.getByRole("dialog")).toBeTruthy());

    fireEvent.click(screen.getByRole("button", { name: "Go to notification settings" }));
    expect(onOpenNotifications).toHaveBeenCalledOnce();
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("closes the dialog from its own close control", async () => {
    renderMenu();

    await openGetApps();
    await waitFor(() => expect(screen.getByRole("dialog")).toBeTruthy());
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });
});
