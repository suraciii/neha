// A small dependency-injected menu-bar item. Electron stays at the main-process
// boundary so the tray's state transitions can be tested without a GUI.

const { formatComputerStatus, messages, normalizeLocale } = require("./i18n");
const { connectPhoneItem } = require("./menu");

function createTray({
  Tray,
  Menu,
  platform,
  capture,
  iconPath,
  locale = "en-US",
  status = "Offline",
  canStopComputer = false,
  quitOnClose = false,
  spaces = [],
  remoteAccess = /** @type {{ enabled?: boolean, mode?: string, port?: number, hasLocalSpace?: boolean, relayStatus?: string | null }} */ ({
    enabled: false,
    port: 7337,
  }),
  show,
  stop,
  stopAll,
  openRemoteAccessSettings,
  connectPhone,
  turnOffRemoteAccess,
  onQuitOnClose,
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
  let currentCanStop = canStopComputer === true;
  let currentQuitOnClose = quitOnClose === true;
  let currentSpaces = spaces;
  let currentRemoteAccess = remoteAccess;
  // A Windows status item opens the window on a left click; macOS keeps the
  // menu on click and leaves activation to the Dock.
  if (platform === "win32" && typeof tray.on === "function") {
    tray.on("click", () => show?.());
  }

  function update(next = {}) {
    if (destroyed) return;
    if (next.locale !== undefined) currentLocale = normalizeLocale(next.locale);
    if (next.status !== undefined) currentStatus = next.status;
    if (next.canStopComputer !== undefined) currentCanStop = next.canStopComputer === true;
    if (next.quitOnClose !== undefined) currentQuitOnClose = next.quitOnClose === true;
    if (next.spaces !== undefined) currentSpaces = next.spaces;
    if (next.remoteAccess !== undefined) currentRemoteAccess = next.remoteAccess;

    const copy = messages(currentLocale);
    const displayStatus = formatComputerStatus(currentStatus, currentLocale);
    tray.setToolTip(copy.trayTooltip(displayStatus));

    // Stop actions stay at top level as an immediate kill-switch while a Local
    // Computer is active, and disappear when offline so the menu never shows
    // disabled dead buttons.
    const stops = currentSpaces.length > 1
      ? [
        ...currentSpaces.map((entry) => ({
          label: copy.stopForSpace(entry.label),
          enabled: entry.enabled !== false,
          click: entry.click,
        })),
        { label: copy.stopAllLocalComputers, enabled: currentCanStop, click: stopAll },
      ]
      : currentSpaces.length === 1
        ? [{
          label: currentSpaces[0].inUse === true
            ? copy.stopForSpace(currentSpaces[0].label)
            : copy.stopLocalComputer,
          enabled: currentSpaces[0].enabled !== false,
          click: currentSpaces[0].click,
        }]
        : currentCanStop
          ? [{ label: copy.stopLocalComputer, enabled: true, click: stop }]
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
        ...(stops.length > 0 ? [{ type: "separator" }] : []),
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

    tray.setContextMenu(Menu.buildFromTemplate([
      { label: copy.openNeha, click: show },
      { type: "separator" },
      { label: copy.localComputerStatus(displayStatus), enabled: false },
      ...stops,
      ...remoteAccessItems,
      // Windows closes to its status item by default, so the quit preference
      // that controls that behavior sits on the status item's own menu too.
      ...(platform === "win32"
        ? [
          { type: "separator" },
          {
            label: copy.menuQuitOnClose,
            type: "checkbox",
            checked: currentQuitOnClose === true,
            click: (item) => onQuitOnClose?.(item.checked),
          },
        ]
        : []),
      { type: "separator" },
      { label: copy.quitNeha, click: quit },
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
