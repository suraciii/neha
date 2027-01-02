// A small dependency-injected menu-bar item. Electron stays at the main-process
// boundary so the tray's state transitions can be tested without a GUI.

const { formatComputerStatus, messages, normalizeLocale, validLocale } = require("./i18n");
const { CHANNELS } = require("./ipc-channels");
const { buildMenuTemplate, connectPhoneItem } = require("./menu");

/** @param {{ track?: string } | null | undefined} state */
function updaterIsNightly(state) {
  return state?.track === "nightly";
}

/** @param {{ nightlyRun?: number | null } | null | undefined} state */
function updaterNightlyRun(state) {
  return state?.nightlyRun ?? "";
}

/**
 * @typedef {{
 *   Tray: new (iconPath: string) => any,
 *   Menu: { buildFromTemplate(template: any[]): any },
 *   platform: string,
 *   appName?: string,
 *   capture?: string,
 *   iconPath: string,
 *   locale?: unknown,
 *   status?: string,
 *   quitOnClose?: boolean,
 *   remoteAccess?: { enabled?: boolean, mode?: string, port: number, hasLocalSpace?: boolean, relayStatus?: string | null, relayProbeStatus?: string | null },
 *   desktopPower?: { keepAwake?: boolean, preventAutoLock?: boolean, onAc?: boolean, keepAwakeActive?: boolean, preventAutoLockActive?: boolean, batteryPaused?: boolean } | null,
 *   show?: () => void,
 *   openRemoteAccessSettings?: () => void,
 *   connectPhone?: () => void,
 *   openLocalSpaceInBrowser?: () => void,
 *   turnOffRemoteAccess?: () => void,
 *   updaterState?: { status?: string, availableVersion?: string | null, progress?: number, track?: string, nightlyRun?: number | null, dismissedVersion?: string | null, supported?: boolean, autoInstall?: boolean } | null,
 *   checkForUpdate?: () => void,
 *   downloadUpdate?: () => void,
 *   installUpdate?: () => void,
 *   onQuitOnClose?: (checked: boolean | undefined) => void,
 *   onToggleAutoInstall?: (checked: boolean) => void,
 *   onToggleKeepAwake?: (checked: boolean) => void,
 *   onTogglePreventAutoLock?: (checked: boolean) => void,
 *   companionEnabled?: boolean,
 *   companionOrbVisible?: boolean,
 *   onQuickAsk?: () => void,
 *   onPointAndChat?: () => void,
 *   onToggleCompanionOrb?: (visible: boolean) => void,
 *   voiceCall?: { active?: boolean, botName?: string | null } | null,
 *   onHangUpVoice?: () => void,
 *   quit?: () => void,
 * }} TrayOptions
 */

/** @param {TrayOptions} options */
function createTray({
  Tray,
  Menu,
  platform,
  appName = "Neha",
  capture,
  iconPath,
  locale = "en-US",
  status = "Offline",
  quitOnClose = false,
  remoteAccess = /** @type {{ enabled?: boolean, mode?: string, port: number, hasLocalSpace?: boolean, relayStatus?: string | null }} */ ({
    enabled: false,
    port: 7337,
  }),
  desktopPower = null,
  show,
  openRemoteAccessSettings,
  connectPhone,
  openLocalSpaceInBrowser,
  turnOffRemoteAccess,
  updaterState = null,
  checkForUpdate,
  downloadUpdate,
  installUpdate,
  onQuitOnClose,
  onToggleAutoInstall,
  onToggleKeepAwake,
  onTogglePreventAutoLock,
  companionEnabled,
  companionOrbVisible,
  onQuickAsk,
  onPointAndChat,
  onToggleCompanionOrb,
  voiceCall = null,
  onHangUpVoice,
  quit,
}) {
  // macOS and Windows both keep a status item; Linux has no equivalent shell
  // surface for this app.
  if ((platform !== "darwin" && platform !== "win32") || capture || typeof Tray !== "function") {
    return null;
  }

  let tray = new Tray(iconPath);
  let destroyed = false;
  let currentLocale = normalizeLocale(locale);
  let currentStatus = status;
  let currentQuitOnClose = quitOnClose === true;
  let currentRemoteAccess = remoteAccess;
  let currentDesktopPower = desktopPower;
  let currentUpdaterState = updaterState;
  let currentCompanionEnabled =
    companionEnabled !== undefined
      ? companionEnabled === true
      : typeof onQuickAsk === "function" || typeof onToggleCompanionOrb === "function";
  let currentCompanionOrbVisible = companionOrbVisible;
  let currentVoiceCall = voiceCall;
  // A Windows status item opens the window on a left click; macOS keeps the
  // menu on click and leaves activation to the Dock.
  if (platform === "win32" && typeof tray.on === "function") {
    tray.on("click", () => show?.());
  }

  /** @param {{ locale?: unknown, status?: string, quitOnClose?: boolean, remoteAccess?: { enabled?: boolean, mode?: string, port: number, hasLocalSpace?: boolean, relayStatus?: string | null }, desktopPower?: { keepAwake?: boolean, preventAutoLock?: boolean, onAc?: boolean, keepAwakeActive?: boolean, preventAutoLockActive?: boolean, batteryPaused?: boolean } | null, updaterState?: { status?: string, availableVersion?: string | null, progress?: number, track?: string, nightlyRun?: number | null, dismissedVersion?: string | null, supported?: boolean, autoInstall?: boolean } | null, companionEnabled?: boolean, companionOrbVisible?: boolean, voiceCall?: { active?: boolean, botName?: string | null } | null }} [next] */
  function update(next = {}) {
    if (destroyed) return;
    if (next.locale !== undefined) currentLocale = normalizeLocale(next.locale);
    if (next.status !== undefined) currentStatus = next.status;
    if (next.quitOnClose !== undefined) currentQuitOnClose = next.quitOnClose === true;
    if (next.remoteAccess !== undefined) currentRemoteAccess = next.remoteAccess;
    if (next.desktopPower !== undefined) currentDesktopPower = next.desktopPower;
    if (next.updaterState !== undefined) currentUpdaterState = next.updaterState;
    if (next.companionEnabled !== undefined) {
      currentCompanionEnabled = next.companionEnabled === true;
    }
    if (next.companionOrbVisible !== undefined) {
      currentCompanionOrbVisible = next.companionOrbVisible === true;
    }
    if (next.voiceCall !== undefined) currentVoiceCall = next.voiceCall;

    const copy = messages(currentLocale, appName);
    const displayStatus = formatComputerStatus(currentStatus, currentLocale);
    const voiceActive = currentVoiceCall?.active === true;
    const voiceBotName =
      typeof currentVoiceCall?.botName === "string" ? currentVoiceCall.botName.trim() : "";
    const voiceCallLabel = voiceActive
      ? voiceBotName !== ""
        ? copy.voiceCallActiveWithBot(voiceBotName)
        : copy.voiceCallActive
      : "";
    const uState = currentUpdaterState;
    const nightly = updaterIsNightly(uState);
    const nightlyRun = nightly ? updaterNightlyRun(uState) : "";
    const availableVersion =
      typeof uState?.availableVersion === "string" && uState.availableVersion !== ""
        ? uState.availableVersion
        : "";
    const readyNotice =
      uState?.status === "ready" &&
      availableVersion !== "" &&
      uState?.dismissedVersion !== availableVersion;
    const baseTooltip = readyNotice
      ? nightly
        ? copy.trayTooltipReadyNightly(nightlyRun)
        : copy.trayTooltipReady(availableVersion)
      : voiceActive
        ? copy.trayTooltipVoice(displayStatus, voiceCallLabel)
        : copy.trayTooltip(displayStatus);
    tray.setToolTip(
      currentDesktopPower?.preventAutoLockActive === true
        ? `${baseTooltip} — ${copy.preventingAutoLock}`
        : baseTooltip,
    );
    // Mirror the desktop updater's dynamic states when an update is in flight,
    // waiting to download, or ready to restart; otherwise offer Check for
    // Updates only while a Local Computer needs an update or has one available.
    // When the Space is behind the Desktop app (`Space needs update`), updating
    // the Desktop app would not fix it, so the tray omits Check for Updates.
    const updateStatus = currentStatus === "Needs update" || currentStatus === "Update available";
    /** @type {any[]} */
    let updateItems = [];
    if (uState?.status === "ready") {
      const click = installUpdate ?? checkForUpdate;
      if (typeof click === "function") {
        updateItems = [
          {
            label: nightly
              ? copy.updateNightlyRestartEllipsis(nightlyRun)
              : copy.updateRestartEllipsis(uState.availableVersion ?? ""),
            click,
          },
        ];
      }
    } else if (uState?.status === "available") {
      const click = downloadUpdate ?? checkForUpdate;
      if (typeof click === "function") {
        updateItems = [
          {
            label: copy.updateDownloadEllipsis(uState.availableVersion ?? ""),
            click,
          },
        ];
      }
    } else if (uState?.status === "downloading") {
      updateItems = [
        {
          label: nightly
            ? copy.updateNightlyDownloading(nightlyRun, Math.round(uState.progress ?? 0))
            : copy.updateDownloading(
                uState.availableVersion ?? "",
                Math.round(uState.progress ?? 0),
              ),
          enabled: false,
        },
      ];
    } else if (uState?.status === "checking") {
      updateItems = [{ label: copy.updateChecking, enabled: false }];
    } else if (uState?.status === "installing") {
      updateItems = [{ label: copy.updateInstalling, enabled: false }];
    } else if (updateStatus && typeof checkForUpdate === "function") {
      updateItems = [{ label: copy.updateCheck, click: checkForUpdate }];
    }
    const autoInstallItems =
      uState?.supported === true
        ? [
            {
              label: copy.autoInstallUpdates,
              type: "checkbox",
              checked: uState?.autoInstall === true,
              click: (/** @type {{ checked?: boolean }} */ item) =>
                onToggleAutoInstall?.(item.checked === true),
            },
          ]
        : [];

    // Opening the Local Space in the system browser is a Local Space action;
    // only a shell that knows the Local Space exists offers it.
    const openInBrowserItems =
      currentRemoteAccess?.hasLocalSpace === true
        ? [{ label: copy.menuOpenInBrowser, click: openLocalSpaceInBrowser }]
        : [];
    // Remote Access is a Local Space feature; fold it into a status-titled
    // submenu with only actionable items, and omit it when a remote-only shell
    // has neither a Local Space nor Remote Access enabled.
    const remoteAccessOn = currentRemoteAccess?.enabled === true;
    const hasLocalSpace = currentRemoteAccess?.hasLocalSpace !== false;
    const showRemoteAccess = remoteAccessOn || hasLocalSpace;
    const remoteAccessSubmenu = remoteAccessOn
      ? [
          ...(hasLocalSpace ? [connectPhoneItem(copy, currentRemoteAccess, connectPhone)] : []),
          { label: copy.remoteAccessSettings, click: openRemoteAccessSettings },
          { type: "separator" },
          { label: copy.turnOffRemoteAccess, click: turnOffRemoteAccess },
        ]
      : [{ label: copy.remoteAccessSettings, click: openRemoteAccessSettings }];
    const remoteAccessItems = showRemoteAccess
      ? [
          {
            label: remoteAccessOn
              ? currentRemoteAccess.mode === "relay"
                ? copy.remoteAccessOnRelay
                : copy.remoteAccessOn(currentRemoteAccess.port)
              : copy.remoteAccessOff,
            submenu: remoteAccessSubmenu,
          },
        ]
      : [];

    const companionItems =
      currentCompanionEnabled &&
      (typeof onQuickAsk === "function" ||
        typeof onPointAndChat === "function" ||
        typeof onToggleCompanionOrb === "function")
        ? [
            ...(typeof onQuickAsk === "function"
              ? [{ label: copy.companionQuickAsk, click: onQuickAsk }]
              : []),
            ...(typeof onPointAndChat === "function"
              ? [{ label: copy.companionPointAndChat, click: onPointAndChat }]
              : []),
            ...(typeof onToggleCompanionOrb === "function"
              ? [
                  {
                    label: copy.companionShowOnDesktop,
                    type: "checkbox",
                    checked: currentCompanionOrbVisible !== false,
                    click: (/** @type {{ checked?: boolean }} */ item) =>
                      onToggleCompanionOrb(item.checked === true),
                  },
                ]
              : []),
          ]
        : [];
    const desktopPowerItems = currentDesktopPower
      ? [
          { type: "separator" },
          {
            label: copy.keepComputerAwake,
            type: "checkbox",
            checked: currentDesktopPower.keepAwake === true,
            click: (/** @type {{ checked?: boolean }} */ item) =>
              onToggleKeepAwake?.(item.checked === true),
          },
          { label: copy.keepComputerAwakeNote, enabled: false },
          {
            label: copy.keepDesktopUnlocked,
            type: "checkbox",
            checked: currentDesktopPower.preventAutoLock === true,
            click: (/** @type {{ checked?: boolean }} */ item) =>
              onTogglePreventAutoLock?.(item.checked === true),
          },
          { label: copy.keepDesktopUnlockedNote, enabled: false },
        ]
      : [];
    const voiceItems = voiceActive
      ? [
          { label: voiceCallLabel, enabled: false },
          ...(typeof onHangUpVoice === "function"
            ? [{ label: copy.voiceCallHangUp, click: onHangUpVoice }]
            : []),
        ]
      : [];

    tray.setContextMenu(
      Menu.buildFromTemplate([
        ...(currentDesktopPower?.preventAutoLockActive === true
          ? [{ label: copy.preventingAutoLock, enabled: false }]
          : []),
        ...(currentDesktopPower?.batteryPaused === true
          ? [{ label: copy.batteryPausedAutoLock, enabled: false }]
          : []),
        { label: copy.openNeha, click: show },
        ...companionItems,
        ...voiceItems,
        { type: "separator" },
        // Running state is read-only: Neha keeps added Spaces online until the
        // user quits, so the tray never offers Start/Stop controls.
        { label: copy.localComputerStatus(displayStatus), enabled: false },
        ...updateItems,
        ...autoInstallItems,
        ...openInBrowserItems,
        ...remoteAccessItems,
        ...desktopPowerItems,
        // Windows closes to its status item by default, so the quit preference
        // that controls that behavior sits on the status item's own menu too.
        ...(platform === "win32"
          ? [
              { type: "separator" },
              {
                label: copy.menuQuitOnClose,
                type: "checkbox",
                checked: currentQuitOnClose === true,
                click: (/** @type {{ checked?: boolean }} */ item) => onQuitOnClose?.(item.checked),
              },
            ]
          : []),
        { type: "separator" },
        { label: copy.quitNeha, click: quit },
      ]),
    );
  }

  function destroy() {
    if (destroyed) return;
    destroyed = true;
    tray.destroy();
    tray = null;
  }

  update();
  return { update, destroy };
}

/**
 * The menu, tray, and updater surfaces the trusted shell owns.
 *
 * @param {import("./shell-context").ShellDeps} deps
 */
function createTrayShell({ ctx, electron, lib }) {
  const { app, dialog, Menu, shell, Tray } = electron;
  const { path, process, selection, logs, createTray: makeTray } = lib;
  const desktopMessages = messages;

  function broadcastUpdaterState() {
    if (!ctx.desktopUpdater) return;
    const state = ctx.desktopUpdater.getState();
    for (const view of [ctx.launcherView, ctx.pickerView]) {
      if (view && !view.webContents.isDestroyed()) {
        view.webContents.send(CHANNELS.updaterChanged, state);
      }
    }
  }

  /** Opens the folder holding this machine's desktop log, shared by the menu and recovery. */
  async function openLogsFolder() {
    try {
      const failure = await shell.openPath(path.dirname(logs.logFile(app)));
      return { ok: failure === "" || failure === undefined };
    } catch {
      return { ok: false };
    }
  }

  // --------------------------------------------------------------------- picker ---

  function desktopUpdateMenuItems() {
    const appName = ctx.appIdentity?.productName ?? "Neha";
    const copy = desktopMessages(ctx.effectiveLocale(), appName);
    const state = ctx.desktopUpdater?.getState();
    const version = state?.currentVersion ?? app.getVersion?.() ?? "0.0.0";
    const current = { label: `${appName} v${version}`, enabled: false };
    if (!state) return [current, { label: copy.updateCheck, enabled: false }];
    const nightly = updaterIsNightly(state);
    const nightlyRun = nightly ? updaterNightlyRun(state) : "";

    /** @type {string} */
    let label = copy.updateCheck;
    let enabled = true;
    let click = () => void ctx.checkForUpdateFromMenu();
    if (state.status === "checking") {
      label = copy.updateChecking;
      enabled = false;
    } else if (state.status === "downloading") {
      label = nightly
        ? copy.updateNightlyDownloading(nightlyRun, Math.round(state.progress))
        : copy.updateDownloading(state.availableVersion ?? "", Math.round(state.progress));
      enabled = false;
    } else if (state.status === "available") {
      label = copy.updateDownloadEllipsis(state.availableVersion ?? "");
      click = () => void ctx.downloadUpdateFromMenu();
    } else if (state.status === "ready") {
      label = nightly
        ? copy.updateNightlyRestartEllipsis(nightlyRun)
        : copy.updateRestartEllipsis(state.availableVersion ?? "");
      click = () => void ctx.installUpdateFromMenu();
    } else if (state.status === "installing") {
      label = copy.updateInstalling;
      enabled = false;
    }
    return [current, { label, enabled, click }];
  }

  function desktopUpdateAvailableMenu() {
    const copy = desktopMessages(ctx.effectiveLocale(), ctx.appIdentity?.productName);
    const state = ctx.desktopUpdater?.getState();
    if (!state) return [];
    if (state.availableVersion === state.dismissedVersion) return [];
    const nightly = updaterIsNightly(state);
    const nightlyRun = nightly ? updaterNightlyRun(state) : "";
    if (state?.status === "available") {
      return [
        {
          label: copy.updateAvailable,
          submenu: [
            {
              label: copy.updateDownload(state.availableVersion ?? ""),
              click: () => void ctx.downloadUpdateFromMenu(),
            },
            { label: copy.updateReleaseNotes, click: () => void ctx.openReleaseNotesFromMenu() },
            { label: copy.updateNotNow, click: () => ctx.desktopUpdater?.dismiss() },
          ],
        },
      ];
    }
    if (state?.status !== "ready") return [];
    return [
      {
        label: copy.updateAvailable,
        submenu: [
          {
            label: nightly
              ? copy.updateNightlyRestart(nightlyRun)
              : copy.updateRestart(state.availableVersion ?? ""),
            click: () => void ctx.installUpdateFromMenu(),
          },
          {
            label: nightly ? copy.updateViewChanges : copy.updateReleaseNotes,
            click: () => void ctx.openReleaseNotesFromMenu(),
          },
          { label: copy.updateNotNow, click: () => ctx.desktopUpdater?.dismiss() },
        ],
      },
    ];
  }

  /** @param {import("electron").MessageBoxOptions} options */
  function showMessageDialog(options) {
    const dialogOptions = { noLink: true, ...options };
    if (ctx.quitting) {
      return Promise.resolve({ response: dialogOptions.cancelId ?? -1, checkboxChecked: false });
    }
    if (ctx.mainWindow && !ctx.mainWindow.isDestroyed()) {
      ctx.showMainWindow();
      return dialog.showMessageBox(ctx.mainWindow, dialogOptions);
    }
    return dialog.showMessageBox(dialogOptions);
  }

  async function checkForUpdateFromMenu() {
    if (!ctx.desktopUpdater) return;
    const copy = desktopMessages(ctx.effectiveLocale(), ctx.appIdentity?.productName);
    const result = await ctx.desktopUpdater.check({ manual: true });
    if (result.supported === false) {
      const state = ctx.desktopUpdater.getState?.() ?? {};
      const nightly = result.reason === "nightly" && updaterIsNightly(state);
      const reason =
        result.reason === "nightly" && !updaterIsNightly(state) ? "development" : result.reason;
      const answer = await ctx.showMessageDialog({
        type: "info",
        buttons: [copy.cancel, nightly ? copy.updateViewNightly : copy.updateViewReleases],
        defaultId: 0,
        cancelId: 0,
        noLink: true,
        message: copy.updateUnsupportedMessage(reason, result.message),
        detail: nightly ? copy.updateNightlyDetail : copy.updateUnsupportedDetail,
      });
      if (answer.response === 1) await ctx.openReleaseNotesFromMenu();
    } else if (result.ok && result.status === "upToDate") {
      const state = ctx.desktopUpdater.getState?.() ?? {};
      await ctx.showMessageDialog({
        type: "info",
        buttons: [copy.ok],
        defaultId: 0,
        cancelId: 0,
        noLink: true,
        message: updaterIsNightly(state) ? copy.updateNightlyUpToDate : copy.updateUpToDate,
      });
    } else if (result.ok && result.status === "available") {
      const state = ctx.desktopUpdater.getState();
      const answer = await ctx.showMessageDialog({
        type: "info",
        buttons: [copy.updateNotNow, copy.updateDownloadNow],
        defaultId: 1,
        cancelId: 0,
        noLink: true,
        message: copy.updateBetaAvailable(state.availableVersion ?? ""),
        detail: copy.updateBetaDetail,
      });
      if (answer.response === 1) await ctx.downloadUpdateFromMenu();
      else if (!ctx.quitting) ctx.desktopUpdater.dismiss();
    } else if (result.ok && result.status === "ready") {
      if (ctx.confirmingInstall) return;
      ctx.confirmingInstall = true;
      try {
        const state = ctx.desktopUpdater.getState();
        const nightly = updaterIsNightly(state);
        const ask = ctx.desktopUpdater.confirmation?.() ?? {
          required: false,
          remoteSession: false,
        };
        const detail = ask.required
          ? ask.remoteSession
            ? copy.updateStopDetailRemote
            : copy.updateStopDetail
          : undefined;
        const answer = await ctx.showMessageDialog({
          type: "question",
          buttons: [copy.updateNotNow, copy.updateRestartAction],
          defaultId: 0,
          cancelId: 0,
          noLink: true,
          message: nightly
            ? copy.updateNightlyRestartConfirm(updaterNightlyRun(state))
            : copy.updateRestartConfirm(state.availableVersion ?? ""),
          ...(detail ? { detail } : {}),
        });
        if (answer.response === 1) {
          const installed = await ctx.desktopUpdater.install({ confirmed: true });
          if (!installed.ok && installed.error) {
            ctx.log("the update could not be installed:", installed.error);
            dialog.showErrorBox(copy.updateFailedTitle, copy.updateFailedMessage);
          }
        } else if (!ctx.quitting) {
          ctx.desktopUpdater.dismiss();
        }
      } finally {
        ctx.confirmingInstall = false;
      }
    } else if (!result.ok && result.error) {
      ctx.log("the update check failed:", result.error);
      dialog.showErrorBox(copy.updateFailedTitle, copy.updateFailedMessage);
    }
  }

  async function openReleaseNotesFromMenu() {
    if (!ctx.desktopUpdater) return;
    try {
      await ctx.desktopUpdater.openReleaseNotes();
    } catch (error) {
      const copy = desktopMessages(ctx.effectiveLocale(), ctx.appIdentity?.productName);
      ctx.log(
        "could not open the release notes:",
        /** @type {{ message?: string }} */ (error)?.message || String(error),
      );
      dialog.showErrorBox(copy.releaseNotesFailedTitle, copy.releaseNotesFailedMessage);
    }
  }

  async function installUpdateFromMenu() {
    if (!ctx.desktopUpdater || ctx.confirmingInstall) return;
    const copy = desktopMessages(ctx.effectiveLocale(), ctx.appIdentity?.productName);
    const first = await ctx.desktopUpdater.install();
    if (!first.confirmationRequired) {
      if (!first.ok && first.error) {
        ctx.log("the update could not start:", first.error);
        dialog.showErrorBox(copy.updateFailedTitle, copy.updateFailedMessage);
      }
      return;
    }
    ctx.confirmingInstall = true;
    try {
      const state = ctx.desktopUpdater.getState();
      const nightly = updaterIsNightly(state);
      const answer = await ctx.showMessageDialog({
        type: "question",
        buttons: [copy.cancel, copy.updateRestartAction],
        defaultId: 0,
        cancelId: 0,
        noLink: true,
        message: nightly
          ? copy.updateNightlyRestartConfirm(updaterNightlyRun(state))
          : copy.updateRestartConfirm(state.availableVersion ?? ""),
        detail: first.remoteSession ? copy.updateStopDetailRemote : copy.updateStopDetail,
      });
      if (answer.response !== 1) return;
      const result = await ctx.desktopUpdater.install({ confirmed: true });
      if (!result.ok && result.error) {
        ctx.log("the update could not be installed:", result.error);
        dialog.showErrorBox(copy.updateFailedTitle, copy.updateFailedMessage);
      }
    } finally {
      ctx.confirmingInstall = false;
    }
  }

  async function downloadUpdateFromMenu() {
    if (!ctx.desktopUpdater) return;
    const result = await ctx.desktopUpdater.download();
    if (!result.ok && result.error) {
      const copy = desktopMessages(ctx.effectiveLocale(), ctx.appIdentity?.productName);
      ctx.log("the update could not be downloaded:", result.error);
      dialog.showErrorBox(copy.updateFailedTitle, copy.updateFailedMessage);
    }
  }

  function installMenu() {
    const locale = ctx.effectiveLocale();
    const copy = desktopMessages(locale, ctx.appIdentity?.productName);
    const spaceItems = ctx.model.remotes.flatMap(
      (/** @type {{ url: string, label?: string, name?: string }} */ entry) => {
        const key = selection.originKey(entry.url);
        if (key === null) return [];
        const known = ctx.spaces.get(key) ?? ctx.spaceMonitor?.stateFor(key);
        return [
          {
            label: `${ctx.labelFor(key)}${known?.waiting ? ` (${known.waiting})` : ""}`,
            type: "radio",
            checked: ctx.activeKey === key,
            click: () => {
              ctx.showMainWindow();
              void ctx
                .showSpace(key)
                .catch((error) => ctx.logLoadError("cannot open that Space", key, error));
            },
          },
        ];
      },
    );
    if (ctx.model.local) {
      spaceItems.unshift({
        label: copy.menuThisComputer,
        type: "radio",
        checked: ctx.activeKey === selection.LOCAL_KEY,
        click: () => {
          ctx.showMainWindow();
          void ctx.openLocalSpace().catch((error) => {
            if (ctx.localSpaceRecovery?.spaceRefused === true) {
              ctx.showLocalRecovery();
              return;
            }
            ctx.showLocalStartFailure(error);
            void ctx.showLauncher();
          });
        },
      });
    }
    let rootItem = null;
    if (ctx.rootActive && ctx.rootReturnKey !== null) {
      rootItem = {
        label: copy.menuBackTo(ctx.labelFor(ctx.rootReturnKey)),
        click: () => {
          ctx.showMainWindow();
          void ctx
            .returnToRootSpace()
            .catch((error) =>
              ctx.logLoadError("cannot return to the Space", ctx.rootReturnKey, error),
            );
        },
      };
    } else if (!ctx.rootActive && ctx.activeKey !== null && ctx.activeKey !== ctx.LAUNCHER_KEY) {
      const root = selection.savedRootFor(ctx.model, ctx.activeKey);
      if (root !== null) {
        rootItem = {
          label: copy.menuYourSpaces,
          click: () => {
            ctx.showMainWindow();
            void ctx
              .openRoot(root, `${root}/console`, ctx.activeKey)
              .catch((error) => ctx.logLoadError("cannot open Your Spaces", root, error));
          },
        };
      }
    }
    const active = ctx.activeComputerState();
    const computerStatus = ctx.aggregateComputerStatus();
    const updaterState = ctx.desktopUpdater?.getState() ?? null;
    const autoInstallItem =
      updaterState?.supported === true
        ? {
            label: copy.autoInstallUpdates,
            type: "checkbox",
            checked: updaterState.autoInstall === true,
            click: (/** @type {{ checked?: boolean }} */ item) =>
              setAutoInstall(item.checked === true),
          }
        : null;
    const template = buildMenuTemplate({
      platform: process.platform,
      appName: ctx.appIdentity?.productName ?? "Neha",
      locale,
      quitOnClose: ctx.model.quitOnClose,
      driverState: ctx.aggregateDriverState(),
      driverLabels: copy.driverLabels,
      rootItem,
      spaceItems,
      computerStatus,
      activeComputer: active,
      showComputerSummary: ctx.computerControllers.size > 1,
      remoteAccess: ctx.remoteAccessStatus(),
      desktopPower: ctx.desktopPowerStatus?.() ?? null,
      updateItems: ctx.desktopUpdateMenuItems(),
      autoInstallItem,
      updateAvailableItems: ctx.desktopUpdateAvailableMenu(),
      onOpenSpaces: () => {
        ctx.showMainWindow();
        if (ctx.pickerOpen) {
          ctx.closePicker();
          return;
        }
        void ctx.openPicker(null, validLocale(ctx.model?.locale) ?? ctx.pickerLocale);
      },
      onAddSpace: () => {
        ctx.showMainWindow();
        void ctx.showLauncher();
      },
      onBack: () => {
        ctx.goBack();
      },
      onForward: () => {
        ctx.goForward();
      },
      onReload: () => {
        ctx.showMainWindow();
        void ctx
          .reloadActiveView?.()
          ?.catch((error) =>
            ctx.logLoadError("could not reload active view", ctx.activeKey ?? "root", error),
          );
      },
      onClearCacheAndReload: () => {
        ctx.showMainWindow();
        void ctx
          .reloadActiveView?.({ clearCache: true })
          ?.catch((error) =>
            ctx.logLoadError("could not reload active view", ctx.activeKey ?? "root", error),
          );
      },
      onOpenLogsFolder: () => void openLogsFolder(),
      onRemoteAccessSettings: () => {
        ctx.showMainWindow();
        ctx.showRemoteAccessSettings();
      },
      onConnectPhone: () => void ctx.connectPhoneFromMenu(),
      onOpenInBrowser: () => void ctx.openLocalSpaceInBrowserFromMenu(),
      onTurnOffRemoteAccess: () => void ctx.turnOffRemoteAccess(),
      onToggleKeepAwake: (checked) => setDesktopPower({ keepAwake: checked }),
      onTogglePreventAutoLock: (checked) => setDesktopPower({ preventAutoLock: checked }),
      onRetryDriver: ctx.retryDriverInstallation,
      onQuitOnClose: setQuitOnClose,
      companionOrbVisible: ctx.companionSettingsView?.()?.orbVisible,
      onQuickAsk:
        ctx.companionSettingsView?.()?.supported && ctx.companionSettingsView?.()?.enabled
          ? () => ctx.openCompanionBar?.()
          : undefined,
      onPointAndChat:
        ctx.companionSettingsView?.()?.supported && ctx.companionSettingsView?.()?.enabled
          ? () => ctx.openCompanionBar?.({ startPicker: true })
          : undefined,
      onToggleCompanionOrb:
        ctx.companionSettingsView?.()?.supported && ctx.companionSettingsView?.()?.enabled
          ? (visible) => void ctx.setCompanionSettings?.({ orbVisible: visible })
          : undefined,
    });
    Menu.setApplicationMenu(Menu.buildFromTemplate(template));
    ctx.tray?.update({
      locale,
      status: computerStatus,
      quitOnClose: ctx.model.quitOnClose === true,
      remoteAccess: ctx.remoteAccessStatus(),
      desktopPower: ctx.desktopPowerStatus?.() ?? null,
      updaterState,
      companionEnabled:
        ctx.companionSettingsView?.()?.supported === true &&
        ctx.companionSettingsView?.()?.enabled === true,
      companionOrbVisible: ctx.companionSettingsView?.()?.orbVisible,
    });
  }

  /** Saves the close-window preference shared by the menu and the Windows tray. */
  /** @param {boolean | undefined} checked */
  function setQuitOnClose(checked) {
    ctx.writeModel(selection.setQuitOnClose(ctx.model, checked === true));
    ctx.installMenu();
    // The launcher's warning about closing the window only holds while
    // this preference's effective behavior keeps the shell running.
    ctx.broadcastRemoteAccessChanged(ctx.remoteAccessView());
  }

  /** @param {{ keepAwake?: boolean, preventAutoLock?: boolean }} patch */
  function setDesktopPower(patch) {
    const result = ctx.setDesktopPower?.(patch);
    if (result?.ok !== true) ctx.installMenu();
  }

  /** @param {boolean | undefined} checked */
  function setAutoInstall(checked) {
    const result = ctx.desktopUpdater?.setAutoInstall(checked === true);
    if (result?.ok !== true) ctx.installMenu();
  }

  /**
   * Records that the first close-to-tray notice was shown.
   *
   * Resolves false when the notice was already shown or the saved list could
   * not be written: the notice is only worth showing if it stays one-time.
   */
  function markKeepRunningNoticeSeen() {
    if (ctx.model?.keepRunningNoticeSeen === true) return false;
    try {
      ctx.writeModel(selection.setKeepRunningNoticeSeen(ctx.model, true));
    } catch (error) {
      ctx.log(
        "could not save the keep-running notice flag:",
        /** @type {{ message?: string }} */ (error).message,
      );
      return false;
    }
    return true;
  }

  /** The menu's retry reads the spaces this shell knows, not a stale singleton. */
  function retryDriverInstallation() {
    const controllers = [...ctx.computerControllers.values()];
    if (controllers.length === 0) {
      const key = ctx.activeComputerState()?.key;
      if (key !== null && key !== undefined) ctx.installDriver(ctx.computerController(key));
      return;
    }
    for (const controller of controllers) ctx.installDriver(controller);
  }

  function installTray() {
    if (ctx.tray) return;
    ctx.tray = makeTray({
      Tray,
      Menu,
      platform: process.platform,
      appName: ctx.appIdentity?.productName ?? "Neha",
      capture: process.env.NEHA_DESKTOP_CAPTURE,
      iconPath: trayIconPath(),
      locale: ctx.effectiveLocale(),
      status: ctx.aggregateComputerStatus(),
      quitOnClose: ctx.model.quitOnClose === true,
      remoteAccess: ctx.remoteAccessStatus(),
      desktopPower: ctx.desktopPowerStatus?.() ?? null,
      show: ctx.showMainWindow,
      openRemoteAccessSettings: () => {
        ctx.showMainWindow();
        ctx.showRemoteAccessSettings();
      },
      connectPhone: () => void ctx.connectPhoneFromMenu(),
      openLocalSpaceInBrowser: () => void ctx.openLocalSpaceInBrowserFromMenu(),
      turnOffRemoteAccess: () => void ctx.turnOffRemoteAccess(),
      onToggleKeepAwake: (checked) => setDesktopPower({ keepAwake: checked }),
      onTogglePreventAutoLock: (checked) => setDesktopPower({ preventAutoLock: checked }),
      updaterState: ctx.desktopUpdater?.getState() ?? null,
      checkForUpdate: () => void ctx.checkForUpdateFromMenu(),
      downloadUpdate: () => void ctx.downloadUpdateFromMenu(),
      installUpdate: () => void ctx.installUpdateFromMenu(),
      onQuitOnClose: setQuitOnClose,
      onToggleAutoInstall: setAutoInstall,
      companionEnabled:
        ctx.companionSettingsView?.()?.supported === true &&
        ctx.companionSettingsView?.()?.enabled === true,
      companionOrbVisible: ctx.companionSettingsView?.()?.orbVisible,
      onQuickAsk: ctx.companionSettingsView?.()?.supported
        ? () => ctx.openCompanionBar?.()
        : undefined,
      onPointAndChat: ctx.companionSettingsView?.()?.supported
        ? () => ctx.openCompanionBar?.({ startPicker: true })
        : undefined,
      onToggleCompanionOrb: ctx.companionSettingsView?.()?.supported
        ? (visible) => void ctx.setCompanionSettings?.({ orbVisible: visible })
        : undefined,
      onHangUpVoice: () => {
        void ctx.handleCompanionAction?.({ type: "stopVoice" });
      },
      quit: () => app.quit(),
    });
  }

  /** Removes the native tray icon and drops the shell's reference to it. */
  function destroyTray() {
    ctx.tray?.destroy();
    ctx.tray = null;
  }

  /** The status-item icon each platform ships. */
  function trayIconPath() {
    const iconDir = ctx.appIdentity?.iconDir ?? "build";
    if (process.platform === "darwin") {
      return app.isPackaged
        ? path.join(process.resourcesPath, "trayTemplate.png")
        : path.join(ctx.REPO_ROOT, "apps", "desktop", iconDir, "trayTemplate.png");
    }
    // Windows uses its application icon in both builds: the packaged resource
    // copies build/icon.ico (or build/dev/icon.ico for Dev), and development
    // reads the same .ico from the tree. Linux has no status item.
    return app.isPackaged
      ? path.join(process.resourcesPath, "icon.ico")
      : path.join(ctx.REPO_ROOT, "apps", "desktop", iconDir, "icon.ico");
  }

  return {
    broadcastUpdaterState,
    checkForUpdateFromMenu,
    desktopUpdateAvailableMenu,
    desktopUpdateMenuItems,
    downloadUpdateFromMenu,
    destroyTray,
    installMenu,
    installTray,
    installUpdateFromMenu,
    markKeepRunningNoticeSeen,
    openLogsFolder,
    openReleaseNotesFromMenu,
    retryDriverInstallation,
    setAutoInstall,
    setDesktopPower,
    setQuitOnClose,
    showMessageDialog,
    trayIconPath,
  };
}

module.exports = { createTray, createTrayShell };
