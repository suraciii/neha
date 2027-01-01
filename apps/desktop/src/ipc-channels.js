// The IPC channels the shell and its pages share.
//
// The main process and every preload bridge name a channel from this table, so
// a handler and its caller cannot drift apart unnoticed. The sandboxed preload
// cannot require a local module, so `preload.js` keeps the same names as
// literals; `test/ipc-channels.test.js` fails when the two lists differ.
const CHANNELS = Object.freeze({
  // The trusted launcher and the Spaces picker.
  chooseLocal: "desktop:choose-local",
  connectRemote: "desktop:connect-remote",
  // A remote Space sign-in that the system browser finishes. The launcher
  // waits for the outcome and can stop waiting; a Space page never sees these.
  remoteLoginWait: "desktop:remote-login-wait",
  remoteLoginCancel: "desktop:remote-login-cancel",
  // A trusted load-error page's two exits. The page names no target: the
  // shell retries the Space or deployment root that failed, or returns to the
  // saved Space list.
  errorRetry: "desktop:error-retry",
  errorOpenLauncher: "desktop:error-open-launcher",
  // A trusted recovery page's status, restore request, and log-folder exit.
  // The page names no path and no backup; the shell owns both.
  localRecoveryState: "desktop:local-recovery-state",
  localRecoveryRestore: "desktop:local-recovery-restore",
  localRecoveryOpenLogs: "desktop:local-recovery-open-logs",
  // Remote Access is configured only from a trusted `neha:` page. The probe
  // runs in the main process; a Space page never sees any of the three.
  remoteAccess: "desktop:remote-access",
  remoteAccessSet: "desktop:remote-access-set",
  remoteAccessTest: "desktop:remote-access-test",
  // A trusted launcher asks the shell to open the Local Space's Connect phone
  // dialog through the same path as the native menu.
  remoteAccessShowPairing: "desktop:remote-access-show-pairing",
  // The shell tells an open trusted launcher that a save or the native
  // Turn off changed the settings; the page re-reads `remoteAccess()`.
  remoteAccessChanged: "desktop:remote-access-changed",
  // Device-local power switches and the live state the trusted launcher
  // reads. No Space page or phone can reach these.
  desktopPower: "desktop:desktop-power",
  desktopPowerSet: "desktop:desktop-power-set",
  desktopPowerChanged: "desktop:desktop-power-changed",
  spacesRoot: "desktop:spaces-root",
  spacesOpenRoot: "desktop:spaces-open-root",
  spacesList: "desktop:spaces-list",
  spacesOpen: "desktop:spaces-open",
  spacesAdd: "desktop:spaces-add",
  spacesRemove: "desktop:spaces-remove",
  spacesRename: "desktop:spaces-rename",
  spacesSync: "desktop:spaces-sync",
  spacesClose: "desktop:spaces-close",
  spacesChanged: "desktop:spaces-changed",
  spacesLayout: "desktop:spaces-layout",

  // A Space page's narrow bridge.
  spaceOpenPicker: "desktop:space-open-picker",
  spaceLabel: "desktop:space-label",
  spaceAttention: "desktop:space-attention",
  hostedRoot: "desktop:hosted-root",
  openYourSpaces: "desktop:open-your-spaces",
  localComputerConnect: "desktop:local-computer-connect",
  localComputerRetry: "desktop:local-computer-retry",
  localComputerStatus: "desktop:local-computer-status",
  localComputerId: "desktop:local-computer-id",
  localComputerState: "desktop:local-computer-state",
  // A Space page's native folder picker. The main process authorizes the
  // Space on every call.
  pickLocalFolder: "desktop:pick-local-folder",
  // A Space page's narrow Workspace and File bridge. The main process
  // authorizes every call against the page's own Space.
  openLocalWorkspace: "desktop:open-local-workspace",
  verifyDroppedFolder: "desktop:verify-dropped-folder",
  verifyDroppedFile: "desktop:verify-dropped-file",
  openSpaceFile: "desktop:open-space-file",
  saveSpaceFileAs: "desktop:save-space-file-as",
  saveSpaceExportAs: "desktop:save-space-export-as",
  saveChatExportAs: "desktop:save-chat-export-as",
  // A Space page's native notification and the shell's open request back.
  spaceNotify: "desktop:space-notify",
  notificationOpen: "desktop:notification-open",
  // The shell asks the Local Space page to open its Connect phone dialog.
  spaceOpenPhoneConnect: "desktop:space-open-phone-connect",
  // The shell asks a Space page to open Settings -> Computers -> Add.
  spaceOpenAddComputer: "desktop:space-open-add-computer",
  // The Local Space page asks the shell to open Remote Access settings; a
  // Hosted Space or subframe never reaches it.
  spaceOpenRemoteAccess: "desktop:space-open-remote-access",

  // The shell's language, time-zone, and theme preferences, shared by the
  // trusted pages and every Space page; a broadcast tells open pages that they
  // changed.
  getPreferences: "desktop:get-preferences",
  setLocale: "desktop:set-locale",
  setTimeZone: "desktop:set-time-zone",
  setTheme: "desktop:set-theme",
  preferencesChanged: "desktop:preferences-changed",

  // The desktop companion orb and quick composer windows, plus the narrow
  // bridge a Space page uses to report Bot state and configure companion
  // preferences.
  companionState: "desktop:companion-state",
  companionChanged: "desktop:companion-changed",
  companionAction: "desktop:companion-action",
  companionSnapshot: "desktop:companion-snapshot",
  companionCommand: "desktop:companion-command",
  companionSettings: "desktop:companion-settings",
  companionSettingsSet: "desktop:companion-settings-set",
  companionSettingsChanged: "desktop:companion-settings-changed",

  // The shell's updater.
  updaterState: "updater:state",
  updaterCheck: "updater:check",
  updaterDownload: "updater:download",
  updaterSetReceiveBeta: "updater:receive-beta",
  updaterSetAutoInstall: "updater:set-auto-install",
  updaterInstall: "updater:install",
  updaterDismiss: "updater:dismiss",
  updaterReleaseNotes: "updater:release-notes",
  updaterChanged: "updater:changed",
});

module.exports = { CHANNELS };
