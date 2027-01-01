// The shell's page bridges.
//
// Generated from src/ipc-channels.js by scripts/generate-preload.mjs. Edit
// src/preload.template.js or the shared table, then run pnpm run channels.
//
// The launcher and the Spaces picker are the shell's own pages, so they may read
// the saved Space list, act on it, and update the shell. A Space page gets only
// its own narrow methods: it can ask for the picker, open its own working
// directory or Files, learn its own label, hear how much work waits elsewhere,
// and open its deployment's Your Spaces page. A root page gets no bridge. Every
// call is authorized again in the main process against the view it came from.
const { contextBridge, ipcRenderer, webUtils } = require("electron");

// The channel names come from the shared table at generation time: a sandboxed
// preload cannot require a local module, so scripts/generate-preload.mjs writes
// this map into the file and desktop-check regenerates it.
const CHANNELS = Object.freeze({
  chooseLocal: "desktop:choose-local",
  connectRemote: "desktop:connect-remote",
  remoteLoginWait: "desktop:remote-login-wait",
  remoteLoginCancel: "desktop:remote-login-cancel",
  errorRetry: "desktop:error-retry",
  errorOpenLauncher: "desktop:error-open-launcher",
  localRecoveryState: "desktop:local-recovery-state",
  localRecoveryRestore: "desktop:local-recovery-restore",
  localRecoveryOpenLogs: "desktop:local-recovery-open-logs",
  remoteAccess: "desktop:remote-access",
  remoteAccessSet: "desktop:remote-access-set",
  remoteAccessTest: "desktop:remote-access-test",
  remoteAccessShowPairing: "desktop:remote-access-show-pairing",
  remoteAccessChanged: "desktop:remote-access-changed",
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
  pickLocalFolder: "desktop:pick-local-folder",
  openLocalWorkspace: "desktop:open-local-workspace",
  verifyDroppedFolder: "desktop:verify-dropped-folder",
  verifyDroppedFile: "desktop:verify-dropped-file",
  openSpaceFile: "desktop:open-space-file",
  saveSpaceFileAs: "desktop:save-space-file-as",
  saveSpaceExportAs: "desktop:save-space-export-as",
  saveChatExportAs: "desktop:save-chat-export-as",
  spaceNotify: "desktop:space-notify",
  notificationOpen: "desktop:notification-open",
  spaceOpenPhoneConnect: "desktop:space-open-phone-connect",
  spaceOpenAddComputer: "desktop:space-open-add-computer",
  spaceOpenRemoteAccess: "desktop:space-open-remote-access",
  getPreferences: "desktop:get-preferences",
  setLocale: "desktop:set-locale",
  setTimeZone: "desktop:set-time-zone",
  setTheme: "desktop:set-theme",
  preferencesChanged: "desktop:preferences-changed",
  companionState: "desktop:companion-state",
  companionChanged: "desktop:companion-changed",
  companionAction: "desktop:companion-action",
  companionSnapshot: "desktop:companion-snapshot",
  companionCommand: "desktop:companion-command",
  companionSettings: "desktop:companion-settings",
  companionSettingsSet: "desktop:companion-settings-set",
  companionSettingsChanged: "desktop:companion-settings-changed",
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

/**
 * The Remote Access settings a trusted page sends for one save.
 * @typedef {{
 *   enabled?: unknown,
 *   externalOrigin?: unknown,
 *   port?: unknown,
 *   preventSleep?: unknown,
 *   trustedProxies?: unknown,
 *   mode?: unknown,
 *   relayUrl?: unknown,
 *   relayToken?: unknown,
 *   clearRelayToken?: unknown,
 *   direct?: unknown,
 *   directRelayUrl?: unknown,
 *   directCaSha256?: unknown,
 * }} RemoteAccessInput
 *
 * @typedef {{ keepAwake?: unknown, preventAutoLock?: unknown }} DesktopPowerInput
 * @typedef {{ initial?: unknown }} LocaleOptions
 * @typedef {{ title?: unknown, body?: unknown, chat?: unknown, message?: unknown, thread?: unknown }} NotifyPayload
 * @typedef {{ hostRestore?: unknown, backupTimeIso?: unknown, backupFromVersion?: unknown }} LocalRecoveryConfirmationInput
 *
 * The launcher's bridge. Every call is authorized again in the main process.
 * @typedef {{
 *   chooseLocal: () => Promise<unknown>,
 *   connectRemote: (url: unknown) => Promise<unknown>,
 *   waitRemoteLogin: () => Promise<unknown>,
 *   cancelRemoteLogin: () => Promise<unknown>,
 *   errorRetry: () => Promise<unknown>,
 *   errorOpenLauncher: () => Promise<unknown>,
 *   localRecoveryState: () => Promise<unknown>,
 *   localRecoveryRestore: (confirmation?: LocalRecoveryConfirmationInput) => Promise<unknown>,
 *   localRecoveryOpenLogs: () => Promise<unknown>,
 *   remoteAccess: () => Promise<unknown>,
 *   setRemoteAccess: (config: RemoteAccessInput) => Promise<unknown>,
 *   testRemoteAccess: (origin?: unknown) => Promise<unknown>,
 *   showPhonePairing: () => Promise<unknown>,
 *   onRemoteAccessChanged: (callback: (view: unknown) => void) => () => void,
 *   desktopPower: () => Promise<unknown>,
 *   setDesktopPower: (patch: DesktopPowerInput) => Promise<unknown>,
 *   onDesktopPowerChanged: (callback: (view: unknown) => void) => () => void,
 *   getPreferences: () => Promise<unknown>,
 *   setLocale: (locale: unknown, options?: LocaleOptions) => Promise<unknown>,
 *   setTimeZone: (timeZone: unknown) => Promise<unknown>,
 *   setTheme: (theme: unknown) => Promise<unknown>,
 *   onPreferencesChanged: (callback: (preferences: unknown) => void) => () => void,
 *   platform: string,
 * }} TrustedDesktopBridge
 *
 * The trusted Spaces picker's bridge.
 * @typedef {{
 *   list: () => Promise<unknown>,
 *   open: (key: unknown) => Promise<unknown>,
 *   add: (url: unknown) => Promise<unknown>,
 *   remove: (key: unknown) => Promise<unknown>,
 *   rename: (key: unknown, label: unknown) => Promise<unknown>,
 *   sync: () => Promise<unknown>,
 *   hostedRoot: () => Promise<unknown>,
 *   openYourSpaces: () => Promise<unknown>,
 *   close: () => Promise<unknown>,
 *   onChanged: (callback: () => void) => () => void,
 *   onLayout: (callback: (layout: unknown) => void) => () => void,
 * }} TrustedSpacesBridge
 *
 * The trusted updater pane's bridge.
 * @typedef {{
 *   state: () => Promise<unknown>,
 *   check: () => Promise<unknown>,
 *   download: () => Promise<unknown>,
 *   setReceiveBeta: (enabled: unknown) => Promise<unknown>,
 *   setAutoInstall: (enabled: unknown) => Promise<unknown>,
 *   install: (confirmed?: boolean) => Promise<unknown>,
 *   dismiss: () => Promise<unknown>,
 *   openReleaseNotes: () => Promise<unknown>,
 *   onChanged: (callback: (state: unknown) => void) => () => void,
 * }} TrustedUpdaterBridge
 *
 * A Space page's narrow bridge.
 * @typedef {{
 *   isLocalSpace: boolean,
 *   openSpaces: (rect: unknown, locale: unknown) => Promise<unknown>,
 *   getSpaceLabel: () => Promise<unknown>,
 *   localComputerId: (candidateId: unknown) => Promise<unknown>,
 *   pairLocalComputer: () => Promise<unknown>,
 *   retryLocalComputer: () => Promise<unknown>,
 *   localComputerStatus: () => Promise<unknown>,
 *   pickLocalFolder: () => Promise<unknown>,
 *   openLocalWorkspace: (botFolder?: unknown) => Promise<unknown>,
 *   resolveDroppedFolderPath: (file: File) => Promise<string | null>,
 *   resolveDroppedFilePath: (file: File) => Promise<string | null>,
 *   openSpaceFile: (fileId: unknown, fileName: unknown) => Promise<unknown>,
 *   saveSpaceFileAs: (fileId: unknown, fileName: unknown) => Promise<unknown>,
 *   saveSpaceExportAs: (fileName: unknown) => Promise<unknown>,
 *   saveChatExportAs: (chatId: unknown, fileName: unknown) => Promise<unknown>,
 *   onLocalComputerState: (callback: (payload: unknown) => void) => () => void,
 *   notify: (payload: NotifyPayload | null | undefined) => void,
 *   onNotificationOpen: (callback: (target: unknown) => void) => () => void,
 *   hostedRoot: () => Promise<unknown>,
 *   openYourSpaces: () => Promise<unknown>,
 *   onOpenPhoneConnect: (callback: () => void) => () => void,
 *   onAddComputerRequest: (callback: () => void) => () => void,
 *   spaceOpenRemoteAccess: () => Promise<unknown>,
 *   onSpaceAttention: (callback: (payload: unknown) => void) => () => void,
 *   getPreferences: () => Promise<unknown>,
 *   setLocale: (locale: unknown, options?: LocaleOptions) => Promise<unknown>,
 *   setTimeZone: (timeZone: unknown) => Promise<unknown>,
 *   setTheme: (theme: unknown) => Promise<unknown>,
 *   onPreferencesChanged: (callback: (preferences: unknown) => void) => () => void,
 *   reportCompanionSnapshot: (snapshot: unknown) => Promise<unknown>,
 *   onCompanionCommand: (callback: (command: unknown) => void) => () => void,
 *   getCompanionSettings: () => Promise<unknown>,
 *   setCompanionSettings: (patch: unknown) => Promise<unknown>,
 *   onCompanionSettingsChanged: (callback: (settings: unknown) => void) => () => void,
 * }} SpaceDesktopBridge
 *
 * The trusted desktop companion orb / quick bar bridge.
 * @typedef {{
 *   getState: () => Promise<unknown>,
 *   onState: (callback: (state: unknown) => void) => () => void,
 *   act: (action: unknown) => Promise<unknown>,
 *   getPreferences: () => Promise<unknown>,
 *   onPreferencesChanged: (callback: (preferences: unknown) => void) => () => void,
 *   platform: string,
 * }} CompanionBridge
 */

/**
 * Wraps a page callback as an ipcRenderer listener, dropping the event argument
 * and typing the payload the channel carries.
 * @template T
 * @param {(payload: T) => void} callback
 * @returns {(event: unknown, payload: T) => void}
 */
function channelListener(callback) {
  return (_event, payload) => callback(payload);
}

const pageKind = process.argv.includes("--neha-root")
  ? "root"
  : process.argv.includes("--neha-companion")
    ? "companion"
    : process.argv.includes("--neha-space")
      ? "space"
      : "trusted";

if (pageKind === "companion" && window.location.protocol === "neha:") {
  contextBridge.exposeInMainWorld(
    "nehaCompanion",
    /** @type {CompanionBridge} */ ({
      getState: () => ipcRenderer.invoke(CHANNELS.companionState),
      onState: (callback) => {
        const listener = channelListener(callback);
        ipcRenderer.on(CHANNELS.companionChanged, listener);
        return () => ipcRenderer.removeListener(CHANNELS.companionChanged, listener);
      },
      act: (action) => ipcRenderer.invoke(CHANNELS.companionAction, action),
      getPreferences: () => ipcRenderer.invoke(CHANNELS.getPreferences),
      onPreferencesChanged: (callback) => {
        const listener = channelListener(callback);
        ipcRenderer.on(CHANNELS.preferencesChanged, listener);
        return () => ipcRenderer.removeListener(CHANNELS.preferencesChanged, listener);
      },
      platform: process.platform,
    }),
  );
} else if (pageKind === "trusted" && window.location.protocol === "neha:") {
  contextBridge.exposeInMainWorld(
    "nehaDesktop",
    /** @type {TrustedDesktopBridge} */ ({
    // Opening the Local Space always starts this machine's Local Computer;
    // there is no separate opt-in.
    chooseLocal: () => ipcRenderer.invoke(CHANNELS.chooseLocal),
    connectRemote: (url) => ipcRenderer.invoke(CHANNELS.connectRemote, String(url)),
    // A remote Space whose sign-in needs the browser resolves only after the
    // person approves there; the launcher shows that wait and can cancel it.
    waitRemoteLogin: () => ipcRenderer.invoke(CHANNELS.remoteLoginWait),
    cancelRemoteLogin: () => ipcRenderer.invoke(CHANNELS.remoteLoginCancel),
    // A trusted load-error page can retry the page that failed or return to
    // the saved Space list. The main process owns the failed target.
    errorRetry: () => ipcRenderer.invoke(CHANNELS.errorRetry),
    errorOpenLauncher: () => ipcRenderer.invoke(CHANNELS.errorOpenLauncher),
    // The trusted Local Space recovery page reads a sanitized status, asks
    // the shell to restore the pre-update backup, and opens the logs folder.
    // A Space page, a deployment root, and a companion never receive these.
    localRecoveryState: () => ipcRenderer.invoke(CHANNELS.localRecoveryState),
    // The confirmation repeats the backup and scope the page showed, so the
    // main process can refuse when either changed before the restore ran.
    localRecoveryRestore: (confirmation) =>
      ipcRenderer.invoke(
        CHANNELS.localRecoveryRestore,
        confirmation !== null && typeof confirmation === "object"
          ? {
              hostRestore: confirmation.hostRestore === true,
              ...(typeof confirmation.backupTimeIso === "string"
                ? { backupTimeIso: confirmation.backupTimeIso }
                : {}),
              ...(typeof confirmation.backupFromVersion === "string"
                ? { backupFromVersion: confirmation.backupFromVersion }
                : {}),
            }
          : undefined,
      ),
    localRecoveryOpenLogs: () => ipcRenderer.invoke(CHANNELS.localRecoveryOpenLogs),
    // Remote Access is a Local Space setting the trusted launcher owns. The
    // probe runs in the main process; a Space page never receives these.
    remoteAccess: () => ipcRenderer.invoke(CHANNELS.remoteAccess),
    setRemoteAccess: (config) => {
      /** @type {Record<string, unknown>} */
      const payload = {
        enabled: config?.enabled === true,
        externalOrigin: typeof config?.externalOrigin === "string" ? config.externalOrigin : "",
        port: config?.port,
        // Undefined leaves the saved list in place; the main process falls
        // back to the previous value instead of forcing an empty list.
        trustedProxies:
          config?.trustedProxies === undefined
            ? undefined
            : String(config.trustedProxies),
      };
      // An older page omits mode and relayUrl; leaving them off keeps the
      // legacy proxy payload. A new invite token is write-only and only
      // crosses when the page passes a string; clearing the saved token is a
      // write-only boolean request that only crosses when explicitly true.
      // Omitting preventSleep keeps the saved local keep-awake tier.
      if (config?.preventSleep !== undefined) {
        payload.preventSleep = config.preventSleep !== false;
      }
      if (typeof config?.mode === "string") payload.mode = config.mode;
      if (typeof config?.relayUrl === "string") payload.relayUrl = config.relayUrl;
      if (typeof config?.relayToken === "string") payload.relayToken = config.relayToken;
      if (config?.clearRelayToken === true) payload.clearRelayToken = true;
      // Direct access and its optional relay are the same kind of setting.
      // Both are public addresses, never secrets. An older page omits them,
      // which leaves the saved switch and relay in place; an empty relay
      // address is a real value and crosses as one.
      if (config?.direct !== undefined) payload.direct = config.direct === true;
      if (typeof config?.directRelayUrl === "string") {
        payload.directRelayUrl = config.directRelayUrl;
      }
      if (typeof config?.directCaSha256 === "string") {
        payload.directCaSha256 = config.directCaSha256;
      }
      return ipcRenderer.invoke(CHANNELS.remoteAccessSet, payload);
    },
    testRemoteAccess: (origin) =>
      ipcRenderer.invoke(
        CHANNELS.remoteAccessTest,
        origin === undefined ? undefined : String(origin),
      ),
    // The connected relay view's primary action opens the Local Space's
    // pairing dialog through the same path as the native menu.
    showPhonePairing: () => ipcRenderer.invoke(CHANNELS.remoteAccessShowPairing),
    // A save from the native menu or another trusted window can change the
    // settings while this page is open. The payload is the new view so the
    // page can re-render without another request.
    onRemoteAccessChanged: (callback) => {
      const listener = channelListener(callback);
      ipcRenderer.on(CHANNELS.remoteAccessChanged, listener);
      return () => ipcRenderer.removeListener(CHANNELS.remoteAccessChanged, listener);
    },
    // Device-local power switches: only the trusted launcher reads or changes
    // them, and the native tray/menu share the same saved choice.
    desktopPower: () => ipcRenderer.invoke(CHANNELS.desktopPower),
    setDesktopPower: (patch) => {
      /** @type {Record<string, unknown>} */
      const payload = {};
      if (typeof patch?.keepAwake === "boolean") payload.keepAwake = patch.keepAwake;
      if (typeof patch?.preventAutoLock === "boolean") {
        payload.preventAutoLock = patch.preventAutoLock;
      }
      return ipcRenderer.invoke(CHANNELS.desktopPowerSet, payload);
    },
    onDesktopPowerChanged: (callback) => {
      const listener = channelListener(callback);
      ipcRenderer.on(CHANNELS.desktopPowerChanged, listener);
      return () => ipcRenderer.removeListener(CHANNELS.desktopPowerChanged, listener);
    },
    // The saved interface language and time zone. `null` means "follow this
    // computer", so it must reach the main process as null, not undefined.
    getPreferences: () => ipcRenderer.invoke(CHANNELS.getPreferences),
    setLocale: (locale, options) =>
      ipcRenderer.invoke(
        CHANNELS.setLocale,
        locale === null ? null : typeof locale === "string" ? locale : undefined,
        options?.initial === true ? { initial: true } : undefined,
      ),
    setTimeZone: (timeZone) =>
      ipcRenderer.invoke(
        CHANNELS.setTimeZone,
        timeZone === null ? null : typeof timeZone === "string" ? timeZone : undefined,
      ),
    setTheme: (theme) =>
      ipcRenderer.invoke(
        CHANNELS.setTheme,
        theme === null ? null : typeof theme === "string" ? theme : undefined,
      ),
    // A change from another view or the native menu re-renders this page
    // without another request.
    onPreferencesChanged: (callback) => {
      const listener = channelListener(callback);
      ipcRenderer.on(CHANNELS.preferencesChanged, listener);
      return () => ipcRenderer.removeListener(CHANNELS.preferencesChanged, listener);
    },
    // Exposes the shell's operating system without guessing from the user agent.
    platform: process.platform,
    }),
  );

  contextBridge.exposeInMainWorld(
    "nehaSpaces",
    /** @type {TrustedSpacesBridge} */ ({
    list: () => ipcRenderer.invoke(CHANNELS.spacesList),
    open: (key) => ipcRenderer.invoke(CHANNELS.spacesOpen, String(key)),
    add: (url) => ipcRenderer.invoke(CHANNELS.spacesAdd, String(url)),
    remove: (key) => ipcRenderer.invoke(CHANNELS.spacesRemove, String(key)),
    rename: (key, label) => ipcRenderer.invoke(CHANNELS.spacesRename, String(key), String(label)),
    sync: () => ipcRenderer.invoke(CHANNELS.spacesSync),
    hostedRoot: () => ipcRenderer.invoke(CHANNELS.spacesRoot),
    openYourSpaces: () => ipcRenderer.invoke(CHANNELS.spacesOpenRoot),
    close: () => ipcRenderer.invoke(CHANNELS.spacesClose),
    onChanged: (callback) => {
      const listener = () => callback();
      ipcRenderer.on(CHANNELS.spacesChanged, listener);
      return () => ipcRenderer.removeListener(CHANNELS.spacesChanged, listener);
    },
    onLayout: (callback) => {
      const listener = channelListener(callback);
      ipcRenderer.on(CHANNELS.spacesLayout, listener);
      return () => ipcRenderer.removeListener(CHANNELS.spacesLayout, listener);
    },
    }),
  );

  contextBridge.exposeInMainWorld(
    "nehaUpdater",
    /** @type {TrustedUpdaterBridge} */ ({
    state: () => ipcRenderer.invoke(CHANNELS.updaterState),
    check: () => ipcRenderer.invoke(CHANNELS.updaterCheck),
    download: () => ipcRenderer.invoke(CHANNELS.updaterDownload),
    setReceiveBeta: (enabled) =>
      ipcRenderer.invoke(CHANNELS.updaterSetReceiveBeta, enabled === true),
    setAutoInstall: (enabled) =>
      ipcRenderer.invoke(CHANNELS.updaterSetAutoInstall, enabled === true),
    install: (confirmed = false) =>
      ipcRenderer.invoke(CHANNELS.updaterInstall, { confirmed: confirmed === true }),
    dismiss: () => ipcRenderer.invoke(CHANNELS.updaterDismiss),
    openReleaseNotes: () => ipcRenderer.invoke(CHANNELS.updaterReleaseNotes),
    onChanged: (callback) => {
      const listener = channelListener(callback);
      ipcRenderer.on(CHANNELS.updaterChanged, listener);
      return () => ipcRenderer.removeListener(CHANNELS.updaterChanged, listener);
    },
    }),
  );
} else if (pageKind === "space") {
  /**
   * Buffers the latest unconsumed event on a main-to-renderer channel so
   * cold-starting or recreating an evicted Space view never drops navigation
   * or shell requests before the page's framework mounts its listener.
   * @param {string} channel
   * @param {(payload: unknown) => unknown[]} [unwrap]
   * @returns {(callback: (...args: any[]) => void) => () => void}
   */
  function createBufferedChannel(channel, unwrap) {
    /** @type {unknown[] | null} */
    let pending = null;
    /** @type {Set<(...args: any[]) => void>} */
    const listeners = new Set();
    ipcRenderer.on(channel, (_event, payload) => {
      const args = unwrap ? unwrap(payload) : [payload];
      if (listeners.size === 0) {
        pending = args;
        return;
      }
      for (const listener of [...listeners]) {
        listener(...args);
      }
    });
    return (callback) => {
      listeners.add(callback);
      if (pending !== null) {
        const args = pending;
        pending = null;
        callback(...args);
      }
      return () => {
        listeners.delete(callback);
      };
    };
  }

  const onNotificationOpen = createBufferedChannel(CHANNELS.notificationOpen);
  const onOpenPhoneConnect = createBufferedChannel(CHANNELS.spaceOpenPhoneConnect, () => []);
  const onAddComputerRequest = createBufferedChannel(CHANNELS.spaceOpenAddComputer, () => []);
  const onCompanionCommand = createBufferedChannel(CHANNELS.companionCommand);

  contextBridge.exposeInMainWorld(
    "nehaDesktop",
    /** @type {SpaceDesktopBridge} */ ({
    isLocalSpace: process.argv.includes("--neha-local-space"),
    openSpaces: (rect, locale) =>
      ipcRenderer.invoke(
        CHANNELS.spaceOpenPicker,
        rect,
        typeof locale === "string" ? locale : undefined,
      ),
    getSpaceLabel: () => ipcRenderer.invoke(CHANNELS.spaceLabel),
    localComputerId: (candidateId) => ipcRenderer.invoke(CHANNELS.localComputerId, candidateId),
    // One-click Local Computer pairing: the main process derives the Space from
    // this view, asks the User in a native dialog, and returns only the one-use
    // code. A menu-triggered pairing delivers that code through the event below.
    pairLocalComputer: () => ipcRenderer.invoke(CHANNELS.localComputerConnect),
    // The Local Space starts this machine's Local Computer through its own
    // signed-in session, so its retry needs no pairing code and no command line.
    retryLocalComputer: () => ipcRenderer.invoke(CHANNELS.localComputerRetry),
    // Whether this machine's own Computer is paired AND online. A pairing
    // record on disk is not connectivity; only the shell can tell.
    localComputerStatus: () => ipcRenderer.invoke(CHANNELS.localComputerStatus),
    // The native folder picker for a folder on this computer. Only the Local
    // Space and a Space paired to this machine can open the dialog; the main
    // process decides, and every other Space resolves null.
    pickLocalFolder: () => ipcRenderer.invoke(CHANNELS.pickLocalFolder),
    // Open the Space's own working directory on this computer. The main
    // process reads the saved Workspace and validates an optional bot folder;
    // the page names no path.
    openLocalWorkspace: (botFolder) =>
      botFolder === undefined || botFolder === null
        ? ipcRenderer.invoke(CHANNELS.openLocalWorkspace)
        : ipcRenderer.invoke(CHANNELS.openLocalWorkspace, String(botFolder)),
    // A dropped File's path comes from Electron itself and is then verified by
    // the main process, so the page cannot name an arbitrary path.
    resolveDroppedFolderPath: async (file) => {
      if (typeof webUtils?.getPathForFile !== "function") return null;
      let candidate;
      try {
        candidate = webUtils.getPathForFile(file);
      } catch {
        return null;
      }
      if (typeof candidate !== "string" || candidate === "") return null;
      const verified = await ipcRenderer.invoke(CHANNELS.verifyDroppedFolder, candidate);
      return typeof verified === "string" && verified !== "" ? verified : null;
    },
    resolveDroppedFilePath: async (file) => {
      if (typeof webUtils?.getPathForFile !== "function") return null;
      let candidate;
      try {
        candidate = webUtils.getPathForFile(file);
      } catch {
        return null;
      }
      if (typeof candidate !== "string" || candidate === "") return null;
      const verified = await ipcRenderer.invoke(CHANNELS.verifyDroppedFile, candidate);
      return typeof verified === "string" && verified !== "" ? verified : null;
    },
    // A File from this Space: the main process downloads it with this page's
    // session from the Space's own origin, then opens or reveals it.
    openSpaceFile: (fileId, fileName) =>
      ipcRenderer.invoke(
        CHANNELS.openSpaceFile,
        typeof fileId === "string" ? fileId : "",
        typeof fileName === "string" ? fileName : "",
      ),
    saveSpaceFileAs: (fileId, fileName) =>
      ipcRenderer.invoke(
        CHANNELS.saveSpaceFileAs,
        typeof fileId === "string" ? fileId : "",
        typeof fileName === "string" ? fileName : "",
      ),
    // Exports this Space's data and Files to a portable archive the User
    // chooses. The main process downloads it with this page's session from
    // the Space's own origin.
    saveSpaceExportAs: (fileName) =>
      ipcRenderer.invoke(
        CHANNELS.saveSpaceExportAs,
        typeof fileName === "string" ? fileName : "",
      ),
    // Exports one Chat or readable Group as Markdown through a native save
    // dialog, using this page's session from the Space's own origin.
    saveChatExportAs: (chatId, fileName) =>
      ipcRenderer.invoke(
        CHANNELS.saveChatExportAs,
        typeof chatId === "string" ? chatId : "",
        typeof fileName === "string" ? fileName : "",
      ),
    onLocalComputerState: (callback) => {
      const listener = channelListener(callback);
      ipcRenderer.on(CHANNELS.localComputerState, listener);
      return () => ipcRenderer.removeListener(CHANNELS.localComputerState, listener);
    },
    // A native notification for work that finished or waits while the window
    // is not focused. The payload names what happened, never its content; the
    // main process decides whether the operating system may show it.
    notify: (payload) => {
      if (payload === null || typeof payload !== "object") return;
      ipcRenderer
        .invoke(CHANNELS.spaceNotify, {
          title: String(payload.title ?? ""),
          body: String(payload.body ?? ""),
          chat: String(payload.chat ?? ""),
          thread: payload.thread == null ? null : String(payload.thread),
          message: payload.message == null ? null : String(payload.message),
        })
        // A page that is closing cannot act on a refused invoke, and an
        // unhandled rejection would be noise rather than a notice.
        .catch(() => {});
    },
    onNotificationOpen,
    hostedRoot: () => ipcRenderer.invoke(CHANNELS.hostedRoot),
    openYourSpaces: () => ipcRenderer.invoke(CHANNELS.openYourSpaces),
    // The shell's "Connect phone…" menu asks this page to open its own dialog.
    // The event carries no data, and only this Space's page receives it.
    onOpenPhoneConnect,
    // An `neha://open?origin=...&action=add-computer` link asks this Space page
    // to open Settings -> Computers -> Add.
    onAddComputerRequest,
    // The Local Space page opens the shell's Remote Access settings; the main
    // process refuses Hosted Spaces and subframes.
    spaceOpenRemoteAccess: () => ipcRenderer.invoke(CHANNELS.spaceOpenRemoteAccess),
    onSpaceAttention: (callback) => {
      const listener = channelListener(callback);
      ipcRenderer.on(CHANNELS.spaceAttention, listener);
      return () => ipcRenderer.removeListener(CHANNELS.spaceAttention, listener);
    },
    // The saved interface language and time zone, shared with this page so a
    // Local Space on a new random port still opens in the User's language.
    getPreferences: () => ipcRenderer.invoke(CHANNELS.getPreferences),
    setLocale: (locale, options) =>
      ipcRenderer.invoke(
        CHANNELS.setLocale,
        locale === null ? null : typeof locale === "string" ? locale : undefined,
        options?.initial === true ? { initial: true } : undefined,
      ),
    setTimeZone: (timeZone) =>
      ipcRenderer.invoke(
        CHANNELS.setTimeZone,
        timeZone === null ? null : typeof timeZone === "string" ? timeZone : undefined,
      ),
    setTheme: (theme) =>
      ipcRenderer.invoke(
        CHANNELS.setTheme,
        theme === null ? null : typeof theme === "string" ? theme : undefined,
      ),
    onPreferencesChanged: (callback) => {
      const listener = channelListener(callback);
      ipcRenderer.on(CHANNELS.preferencesChanged, listener);
      return () => ipcRenderer.removeListener(CHANNELS.preferencesChanged, listener);
    },
    // Desktop companion bridge: this Space reports its own Bot roster and
    // companion reply stream to the main process, receives relayed companion
    // commands, and edits this computer's companion preferences in Settings.
    reportCompanionSnapshot: (snapshot) => ipcRenderer.invoke(CHANNELS.companionSnapshot, snapshot),
    onCompanionCommand,
    getCompanionSettings: () => ipcRenderer.invoke(CHANNELS.companionSettings),
    setCompanionSettings: (patch) => ipcRenderer.invoke(CHANNELS.companionSettingsSet, patch),
    onCompanionSettingsChanged: (callback) => {
      const listener = channelListener(callback);
      ipcRenderer.on(CHANNELS.companionSettingsChanged, listener);
      return () => ipcRenderer.removeListener(CHANNELS.companionSettingsChanged, listener);
    },
    }),
  );
}
