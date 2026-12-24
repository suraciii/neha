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
  receiveBeta: false,
};

function bridge(initial: DesktopUpdateState = idle) {
  let current = initial;
  let changed: ((state: DesktopUpdateState) => void) | undefined;
  const api = {
    state: vi.fn(async () => current),
    check: vi.fn(async (): Promise<DesktopUpdateResult> => ({ ok: true, status: "upToDate" })),
    download: vi.fn(async (): Promise<DesktopUpdateResult> => ({ ok: true })),
    setReceiveBeta: vi.fn(async (): Promise<DesktopUpdateResult> => ({ ok: true })),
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

  it("keeps backup guidance with the Beta switch and shows it when previews are enabled", async () => {
    const shell = bridge();
    const view = render(() => <DesktopUpdateFooter />);
    const toggle = await view.findByRole("switch", { name: "Receive Beta previews" });
    const description = document.getElementById(toggle.getAttribute("aria-describedby") ?? "");
    expect(description?.hidden).toBe(true);

    const help = view.getByRole("button", { name: "About Beta previews" });
    flush(() => fireEvent.click(help));
    expect(description?.hidden).toBe(false);
    expect(shell.api.setReceiveBeta).not.toHaveBeenCalled();
    flush(() => fireEvent.click(help));
    expect(description?.hidden).toBe(true);

    fireEvent.click(toggle);
    expect(shell.api.setReceiveBeta).toHaveBeenCalledWith(true);
    flush(() => shell.emit({ ...idle, receiveBeta: true }));
    expect(description?.hidden).toBe(false);
    expect(description?.textContent).toContain("Back up your Local Space data before updating.");
    expect(description?.textContent).not.toContain("neha deployment backup");
    expect(description?.querySelector("code")).toBeNull();
    flush(() => shell.emit(idle));
    expect(description?.hidden).toBe(true);
  });

  it("offers a Beta download only after the User chooses it", async () => {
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
    expect(view.container.textContent).toContain("Receive Beta previews");
    expect(view.container.textContent).toContain("never downgrades");

    fireEvent.click(button(view, "Download v2026.12.0-beta.1"));
    await waitFor(() => expect(shell.api.download).toHaveBeenCalledTimes(1));

    const toggle = view.container.querySelector<HTMLInputElement>(".desktop-update__toggle input");
    if (toggle === null) throw new Error("the Beta switch is missing");
    fireEvent.click(toggle);
    await waitFor(() => expect(shell.api.setReceiveBeta).toHaveBeenCalledWith(false));
  });

  it("locks the Beta switch while an update downloads or installs", async () => {
    const shell = bridge({
      ...idle,
      status: "available",
      availableVersion: "2026.12.0-beta.1",
      receiveBeta: true,
    });
    const view = render(() => <DesktopUpdateFooter />);
    await waitFor(() => expect(view.container.textContent).toContain("is available"));
    const toggle = () =>
      view.container.querySelector<HTMLInputElement>(".desktop-update__toggle input");
    if (toggle() === null) throw new Error("the Beta switch is missing");
    expect(toggle()?.disabled).toBe(false);

    flush(() =>
      shell.emit({
        ...idle,
        status: "downloading",
        availableVersion: "2026.12.0-beta.1",
        progress: 25,
        receiveBeta: true,
      }),
    );
    expect(toggle()?.disabled).toBe(true);

    flush(() =>
      shell.emit({
        ...idle,
        status: "installing",
        availableVersion: "2026.12.0-beta.1",
        progress: 100,
        receiveBeta: true,
      }),
    );
    expect(toggle()?.disabled).toBe(true);
    expect(shell.api.setReceiveBeta).not.toHaveBeenCalled();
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
      expect(view.container.querySelector(".inline-confirm__hint")?.textContent).toContain(
        "The current remote viewing or control session will disconnect.",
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

  it("names a nightly build as a test build", async () => {
    const shell = bridge({ ...idle, supported: false, reason: "nightly" });
    shell.api.check.mockResolvedValue({ ok: false, supported: false, reason: "nightly" });
    const view = render(() => <DesktopUpdateFooter />);
    await waitFor(() => expect(view.container.textContent).toContain("Neha v0.2.0"));

    fireEvent.click(button(view, "Check for updates"));
    await waitFor(() =>
      expect(view.container.textContent).toContain("Test builds do not update automatically"),
    );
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
});
