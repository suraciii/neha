import { cleanup, fireEvent, render, screen } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";
import { clientEnvironmentFrom } from "@/shared/lib/browser";

vi.mock("./GetAppsDialog", () => {
  throw new Error("GetAppsDialog chunk failed");
});

import { GetAppsDialog } from "./index";

afterEach(() => {
  cleanup();
});

describe("GetAppsDialog lazy boundary", () => {
  it("catches a failing chunk load in a modal alertdialog and closes cleanly", async () => {
    const onClose = vi.fn();
    render(() => (
      <GetAppsDialog
        deployment={{
          deployment_mode: "standalone",
          address_mode: "single_origin",
          root_origin: "https://neha.example.com",
        }}
        downloads={{ downloads: null, disabled: false }}
        location={{
          origin: "https://neha.example.com",
          protocol: "https:",
          hostname: "neha.example.com",
        }}
        env={clientEnvironmentFrom({
          userAgent:
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36",
          navigatorPlatform: "MacIntel",
          maxTouchPoints: 0,
          standalone: false,
          desktopShell: false,
        })}
        onClose={onClose}
      />
    ));

    await screen.findByRole("alertdialog");
    expect(screen.getByText(/This part could not be shown/)).toBeTruthy();
    const closeButton = screen.getAllByRole("button", { name: "Close" })[0];
    expect(closeButton).toBeDefined();
    if (closeButton) fireEvent.click(closeButton);
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
