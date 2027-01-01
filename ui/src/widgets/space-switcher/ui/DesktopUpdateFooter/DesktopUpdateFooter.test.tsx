import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  DesktopUpdateResult,
  DesktopUpdaterBridge,
  DesktopUpdateState,
} from "@/shared/desktop";
import { setLocale } from "@/shared/i18n";
import DesktopUpdateFooter from "./DesktopUpdateFooter";

const idle: DesktopUpdateState = {
  status: "idle",
  currentVersion: "0.2.0",
  availableVersion: null,
  progress: 0,
  dismissedVersion: null,
  manual: false,
  error: null,
  releaseUrl: "https://github.com/suraciii/neha/releases",
  supported: true,
  reason: null,
  track: "release",
  nightlyRun: null,
  receiveBeta: false,
  autoInstall: false,
  autoInstallFailedVersion: null,
  autoInstallBlockedReason: null,
};

const nightlyIdle: DesktopUpdateState = {
  ...idle,
  currentVersion: "0.0.70-ci.gaaaaaaa",
  releaseUrl: "https://github.com/suraciii/neha/commits/main",
  track: "nightly",
  nightlyRun: 70,
};

function bridge(initial: DesktopUpdateState = idle) {
  let current = initial;
  let changed: ((state: DesktopUpdateState) => void) | undefined;
  const api = {
    state: vi.fn(async () => current),
    check: vi.fn(async (): Promise<DesktopUpdateResult> => ({ ok: true, status: "upToDate" })),
    download: vi.fn(async (): Promise<DesktopUpdateResult> => ({ ok: true })),
    setReceiveBeta: vi.fn(async (): Promise<DesktopUpdateResult> => ({ ok: true })),
    setAutoInstall: vi.fn(async (): Promise<DesktopUpdateResult> => ({ ok: true })),
    install: vi.fn(async (): Promise<DesktopUpdateResult> => ({ ok: true })),
    dismiss: vi.fn(async (): Promise<DesktopUpdateResult> => ({ ok: true })),
    openReleaseNotes: vi.fn(async (): Promise<DesktopUpdateResult> => ({ ok: true })),
    onChanged: vi.fn((callback: (state: DesktopUpdateState) => void) => {
      changed = callback;
      return () => {
        changed = undefined;
      };
    }),
  } satisfies DesktopUpdaterBridge;
  window.nehaUpdater = api;
  return {
    api,
    emit(next: DesktopUpdateState) {
      current = next;
      changed?.(next);
    },
  };
}

function button(view: ReturnType<typeof render>, text: string): HTMLButtonElement {
  const found = Array.from(view.container.querySelectorAll<HTMLButtonElement>("button")).find(
    (known) => known.textContent?.trim() === text,
  );
  if (!found) throw new Error(`no ${text} button in the update footer`);
  return found;
}

afterEach(() => {
  cleanup();
  delete window.nehaUpdater;
  flush(() => setLocale("en-US"));
  vi.restoreAllMocks();
});

describe("DesktopUpdateFooter", () => {
  it("draws nothing without the trusted desktop bridge", () => {
    const view = render(() => <DesktopUpdateFooter />);
    expect(view.container.innerHTML).toBe("");
  });

  it("shows the version, check, progress, latest, and retry states", async () => {
    const shell = bridge();
    const view = render(() => <DesktopUpdateFooter />);
    await waitFor(() => expect(view.container.textContent).toContain("Neha v0.2.0"));

    fireEvent.click(button(view, "Check for updates"));
    await waitFor(() => expect(shell.api.check).toHaveBeenCalledTimes(1));

    flush(() => shell.emit({ ...idle, status: "checking" }));
    expect(view.container.textContent).toContain("Checking for updates…");
    expect(view.queryByRole("button", { name: "Check for updates" })).toBeNull();

    flush(() =>
      shell.emit({ ...idle, status: "downloading", availableVersion: "0.2.1", progress: 42.4 }),
    );
    expect(view.container.textContent).toContain("Downloading v0.2.1 (42%)");

    flush(() => shell.emit({ ...idle, status: "upToDate", manual: true }));
    expect(view.container.textContent).toContain("Up to date");
    expect(button(view, "Check for updates")).toBeTruthy();

    flush(() =>
      shell.emit({
        ...idle,
        status: "error",
        manual: true,
        error: "offline",
        reason: "check-failed",
      }),
    );
    expect(view.container.textContent).toContain("Could not check for updates");
    fireEvent.click(button(view, "Retry"));
    await waitFor(() => expect(shell.api.check).toHaveBeenCalledTimes(2));
  });

  it("offers restart and release notes when a version is ready", async () => {
    const shell = bridge({ ...idle, status: "ready", availableVersion: "0.2.1", progress: 100 });
    const view = render(() => <DesktopUpdateFooter />);
    await waitFor(() => expect(view.container.textContent).toContain("Neha v0.2.1 is ready"));

    fireEvent.click(button(view, "Restart to update"));
    await waitFor(() => expect(shell.api.install).toHaveBeenCalledTimes(1));
    fireEvent.click(button(view, "Release notes"));
    await waitFor(() => expect(shell.api.openReleaseNotes).toHaveBeenCalledTimes(1));
  });

  it("hides the retired Beta previews switch on Release builds", async () => {
    const shell = bridge();
    const view = render(() => <DesktopUpdateFooter />);
    await waitFor(() => expect(view.container.textContent).toContain("Neha v0.2.0"));
    expect(view.getByRole("switch", { name: "Install updates automatically" })).toBeTruthy();
    expect(view.queryByRole("button", { name: "About Beta previews" })).toBeNull();
    expect(view.container.textContent).not.toContain("Beta");
    expect(shell.api.setReceiveBeta).not.toHaveBeenCalled();
  });

  it("offers an available update without the retired Beta switch", async () => {
    const shell = bridge({
      ...idle,
      status: "available",
      availableVersion: "2026.12.0-beta.1",
      receiveBeta: true,
    });
    const view = render(() => <DesktopUpdateFooter />);
    await waitFor(() =>
      expect(view.container.textContent).toContain("Neha v2026.12.0-beta.1 is available"),
    );
    expect(view.getByRole("switch", { name: "Install updates automatically" })).toBeTruthy();
    expect(view.container.textContent).not.toContain("Receive Beta previews");

    fireEvent.click(button(view, "Download v2026.12.0-beta.1"));
    await waitFor(() => expect(shell.api.download).toHaveBeenCalledTimes(1));
    fireEvent.click(button(view, "Release notes"));
    await waitFor(() => expect(shell.api.openReleaseNotes).toHaveBeenCalledTimes(1));
  });

  it("reports a release-notes bridge refusal instead of swallowing it", async () => {
    const shell = bridge({ ...idle, status: "ready", availableVersion: "0.2.1", progress: 100 });
    shell.api.openReleaseNotes.mockResolvedValue({ ok: false, message: "denied" });
    const view = render(() => <DesktopUpdateFooter />);
    await waitFor(() => expect(view.container.textContent).toContain("Neha v0.2.1 is ready"));

    fireEvent.click(button(view, "Release notes"));
    await waitFor(() =>
      expect(view.container.querySelector('[role="alert"]')?.textContent).toBe(
        "Release notes could not be opened.",
      ),
    );
  });

  it("uses inline confirmation for local services and names a remote session", async () => {
    const shell = bridge({ ...idle, status: "ready", availableVersion: "0.2.1", progress: 100 });
    shell.api.install
      .mockResolvedValueOnce({ ok: false, confirmationRequired: true, remoteSession: true })
      .mockResolvedValueOnce({ ok: true });
    const view = render(() => <DesktopUpdateFooter />);
    await waitFor(() => expect(view.container.textContent).toContain("Neha v0.2.1 is ready"));

    fireEvent.click(button(view, "Restart to update"));
    await waitFor(() =>
      expect(view.container.querySelector(".inline-confirm__hint")?.textContent).toBe(
        "Restart Neha to install v0.2.1? Local Space and Local Computer will stop temporarily. The current remote viewing or control session will disconnect.",
      ),
    );
    expect(shell.api.install).toHaveBeenCalledTimes(1);

    fireEvent.click(button(view, "Restart to update"));
    await waitFor(() => expect(shell.api.install).toHaveBeenCalledTimes(2));
    expect(shell.api.install).toHaveBeenLastCalledWith(true);
  });

  it("explains a development build only after a manual check", async () => {
    const shell = bridge({ ...idle, supported: false, reason: "development" });
    shell.api.check.mockResolvedValue({ ok: false, supported: false, reason: "development" });
    const view = render(() => <DesktopUpdateFooter />);
    await waitFor(() => expect(view.container.textContent).toContain("Neha v0.2.0"));
    expect(view.container.textContent).not.toContain("Development builds");

    fireEvent.click(button(view, "Check for updates"));
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Development builds do not update automatically",
      ),
    );
    fireEvent.click(button(view, "View releases"));
    await waitFor(() => expect(shell.api.openReleaseNotes).toHaveBeenCalledTimes(1));
  });

  it("keeps a ready update available after an aborted install", async () => {
    bridge({
      ...idle,
      status: "ready",
      availableVersion: "0.2.1",
      progress: 100,
      error: "cleanup timed out",
      reason: "cleanup-timeout",
    });
    const view = render(() => <DesktopUpdateFooter />);
    await waitFor(() =>
      expect(view.container.querySelector('[role="alert"]')?.textContent).toContain(
        "within 15 seconds",
      ),
    );
    expect(button(view, "Restart to update")).toBeTruthy();
  });

  it("names an installer watchdog failure and keeps restart available", async () => {
    bridge({
      ...idle,
      status: "ready",
      availableVersion: "0.2.1",
      progress: 100,
      error: "watchdog",
      reason: "install-timeout",
    });
    const view = render(() => <DesktopUpdateFooter />);
    await waitFor(() =>
      expect(view.container.querySelector('[role="alert"]')?.textContent).toContain(
        "The update installer did not start.",
      ),
    );
    expect(button(view, "Restart to update")).toBeTruthy();
  });

  it("offers a fresh check when the downloaded installer disappeared", async () => {
    bridge({
      ...idle,
      status: "error",
      manual: true,
      error: "missing",
      reason: "installer-missing",
    });
    const view = render(() => <DesktopUpdateFooter />);
    await waitFor(() =>
      expect(view.container.querySelector('[role="alert"]')?.textContent).toContain(
        "The downloaded installer is missing.",
      ),
    );
    expect(button(view, "Retry")).toBeTruthy();
    expect(view.container.textContent).not.toContain("Restart to update");
  });

  it("localizes a structured install failure and never shows the raw OS error", async () => {
    flush(() => setLocale("zh-CN"));
    const shell = bridge({
      ...idle,
      status: "ready",
      availableVersion: "2026.12.1",
      progress: 100,
    });
    shell.api.install.mockResolvedValue({
      ok: false,
      reason: "backup-failed",
      error: "EBUSY: resource busy or locked, rename 'C:\\Users\\Ada\\space-db-backup'",
    });
    const view = render(() => <DesktopUpdateFooter />);
    await waitFor(() => expect(view.container.textContent).toContain("Neha v2026.12.1 已就绪"));

    fireEvent.click(button(view, "重启更新"));
    await waitFor(() =>
      expect(view.container.querySelector('[role="alert"]')?.textContent).toBe(
        "无法保存本地 Space 数据库。Neha 将继续运行；请清理空间后重试。",
      ),
    );
    expect(view.container.textContent).not.toContain("EBUSY");

    flush(() =>
      shell.emit({
        ...idle,
        status: "downloading",
        availableVersion: "2026.12.1",
        progress: 12,
      }),
    );
    expect(view.container.querySelector('[role="alert"]')).toBeNull();
  });

  it("maps a structured check failure instead of echoing its raw message", async () => {
    const shell = bridge({ ...idle, manual: true });
    shell.api.check.mockResolvedValue({
      ok: false,
      reason: "check-failed",
      error: "getaddrinfo ENOTFOUND api.github.com",
    });
    const view = render(() => <DesktopUpdateFooter />);
    await waitFor(() => expect(view.container.textContent).toContain("Neha v0.2.0"));

    fireEvent.click(button(view, "Check for updates"));
    await waitFor(() =>
      expect(view.container.querySelector('[role="alert"]')?.textContent).toBe(
        "Could not check for updates",
      ),
    );
    expect(view.container.textContent).not.toContain("ENOTFOUND");
  });

  it("resets the armed confirmation when the state leaves ready", async () => {
    const shell = bridge({
      ...idle,
      status: "ready",
      availableVersion: "2026.12.1",
      progress: 100,
    });
    shell.api.install.mockResolvedValueOnce({
      ok: false,
      confirmationRequired: true,
      remoteSession: false,
    });
    const view = render(() => <DesktopUpdateFooter />);
    await waitFor(() => expect(view.container.textContent).toContain("Neha v2026.12.1 is ready"));

    fireEvent.click(button(view, "Restart to update"));
    await waitFor(() =>
      expect(view.container.querySelector(".inline-confirm__hint")).not.toBeNull(),
    );

    flush(() =>
      shell.emit({
        ...idle,
        status: "downloading",
        availableVersion: "2026.12.1",
        progress: 50,
      }),
    );
    expect(view.container.querySelector(".inline-confirm__hint")).toBeNull();

    flush(() =>
      shell.emit({
        ...idle,
        status: "ready",
        availableVersion: "2026.12.1",
        progress: 100,
      }),
    );
    expect(view.container.querySelector(".inline-confirm__hint")).toBeNull();
  });

  it("keeps a pushed state over a late initial read", async () => {
    const shell = bridge();
    let resolveInitial: ((state: DesktopUpdateState) => void) | undefined;
    shell.api.state.mockReturnValue(
      new Promise<DesktopUpdateState>((resolve) => {
        resolveInitial = resolve;
      }),
    );
    const view = render(() => <DesktopUpdateFooter />);
    flush(() =>
      shell.emit({
        ...idle,
        status: "ready",
        availableVersion: "2026.12.1",
        progress: 100,
      }),
    );
    expect(view.container.textContent).toContain("Neha v2026.12.1 is ready");

    resolveInitial?.({ ...idle, status: "idle" });
    await Promise.resolve();
    await Promise.resolve();
    flush();
    expect(view.container.textContent).toContain("Neha v2026.12.1 is ready");
  });

  it("names an unsupported channel build without calling it nightly", async () => {
    const shell = bridge({ ...idle, supported: false, reason: "unsupported" });
    shell.api.check.mockResolvedValue({ ok: false, supported: false, reason: "unsupported" });
    const view = render(() => <DesktopUpdateFooter />);
    await waitFor(() => expect(view.container.textContent).toContain("Neha v0.2.0"));

    fireEvent.click(button(view, "Check for updates"));
    await waitFor(() =>
      expect(view.container.textContent).toContain("This build does not support automatic updates"),
    );
    expect(view.container.textContent).not.toContain("Test builds");
  });

  it("shows Nightly states and a collapsed info disclosure in English", async () => {
    const shell = bridge({
      ...nightlyIdle,
      status: "downloading",
      availableVersion: "0.0.71-ci.gc1ba459",
      nightlyRun: 71,
      progress: 42.4,
    });
    const view = render(() => <DesktopUpdateFooter />);
    await waitFor(() => expect(view.container.textContent).toContain("Neha v0.0.70-ci.gaaaaaaa"));
    expect(view.container.textContent).toContain("Downloading Nightly #71 (42%)");
    expect(view.getByRole("switch", { name: "Install updates automatically" })).toBeTruthy();
    expect(view.container.textContent).not.toContain("Beta");

    const info = view.getByRole("button", { name: "About Nightly builds" });
    expect(info.classList.contains("icon-btn--sm")).toBe(true);
    const description = document.getElementById(info.getAttribute("aria-controls") ?? "");
    expect(description?.hidden).toBe(true);
    expect(description?.parentElement).toBe(info.closest("footer"));
    expect(info.parentElement?.contains(description)).toBe(false);
    expect(info.getAttribute("aria-expanded")).toBe("false");
    flush(() => fireEvent.click(info));
    expect(description?.hidden).toBe(false);
    expect(info.getAttribute("aria-expanded")).toBe("true");
    expect(description?.textContent).toBe(
      "Nightly builds download in the background and wait for your restart. They never switch back to Release automatically; install a compatible release or restore a backup to move back.",
    );
    flush(() => fireEvent.click(info));
    expect(description?.hidden).toBe(true);

    flush(() => shell.emit({ ...nightlyIdle, status: "checking" }));
    expect(view.container.textContent).toContain("Checking for updates…");

    flush(() => shell.emit({ ...nightlyIdle, status: "upToDate", manual: true }));
    expect(view.container.textContent).toContain("Up to date with latest Nightly");
    const check = button(view, "Check for updates");
    expect(info.parentElement).toBe(check.parentElement);

    flush(() =>
      shell.emit({
        ...nightlyIdle,
        status: "ready",
        availableVersion: "0.0.71-ci.gc1ba459",
        nightlyRun: 71,
        progress: 100,
      }),
    );
    expect(view.container.textContent).toContain("Nightly #71 is ready");
    shell.api.install.mockResolvedValueOnce({
      ok: false,
      confirmationRequired: true,
      remoteSession: false,
    });
    fireEvent.click(button(view, "Restart to update"));
    await waitFor(() => expect(shell.api.install).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(
        view.getByRole("group", {
          name: "Restart Neha to install Nightly #71? Local Space and Local Computer will stop temporarily.",
        }),
      ),
    );
    fireEvent.click(button(view, "View changes"));
    await waitFor(() => expect(shell.api.openReleaseNotes).toHaveBeenCalledTimes(1));
  });

  it("shows Nightly states and a collapsed info disclosure in Chinese", async () => {
    flush(() => setLocale("zh-CN"));
    const shell = bridge({
      ...nightlyIdle,
      status: "downloading",
      availableVersion: "0.0.71-ci.gc1ba459",
      nightlyRun: 71,
      progress: 10,
    });
    const view = render(() => <DesktopUpdateFooter />);
    await waitFor(() => expect(view.container.textContent).toContain("Neha v0.0.70-ci.gaaaaaaa"));
    expect(view.container.textContent).toContain("正在下载每日构建 #71（10%）");

    const info = view.getByRole("button", { name: "关于每日构建" });
    expect(info.classList.contains("icon-btn--sm")).toBe(true);
    const description = document.getElementById(info.getAttribute("aria-controls") ?? "");
    expect(description?.hidden).toBe(true);
    expect(description?.parentElement).toBe(info.closest("footer"));
    expect(info.parentElement?.contains(description)).toBe(false);
    flush(() => fireEvent.click(info));
    expect(description?.hidden).toBe(false);
    expect(description?.textContent).toBe(
      "每日构建自动在后台下载并等你重启安装，不会自动切回正式版。如需改用正式版，请待兼容正式版发布后手动安装或从备份恢复。",
    );

    flush(() => shell.emit({ ...nightlyIdle, status: "upToDate", manual: true }));
    expect(view.container.textContent).toContain("已是最新每日构建");
    const check = button(view, "检查更新");
    expect(info.parentElement).toBe(check.parentElement);

    flush(() =>
      shell.emit({
        ...nightlyIdle,
        status: "ready",
        availableVersion: "0.0.71-ci.gc1ba459",
        nightlyRun: 71,
        progress: 100,
      }),
    );
    expect(view.container.textContent).toContain("每日构建 #71 已就绪");
    expect(button(view, "重启更新")).toBeTruthy();
    shell.api.install.mockResolvedValueOnce({
      ok: false,
      confirmationRequired: true,
      remoteSession: false,
    });
    fireEvent.click(button(view, "重启更新"));
    await waitFor(() => expect(shell.api.install).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(
        view.getByRole("group", {
          name: "重启 Neha 以安装每日构建 #71？本地 Space 与本地电脑将暂时停止。",
        }),
      ),
    );
    fireEvent.click(button(view, "查看变更"));
    await waitFor(() => expect(shell.api.openReleaseNotes).toHaveBeenCalledTimes(1));
  });

  it("explains an unsigned Nightly build after a manual check in both locales", async () => {
    const shell = bridge({ ...nightlyIdle, supported: false, reason: "nightly" });
    shell.api.check.mockResolvedValue({ ok: false, supported: false, reason: "nightly" });
    const view = render(() => <DesktopUpdateFooter />);
    await waitFor(() => expect(view.container.textContent).toContain("Neha v0.0.70-ci.gaaaaaaa"));
    expect(view.container.textContent).not.toContain("Unsigned Nightly");
    expect(view.queryByRole("button", { name: "About Nightly builds" })).toBeNull();

    fireEvent.click(button(view, "Check for updates"));
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Unsigned Nightly builds do not update automatically",
      ),
    );
    fireEvent.click(button(view, "View Nightly builds"));
    await waitFor(() => expect(shell.api.openReleaseNotes).toHaveBeenCalledTimes(1));

    flush(() => setLocale("zh-CN"));
    expect(view.container.textContent).toContain("当前每日构建未签名，不支持自动更新");
    expect(button(view, "查看每日构建")).toBeTruthy();
  });

  it("keeps the development fallback for the 0.0.0 placeholder and non-packaged runs", async () => {
    const shell = bridge({
      ...idle,
      currentVersion: "0.0.0",
      supported: false,
      reason: "nightly",
    });
    shell.api.check.mockResolvedValue({ ok: false, supported: false, reason: "nightly" });
    const view = render(() => <DesktopUpdateFooter />);
    await waitFor(() => expect(view.container.textContent).toContain("Neha v0.0.0"));
    fireEvent.click(button(view, "Check for updates"));
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Development builds do not update automatically",
      ),
    );
    expect(view.container.textContent).not.toContain("Unsigned Nightly");
    fireEvent.click(button(view, "View releases"));
    await waitFor(() => expect(shell.api.openReleaseNotes).toHaveBeenCalledTimes(1));
  });

  it("maps verification-failed to localized English and Chinese copy", async () => {
    const shell = bridge({
      ...idle,
      status: "error",
      manual: true,
      error: "digest mismatch",
      reason: "verification-failed",
    });
    const view = render(() => <DesktopUpdateFooter />);
    await waitFor(() =>
      expect(view.container.querySelector('[role="alert"]')?.textContent).toBe(
        "The downloaded update could not be verified. Check for updates again.",
      ),
    );
    flush(() => setLocale("zh-CN"));
    expect(view.container.querySelector('[role="alert"]')?.textContent).toBe(
      "无法验证下载的更新文件，请重新检查更新。",
    );
    expect(shell.api.state).toHaveBeenCalledTimes(1);
  });

  it("shows the automatic-update switch only on supported builds and calls setAutoInstall", async () => {
    const shell = bridge();
    const view = render(() => <DesktopUpdateFooter />);
    await waitFor(() => expect(view.container.textContent).toContain("Neha v0.2.0"));
    const toggle = view.getByRole("switch", { name: "Install updates automatically" });
    expect(toggle.getAttribute("aria-checked")).toBe("false");
    expect(view.container.textContent).toContain(
      "Restarts when this computer is idle and no tasks or calls are active.",
    );
    fireEvent.click(toggle);
    await waitFor(() => expect(shell.api.setAutoInstall).toHaveBeenCalledWith(true));
    await waitFor(() => expect((toggle as HTMLInputElement).disabled).toBe(false));
    flush(() => shell.emit({ ...idle, autoInstall: true }));
    expect((toggle as HTMLInputElement).checked).toBe(true);
    expect(toggle.getAttribute("aria-checked")).toBe("true");

    shell.api.setAutoInstall.mockResolvedValueOnce({
      ok: false,
      reason: "auto-install-busy",
      message: "busy",
      autoInstall: true,
    });
    fireEvent.click(toggle);
    await waitFor(() =>
      expect(view.container.querySelector('[role="alert"]')?.textContent).toBe(
        "Automatic updates cannot change while an update is downloading or installing.",
      ),
    );
    expect((toggle as HTMLInputElement).checked).toBe(true);
    expect(toggle.getAttribute("aria-checked")).toBe("true");

    shell.api.setAutoInstall.mockResolvedValueOnce({
      ok: false,
      reason: "update-in-progress",
      message: "busy",
      autoInstall: true,
    });
    fireEvent.click(toggle);
    await waitFor(() =>
      expect(view.container.querySelector('[role="alert"]')?.textContent).toBe(
        "Automatic updates cannot change while an update is in progress.",
      ),
    );
    expect((toggle as HTMLInputElement).checked).toBe(true);

    flush(() =>
      shell.emit({ ...idle, status: "downloading", availableVersion: "0.2.1", progress: 10 }),
    );
    expect((toggle as HTMLInputElement).disabled).toBe(true);

    flush(() => shell.emit({ ...idle, supported: false, reason: "development" }));
    expect(view.queryByRole("switch", { name: "Install updates automatically" })).toBeNull();
  });

  it("shows the failed automatic-update pause with its version on cold start", async () => {
    const shell = bridge({
      ...idle,
      status: "idle",
      availableVersion: null,
      autoInstall: true,
      autoInstallFailedVersion: "0.2.1",
      autoInstallBlockedReason: "failed",
    });
    const view = render(() => <DesktopUpdateFooter />);
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Automatic update paused for v0.2.1 after an error — restart manually to retry.",
      ),
    );
    expect(view.container.textContent).not.toContain("for v after an error");
    flush(() => setLocale("zh-CN"));
    expect(view.container.textContent).toContain("v0.2.1 自动安装失败已暂停，请手动点击重启重试。");
    expect(view.container.textContent).not.toContain("v 自动安装失败");
    flush(() =>
      shell.emit({
        ...idle,
        status: "idle",
        availableVersion: null,
        autoInstall: true,
        autoInstallFailedVersion: null,
        autoInstallBlockedReason: "failed",
      }),
    );
    expect(view.container.textContent).toContain("自动安装失败已暂停，请手动点击重启重试。");
    expect(view.container.textContent).not.toContain("v 自动安装失败");
  });

  it("shows permission and failed automatic-update guidance in both locales", async () => {
    const shell = bridge({
      ...idle,
      status: "ready",
      availableVersion: "0.2.1",
      progress: 100,
      autoInstallBlockedReason: "permission",
    });
    const view = render(() => <DesktopUpdateFooter />);
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Administrator permission needed — restart manually to update.",
      ),
    );
    flush(() =>
      shell.emit({
        ...idle,
        status: "ready",
        availableVersion: "0.2.1",
        progress: 100,
        autoInstall: true,
        autoInstallBlockedReason: "failed",
      }),
    );
    expect(view.container.textContent).toContain(
      "Automatic update paused for v0.2.1 after an error — restart manually to retry.",
    );
    flush(() => setLocale("zh-CN"));
    expect(view.container.textContent).toContain("v0.2.1 自动安装失败已暂停，请手动点击重启重试。");
    flush(() =>
      shell.emit({
        ...idle,
        status: "ready",
        availableVersion: "0.2.1",
        progress: 100,
        autoInstall: true,
        autoInstallBlockedReason: "permission",
      }),
    );
    expect(view.container.textContent).toContain("安装目录需要管理员权限，请手动点击重启更新。");
  });
});
