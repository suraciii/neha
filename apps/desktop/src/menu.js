// Electron-free native menu templates. The shell supplies state and actions;
// this module owns only their shape and platform differences.

const { formatComputerStatus, messages, normalizeLocale } = require("./i18n");

function buildMenuTemplate({
  platform,
  locale = "en-US",
  quitOnClose = false,
  driverState,
  driverLabels = null,
  rootItem = null,
  spaceItems = [],
  updateItems = [],
  updateAvailableItems = [],
  computerStatus = "Offline",
  activeComputer = null,
  computerStops = [],
  canStopAllComputers = false,
  canStopComputer = false,
  showComputerSummary = false,
  remoteAccess = /** @type {{ enabled?: boolean, mode?: string, port?: number, hasLocalSpace?: boolean }} */ ({
    enabled: false,
    port: 7337,
  }),
  onOpenSpaces,
  onAddSpace,
  onOpenLogsFolder,
  onRemoteAccessSettings,
  onConnectPhone,
  onTurnOffRemoteAccess,
  onConnectLocalComputer,
  onStartLocalComputer,
  onStopLocalComputer,
  onStopAllLocalComputers,
  onRetryDriver,
  onQuitOnClose,
}) {
  const activeLocale = normalizeLocale(locale);
  const copy = messages(activeLocale);
  const resolvedDriverLabels = driverLabels ?? copy.driverLabels;
  const settings = driverState
    ? [{
      label: copy.menuSettings,
      submenu: [
        { label: resolvedDriverLabels[driverState] ?? copy.driverLabels[driverState], enabled: false },
        ...(driverState === "unavailable"
          ? [{ label: copy.retryDriver, click: onRetryDriver }]
          : []),
      ],
    }]
    : [];
  const rootItems = rootItem ? [rootItem] : [];
  const savedSpaces = spaceItems.length ? [{ type: "separator" }, ...spaceItems] : [];
  const active = activeComputer;
  const otherStops = computerStops.filter(
    (stop) => !active || stop.key !== active.key,
  );
  const formattedStatus = formatComputerStatus(computerStatus, activeLocale);
  const formattedActiveStatus = active ? formatComputerStatus(active.status, activeLocale) : null;
  /** @type {Array<Record<string, any>>} */
  const computerItems = [
    { label: formattedActiveStatus ?? formattedStatus, enabled: false },
  ];
  if (showComputerSummary && active && computerStatus !== active.status) {
    computerItems.push({ label: copy.menuAllSpacesStatus(formattedStatus), enabled: false });
  }
  if (active?.canConnect) {
    computerItems.push({ label: copy.menuConnectThisComputer, enabled: true, click: onConnectLocalComputer });
  } else if (active?.canStart) {
    computerItems.push({ label: copy.menuStartForSpace(active.label), enabled: true, click: onStartLocalComputer });
  } else if (active?.canStop || active?.inUse) {
    computerItems.push({ label: copy.stopForSpace(active.label), enabled: true, click: onStopLocalComputer });
  }
  if (otherStops.length > 0) {
    computerItems.push(
      { type: "separator" },
      ...otherStops.map((stop) => ({
        label: copy.stopForSpace(stop.label),
        enabled: stop.enabled !== false,
        click: stop.click,
      })),
    );
  }
  if (canStopAllComputers) {
    computerItems.push({
      label: copy.stopAllLocalComputers,
      enabled: true,
      click: onStopAllLocalComputers,
    });
  }
  if (computerStops.length === 1 && !active?.canStop) {
    const stop = computerStops[0];
    computerItems.push({
      label: stop.inUse === true ? copy.stopForSpace(stop.label) : copy.stopLocalComputer,
      enabled: true,
      click: stop.click,
    });
  } else if (computerStops.length === 0 && canStopComputer === true) {
    computerItems.push({
      label: copy.stopLocalComputer,
      enabled: true,
      click: onStopLocalComputer,
    });
  }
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
  const remoteAccessItems = remoteAccessOn
    ? [
      {
        label:
          remoteAccess.mode === "relay"
            ? copy.remoteAccessOnRelay
            : copy.remoteAccessOn(remoteAccess.port),
        enabled: false,
      },
      ...(hasLocalSpace ? [{ label: copy.connectPhone, click: onConnectPhone }] : []),
      { label: copy.remoteAccessSettings, click: onRemoteAccessSettings },
      { type: "separator" },
      { label: copy.turnOffRemoteAccess, click: onTurnOffRemoteAccess },
    ]
    : [
      { label: copy.remoteAccessOff, enabled: false },
      { label: copy.remoteAccessSettings, click: onRemoteAccessSettings },
    ];
  const remoteAccessMenu = { label: copy.menuRemoteAccess, submenu: remoteAccessItems };
  const quitOnCloseItem = {
    label: copy.menuQuitOnClose,
    type: "checkbox",
    checked: quitOnClose === true,
    click: (item) => onQuitOnClose(item.checked),
  };

  if (platform === "darwin") {
    return [
      {
        label: "Neha",
        submenu: [
          { label: copy.menuAbout, role: "about" },
          ...settings,
          quitOnCloseItem,
          { label: copy.menuOpenLogsFolder, click: onOpenLogsFolder },
          ...updateItems,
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
          { label: copy.menuSpacesEllipsis, accelerator: "CommandOrControl+Shift+K", click: onOpenSpaces },
          ...rootItems,
          ...savedSpaces,
          { type: "separator" },
          { label: copy.menuAddSpace, click: onAddSpace },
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
      label: "Neha",
      submenu: [
        { label: copy.menuSpacesEllipsis, accelerator: "CommandOrControl+Shift+K", click: onOpenSpaces },
        ...rootItems,
        ...settings,
        ...savedSpaces,
        { type: "separator" },
        { label: copy.menuAddSpace, click: onAddSpace },
        { type: "separator" },
        remoteAccessMenu,
        ...(platform === "win32" ? [quitOnCloseItem] : []),
        { label: copy.menuOpenLogsFolder, click: onOpenLogsFolder },
        ...updateItems,
        { type: "separator" },
        { label: copy.quitNeha, role: "quit" },
      ],
    },
    localComputer,
    { role: "editMenu" },
    ...updateAvailableItems,
  ];
}

module.exports = { buildMenuTemplate };
