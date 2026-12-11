// A small dependency-injected menu-bar item. Electron stays at the main-process
// boundary so the tray's state transitions can be tested without a GUI.

function createTray({
  Tray,
  Menu,
  platform,
  capture,
  iconPath,
  status = "Offline",
  canStopComputer = false,
  spaces = [],
  remoteAccess = /** @type {{ enabled?: boolean, port?: number, hasLocalSpace?: boolean }} */ ({
    enabled: false,
    port: 7337,
  }),
  show,
  stop,
  stopAll,
  openRemoteAccessSettings,
  connectPhone,
  turnOffRemoteAccess,
  quit,
}) {
  // macOS and Windows both keep a status item; Linux has no equivalent shell
  // surface for this app.
  if ((platform !== "darwin" && platform !== "win32") || capture || typeof Tray !== "function") {
    return null;
  }

  let tray = new Tray(iconPath);
  let destroyed = false;
  let currentStatus = status;
  let currentCanStop = canStopComputer === true;
  let currentSpaces = spaces;
  let currentRemoteAccess = remoteAccess;
  // A Windows status item opens the window on a left click; macOS keeps the
  // menu on click and leaves activation to the Dock.
  if (platform === "win32" && typeof tray.on === "function") {
    tray.on("click", () => show?.());
  }

  function update(next = {}) {
    if (destroyed) return;
    if (next.status !== undefined) currentStatus = next.status;
    if (next.canStopComputer !== undefined) currentCanStop = next.canStopComputer === true;
    if (next.spaces !== undefined) currentSpaces = next.spaces;
    if (next.remoteAccess !== undefined) currentRemoteAccess = next.remoteAccess;
    tray.setToolTip(`Neha — Local Computer: ${currentStatus}`);
    // One daemon keeps the familiar single Stop action; several Spaces name
    // each one and offer the one action that ends them all.
    const stops = currentSpaces.length > 1
      ? [
        ...currentSpaces.map((entry) => ({
          label: `Stop for ${entry.label}`,
          enabled: entry.enabled !== false,
          click: entry.click,
        })),
        { label: "Stop All Local Computers", enabled: currentCanStop, click: stopAll },
      ]
      : [{
        label: currentSpaces.length === 1 && currentSpaces[0].inUse === true
          ? `Stop for ${currentSpaces[0].label}`
          : "Stop Local Computer",
        enabled: currentCanStop || currentSpaces.length === 1,
        click: currentSpaces.length === 1 ? currentSpaces[0].click : stop,
      }];
    tray.setContextMenu(Menu.buildFromTemplate([
      { label: "Show Neha", click: show },
      { label: `Local Computer: ${currentStatus}`, enabled: false },
      ...stops,
      { type: "separator" },
      {
        label: currentRemoteAccess?.enabled === true
          ? `Remote access: On (127.0.0.1:${currentRemoteAccess.port})`
          : "Remote access: Off",
        enabled: false,
      },
      { label: "Remote access settings…", click: openRemoteAccessSettings },
      {
        label: "Connect phone…",
        // Connect phone opens the Local Space, so a shell with no saved Local
        // Space entry keeps it disabled.
        enabled:
          currentRemoteAccess?.enabled === true &&
          currentRemoteAccess?.hasLocalSpace !== false,
        click: connectPhone,
      },
      {
        label: "Turn off Remote Access",
        enabled: currentRemoteAccess?.enabled === true,
        click: turnOffRemoteAccess,
      },
      { type: "separator" },
      { label: "Quit Neha", click: quit },
    ]));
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

module.exports = { createTray };
