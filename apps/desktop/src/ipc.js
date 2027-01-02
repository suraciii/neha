// The shell's IPC surface.
//
// Every channel is authorized in its domain module against the view it came
// from: trusted launcher and Spaces pages, a Space's own narrow bridge, or a
// deployment root that gets nothing. This entry assembles the shared runtime
// and the five domain registrars; a handler only reads its arguments and calls
// ctx.

const helpers = require("./ipc/helpers");
const { createIpcRuntime } = require("./ipc/runtime");
const { registerSpacesIpc } = require("./ipc/spaces");
const { registerRemoteAccessIpc } = require("./ipc/remote-access");
const { registerDesktopPowerIpc } = require("./ipc/desktop-power");
const { registerWorkspaceFilesIpc } = require("./ipc/workspace-files");
const { registerComputerIpc } = require("./ipc/computer");
const { registerCompanionUpdaterIpc } = require("./ipc/companion-updater");

/**
 * @param {import("./shell-context").ShellDeps} deps
 */
function createIpc({ ctx, electron, lib }) {
  const runtime = createIpcRuntime({ ctx, electron, lib });

  function registerIpc() {
    registerSpacesIpc(runtime);
    registerRemoteAccessIpc(runtime);
    registerDesktopPowerIpc(runtime);
    registerWorkspaceFilesIpc(runtime);
    registerComputerIpc(runtime);
    registerCompanionUpdaterIpc(runtime);
  }

  return {
    clearOpenedFiles: runtime.clearOpenedFiles,
    isTrustedPage: runtime.isTrustedPage,
    isTrustedUiSender: runtime.isTrustedUiSender,
    isUpdaterSender: runtime.isUpdaterSender,
    keyOf: runtime.keyOf,
    openedFilesRoot: runtime.openedFilesRoot,
    pickerRoot: runtime.pickerRoot,
    registerIpc,
    rootForSender: runtime.rootForSender,
    showSpaceNotification: runtime.showSpaceNotification,
    workspaceMountProblem: runtime.workspaceMountProblem,
  };
}

module.exports = createIpc;
Object.assign(module.exports, {
  escapeReservedFileName: helpers.escapeReservedFileName,
  fitSafeFileName: helpers.fitSafeFileName,
  isSafeBotFolderName: helpers.isSafeBotFolderName,
  safeFileName: helpers.safeFileName,
  isValidFileId: helpers.isValidFileId,
  isOpenableFileName: helpers.isOpenableFileName,
  isPathInside: helpers.isPathInside,
  mountRootFor: helpers.mountRootFor,
  mountProblem: helpers.mountProblem,
  SAFE_OPEN_EXTENSIONS: helpers.SAFE_OPEN_EXTENSIONS,
});
