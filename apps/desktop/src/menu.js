// Electron-free native menu templates. The shell supplies state and actions;
// this module owns only their shape and platform differences.

const { formatComputerStatus, messages, normalizeLocale } = require("./i18n");

/**
 * Whether the relay's live state makes the Connect Phone dialog a dead end.
 *
 * A relay that never authenticated, currently sees no connection, or failed
 * its public HTTPS reachability probe cannot serve a QR a phone could reach,
 * so the native menu and tray disable that action until it recovers.
 *
 * @param {{ enabled?: boolean, mode?: string, relayStatus?: string | null, relayProbeStatus?: string | null } | null | undefined} remoteAccess
 */
function relayBlocksPhonePairing(remoteAccess) {
  return (
    remoteAccess?.mode === "relay" &&
    (remoteAccess.relayStatus === "auth_failed" ||
      remoteAccess.relayStatus === "disconnected" ||
      remoteAccess.relayProbeStatus === "failed")
  );
}

/**
 * One Connect Phone menu item, disabled when the relay cannot serve it.
 *
 * The same item shape reaches the application menu and the status-item menu,
 * so both surfaces agree about when the action is unavailable.
 *
 * @param {ReturnType<typeof messages>} copy
 * @param {{ mode?: string, relayStatus?: string | null } | null | undefined} remoteAccess
 * @param {(() => any) | undefined} onClick
 */
function connectPhoneItem(copy, remoteAccess, onClick) {
  if (relayBlocksPhonePairing(remoteAccess)) {
    return { label: copy.connectPhone, enabled: false, click: onClick };
  }
  return { label: copy.connectPhone, click: onClick };
}

/**
 * @typedef {{
 *   platform: string,
 *   appName?: string,
 *   locale?: unknown,
 *   quitOnClose?: boolean,
 *   driverState?: "installing" | "installed" | "unavailable" | null,
 *   driverLabels?: Record<string, string> | null,
 *   rootItem?: Record<string, any> | null,
 *   spaceItems?: Array<Record<string, any>>,
 *   updateItems?: Array<Record<string, any>>,
 *   autoInstallItem?: Record<string, any> | null,
 *   updateAvailableItems?: Array<Record<string, any>>,
 *   computerStatus?: string,
 *   activeComputer?: { status: string } | null,
 *   showComputerSummary?: boolean,
 *   remoteAccess?: { enabled?: boolean, mode?: string, port: number, hasLocalSpace?: boolean, relayStatus?: string | null },
 *   desktopPower?: { keepAwake?: boolean, preventAutoLock?: boolean, onAc?: boolean, keepAwakeActive?: boolean, preventAutoLockActive?: boolean, batteryPaused?: boolean } | null,
 *   onToggleKeepAwake?: (checked: boolean) => void,
 *   onTogglePreventAutoLock?: (checked: boolean) => void,
 *   onOpenSpaces?: () => void,
 *   onAddSpace?: () => void,
 *   onReload?: () => void,
 *   onClearCacheAndReload?: () => void,
 *   onBack?: () => void,
 *   onForward?: () => void,
 *   onOpenLogsFolder?: () => void,
 *   onRemoteAccessSettings?: () => void,
 *   onConnectPhone?: () => void,
 *   onOpenInBrowser?: () => void,
 *   onTurnOffRemoteAccess?: () => void,
 *   onRetryDriver?: () => void,
 *   onQuitOnClose?: (checked: boolean) => void,
 *   companionOrbVisible?: boolean,
 *   onQuickAsk?: () => void,
 *   onPointAndChat?: () => void,
 *   onToggleCompanionOrb?: (visible: boolean) => void,
 * }} MenuTemplateOptions
 */

/** @param {MenuTemplateOptions} options @returns {import("electron").MenuItemConstructorOptions[]} */
function buildMenuTemplate({
  platform,
  appName = "Neha",
  locale = "en-US",
  quitOnClose = false,
  driverState,
  driverLabels = null,
  rootItem = null,
  spaceItems = [],
  updateItems = [],
  autoInstallItem = null,
  updateAvailableItems = [],
  computerStatus = "Offline",
  activeComputer = null,
  showComputerSummary = false,
  remoteAccess = /** @type {{ enabled?: boolean, mode?: string, port: number, hasLocalSpace?: boolean, relayStatus?: string | null }} */ ({
    enabled: false,
    port: 7337,
  }),
  desktopPower = null,
  onToggleKeepAwake,
  onTogglePreventAutoLock,
  onOpenSpaces,
  onAddSpace,
  onReload,
  onClearCacheAndReload,
  onBack,
  onForward,
  onOpenLogsFolder,
  onRemoteAccessSettings,
  onConnectPhone,
  onOpenInBrowser,
  onTurnOffRemoteAccess,
  onRetryDriver,
  onQuitOnClose,
  companionOrbVisible,
  onQuickAsk,
  onPointAndChat,
  onToggleCompanionOrb,
}) {
  const activeLocale = normalizeLocale(locale);
  const brand = typeof appName === "string" && appName.trim() !== "" ? appName.trim() : "Neha";
  const copy = messages(activeLocale, brand);
  const resolvedDriverLabels = driverLabels ?? copy.driverLabels;
  /** @type {import("electron").MenuItemConstructorOptions[]} */
  const settings = driverState
    ? [
        {
          label: copy.menuSettings,
          submenu: [
            {
              label: resolvedDriverLabels[driverState] ?? copy.driverLabels[driverState],
              enabled: false,
            },
            ...(driverState === "unavailable"
              ? [{ label: copy.retryDriver, click: onRetryDriver }]
              : []),
          ],
        },
      ]
    : [];
  const rootItems = rootItem ? [rootItem] : [];
  const savedSpaces = spaceItems.length ? [{ type: "separator" }, ...spaceItems] : [];
  const active = activeComputer;
  const formattedStatus = formatComputerStatus(computerStatus, activeLocale);
  const formattedActiveStatus = active ? formatComputerStatus(active.status, activeLocale) : null;
  // Running state is read-only: Spaces stay online until the user quits, so
  // the Local Computer menu never offers Start, Stop, or Connect controls.
  const desktopPowerItems = desktopPower
    ? [
        ...(desktopPower.preventAutoLockActive === true
          ? [{ label: copy.preventingAutoLock, enabled: false }]
          : []),
        ...(desktopPower.batteryPaused === true
          ? [{ label: copy.batteryPausedAutoLock, enabled: false }]
          : []),
        {
          label: copy.keepComputerAwake,
          type: /** @type {"checkbox"} */ ("checkbox"),
          checked: desktopPower.keepAwake === true,
          click: (/** @type {{ checked?: boolean }} */ item) =>
            onToggleKeepAwake?.(item.checked === true),
        },
        { label: copy.keepComputerAwakeNote, enabled: false },
        {
          label: copy.keepDesktopUnlocked,
          type: /** @type {"checkbox"} */ ("checkbox"),
          checked: desktopPower.preventAutoLock === true,
          click: (/** @type {{ checked?: boolean }} */ item) =>
            onTogglePreventAutoLock?.(item.checked === true),
        },
        { label: copy.keepDesktopUnlockedNote, enabled: false },
      ]
    : [];
  /** @type {import("electron").MenuItemConstructorOptions[]} */
  const computerItems = [
    ...(desktopPower?.preventAutoLockActive === true
      ? [{ label: copy.preventingAutoLock, enabled: false }]
      : []),
    ...(desktopPower?.batteryPaused === true
      ? [{ label: copy.batteryPausedAutoLock, enabled: false }]
      : []),
    { label: formattedActiveStatus ?? formattedStatus, enabled: false },
  ];
  if (showComputerSummary && active && computerStatus !== active.status) {
    computerItems.push({ label: copy.menuAllSpacesStatus(formattedStatus), enabled: false });
  }
  if (desktopPowerItems.length > 0) {
    computerItems.push({ type: "separator" }, ...desktopPowerItems);
  }
  // Opening the Local Space in the system browser is a Local Space action;
  // only a shell that knows the Local Space exists offers it.
  if (remoteAccess?.hasLocalSpace === true) {
    computerItems.push(
      { type: "separator" },
      { label: copy.menuOpenInBrowser, click: onOpenInBrowser },
    );
  }
  /** @type {import("electron").MenuItemConstructorOptions} */
  const localComputer = {
    label: copy.menuLocalComputer,
    submenu: computerItems,
  };
  // One reusable Remote Access menu for both platforms. The status is read
  // only; actionable items appear only when they apply to the current state.
  const remoteAccessOn = remoteAccess?.enabled === true;
  // Connect phone is a Local Space action; without a saved Local Space there
  // is no Space it may open or start.
  const hasLocalSpace = remoteAccess?.hasLocalSpace !== false;
  /** @type {import("electron").MenuItemConstructorOptions[]} */
  const remoteAccessItems = remoteAccessOn
    ? [
        {
          label:
            remoteAccess.mode === "relay"
              ? copy.remoteAccessOnRelay
              : copy.remoteAccessOn(remoteAccess.port),
          enabled: false,
        },
        ...(hasLocalSpace ? [connectPhoneItem(copy, remoteAccess, onConnectPhone)] : []),
        { label: copy.remoteAccessSettings, click: onRemoteAccessSettings },
        { type: "separator" },
        { label: copy.turnOffRemoteAccess, click: onTurnOffRemoteAccess },
      ]
    : [
        { label: copy.remoteAccessOff, enabled: false },
        { label: copy.remoteAccessSettings, click: onRemoteAccessSettings },
      ];
  /** @type {import("electron").MenuItemConstructorOptions} */
  const remoteAccessMenu = { label: copy.menuRemoteAccess, submenu: remoteAccessItems };
  /** @type {import("electron").MenuItemConstructorOptions} */
  const quitOnCloseItem = {
    label: copy.menuQuitOnClose,
    type: "checkbox",
    checked: quitOnClose === true,
    click: (/** @type {{ checked?: boolean }} */ item) => onQuitOnClose?.(item.checked === true),
  };
  /** @type {import("electron").MenuItemConstructorOptions[]} */
  const companionMenuItems =
    typeof onQuickAsk === "function" ||
    typeof onPointAndChat === "function" ||
    typeof onToggleCompanionOrb === "function"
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
                  type: /** @type {"checkbox"} */ ("checkbox"),
                  checked: companionOrbVisible !== false,
                  click: (/** @type {{ checked?: boolean }} */ item) =>
                    onToggleCompanionOrb(item.checked === true),
                },
              ]
            : []),
        ]
      : [];

  /** @type {import("electron").MenuItemConstructorOptions[]} */
  const historyItems = [
    ...(typeof onBack === "function"
      ? [
          {
            label: copy.menuBack,
            accelerator: platform === "darwin" ? "Command+[" : "Alt+Left",
            click: onBack,
          },
        ]
      : []),
    ...(typeof onForward === "function"
      ? [
          {
            label: copy.menuForward,
            accelerator: platform === "darwin" ? "Command+]" : "Alt+Right",
            click: onForward,
          },
        ]
      : []),
  ];
  /** @type {import("electron").MenuItemConstructorOptions[]} */
  const reloadItems =
    historyItems.length > 0 ||
    typeof onReload === "function" ||
    typeof onClearCacheAndReload === "function"
      ? [
          { type: "separator" },
          ...historyItems,
          ...(typeof onReload === "function"
            ? [{ label: copy.menuReload, accelerator: "CommandOrControl+R", click: onReload }]
            : []),
          ...(typeof onClearCacheAndReload === "function"
            ? [
                {
                  label: copy.menuClearCacheAndReload,
                  accelerator: "CommandOrControl+Shift+R",
                  click: onClearCacheAndReload,
                },
              ]
            : []),
        ]
      : [];

  if (platform === "darwin") {
    return [
      {
        label: brand,
        submenu: [
          { label: copy.menuAbout, role: "about" },
          ...settings,
          ...companionMenuItems,
          quitOnCloseItem,
          { label: copy.menuOpenLogsFolder, click: onOpenLogsFolder },
          ...updateItems,
          ...(autoInstallItem ? [autoInstallItem] : []),
          { type: "separator" },
          { label: copy.menuServices, role: "services" },
          { label: copy.menuHide, role: "hide" },
          { label: copy.menuHideOthers, role: "hideOthers" },
          { label: copy.menuShowAll, role: "unhide" },
          { type: "separator" },
          { label: copy.quitNeha, role: "quit" },
        ],
      },
      {
        label: copy.menuSpaces,
        submenu: [
          {
            label: copy.menuSpacesEllipsis,
            accelerator: "CommandOrControl+Shift+K",
            click: onOpenSpaces,
          },
          ...rootItems,
          ...savedSpaces,
          { type: "separator" },
          { label: copy.menuAddSpace, click: onAddSpace },
          ...reloadItems,
        ],
      },
      localComputer,
      remoteAccessMenu,
      { role: "editMenu" },
      {
        label: copy.menuWindow,
        role: "window",
        submenu: [
          { role: "minimize" },
          { role: "close", accelerator: "CommandOrControl+W" },
          { role: "zoom" },
          { type: "separator" },
          { role: "front" },
        ],
      },
      ...updateAvailableItems,
    ];
  }

  return [
    {
      label: brand,
      submenu: [
        {
          label: copy.menuSpacesEllipsis,
          accelerator: "CommandOrControl+Shift+K",
          click: onOpenSpaces,
        },
        ...rootItems,
        ...settings,
        ...savedSpaces,
        { type: "separator" },
        { label: copy.menuAddSpace, click: onAddSpace },
        ...reloadItems,
        { type: "separator" },
        remoteAccessMenu,
        ...companionMenuItems,
        ...(platform === "win32" ? [quitOnCloseItem] : []),
        { label: copy.menuOpenLogsFolder, click: onOpenLogsFolder },
        ...updateItems,
        ...(autoInstallItem ? [autoInstallItem] : []),
        { type: "separator" },
        { label: copy.quitNeha, role: "quit" },
      ],
    },
    localComputer,
    { role: "editMenu" },
    ...updateAvailableItems,
  ];
}

module.exports = { buildMenuTemplate, connectPhoneItem, relayBlocksPhonePairing };
