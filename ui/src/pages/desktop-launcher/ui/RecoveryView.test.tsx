import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { LocalRecoveryView, SpaceEntry, SpacesBridge } from "@/shared/desktop";
import { setLocale, t } from "@/shared/i18n";
import { dateTimeLabel } from "@/shared/lib/format";
import { stubDesktopBridge } from "@/test/browserEnv";
import RecoveryView, { recoveryRequested } from "./RecoveryView";

const BACKUP_TIME = "2026-12-01T10:30:00.000Z";
const BACKUP_VERSION = "2026.11.1";

const remote: SpaceEntry = {
  key: "https://acme.example",
  label: "Acme",
  host: "acme.example",
  kind: "remote",
  active: false,
  waiting: 0,
  online: true,
};

function backupState(overrides: Partial<LocalRecoveryView> = {}): LocalRecoveryView {
  return {
    refused: true,
    backupAvailable: true,
    backupTimeIso: BACKUP_TIME,
    backupFromVersion: BACKUP_VERSION,
    restoring: false,
    ...overrides,
  };
}

interface BridgeOptions {
  state?: LocalRecoveryView | null;
  spaces?: SpaceEntry[];
  restore?: () => Promise<{ ok: boolean; code?: string }>;
  logs?: () => Promise<{ ok: boolean; code?: string }>;
  chooseLocal?: () => Promise<{ ok: boolean; code?: string }>;
}

function installBridge(options: BridgeOptions = {}) {
  const localRecoveryState = vi.fn(async () => options.state ?? backupState());
  const localRecoveryRestore = vi.fn(options.restore ?? (async () => ({ ok: true })));
  const localRecoveryOpenLogs = vi.fn(options.logs ?? (async () => ({ ok: true })));
  const chooseLocal = vi.fn(options.chooseLocal ?? (async () => ({ ok: true })));
  const errorOpenLauncher = vi.fn(async () => ({ ok: true }));
  stubDesktopBridge({
    chooseLocal,
    connectRemote: vi.fn(async () => ({ ok: true })),
    errorOpenLauncher,
    localRecoveryState,
    localRecoveryRestore,
    localRecoveryOpenLogs,
    platform: "linux",
  });
  const list = vi.fn(async () => ({ spaces: options.spaces ?? [], last: null }));
  (window as Window).nehaSpaces = {
    list,
    open: vi.fn(),
    add: vi.fn(),
    remove: vi.fn(),
    rename: vi.fn(),
    sync: vi.fn(),
    hostedRoot: vi.fn(),
    openYourSpaces: vi.fn(),
    close: vi.fn(),
    onChanged: vi.fn(() => () => {}),
  } as unknown as SpacesBridge;
  return {
    localRecoveryState,
    localRecoveryRestore,
    localRecoveryOpenLogs,
    chooseLocal,
    errorOpenLauncher,
  };
}

afterEach(() => {
  cleanup();
  delete (window as { nehaSpaces?: unknown }).nehaSpaces;
  flush(() => setLocale("en-US"));
  vi.restoreAllMocks();
});

describe("RecoveryView", () => {
  it("is requested by the recovery page query", () => {
    expect(recoveryRequested("?recovery=1&locale=zh-CN")).toBe(true);
    expect(recoveryRequested("?recovery=0")).toBe(false);
    expect(recoveryRequested("?locale=en-US")).toBe(false);
  });

  it("shows the backup and restores only after the person confirms the displayed scope", async () => {
    const bridge = installBridge({ spaces: [remote] });
    const view = render(() => <RecoveryView />);
    const restore = await waitFor(() => {
      const found = view.getByRole<HTMLButtonElement>("button", {
        name: t("desktop.recovery.restore"),
      });
      expect(found.disabled).toBe(false);
      return found;
    });
    expect(view.getByRole("heading", { level: 1 }).textContent).toBe(t("desktop.recovery.title"));
    expect(view.getByText(t("desktop.recovery.backupAvailable"))).toBeTruthy();
    expect(
      view.getByText(t("desktop.recovery.backupTime", { time: dateTimeLabel(BACKUP_TIME) })),
    ).toBeTruthy();
    expect(
      view.getByText(t("desktop.recovery.backupVersion", { version: BACKUP_VERSION })),
    ).toBeTruthy();
    expect(view.getByText(t("desktop.recovery.quarantineNote"))).toBeTruthy();
    await waitFor(() => expect(document.activeElement).toBe(restore));
    expect(bridge.localRecoveryRestore).not.toHaveBeenCalled();

    flush(() => fireEvent.click(restore));
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: t("common.cancel") })),
    );
    expect(view.getByText(t("desktop.recovery.restoreHint"))).toBeTruthy();
    expect(bridge.localRecoveryRestore).not.toHaveBeenCalled();

    flush(() =>
      fireEvent.click(view.getByRole("button", { name: t("desktop.recovery.restoreConfirm") })),
    );
    await waitFor(() =>
      expect(bridge.localRecoveryRestore).toHaveBeenCalledWith({
        hostRestore: false,
        backupTimeIso: BACKUP_TIME,
        backupFromVersion: BACKUP_VERSION,
      }),
    );
    await waitFor(() =>
      expect(
        view.getByRole<HTMLButtonElement>("button", { name: t("desktop.recovery.restore") })
          .disabled,
      ).toBe(false),
    );
    const openLogs = view.getByRole<HTMLButtonElement>("button", {
      name: t("desktop.recovery.openLogs"),
    });
    flush(() => fireEvent.click(openLogs));
    await waitFor(() => expect(bridge.localRecoveryOpenLogs).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(openLogs.disabled).toBe(false));
    flush(() =>
      fireEvent.click(view.getByRole("button", { name: t("desktop.recovery.switchSpace") })),
    );
    await waitFor(() => expect(bridge.errorOpenLauncher).toHaveBeenCalledTimes(1));
  });

  it("confirms that the Host scope is included when the Space list needs restoring", async () => {
    const bridge = installBridge({ state: backupState({ hostRestore: true }) });
    const view = render(() => <RecoveryView />);
    const restore = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: t("desktop.recovery.restore") }),
    );
    expect(view.getByText(t("desktop.recovery.hostRestoreNote"))).toBeTruthy();
    flush(() => fireEvent.click(restore));
    flush(() =>
      fireEvent.click(view.getByRole("button", { name: t("desktop.recovery.restoreConfirm") })),
    );
    await waitFor(() =>
      expect(bridge.localRecoveryRestore).toHaveBeenCalledWith({
        hostRestore: true,
        backupTimeIso: BACKUP_TIME,
        backupFromVersion: BACKUP_VERSION,
      }),
    );
  });

  it("cancels an armed restore without writing", async () => {
    const bridge = installBridge();
    const view = render(() => <RecoveryView />);
    const restore = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: t("desktop.recovery.restore") }),
    );
    flush(() => fireEvent.click(restore));
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: t("common.cancel") })),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: t("common.cancel") })));
    await waitFor(() =>
      expect(view.getByRole("button", { name: t("desktop.recovery.restore") })).toBeTruthy(),
    );
    expect(bridge.localRecoveryRestore).not.toHaveBeenCalled();
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.getByRole("button", { name: t("desktop.recovery.restore") }),
      ),
    );
  });

  it("offers Try again when the restored backup did not open", async () => {
    const bridge = installBridge({
      state: backupState({ error: "local_recovery.start_failed" }),
    });
    const view = render(() => <RecoveryView />);
    const retry = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: t("desktop.recovery.retry") }),
    );
    expect(view.queryByRole("button", { name: t("desktop.recovery.restore") })).toBeNull();
    expect(view.getByText(t("desktop.recovery.startFailed"))).toBeTruthy();
    flush(() => fireEvent.click(retry));
    await waitFor(() => expect(bridge.chooseLocal).toHaveBeenCalledTimes(1));
  });

  it("waits for an update after restoring instead of offering another restore", async () => {
    const bridge = installBridge({
      state: backupState({ error: "local_recovery.install_pending" }),
    });
    const view = render(() => <RecoveryView />);
    const retry = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: t("desktop.recovery.retry") }),
    );
    expect(view.queryByRole("button", { name: t("desktop.recovery.restore") })).toBeNull();
    expect(view.getByText(t("desktop.recovery.installPending"))).toBeTruthy();
    flush(() => fireEvent.click(retry));
    await waitFor(() => expect(bridge.chooseLocal).toHaveBeenCalledTimes(1));
  });

  it("does not restore when the Host is missing and the backup cannot restore it", async () => {
    installBridge({
      state: backupState({ hostBackupMissing: true, hostRestore: undefined }),
    });
    const view = render(() => <RecoveryView />);
    const restore = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: t("desktop.recovery.restore") }),
    );
    expect(restore.disabled).toBe(true);
    expect(view.getByText(t("desktop.recovery.hostBackupMissing"))).toBeTruthy();
  });

  it("offers retry and the logs folder when no automatic backup exists", async () => {
    const bridge = installBridge({
      state: { refused: true, backupAvailable: false, restoring: false },
    });
    const view = render(() => <RecoveryView />);
    const retry = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: t("desktop.recovery.retry") }),
    );
    expect(view.getByText(t("desktop.recovery.noBackup"))).toBeTruthy();
    expect(view.getByRole("button", { name: t("desktop.recovery.switchSpace") })).toBeTruthy();
    flush(() => fireEvent.click(retry));
    await waitFor(() => expect(bridge.chooseLocal).toHaveBeenCalledTimes(1));
  });

  it("keeps the retry error inline when the Local Space still refuses", async () => {
    const bridge = installBridge({
      state: { refused: true, backupAvailable: false, restoring: false },
      chooseLocal: async () => ({ ok: false, code: "local.start_failed" }),
    });
    const view = render(() => <RecoveryView />);
    const retry = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: t("desktop.recovery.retry") }),
    );
    flush(() => fireEvent.click(retry));
    await waitFor(() => expect(view.getByText(t("desktop.recovery.retryFailed"))).toBeTruthy());
    expect(view.queryByText(t("desktop.error.local"))).toBeNull();
    expect(bridge.chooseLocal).toHaveBeenCalledTimes(1);
    expect(bridge.localRecoveryState).toHaveBeenCalledTimes(2);
  });

  it("hides the Space switcher for a backup when only this computer exists", async () => {
    installBridge({ spaces: [] });
    const view = render(() => <RecoveryView />);
    await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: t("desktop.recovery.restore") }),
    );
    expect(view.queryByRole("button", { name: t("desktop.recovery.switchSpace") })).toBeNull();
  });

  it("reports a refused restore and keeps the page usable", async () => {
    const bridge = installBridge({
      restore: async () => ({ ok: false, code: "local_recovery.backup_changed" }),
    });
    const view = render(() => <RecoveryView />);
    const restore = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: t("desktop.recovery.restore") }),
    );
    flush(() => fireEvent.click(restore));
    flush(() =>
      fireEvent.click(view.getByRole("button", { name: t("desktop.recovery.restoreConfirm") })),
    );
    await waitFor(() => expect(view.getByText(t("desktop.recovery.backupChanged"))).toBeTruthy());
    expect(t("desktop.recovery.backupChanged")).not.toMatch(/reload/i);
    expect(bridge.localRecoveryRestore).toHaveBeenCalledTimes(1);
    await waitFor(() =>
      expect(
        view.getByRole<HTMLButtonElement>("button", { name: t("desktop.recovery.restore") })
          .disabled,
      ).toBe(false),
    );
  });

  it("describes changed backup and scope details without asking to reload", () => {
    expect(t("desktop.recovery.backupChanged")).not.toMatch(/reload/i);
    expect(t("desktop.recovery.scopeChanged")).not.toMatch(/reload/i);
    flush(() => setLocale("zh-CN"));
    expect(t("desktop.recovery.backupChanged")).not.toContain("重新加载");
    expect(t("desktop.recovery.scopeChanged")).not.toContain("重新加载");
  });

  it("renders the Chinese copy", async () => {
    installBridge({ spaces: [remote] });
    flush(() => setLocale("zh-CN"));
    const view = render(() => <RecoveryView />);
    await waitFor(() => expect(view.getByRole("button", { name: "恢复备份并打开" })).toBeTruthy());
    expect(view.getByRole("heading", { level: 1 }).textContent).toBe("Neha 已暂停打开本地 Space");
    expect(view.getByRole("button", { name: "打开日志文件夹" })).toBeTruthy();
    expect(view.getByRole("button", { name: "切换到其他 Space" })).toBeTruthy();
  });
});
