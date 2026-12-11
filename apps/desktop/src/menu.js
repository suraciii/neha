// Electron-free native menu templates. The shell supplies state and actions;
// this module owns only their shape and platform differences.

function buildMenuTemplate({
  platform,
  quitOnClose = false,
  driverState,
  driverLabels = {},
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
  remoteAccess = /** @type {{ enabled?: boolean, port?: number, hasLocalSpace?: boolean }} */ ({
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
  const settings = driverState
    ? [{
      label: "Settings",
      submenu: [
        { label: driverLabels[driverState], enabled: false },
        ...(driverState === "unavailable"
          ? [{ label: "Retry driver installation", click: onRetryDriver }]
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
  /** @type {Array<Record<string, any>>} */
  const computerItems = [
    { label: active ? active.status : computerStatus, enabled: false },
  ];
  if (showComputerSummary && active && computerStatus !== active.status) {
    computerItems.push({ label: `All Spaces: ${computerStatus}`, enabled: false });
  }
  if (active?.canConnect) {
    computerItems.push({ label: "Connect this computer…", enabled: true, click: onConnectLocalComputer });
  } else if (active?.canStart) {
    computerItems.push({ label: `Start for ${active.label}`, enabled: true, click: onStartLocalComputer });
  } else if (active?.canStop || active?.inUse) {
    computerItems.push({ label: `Stop for ${active.label}`, enabled: true, click: onStopLocalComputer });
  }
  if (otherStops.length > 0) {
    computerItems.push(
      { type: "separator" },
      ...otherStops.map((stop) => ({
        label: `Stop for ${stop.label}`,
        enabled: stop.enabled !== false,
        click: stop.click,
      })),
    );
  }
  if (canStopAllComputers) {
    computerItems.push({
      label: "Stop All Local Computers",
      enabled: true,
      click: onStopAllLocalComputers,
    });
  }
  if (computerStops.length === 1 && !active?.canStop) {
    const stop = computerStops[0];
    computerItems.push({
      label: stop.inUse === true ? `Stop for ${stop.label}` : "Stop Local Computer",
      enabled: true,
      click: stop.click,
    });
  } else if (computerStops.length === 0 && canStopComputer === true) {
    computerItems.push({
      label: "Stop Local Computer",
      enabled: true,
      click: onStopLocalComputer,
    });
  }
  if (computerItems.length === 1 && canStopComputer !== true) {
    computerItems.push({ label: "Stop Local Computer", enabled: false });
  }
  const localComputer = {
    label: "Local Computer",
    submenu: computerItems,
  };
  // One reusable Remote Access menu for both platforms. The status is read
  // only; the actions that change it live in the trusted launcher.
  const remoteAccessOn = remoteAccess?.enabled === true;
  // Connect phone is a Local Space action; without a saved Local Space there
  // is no Space it may open or start.
  const hasLocalSpace = remoteAccess?.hasLocalSpace !== false;
  const remoteAccessItems = [
    {
      label: remoteAccessOn
        ? `Remote access: On (127.0.0.1:${remoteAccess.port})`
        : "Remote access: Off",
      enabled: false,
    },
    { label: "Remote access settings…", click: onRemoteAccessSettings },
    {
      label: "Connect phone…",
      enabled: remoteAccessOn && hasLocalSpace,
      click: onConnectPhone,
    },
    { label: "Turn off Remote Access", enabled: remoteAccessOn, click: onTurnOffRemoteAccess },
  ];
  const remoteAccessMenu = { label: "Remote Access", submenu: remoteAccessItems };

  if (platform === "darwin") {
    return [
      {
        label: "Neha",
        submenu: [
          { label: "About Neha", role: "about" },
          ...settings,
          {
            label: "Quit when window closes",
            type: "checkbox",
            checked: quitOnClose === true,
            click: (item) => onQuitOnClose(item.checked),
          },
          { label: "Open Logs Folder", click: onOpenLogsFolder },
          ...updateItems,
          { type: "separator" },
          { label: "Services", role: "services" },
          { label: "Hide Neha", role: "hide" },
          { label: "Hide Others", role: "hideOthers" },
          { label: "Show All", role: "unhide" },
          { type: "separator" },
          { label: "Quit Neha", role: "quit" },
        ],
      },
      {
        label: "Spaces",
        submenu: [
          { label: "Spaces…", accelerator: "CommandOrControl+Shift+K", click: onOpenSpaces },
          ...rootItems,
          ...savedSpaces,
          { type: "separator" },
          { label: "Add a Space…", click: onAddSpace },
        ],
      },
      localComputer,
      remoteAccessMenu,
      { role: "editMenu" },
      {
        label: "Window",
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
        { label: "Spaces…", accelerator: "CommandOrControl+Shift+K", click: onOpenSpaces },
        ...rootItems,
        ...settings,
        ...savedSpaces,
        { type: "separator" },
        { label: "Add a Space…", click: onAddSpace },
        { type: "separator" },
        remoteAccessMenu,
        { label: "Open Logs Folder", click: onOpenLogsFolder },
        ...updateItems,
        { type: "separator" },
        { role: "quit" },
      ],
    },
    localComputer,
    { role: "editMenu" },
    ...updateAvailableItems,
  ];
}

module.exports = { buildMenuTemplate };
