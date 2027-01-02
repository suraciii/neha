// Device-local desktop power settings IPC. Only the trusted launcher's main
// frame reaches these handlers; no Space page or phone can toggle a tier.

const { CHANNELS } = require("../ipc-channels");

/** @typedef {import("electron").IpcMainInvokeEvent} IpcInvokeEvent */

/**
 * @param {import("./runtime").IpcRuntime} runtime
 */
function registerDesktopPowerIpc(runtime) {
  const { ctx, ipcMain, isTrustedUiSender } = runtime;

  ipcMain.handle(CHANNELS.desktopPower, (/** @type {IpcInvokeEvent} */ event) => {
    if (!isTrustedUiSender(/** @type {IpcInvokeEvent} */ event)) return null;
    return ctx.desktopPowerView();
  });

  ipcMain.handle(
    CHANNELS.desktopPowerSet,
    (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ patch) => {
      if (!isTrustedUiSender(/** @type {IpcInvokeEvent} */ event)) {
        return {
          ok: false,
          code: "desktop_power.forbidden",
          message: "this page cannot change desktop power settings",
        };
      }
      try {
        return ctx.setDesktopPower(patch);
      } catch (error) {
        return {
          ok: false,
          code: "desktop_power.save_failed",
          message:
            /** @type {{ message?: unknown }} */ (error)?.message ||
            "Desktop power settings could not be saved.",
        };
      }
    },
  );
}

module.exports = { registerDesktopPowerIpc };
