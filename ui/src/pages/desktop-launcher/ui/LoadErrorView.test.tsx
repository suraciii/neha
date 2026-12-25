import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { setLocale, t } from "@/shared/i18n";
import { setTheme, THEME_MEDIA_QUERY } from "@/shared/lib/interaction";
import { stubDesktopBridge, stubMatchMedia } from "@/test/browserEnv";
import LoadErrorView, { loadErrorRequested } from "./LoadErrorView";

function installBridge(
  overrides: {
    errorRetry?: () => Promise<{ ok: boolean }>;
    errorOpenLauncher?: () => Promise<{ ok: boolean }>;
  } = {},
) {
  const errorRetry = vi.fn(overrides.errorRetry ?? (async () => ({ ok: true })));
  const errorOpenLauncher = vi.fn(overrides.errorOpenLauncher ?? (async () => ({ ok: true })));
  stubDesktopBridge({
    chooseLocal: vi.fn(async () => ({ ok: true })),
    connectRemote: vi.fn(async () => ({ ok: true })),
    errorRetry,
    errorOpenLauncher,
    platform: "linux",
  });
  return { errorRetry, errorOpenLauncher };
}

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
  flush(() => setTheme("system"));
});

describe("LoadErrorView", () => {
  it("is requested by the trusted error page query", () => {
    expect(loadErrorRequested("?load-error=1&locale=zh-CN")).toBe(true);
    expect(loadErrorRequested("?load-error=0")).toBe(false);
    expect(loadErrorRequested("?locale=en-US")).toBe(false);
  });

  it("explains the failure and offers retry and switching Space", async () => {
    const bridge = installBridge();
    const view = render(() => <LoadErrorView />);

    expect(view.container.querySelector('header img[src="/icons/neha-mark.png"]')).toBeTruthy();
    expect(view.getByRole("heading", { level: 1 }).textContent).toBe(t("desktop.loadError.title"));
    expect(view.getByRole("alert").textContent).toBe(t("desktop.loadError.message"));
    const retry = view.getByRole<HTMLButtonElement>("button", {
      name: t("desktop.loadError.retry"),
    });
    const switchSpace = view.getByRole<HTMLButtonElement>("button", {
      name: t("desktop.loadError.switchSpace"),
    });
    await waitFor(() => expect(document.activeElement).toBe(retry));

    flush(() => fireEvent.click(retry));
    await waitFor(() => expect(bridge.errorRetry).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(retry.disabled).toBe(false));
    flush(() => fireEvent.click(switchSpace));
    await waitFor(() => expect(bridge.errorOpenLauncher).toHaveBeenCalledTimes(1));
  });

  it("keeps the buttons disabled while an exit runs and reports a failed exit", async () => {
    let settle!: (result: { ok: boolean }) => void;
    const bridge = installBridge({
      errorRetry: () =>
        new Promise((resolve) => {
          settle = resolve;
        }),
    });
    const view = render(() => <LoadErrorView />);
    const retry = view.getByRole<HTMLButtonElement>("button", {
      name: t("desktop.loadError.retry"),
    });
    const switchSpace = view.getByRole<HTMLButtonElement>("button", {
      name: t("desktop.loadError.switchSpace"),
    });

    flush(() => fireEvent.click(retry));
    expect(retry.disabled).toBe(true);
    expect(switchSpace.disabled).toBe(true);
    expect(bridge.errorRetry).toHaveBeenCalledTimes(1);
    settle({ ok: false });
    await waitFor(() => expect(view.getByText(t("desktop.loadError.actionFailed"))).toBeTruthy());
    expect(retry.disabled).toBe(false);
    expect(switchSpace.disabled).toBe(false);
  });

  it("renders the Chinese copy", () => {
    installBridge();
    flush(() => setLocale("zh-CN"));
    const view = render(() => <LoadErrorView />);
    expect(view.getByRole("heading", { level: 1 }).textContent).toBe("无法打开此页面");
    expect(view.getByRole("button", { name: "重试" })).toBeTruthy();
    expect(view.getByRole("button", { name: "切换 Space" })).toBeTruthy();
  });

  it("follows live OS theme changes while mounted and cleans up on unmount", () => {
    const device = stubMatchMedia({ theme: "light" });
    try {
      installBridge();
      flush(() => setTheme("system"));
      const view = render(() => <LoadErrorView />);
      expect(document.documentElement.dataset.theme).toBe("light");
      flush(() => device.setTheme("dark"));
      expect(document.documentElement.dataset.theme).toBe("dark");
      view.unmount();
      expect(device.listenerCount(THEME_MEDIA_QUERY)).toBe(0);
    } finally {
      device.restore();
    }
  });
});
