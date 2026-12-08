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
  canStopComputer = false,
  onOpenSpaces,
  onAddSpace,
  onOpenLogsFolder,
  onStopLocalComputer,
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
  const localComputer = {
    label: "Local Computer",
    submenu: [
      { label: computerStatus, enabled: false },
      { label: "Stop Local Computer", enabled: canStopComputer === true, click: onStopLocalComputer },
    ],
  };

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
