// Remote Access settings and phone pairing IPC. Only the trusted launcher's
// main frame and the Local Space's own main frame reach these handlers.

const { CHANNELS } = require("../ipc-channels");

/** @typedef {import("electron").IpcMainInvokeEvent} IpcInvokeEvent */

/**
 * @param {import("./runtime").IpcRuntime} runtime
 */
function registerRemoteAccessIpc(runtime) {
  const {
    ctx,
    ipcMain,
    selection,
    isTrustedUiSender,
    isSpaceMainFrameSender,
    senderFrameBelongsToSpace,
  } = runtime;

  // Remote Access belongs to the trusted launcher. Its probe runs here, in the
  // main process, and its configuration never crosses into a Space page.
  ipcMain.handle(CHANNELS.remoteAccess, (/** @type {IpcInvokeEvent} */ event) => {
    if (!isTrustedUiSender(/** @type {IpcInvokeEvent} */ event)) return null;
    return ctx.remoteAccessView();
  });

  ipcMain.handle(
    CHANNELS.remoteAccessSet,
    async (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ config) => {
      if (!isTrustedUiSender(/** @type {IpcInvokeEvent} */ event)) {
        return {
          ok: false,
          code: "remote_access.forbidden",
          message: "this page cannot change Remote Access",
        };
      }
      try {
        return await ctx.setRemoteAccess(config);
      } catch (error) {
        return {
          ok: false,
          code: "remote_access.save_failed",
          message:
            /** @type {{ message?: string }} */ (error)?.message ||
            "Remote Access could not be saved",
        };
      }
    },
  );

  ipcMain.handle(
    CHANNELS.remoteAccessTest,
    async (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ origin) => {
      if (!isTrustedUiSender(/** @type {IpcInvokeEvent} */ event))
        return { ok: false, reason: "invalid" };
      return ctx.testRemoteAccess(origin);
    },
  );

  // A trusted launcher's primary "Show phone pairing QR" action opens the
  // Local Space's pairing dialog through the same path as the native menu.
  ipcMain.handle(CHANNELS.remoteAccessShowPairing, async (/** @type {IpcInvokeEvent} */ event) => {
    if (!isTrustedUiSender(/** @type {IpcInvokeEvent} */ event)) {
      return { ok: false, code: "pairing.forbidden" };
    }
    try {
      const result = await ctx.connectPhoneFromMenu();
      if (!result || typeof result.ok !== "boolean") {
        return { ok: false, code: "pairing.open_failed" };
      }
      // A refusal already carries its code from the pairing path; a mock
      // or legacy answer without one still gets the operation-level code
      // instead of dropping it.
      if (result.ok === false && typeof result.code !== "string") {
        return { ...result, code: "pairing.open_failed" };
      }
      return result;
    } catch {
      return { ok: false, code: "pairing.open_failed" };
    }
  });

  // The Local Space page asks the shell to open Remote Access settings. Only
  // the Local Space's main frame may navigate the launcher; a Hosted Space or
  // a subframe of the Local Space is refused.
  ipcMain.handle(CHANNELS.spaceOpenRemoteAccess, (/** @type {IpcInvokeEvent} */ event) => {
    if (!isSpaceMainFrameSender(/** @type {IpcInvokeEvent} */ event)) return { ok: false };
    if (ctx.keyOf(event.sender) !== selection.LOCAL_KEY) return { ok: false };
    if (ctx.activeKey !== selection.LOCAL_KEY || ctx.rootActive) return { ok: false };
    if (!ctx.mainWindow || ctx.mainWindow.isDestroyed() || !ctx.mainWindow.isVisible()) {
      return { ok: false };
    }
    if (!senderFrameBelongsToSpace(/** @type {IpcInvokeEvent} */ event, selection.LOCAL_KEY))
      return { ok: false };
    ctx.showRemoteAccessSettings();
    return { ok: true };
  });
}

module.exports = { registerRemoteAccessIpc };
