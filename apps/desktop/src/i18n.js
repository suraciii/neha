// Electron-free copy and locale rules for the desktop shell's native menus and
// tray. Internal controller states stay English strings; display formatting
// happens at the menu/tray boundary here so logic never branches on translated
// words.

const SUPPORTED_LOCALES = Object.freeze(["en-US", "zh-CN"]);

/**
 * Returns the canonical supported locale when `value` is allowlisted, else null.
 *
 * @param {unknown} value
 * @returns {"en-US" | "zh-CN" | null}
 */
function validLocale(value) {
  return value === "en-US" || value === "zh-CN" ? value : null;
}

/**
 * Normalizes any BCP-47 system locale string to one of the supported locales.
 *
 * @param {unknown} value
 * @returns {"en-US" | "zh-CN"}
 */
function normalizeLocale(value) {
  if (value === "zh-CN") return "zh-CN";
  if (typeof value === "string" && value.toLowerCase().startsWith("zh")) return "zh-CN";
  return "en-US";
}

/**
 * Picks the active desktop shell locale: explicit user choice first, then the
 * operating system locale, falling back to English.
 *
 * @param {unknown} savedLocale
 * @param {unknown} systemLocale
 * @returns {"en-US" | "zh-CN"}
 */
function resolveLocale(savedLocale, systemLocale) {
  return validLocale(savedLocale) ?? normalizeLocale(systemLocale);
}

/**
 * Formats an internal Local Computer status label for display in `locale`.
 *
 * @param {string} status
 * @param {unknown} locale
 * @returns {string}
 */
function formatComputerStatus(status, locale) {
  const active = normalizeLocale(locale);
  if (active !== "zh-CN") return status;
  if (status === "Offline") return "离线";
  if (status === "Online") return "在线";
  if (status === "Pairing") return "配对中";
  if (status === "Being watched remotely") return "正在被远程查看";
  if (status === "Controlled remotely") return "正在被远程控制";

  const multi = /^Online \((\d+) Spaces\)$/.exec(status);
  if (multi) return `在线（${multi[1]} 个 Space）`;

  if (status.startsWith("In use by ")) {
    const names = status
      .slice("In use by ".length)
      .split(", ")
      .map((name) => {
        if (name === "your Local Space") return "本地 Space";
        if (name === "a Space") return "某个 Space";
        return name;
      })
      .join("、");
    return `正被 ${names} 使用`;
  }

  return status;
}

const MESSAGES = Object.freeze({
  "en-US": Object.freeze({
    openNeha: "Open Neha",
    quitNeha: "Quit Neha",
    trayTooltip: (status) => `Neha — Local Computer: ${status}`,
    localComputerStatus: (status) => `Local Computer: ${status}`,
    stopLocalComputer: "Stop Local Computer",
    stopForSpace: (label) => `Stop for ${label}`,
    stopAllLocalComputers: "Stop All Local Computers",
    remoteAccessOff: "Remote Access: Off",
    remoteAccessOn: (port) => `Remote Access: On (127.0.0.1:${port})`,
    remoteAccessSettings: "Remote Access Settings…",
    connectPhone: "Connect Phone…",
    turnOffRemoteAccess: "Turn Off Remote Access",
    menuAbout: "About Neha",
    menuSettings: "Settings",
    menuQuitOnClose: "Quit when window closes",
    menuOpenLogsFolder: "Open Logs Folder",
    menuServices: "Services",
    menuHide: "Hide Neha",
    menuHideOthers: "Hide Others",
    menuShowAll: "Show All",
    menuSpaces: "Spaces",
    menuSpacesEllipsis: "Spaces…",
    menuYourSpaces: "Your Spaces",
    menuBackTo: (label) => `Back to ${label}`,
    menuThisComputer: "This computer",
    menuAddSpace: "Add a Space…",
    menuLocalComputer: "Local Computer",
    menuAllSpacesStatus: (status) => `All Spaces: ${status}`,
    menuConnectThisComputer: "Connect this computer…",
    menuStartForSpace: (label) => `Start for ${label}`,
    menuRemoteAccess: "Remote Access",
    menuWindow: "Window",
    driverLabels: Object.freeze({
      installing: "Installing app control driver…",
      installed: "App control driver installed",
      unavailable: "App control driver unavailable",
    }),
    retryDriver: "Retry driver installation",
    updateCheck: "Check for Updates…",
    updateChecking: "Checking for Updates…",
    updateDownloading: (version, progress) => `Downloading v${version} (${progress}%)…`,
    updateDownloadEllipsis: (version) => `Download Update to v${version}…`,
    updateRestartEllipsis: (version) => `Restart to Update to v${version}…`,
    updateInstalling: "Installing Update…",
    updateAvailable: "Update Available",
    updateDownload: (version) => `Download Update to v${version}`,
    updateRestart: (version) => `Restart to Update to v${version}`,
    updateReleaseNotes: "Release Notes",
    updateNotNow: "Not now",
  }),
  "zh-CN": Object.freeze({
    openNeha: "打开 Neha",
    quitNeha: "退出 Neha",
    trayTooltip: (status) => `Neha — 本地计算机：${status}`,
    localComputerStatus: (status) => `本地计算机：${status}`,
    stopLocalComputer: "停止本地计算机",
    stopForSpace: (label) => `为 ${label} 停止`,
    stopAllLocalComputers: "停止全部本地计算机",
    remoteAccessOff: "远程访问：未开启",
    remoteAccessOn: (port) => `远程访问：已开启 (127.0.0.1:${port})`,
    remoteAccessSettings: "远程访问设置…",
    connectPhone: "连接手机…",
    turnOffRemoteAccess: "关闭远程访问",
    menuAbout: "关于 Neha",
    menuSettings: "设置",
    menuQuitOnClose: "关闭窗口时退出",
    menuOpenLogsFolder: "打开日志文件夹",
    menuServices: "服务",
    menuHide: "隐藏 Neha",
    menuHideOthers: "隐藏其他",
    menuShowAll: "全部显示",
    menuSpaces: "Spaces",
    menuSpacesEllipsis: "切换 Space…",
    menuYourSpaces: "我的 Spaces",
    menuBackTo: (label) => `返回 ${label}`,
    menuThisComputer: "这台计算机",
    menuAddSpace: "添加 Space…",
    menuLocalComputer: "本地计算机",
    menuAllSpacesStatus: (status) => `全部 Space：${status}`,
    menuConnectThisComputer: "连接这台计算机…",
    menuStartForSpace: (label) => `为 ${label} 启动`,
    menuRemoteAccess: "远程访问",
    menuWindow: "窗口",
    driverLabels: Object.freeze({
      installing: "正在安装应用控制驱动…",
      installed: "应用控制驱动已安装",
      unavailable: "应用控制驱动不可用",
    }),
    retryDriver: "重试安装驱动",
    updateCheck: "检查更新…",
    updateChecking: "正在检查更新…",
    updateDownloading: (version, progress) => `正在下载 v${version}（${progress}%）…`,
    updateDownloadEllipsis: (version) => `下载更新 v${version}…`,
    updateRestartEllipsis: (version) => `重启并更新到 v${version}…`,
    updateInstalling: "正在安装更新…",
    updateAvailable: "有可用更新",
    updateDownload: (version) => `下载更新 v${version}`,
    updateRestart: (version) => `重启并更新到 v${version}`,
    updateReleaseNotes: "更新日志",
    updateNotNow: "暂不更新",
  }),
});

/**
 * Returns the localized native shell message table for `locale`.
 *
 * @param {unknown} locale
 */
function messages(locale) {
  return MESSAGES[normalizeLocale(locale)];
}

module.exports = {
  SUPPORTED_LOCALES,
  formatComputerStatus,
  messages,
  normalizeLocale,
  resolveLocale,
  validLocale,
};
