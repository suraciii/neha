// Trusted launcher and Spaces picker IPC: the saved Space list, local start
// and recovery, deployment roots, and Space page notifications. Every handler
// authorizes its sender before touching the shell.

const { CHANNELS } = require("../ipc-channels");
const { validLocale } = require("../i18n");

/** @typedef {import("electron").IpcMainInvokeEvent} IpcInvokeEvent */

/**
 * @param {import("./runtime").IpcRuntime} runtime
 */
function registerSpacesIpc(runtime) {
  const {
    ctx,
    ipcMain,
    selection,
    messageOf,
    connectRemoteSpace,
    isRecoveryPageSender,
    isTrustedUiSender,
    showSpaceNotification,
    spaceKeyForMainFrame,
  } = runtime;

  ipcMain.handle(CHANNELS.hostedRoot, async (/** @type {IpcInvokeEvent} */ event) => {
    if (spaceKeyForMainFrame(event) === null) return null;
    return ctx.rootForSender(event.sender)?.root ?? null;
  });

  ipcMain.handle(CHANNELS.openYourSpaces, async (/** @type {IpcInvokeEvent} */ event) => {
    const source = spaceKeyForMainFrame(event) === null ? null : ctx.rootForSender(event.sender);
    if (source === null) {
      return {
        ok: false,
        code: "spaces.root.missing",
        message: "this page has no deployment root",
      };
    }
    try {
      await ctx.openRoot(source.root, `${source.root}/console`, source.key);
      return { ok: true };
    } catch (error) {
      return { ok: false, code: "spaces.root.open_failed", message: messageOf(error) };
    }
  });

  ipcMain.handle(CHANNELS.spacesRoot, (/** @type {IpcInvokeEvent} */ event) => {
    if (!isTrustedUiSender(event)) return null;
    return ctx.pickerRoot()?.root ?? null;
  });

  ipcMain.handle(CHANNELS.spacesOpenRoot, async (/** @type {IpcInvokeEvent} */ event) => {
    if (!isTrustedUiSender(event)) return { ok: false };
    const target = ctx.pickerRoot();
    if (target === null) {
      return {
        ok: false,
        code: "spaces.root.missing",
        message: "this app has no deployment root",
      };
    }
    try {
      await ctx.openRoot(target.root, `${target.root}/console`, target.key);
      ctx.closePicker();
      return { ok: true };
    } catch (error) {
      return { ok: false, code: "spaces.root.open_failed", message: messageOf(error) };
    }
  });

  ipcMain.handle(CHANNELS.chooseLocal, async (/** @type {IpcInvokeEvent} */ event) => {
    if (!isTrustedUiSender(event)) return { ok: false };
    try {
      // This machine is the Local Space's execution environment: opening the
      // Space always starts its Local Computer.
      await ctx.openLocalSpace();
      return { ok: true };
    } catch (error) {
      ctx.logLoadError("the local Space did not open", selection.LOCAL_KEY, error);
      void ctx.stopController(ctx.computerController(selection.LOCAL_KEY), { force: true });
      await ctx.stopSpace();
      ctx.resetLocalSpaceAddress();
      const fromRecovery = isRecoveryPageSender(event);
      if (ctx.localSpaceRecovery?.spaceRefused === true) {
        // A recovery page that is already open owns the refusal and shows
        // the returned error inline; only another trusted page navigates.
        if (!fromRecovery) ctx.showLocalRecovery();
      } else if (!fromRecovery) {
        await ctx.showLauncher();
        ctx.showLocalStartFailure(error);
      }
      return { ok: false, code: "local.start_failed", message: messageOf(error) };
    }
  });

  ipcMain.handle(
    CHANNELS.connectRemote,
    async (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ url) => {
      if (!isTrustedUiSender(event)) return { ok: false };
      // A Space whose root has no session signs in through the browser: the
      // shell's own view cannot finish a cross-origin provider redirect.
      return connectRemoteSpace(String(url));
    },
  );

  // The browser approval a remote sign-in waits on. The launcher learns the
  // outcome so it can explain a refusal; an approval replaces this page.
  ipcMain.handle(CHANNELS.remoteLoginWait, (/** @type {IpcInvokeEvent} */ event) => {
    if (!isTrustedUiSender(/** @type {IpcInvokeEvent} */ event)) return { status: "idle" };
    return ctx.waitRemoteLogin();
  });

  ipcMain.handle(CHANNELS.remoteLoginCancel, (/** @type {IpcInvokeEvent} */ event) => {
    if (!isTrustedUiSender(/** @type {IpcInvokeEvent} */ event)) return { status: "idle" };
    return ctx.cancelRemoteLogin();
  });

  // A trusted load-error page's two ways out. The page names no target: the
  // shell retries the Space or deployment root that failed, or returns to
  // the saved Space list.
  ipcMain.handle(CHANNELS.errorRetry, async (/** @type {IpcInvokeEvent} */ event) => {
    if (!isTrustedUiSender(/** @type {IpcInvokeEvent} */ event)) return { ok: false };
    try {
      return { ok: (await ctx.retryLoadError()) !== false };
    } catch (error) {
      return { ok: false, message: messageOf(error) };
    }
  });

  ipcMain.handle(CHANNELS.errorOpenLauncher, (/** @type {IpcInvokeEvent} */ event) => {
    if (!isTrustedUiSender(/** @type {IpcInvokeEvent} */ event)) return { ok: false };
    try {
      ctx.showLauncher();
      return { ok: true };
    } catch (error) {
      return { ok: false, message: messageOf(error) };
    }
  });

  // The trusted pages' list. A Space page never reaches these.
  ipcMain.handle(CHANNELS.spacesList, async (/** @type {IpcInvokeEvent} */ event) => {
    if (!isTrustedUiSender(event)) return { spaces: [], last: null };
    const answer = ctx.spaceEntries();
    void ctx.syncCatalog().then((/** @type {boolean} */ changed) => {
      if (changed) ctx.refreshSpaceLists();
    });
    return answer;
  });

  ipcMain.handle(
    CHANNELS.spacesOpen,
    async (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ key) => {
      if (!isTrustedUiSender(event)) return;
      ctx.closePicker();
      const target = String(key);
      try {
        await ctx.showSpace(target);
      } catch (error) {
        ctx.logLoadError("cannot open that Space", target, error);
        if (target === selection.LOCAL_KEY) {
          if (ctx.localSpaceRecovery?.spaceRefused === true) {
            ctx.showLocalRecovery();
          } else {
            ctx.showLocalStartFailure(error);
            await ctx.showLauncher();
          }
        } else {
          await ctx.showLauncher();
        }
      }
    },
  );

  ipcMain.handle(
    CHANNELS.spacesAdd,
    async (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ url) => {
      if (!isTrustedUiSender(event)) return { ok: false };
      // A request from the picker belongs to that open picker; one from the
      // launcher page keeps the shared path without picker ownership.
      const picker =
        ctx.pickerView && ctx.pickerView.webContents === event.sender ? ctx.pickerView : null;
      const pickerGeneration = ctx.pickerGeneration;
      const ownsPicker =
        picker === null
          ? null
          : () =>
              ctx.pickerOpen &&
              ctx.pickerView === picker &&
              ctx.pickerGeneration === pickerGeneration;
      const result = await connectRemoteSpace(String(url), ownsPicker);
      if (result.ok && (ownsPicker === null || ownsPicker())) {
        ctx.closePicker();
        ctx.installMenu();
      }
      return result;
    },
  );

  ipcMain.handle(
    CHANNELS.spacesRemove,
    async (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ key) => {
      if (!isTrustedUiSender(event)) return { ok: false };
      const result = await ctx.removeSpace(String(key));
      ctx.installMenu();
      return result;
    },
  );

  ipcMain.handle(
    CHANNELS.spacesRename,
    async (
      /** @type {IpcInvokeEvent} */ event,
      /** @type {unknown} */ key,
      /** @type {unknown} */ label,
    ) => {
      if (!isTrustedUiSender(event)) return { ok: false };
      const result = ctx.renameSpace(String(key), String(label ?? ""));
      ctx.installMenu();
      return result;
    },
  );

  ipcMain.handle(CHANNELS.spacesSync, async (/** @type {IpcInvokeEvent} */ event) => {
    if (!isTrustedUiSender(event)) return { ok: false };
    const changed = await ctx.syncCatalog(true);
    if (changed) ctx.refreshSpaceLists();
    return { ok: true, changed };
  });

  ipcMain.handle(CHANNELS.spacesClose, (/** @type {IpcInvokeEvent} */ event) => {
    if (!isTrustedUiSender(event)) return;
    ctx.closePicker();
  });

  // The trusted recovery page's three methods. They are only reachable from
  // the trusted launcher's main frame; a Space page, a deployment root, or a
  // subframe never receives them from the preload either.
  ipcMain.handle(CHANNELS.localRecoveryState, (/** @type {IpcInvokeEvent} */ event) => {
    if (!isTrustedUiSender(/** @type {IpcInvokeEvent} */ event)) return null;
    return ctx.localRecoveryState();
  });

  ipcMain.handle(
    CHANNELS.localRecoveryRestore,
    async (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ confirmation) => {
      if (!isTrustedUiSender(/** @type {IpcInvokeEvent} */ event)) {
        return { ok: false, code: "local_recovery.forbidden" };
      }
      try {
        return await ctx.restoreLocalSpaceBackup(confirmation);
      } catch (error) {
        ctx.log("the Local Space backup could not be restored:", messageOf(error));
        return { ok: false, code: "local_recovery.restore_failed" };
      }
    },
  );

  ipcMain.handle(CHANNELS.localRecoveryOpenLogs, async (/** @type {IpcInvokeEvent} */ event) => {
    if (!isTrustedUiSender(/** @type {IpcInvokeEvent} */ event)) {
      return { ok: false, code: "local_recovery.forbidden" };
    }
    try {
      return await ctx.openLogsFolder();
    } catch {
      return { ok: false, code: "local_recovery.logs_failed" };
    }
  });

  // A Space page's own narrow methods.
  ipcMain.handle(
    CHANNELS.spaceOpenPicker,
    (
      /** @type {IpcInvokeEvent} */ event,
      /** @type {{ x: number, y: number, height?: number } | null | undefined} */ rect,
      /** @type {unknown} */ locale,
    ) => {
      const key = spaceKeyForMainFrame(event);
      if (key === null) return;
      if (ctx.pickerOpen) {
        ctx.closePicker();
        return;
      }
      const anchor =
        rect && Number.isFinite(rect.x) && Number.isFinite(rect.y)
          ? {
              x: Math.round(rect.x),
              y: Math.round(rect.y),
              height:
                typeof rect.height === "number" && Number.isFinite(rect.height)
                  ? Math.round(rect.height)
                  : 0,
            }
          : null;
      const safeLocale = validLocale(locale);
      void ctx.openPicker(anchor, safeLocale);
    },
  );

  ipcMain.handle(CHANNELS.spaceLabel, (/** @type {IpcInvokeEvent} */ event) => {
    const key = spaceKeyForMainFrame(event);
    if (key === null) return "";
    return ctx.labelFor(key);
  });

  // A Space page asks for a native notification about its own Space. The
  // payload carries a name and what happened, never work content; the page
  // already applied the User's mutes.
  ipcMain.handle(
    CHANNELS.spaceNotify,
    (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ payload) => {
      const key = spaceKeyForMainFrame(event);
      if (key === null) return;
      const multiSpace = (ctx.spaceEntries?.()?.spaces?.length ?? ctx.spaces.size) > 1;
      const spaceLabel =
        multiSpace && (ctx.rootActive || key !== ctx.activeKey) ? ctx.labelFor(key) : "";
      showSpaceNotification(key, payload, spaceLabel ? { spaceLabel } : undefined);
    },
  );
}

module.exports = { registerSpacesIpc };
