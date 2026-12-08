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
  show,
  stop,
  stopAll,
  quit,
}) {
  if (platform !== "darwin" || capture || typeof Tray !== "function") return null;

  let tray = new Tray(iconPath);
  let destroyed = false;
  let currentStatus = status;
  let currentCanStop = canStopComputer === true;
  let currentSpaces = spaces;

  function update(next = {}) {
    if (destroyed) return;
    if (next.status !== undefined) currentStatus = next.status;
    if (next.canStopComputer !== undefined) currentCanStop = next.canStopComputer === true;
    if (next.spaces !== undefined) currentSpaces = next.spaces;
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
        label: "Stop Local Computer",
        enabled: currentCanStop || currentSpaces.length === 1,
        click: currentSpaces.length === 1 ? currentSpaces[0].click : stop,
      }];
    tray.setContextMenu(Menu.buildFromTemplate([
      { label: "Show Neha", click: show },
      { label: `Local Computer: ${currentStatus}`, enabled: false },
      ...stops,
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
