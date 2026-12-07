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
  show,
  stop,
  quit,
}) {
  if (platform !== "darwin" || capture || typeof Tray !== "function") return null;

  let tray = new Tray(iconPath);
  let destroyed = false;
  let currentStatus = status;
  let currentCanStop = canStopComputer === true;

  function update(next = {}) {
    if (destroyed) return;
    if (next.status !== undefined) currentStatus = next.status;
    if (next.canStopComputer !== undefined) currentCanStop = next.canStopComputer === true;
    tray.setToolTip(`Neha — Local Computer: ${currentStatus}`);
    tray.setContextMenu(Menu.buildFromTemplate([
      { label: "Show Neha", click: show },
      { label: `Local Computer: ${currentStatus}`, enabled: false },
      { label: "Stop Local Computer", enabled: currentCanStop, click: stop },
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
