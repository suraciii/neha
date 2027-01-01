// Companion overlay, preferences, and updater IPC. Companion windows are gated
// to their own bundled document; preferences accept the trusted pages and a
// Space's main frame; updates are trusted-page-only.

const { CHANNELS } = require("../ipc-channels");

/** @typedef {import("electron").IpcMainInvokeEvent} IpcInvokeEvent */

/**
 * @param {import("./runtime").IpcRuntime} runtime
 */
function registerCompanionUpdaterIpc(runtime) {
  const {
    ctx,
    ipcMain,
    isSpaceMainFrameSender,
    isPreferenceSender,
    companionSenderRole,
    isCompanionUiSender,
    isCompanionActionAllowed,
    messageOf,
  } = runtime;

  // The language and time zone are this computer's settings, so only the
  // trusted pages and a Space's main frame may read or change them. A disk
  // failure is reported as a refusal instead of an uncaught IPC rejection.
  ipcMain.handle(CHANNELS.getPreferences, (/** @type {IpcInvokeEvent} */ event) => {
    if (!isPreferenceSender(/** @type {IpcInvokeEvent} */ event) && !isCompanionUiSender(event)) {
      return null;
    }
    return ctx.preferencesView();
  });

  // Desktop companion orb / quick bar IPC: strictly gated to trusted
  // `--neha-companion` `neha://ui` windows.
  ipcMain.handle(CHANNELS.companionState, (/** @type {IpcInvokeEvent} */ event) => {
    if (!isCompanionUiSender(event)) return null;
    return ctx.companionStateView?.() ?? null;
  });

  ipcMain.handle(
    CHANNELS.companionAction,
    (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ action) => {
      const role = companionSenderRole(event);
      if (role === null || !isCompanionActionAllowed(role, action)) return { ok: false };
      return ctx.handleCompanionAction?.(action) ?? { ok: false };
    },
  );

  // Space-to-shell companion snapshot + Settings preferences bridge.
  ipcMain.handle(
    CHANNELS.companionSnapshot,
    (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ snapshot) => {
      if (!isSpaceMainFrameSender(event)) return { ok: false };
      const key = ctx.keyOf(event.sender);
      if (key === null) return { ok: false };
      ctx.updateCompanionSnapshot?.(key, snapshot);
      return { ok: true };
    },
  );

  ipcMain.handle(CHANNELS.companionSettings, (/** @type {IpcInvokeEvent} */ event) => {
    if (!isPreferenceSender(event)) return null;
    return ctx.companionSettingsView?.() ?? null;
  });

  ipcMain.handle(
    CHANNELS.companionSettingsSet,
    (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ patch) => {
      if (!isPreferenceSender(event)) return { ok: false };
      try {
        return ctx.setCompanionSettings?.(patch) ?? { ok: false };
      } catch (error) {
        ctx.log("desktop companion settings could not be saved:", messageOf(error));
        return { ok: false };
      }
    },
  );

  ipcMain.handle(
    CHANNELS.setLocale,
    (
      /** @type {IpcInvokeEvent} */ event,
      /** @type {unknown} */ locale,
      /** @type {unknown} */ options,
    ) => {
      if (!isPreferenceSender(/** @type {IpcInvokeEvent} */ event)) return { ok: false };
      try {
        return ctx.setLocale(locale, options);
      } catch (error) {
        ctx.log("the interface language could not be saved:", messageOf(error));
        return { ok: false };
      }
    },
  );

  ipcMain.handle(
    CHANNELS.setTimeZone,
    (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ timeZone) => {
      if (!isPreferenceSender(/** @type {IpcInvokeEvent} */ event)) return { ok: false };
      try {
        return ctx.setTimeZone(timeZone);
      } catch (error) {
        ctx.log("the time zone could not be saved:", messageOf(error));
        return { ok: false };
      }
    },
  );

  ipcMain.handle(
    CHANNELS.setTheme,
    (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ theme) => {
      if (!isPreferenceSender(/** @type {IpcInvokeEvent} */ event)) return { ok: false };
      try {
        return ctx.setTheme(theme);
      } catch (error) {
        ctx.log("the interface theme could not be saved:", messageOf(error));
        return { ok: false };
      }
    },
  );

  // The shell update never crosses into a Space or deployment-root page.
  ipcMain.handle(CHANNELS.updaterState, (/** @type {IpcInvokeEvent} */ event) => {
    if (!ctx.isUpdaterSender(/** @type {IpcInvokeEvent} */ event)) return null;
    return ctx.desktopUpdater?.getState() ?? null;
  });

  ipcMain.handle(CHANNELS.updaterCheck, async (/** @type {IpcInvokeEvent} */ event) => {
    if (!ctx.isUpdaterSender(/** @type {IpcInvokeEvent} */ event) || !ctx.desktopUpdater)
      return { ok: false };
    return ctx.desktopUpdater.check({ manual: true });
  });

  ipcMain.handle(CHANNELS.updaterDownload, async (/** @type {IpcInvokeEvent} */ event) => {
    if (!ctx.isUpdaterSender(/** @type {IpcInvokeEvent} */ event) || !ctx.desktopUpdater)
      return { ok: false };
    return ctx.desktopUpdater.download();
  });

  ipcMain.handle(
    CHANNELS.updaterSetReceiveBeta,
    (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ enabled) => {
      if (!ctx.isUpdaterSender(/** @type {IpcInvokeEvent} */ event) || !ctx.desktopUpdater)
        return { ok: false };
      return ctx.desktopUpdater.setReceiveBeta(enabled === true);
    },
  );

  ipcMain.handle(
    CHANNELS.updaterSetAutoInstall,
    (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ enabled) => {
      if (!ctx.isUpdaterSender(/** @type {IpcInvokeEvent} */ event) || !ctx.desktopUpdater)
        return { ok: false };
      return ctx.desktopUpdater.setAutoInstall(enabled === true);
    },
  );

  ipcMain.handle(
    CHANNELS.updaterInstall,
    async (
      /** @type {IpcInvokeEvent} */ event,
      /** @type {{ confirmed?: unknown } | null | undefined} */ options,
    ) => {
      if (!ctx.isUpdaterSender(/** @type {IpcInvokeEvent} */ event) || !ctx.desktopUpdater)
        return { ok: false };
      return ctx.desktopUpdater.install({ confirmed: options?.confirmed === true });
    },
  );

  ipcMain.handle(CHANNELS.updaterDismiss, (/** @type {IpcInvokeEvent} */ event) => {
    if (!ctx.isUpdaterSender(/** @type {IpcInvokeEvent} */ event) || !ctx.desktopUpdater)
      return { ok: false };
    return ctx.desktopUpdater.dismiss();
  });

  ipcMain.handle(CHANNELS.updaterReleaseNotes, async (/** @type {IpcInvokeEvent} */ event) => {
    if (!ctx.isUpdaterSender(/** @type {IpcInvokeEvent} */ event) || !ctx.desktopUpdater)
      return { ok: false };
    try {
      return await ctx.desktopUpdater.openReleaseNotes();
    } catch (error) {
      return { ok: false, message: messageOf(error) };
    }
  });
}

module.exports = { registerCompanionUpdaterIpc };
