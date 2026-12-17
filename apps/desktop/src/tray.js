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
  quitOnClose = false,
  remoteAccess = /** @type {{ enabled?: boolean, mode?: string, port?: number, hasLocalSpace?: boolean, relayStatus?: string | null }} */ ({
    enabled: false,
    port: 7337,
  }),
  show,
  openRemoteAccessSettings,
  connectPhone,
  openLocalSpaceInBrowser,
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
  let currentQuitOnClose = quitOnClose === true;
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
    if (next.quitOnClose !== undefined) currentQuitOnClose = next.quitOnClose === true;
    if (next.remoteAccess !== undefined) currentRemoteAccess = next.remoteAccess;

    const copy = messages(currentLocale);
    const displayStatus = formatComputerStatus(currentStatus, currentLocale);
    tray.setToolTip(copy.trayTooltip(displayStatus));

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

    tray.setContextMenu(Menu.buildFromTemplate([
      { label: copy.openNeha, click: show },
      { type: "separator" },
      // Running state is read-only: Neha keeps added Spaces online until the
      // user quits, so the tray never offers Start/Stop controls.
      { label: copy.localComputerStatus(displayStatus), enabled: false },
      ...openInBrowserItems,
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
