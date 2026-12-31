// The desktop shell's windows, views, and navigation.
//
// One window hosts a view per page: the launcher, a Space, the picker, and the
// deployment root. This composition entry wires the window state, permissions,
// errors, views, picker, shell, and Space/Root switching modules; their union
// is the shell surface the composition root assigns to ctx.

const policies = require("./windows/policies");
const { createWindowState } = require("./windows/state");
const { createWindowPermissions } = require("./windows/permissions");
const { createWindowErrors } = require("./windows/errors");
const { createWindowViews } = require("./windows/views");
const { createWindowContextMenu } = require("./windows/context-menu");
const { createWindowPicker } = require("./windows/picker");
const { createWindowShell } = require("./windows/shell");
const { createWindowSpaces } = require("./windows/spaces");

/** @typedef {import("./windows/policies").SpaceEntry} SpaceEntry */
/** @typedef {import("./windows/policies").ViewLike} ViewLike */
/** @typedef {import("./windows/policies").MediaRequestDecision} MediaRequestDecision */
/** @typedef {import("./windows/policies").MediaCheckDecision} MediaCheckDecision */
/** @typedef {import("./windows/policies").ClipboardWriteDecision} ClipboardWriteDecision */

/**
 * @param {import("./shell-context").ShellDeps} deps
 */
function createWindows({ ctx, electron, lib }) {
  const api = {};
  const state = createWindowState(ctx);
  const permissions = createWindowPermissions({ ctx, electron, lib });
  const errors = createWindowErrors({ ctx, electron, lib, api });
  const contextMenu = createWindowContextMenu({ ctx, electron, lib });
  const views = createWindowViews({
    ctx,
    electron,
    lib,
    state,
    permissions,
    errors,
    contextMenu,
    api,
  });
  const picker = createWindowPicker({ ctx, electron, lib });
  const shell = createWindowShell({ ctx, electron, lib, state, permissions, api });
  const spaces = createWindowSpaces({ ctx, electron, lib, state, api });

  Object.assign(api, {
    activeView: views.activeView,
    clearLoadError: errors.clearLoadError,
    clearLoadErrorFor: errors.clearLoadErrorFor,
    clearRootLoadError: errors.clearRootLoadError,
    goBack: views.goBack,
    goForward: views.goForward,
    loadErrorShowingFor: errors.loadErrorShowingFor,
    notifyWindowHidden: views.notifyWindowHidden,
    rekeySpace: spaces.rekeySpace,
    rootLoadErrorShowing: errors.rootLoadErrorShowing,
  });

  return {
    activeView: views.activeView,
    allViews: views.allViews,
    applyWindowTitle: shell.applyWindowTitle,
    attach: views.attach,
    clearSpaceCookies: spaces.clearSpaceCookies,
    clearActiveSpace: shell.clearActiveSpace,
    clearRootReturnKey: shell.clearRootReturnKey,
    closePicker: picker.closePicker,
    createView: views.createView,
    createWindow: shell.createWindow,
    evictBeyondCap: spaces.evictBeyondCap,
    goBack: views.goBack,
    goForward: views.goForward,
    isAllowedExternalLink: policies.isAllowedExternalLink,
    layout: picker.layout,
    liveView: views.liveView,
    navigationAllowed: views.navigationAllowed,
    notePage: views.notePage,
    openPicker: picker.openPicker,
    openRoot: spaces.openRoot,
    openRootHandoff: spaces.openRootHandoff,
    pickerBounds: picker.shellPickerBounds,
    pushAttention: shell.pushAttention,
    refreshPicker: picker.refreshPicker,
    refreshSpaceLists: spaces.refreshSpaceLists,
    rekeySpace: spaces.rekeySpace,
    reloadActiveView: spaces.reloadActiveView,
    removeView: views.removeView,
    returnToRootSpace: spaces.returnToRootSpace,
    returnToRootSpaceAt: spaces.returnToRootSpaceAt,
    retryLoadError: spaces.retryLoadError,
    setSpaceVoiceActive: views.setSpaceVoiceActive,
    setOnline: views.setOnline,
    setPickerLocale: picker.setPickerLocale,
    settleEntry: views.settleEntry,
    showLauncher: shell.showLauncher,
    showLocalRecovery: shell.showLocalRecovery,
    showMainWindow: shell.showMainWindow,
    showRemoteAccessSettings: shell.showRemoteAccessSettings,
    showSpace: spaces.showSpace,
    spaceEntries: spaces.spaceEntries,
    watchTitle: views.watchTitle,
  };
}

module.exports = Object.assign(createWindows, {
  DARK_WINDOW_GROUND: policies.DARK_WINDOW_GROUND,
  ERROR_PAGE_PALETTE: policies.ERROR_PAGE_PALETTE,
  LIGHT_WINDOW_GROUND: policies.LIGHT_WINDOW_GROUND,
  WINDOW_HIDDEN_EVENT: policies.WINDOW_HIDDEN_EVENT,
  audioOnlyMediaTypes: policies.audioOnlyMediaTypes,
  clipboardWriteAllowed: policies.clipboardWriteAllowed,
  escapeHtml: policies.escapeHtml,
  initialLoadUrl: policies.initialLoadUrl,
  isAllowedExternalLink: policies.isAllowedExternalLink,
  isAllowedMailto: policies.isAllowedMailto,
  isCompanionBarUrl: policies.isCompanionBarUrl,
  isInternalViewLink: policies.isInternalViewLink,
  isLoopbackHostname: policies.isLoopbackHostname,
  launcherPageUrl: policies.launcherPageUrl,
  loadErrorPage: policies.loadErrorPage,
  mediaCheckAllowed: policies.mediaCheckAllowed,
  mediaRequestAllowed: policies.mediaRequestAllowed,
  permissionOrigin: policies.permissionOrigin,
  permissionRequesterOrigin: policies.permissionRequesterOrigin,
  pickerBounds: policies.pickerBounds,
  pickerPageUrl: policies.pickerPageUrl,
});
