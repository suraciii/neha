// Electron-free copy and locale rules for the desktop shell's native menus and
// tray. Internal controller states stay English strings; display formatting
// happens at the menu/tray boundary here so logic never branches on translated
// words.

// The mainland and Chinese-region time zones whose readers expect Chinese on
// a first open, even when the OS reports only a neutral locale tag or none.
const CHINESE_TIME_ZONES = Object.freeze([
  "Asia/Shanghai",
  "Asia/Chongqing",
  "Asia/Harbin",
  "Asia/Urumqi",
  "Asia/Hong_Kong",
  "Asia/Macau",
  "Asia/Taipei",
]);
const CHINESE_TIME_ZONE_SET = new Set(CHINESE_TIME_ZONES.map((zone) => zone.toLowerCase()));
const NEUTRAL_LANGUAGE_TAG = /^(?:c|posix)(?:[._].*)?$/;

// Allowed 0-2 slashes: `UTC`, `GMT`, `CET`, and `EST5EDT` are single-segment
// IANA names, and `Region/City` / `Region/Subregion/City` are the nested forms.
// The first character must be a letter, so pure offsets (`+08:00`, `-05:00`)
// that V8 accepts but the Space's Rust time-zone lookup rejects never pass.
const IANA_TIME_ZONE_PATTERN = /^[A-Za-z][A-Za-z0-9_+-]*(?:\/[A-Za-z0-9_+-]+){0,2}$/;
const MAX_TIME_ZONE_LENGTH = 64;
// IANA names that V8's `Intl.supportedValuesOf("timeZone")` leaves out but the
// Space accepts under their modern spelling.
const MODERN_IANA_ALIASES = ["UTC", "Asia/Kolkata", "Europe/Kyiv", "America/Ciudad_Juarez"];

/** The canonical spelling of each supported IANA name, lowercased, or null. */
/** @type {Map<string, string> | null} */
let canonicalTimeZoneMap = null;

function getCanonicalTimeZoneMap() {
  if (canonicalTimeZoneMap !== null) return canonicalTimeZoneMap;
  const map = new Map();
  const supported =
    typeof Intl.supportedValuesOf === "function" ? Intl.supportedValuesOf("timeZone") : [];
  for (const zone of [...supported, ...MODERN_IANA_ALIASES]) {
    map.set(zone.toLowerCase(), zone);
  }
  canonicalTimeZoneMap = map;
  return map;
}

/**
 * Validates one IANA time-zone name and returns its canonical spelling.
 *
 * A name the Space could not resolve must never reach the saved list, so this
 * rejects anything outside the IANA shape (including pure offsets), the
 * `SystemV/` names the Space refuses, and names `Intl` does not know. Case is
 * normalized to the canonical IANA spelling, and `Etc/UTC`/`utc` become `UTC`.
 *
 * @param {unknown} value
 * @returns {string | null}
 */
function validTimeZone(value) {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  if (
    trimmed.length === 0 ||
    trimmed.length > MAX_TIME_ZONE_LENGTH ||
    !IANA_TIME_ZONE_PATTERN.test(trimmed) ||
    // ICU keeps these legacy names; the Space's Rust lookup rejects them.
    /^SystemV\//i.test(trimmed)
  ) {
    return null;
  }
  let resolved;
  try {
    resolved = new Intl.DateTimeFormat("en-US", { timeZone: trimmed }).resolvedOptions().timeZone;
  } catch {
    return null;
  }
  const lower = trimmed.toLowerCase();
  if (lower === "utc" || lower === "etc/utc") return "UTC";
  const canonical = getCanonicalTimeZoneMap().get(lower);
  if (canonical !== undefined) return canonical;
  // A single-segment name or an alias such as `est5edt`: keep the spelling
  // `Intl` resolves when it differs from the input only by case, never
  // downgrading a modern alias to its deprecated name.
  if (typeof resolved === "string" && resolved.toLowerCase() === lower) return resolved;
  return trimmed;
}

/**
 * The operating system's IANA time zone, or null when `Intl` cannot report it.
 *
 * @returns {string | null}
 */
function detectSystemTimeZone() {
  try {
    return validTimeZone(new Intl.DateTimeFormat().resolvedOptions().timeZone);
  } catch {
    return null;
  }
}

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
 * Matches any BCP-47 tag whose primary language is Chinese or English.
 *
 * @param {unknown} value
 * @returns {"en-US" | "zh-CN" | null}
 */
function matchSupportedLocale(value) {
  if (typeof value !== "string") return null;
  const lower = value.trim().toLowerCase();
  if (lower === "zh" || lower.startsWith("zh-") || lower.startsWith("zh_")) return "zh-CN";
  if (lower === "en" || lower.startsWith("en-") || lower.startsWith("en_")) return "en-US";
  return null;
}

/**
 * Whether a locale tag states no usable language preference.
 *
 * @param {unknown} value
 * @returns {boolean}
 */
function neutralLanguageTag(value) {
  if (typeof value !== "string") return true;
  const lower = value.trim().toLowerCase();
  return lower === "" || NEUTRAL_LANGUAGE_TAG.test(lower);
}

/**
 * Whether a time zone is one of the Chinese-region zones that stand in for a
 * neutral or missing system language.
 *
 * @param {unknown} value
 * @returns {boolean}
 */
function isChineseTimeZone(value) {
  return typeof value === "string" && CHINESE_TIME_ZONE_SET.has(value.trim().toLowerCase());
}

/**
 * Picks the operating-system locale, in the user's own preference order.
 *
 * Electron's `app.getPreferredSystemLanguages()` is authoritative on macOS,
 * where `app.getLocale()` reflects the bundle's own localizations instead of
 * the user's language list. Every entry is matched in order; an unsupported
 * list falls back to `app.getLocale()`. A neutral or missing list has no
 * stated preference, so a Chinese-region time zone falls back to Chinese
 * even when `app.getLocale()` only names English by default; an explicit
 * `en-*` entry in the list still keeps English.
 *
 * @param {unknown} preferredLanguages
 * @param {unknown} fallbackLocale
 * @param {unknown} [timeZone] explicit device zone for tests; defaults to the host's
 * @returns {"en-US" | "zh-CN"}
 */
function resolveSystemLocale(
  preferredLanguages,
  fallbackLocale,
  timeZone = detectSystemTimeZone(),
) {
  if (Array.isArray(preferredLanguages)) {
    for (const tag of preferredLanguages) {
      const matched = matchSupportedLocale(tag);
      if (matched !== null) return matched;
    }
  }
  const listNeutral =
    !Array.isArray(preferredLanguages) ||
    preferredLanguages.every((tag) => neutralLanguageTag(tag));
  const fallback = matchSupportedLocale(fallbackLocale);
  if (fallback === "zh-CN") return "zh-CN";
  if (fallback === "en-US") {
    return listNeutral && isChineseTimeZone(timeZone) ? "zh-CN" : "en-US";
  }
  if (listNeutral && neutralLanguageTag(fallbackLocale) && isChineseTimeZone(timeZone)) {
    return "zh-CN";
  }
  return "en-US";
}

/**
 * Picks the active desktop shell locale: explicit user choice first, then the
 * operating system locale, falling back to English.
 *
 * The second argument may be either the ordered system language list (with
 * `fallbackLocale` beside it) or a single system locale, so older two-argument
 * callers keep their behavior.
 *
 * @param {unknown} savedLocale
 * @param {unknown} preferredLanguagesOrSystemLocale
 * @param {unknown} [fallbackLocale]
 * @param {unknown} [timeZone] explicit device zone for tests; defaults to the host's
 * @returns {"en-US" | "zh-CN"}
 */
function resolveLocale(savedLocale, preferredLanguagesOrSystemLocale, fallbackLocale, timeZone) {
  const saved = validLocale(savedLocale);
  if (saved !== null) return saved;
  if (Array.isArray(preferredLanguagesOrSystemLocale)) {
    return resolveSystemLocale(preferredLanguagesOrSystemLocale, fallbackLocale, timeZone);
  }
  if (typeof preferredLanguagesOrSystemLocale === "string") {
    // The two-argument callers hand over one system locale, not a list.
    const matched = matchSupportedLocale(preferredLanguagesOrSystemLocale);
    if (matched !== null) return matched;
    if (neutralLanguageTag(preferredLanguagesOrSystemLocale)) {
      return isChineseTimeZone(timeZone ?? detectSystemTimeZone()) ? "zh-CN" : "en-US";
    }
    return normalizeLocale(preferredLanguagesOrSystemLocale);
  }
  return resolveSystemLocale(undefined, fallbackLocale, timeZone);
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
  if (status === "Being watched remotely") return "正在被远程观看";
  if (status === "Controlled remotely") return "正在被远程控制";
  if (status === "Needs update") return "需要更新";
  if (status === "Space needs update") return "需要更新 Space";
  if (status === "Update available") return "有可用更新";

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

/** @param {string} appName */
function buildEnglishMessages(appName) {
  return Object.freeze({
    openNeha: `Open ${appName}`,
    quitNeha: `Quit ${appName}`,
    trayTooltip: (/** @type {string} */ status) => `${appName} — Local Computer: ${status}`,
    trayTooltipVoice: (/** @type {string} */ status, /** @type {string} */ callLabel) =>
      `${appName} — Local Computer: ${status} — ${callLabel}`,
    trayTooltipReady: (/** @type {string} */ version) =>
      `${appName} — v${version} ready, choose Restart to Update`,
    trayTooltipReadyNightly: (/** @type {number | string} */ run) =>
      `${appName} — Nightly #${run} ready, choose Restart to Update`,
    voiceCallActive: "Voice call active",
    voiceCallActiveWithBot: (/** @type {string} */ bot) => `Voice call with ${bot}`,
    voiceCallHangUp: "Hang up voice",
    localComputerStatus: (/** @type {string} */ status) => `Local Computer: ${status}`,
    remoteAccessOff: "Remote Access: Off",
    remoteAccessOn: (/** @type {number} */ port) => `Remote Access: On (127.0.0.1:${port})`,
    remoteAccessOnRelay: "Remote Access: On (relay)",
    remoteAccessSettings: "Remote Access Settings…",
    connectPhone: "Connect Phone…",
    turnOffRemoteAccess: "Turn Off Remote Access",
    keepComputerAwake: "Keep this computer awake",
    keepComputerAwakeNote:
      "Prevents automatic sleep so commands, files, and background work stay online. Pauses automatically on battery.",
    keepDesktopUnlocked: "Keep desktop unlocked while plugged in",
    preventingAutoLock: "Preventing auto-lock",
    keepDesktopUnlockedNote:
      "Keeps the display from auto-locking while plugged in so you can operate desktop apps from your phone. Manual lock still works immediately. Recommended only in private spaces.",
    batteryPausedAutoLock: "Paused on battery",
    menuAbout: `About ${appName}`,
    menuSettings: "Settings",
    menuQuitOnClose: "Quit when window closes",
    menuOpenLogsFolder: "Open Logs Folder",
    menuServices: "Services",
    menuHide: `Hide ${appName}`,
    menuHideOthers: "Hide Others",
    menuShowAll: "Show All",
    menuSpaces: "Spaces",
    menuSpacesEllipsis: "Spaces…",
    menuYourSpaces: "Your Spaces",
    menuBackTo: (/** @type {string} */ label) => `Back to ${label}`,
    menuThisComputer: "This computer",
    menuAddSpace: "Add a Space…",
    menuBack: "Back",
    menuForward: "Forward",
    menuReload: "Reload",
    menuClearCacheAndReload: "Clear Cache and Reload",
    menuLocalComputer: "Local Computer",
    menuOpenInBrowser: "Open Local Space in Browser",
    menuAllSpacesStatus: (/** @type {string} */ status) => `All Spaces: ${status}`,
    menuRemoteAccess: "Remote Access",
    menuWindow: "Window",
    // Desktop companion orb and quick composer menu labels.
    companionQuickAsk: "Quick Ask…",
    companionPointAndChat: "Point and Chat…",
    companionStartVoice: "Start Voice Chat",
    companionMoreBots: "More Bots",
    companionSettings: "Settings…",
    companionHideFromDesktop: "Hide from Desktop",
    companionShowOnDesktop: "Show on Desktop",
    // Native context-menu labels: editing, selected text, images, and links.
    contextUndo: "Undo",
    contextRedo: "Redo",
    contextCut: "Cut",
    contextCopy: "Copy",
    contextPaste: "Paste",
    contextPasteAndMatchStyle: "Paste and Match Style",
    contextSelectAll: "Select All",
    contextSpellingSuggestions: "Spelling Suggestions",
    contextCopyImage: "Copy Image",
    contextOpenInBrowser: "Open in Browser",
    contextCopyLinkAddress: "Copy Link Address",
    driverLabels: Object.freeze({
      installing: "Installing app control driver…",
      installed: "App control driver installed",
      unavailable: "App control driver unavailable",
    }),
    retryDriver: "Retry driver installation",
    updateCheck: "Check for Updates…",
    updateChecking: "Checking for Updates…",
    updateDownloading: (/** @type {string} */ version, /** @type {number} */ progress) =>
      `Downloading v${version} (${progress}%)…`,
    updateNightlyDownloading: (
      /** @type {number | string} */ run,
      /** @type {number} */ progress,
    ) => `Downloading Nightly #${run} (${progress}%)…`,
    updateDownloadEllipsis: (/** @type {string} */ version) => `Download Update to v${version}…`,
    updateRestartEllipsis: (/** @type {string} */ version) => `Restart to Update to v${version}…`,
    updateNightlyRestartEllipsis: (/** @type {number | string} */ run) =>
      `Restart to Update to Nightly #${run}…`,
    updateInstalling: "Installing Update…",
    updateAvailable: "Update Available",
    updateDownload: (/** @type {string} */ version) => `Download Update to v${version}`,
    updateRestart: (/** @type {string} */ version) => `Restart to Update to v${version}`,
    updateNightlyRestart: (/** @type {number | string} */ run) =>
      `Restart to Update to Nightly #${run}`,
    updateReleaseNotes: "Release Notes",
    updateViewChanges: "View Changes",
    updateNotNow: "Not now",
    // Native dialogs the shell shows itself: updates, quit,
    // Remote Access port collisions, Local Computer pairing, and app links.
    cancel: "Cancel",
    ok: "OK",
    open: "Open",
    updateFailedTitle: `${appName} update failed`,
    updateFailedMessage: "The update could not be completed. Try again.",
    releaseNotesFailedTitle: "Release notes could not be opened",
    releaseNotesFailedMessage: "Release notes could not be opened. Try again.",
    updateUpToDate: `${appName} is up to date.`,
    updateNightlyUpToDate: `${appName} is up to date with the latest Nightly.`,
    updateViewReleases: "View Releases",
    updateViewNightly: "View Nightly builds",
    updateUnsupportedDetail: "Official Neha releases are available on GitHub.",
    updateNightlyDetail: "Nightly builds are available from the official Nightly feed.",
    updateUnsupportedMessage: (/** @type {string} */ reason, /** @type {string} */ fallback) => {
      if (reason === "development") {
        return "This is a development build. Automatic updates are unavailable.";
      }
      if (reason === "unsupported") return "This build does not support automatic updates.";
      if (reason === "nightly") {
        return "Unsigned Nightly builds do not update automatically.";
      }
      return fallback ?? "";
    },
    updateBetaAvailable: (/** @type {string} */ version) =>
      `${appName} v${version} is available (Beta).`,
    updateBetaDetail:
      "Beta builds download only after you choose. Back up your local Space data before updating.",
    updateDownloadNow: "Download Update",
    updateRestartConfirm: (/** @type {string} */ version) =>
      `Restart ${appName} to install v${version}?`,
    updateNightlyRestartConfirm: (/** @type {number | string} */ run) =>
      `Restart ${appName} to install Nightly #${run}?`,
    updateRestartAction: "Restart to Update",
    updateStopDetail: "The Local Space and Local Computer will stop temporarily.",
    updateStopDetailRemote:
      "The Local Space and Local Computer will stop temporarily. The current remote viewing or control session will disconnect.",
    autoInstallUpdates: "Install updates automatically",
    autoInstallNotificationTitle: `${appName} update ready`,
    autoInstallNotificationPermission: (/** @type {string} */ version) =>
      `Restart to Update on this computer to finish installing v${version}.`,
    autoInstallNotificationFailed: (/** @type {string} */ version) =>
      `Automatic update to v${version} failed. Restart to Update manually to retry.`,
    quitFailedTitle: `${appName} did not quit`,
    quitFailedMessage: `${appName} could not stop the Local Space or Local Computer. Quit again to retry.`,
    keepRunningNoticeTitle: `${appName} is still running`,
    keepRunningNoticeBody: `${appName} keeps this computer online in the background. Quit from the menu bar or tray to take it offline.`,
    portInUseWarning: (/** @type {number} */ port) =>
      `Port ${port} is already in use. Choose another port or stop the program using it, then try again.`,
    portConflictMessage: (/** @type {number} */ port) =>
      `Port ${port} is already in use. Remote Access needs this port.`,
    portConflictDetail: `Another program is listening on this port. Stop it, choose a different port in Remote Access settings, or turn Remote Access off. ${appName} will not switch ports on its own.`,
    portConflictOpenSettings: "Open Remote Access settings",
    portConflictDismiss: "Not now",
    pairConnect: "Add this computer",
    pairMessage: "Add this computer to this Space?",
    pairDetail: (/** @type {string} */ origin, /** @type {string} */ workspace) =>
      [
        `Space: ${origin}`,
        `Working directory: ${workspace}`,
        "",
        "Only Bots you allow can use this computer’s files and apps.",
        `Quitting ${appName} takes this computer offline.`,
      ].join("\n"),
    startFailureTitle: `${appName} could not start`,
    startFailureDefault: "The Local Space could not start. Try again.",
    openInBrowserStartFailed: "The Local Space could not start.",
    openInBrowserNotRunning: "The Local Space is not running on this computer.",
    openInBrowserFailed: "The Local Space could not open in the browser.",
    browserOpenFailed: "The browser could not be opened.",
    logsLabel: (/** @type {string} */ file) => `Logs: ${file}`,
    loadFailedTitle: "This page could not open",
    loadFailedMessage: `${appName} could not load this page. Check that the Space is running or reachable, then try again.`,
    windowRootTitle: `Console — ${appName}`,
    linkConfirmTitle: `Open invitation in ${appName}`,
    linkConfirmMessage: `Open this invitation in ${appName}?`,
    linkConfirmDetail: (/** @type {string} */ origin) =>
      `From ${origin}. The desktop app will use the account signed in there.`,
    linkFailedTitle: "Invitation could not open",
    linkFailedMessage: "This invitation could not open",
    linkFailedDetail: (/** @type {string} */ origin) =>
      `The link from ${origin} may have expired. Return to the invitation page and try again.`,
    linkNameTakenTitle: "Choose another name for this Space",
    linkNameTakenMessage: "Your display name is already used in this Space",
    linkNameTakenDetail: (/** @type {string} */ origin) =>
      `Return to the invitation page at ${origin} in your browser and choose Join in browser to pick another name for this Space.`,
    linkOpenAddressTitle: `Open address in ${appName}`,
    linkOpenAddressMessage: `Open this address in ${appName}?`,
    linkOpenFailedTitle: "Address could not open",
    linkOpenFailedMessage: "The address in this link could not open",
    linkOpenFailedDetail: (/** @type {string} */ origin, /** @type {string} */ reason) =>
      reason ? `${origin}: ${reason}` : `Nothing answered at ${origin}.`,
    monitorWaitApproval: (/** @type {string} */ bot) =>
      bot ? `${bot} needs your approval.` : "Approval needed.",
    monitorWaitQuestion: (/** @type {string} */ bot) =>
      bot ? `${bot} has a question for you.` : "Question waiting.",
    monitorWaitVault: (/** @type {string} */ bot) =>
      bot ? `${bot} needs a credential.` : "Credential requested.",
    monitorWaitControlRequest: (/** @type {string} */ bot) =>
      bot ? `${bot} is waiting for you to take control.` : "Screen control requested.",
    monitorWaitDefault: (/** @type {string} */ bot) =>
      bot ? `${bot} is waiting for you.` : "Waiting for you.",
  });
}

/** @param {string} appName */
function buildChineseMessages(appName) {
  return Object.freeze({
    openNeha: `打开 ${appName}`,
    quitNeha: `退出 ${appName}`,
    trayTooltip: (/** @type {string} */ status) => `${appName} — 本地电脑：${status}`,
    trayTooltipVoice: (/** @type {string} */ status, /** @type {string} */ callLabel) =>
      `${appName} — 本地电脑：${status} — ${callLabel}`,
    trayTooltipReady: (/** @type {string} */ version) =>
      `${appName} — v${version} 已就绪，选择「重启并更新」`,
    trayTooltipReadyNightly: (/** @type {number | string} */ run) =>
      `${appName} — Nightly #${run} 已就绪，选择「重启并更新」`,
    voiceCallActive: "语音对话进行中",
    voiceCallActiveWithBot: (/** @type {string} */ bot) => `与 ${bot} 语音对话中`,
    voiceCallHangUp: "挂断语音",
    localComputerStatus: (/** @type {string} */ status) => `本地电脑：${status}`,
    remoteAccessOff: "远程访问：未开启",
    remoteAccessOn: (/** @type {number} */ port) => `远程访问：已开启 (127.0.0.1:${port})`,
    remoteAccessOnRelay: "远程访问：已开启（中继）",
    remoteAccessSettings: "远程访问设置…",
    connectPhone: "连接手机…",
    turnOffRemoteAccess: "关闭远程访问",
    keepComputerAwake: "保持电脑在线（防自动睡眠）",
    keepComputerAwakeNote:
      "防止这台电脑自动进入睡眠，让命令行、文件和后台任务保持在线。使用电池时自动暂停。",
    keepDesktopUnlocked: "保持桌面不自动锁屏",
    preventingAutoLock: "已开启防自动锁屏",
    keepDesktopUnlockedNote:
      "插电时保持屏幕不自动锁屏，方便从手机操作桌面应用；手动锁屏仍会立即生效。仅建议在安全的私人环境开启。",
    batteryPausedAutoLock: "使用电池时已自动暂停",
    menuAbout: `关于 ${appName}`,
    menuSettings: "设置",
    menuQuitOnClose: "关闭窗口时退出",
    menuOpenLogsFolder: "打开日志文件夹",
    menuServices: "服务",
    menuHide: `隐藏 ${appName}`,
    menuHideOthers: "隐藏其他",
    menuShowAll: "全部显示",
    menuSpaces: "Space",
    menuSpacesEllipsis: "切换 Space…",
    menuYourSpaces: "你的 Space",
    menuBackTo: (/** @type {string} */ label) => `返回 ${label}`,
    menuThisComputer: "这台电脑",
    menuAddSpace: "添加 Space…",
    menuBack: "后退",
    menuForward: "前进",
    menuReload: "重新加载",
    menuClearCacheAndReload: "清除缓存并重新加载",
    menuLocalComputer: "本地电脑",
    menuOpenInBrowser: "在浏览器中打开",
    menuAllSpacesStatus: (/** @type {string} */ status) => `全部 Space：${status}`,
    menuRemoteAccess: "远程访问",
    menuWindow: "窗口",
    companionQuickAsk: "随手问…",
    companionPointAndChat: "点选屏幕…",
    companionStartVoice: "开始语音对话",
    companionMoreBots: "更多 Bot",
    companionSettings: "设置…",
    companionHideFromDesktop: "从桌面隐藏",
    companionShowOnDesktop: "在桌面显示 Bot 图标",
    contextUndo: "撤销",
    contextRedo: "重做",
    contextCut: "剪切",
    contextCopy: "复制",
    contextPaste: "粘贴",
    contextPasteAndMatchStyle: "粘贴并匹配样式",
    contextSelectAll: "全选",
    contextSpellingSuggestions: "拼写建议",
    contextCopyImage: "复制图片",
    contextOpenInBrowser: "在浏览器中打开",
    contextCopyLinkAddress: "复制链接地址",
    driverLabels: Object.freeze({
      installing: "正在安装应用控制驱动…",
      installed: "应用控制驱动已安装",
      unavailable: "应用控制驱动不可用",
    }),
    retryDriver: "重试安装驱动",
    updateCheck: "检查更新…",
    updateChecking: "正在检查更新…",
    updateDownloading: (/** @type {string} */ version, /** @type {number} */ progress) =>
      `正在下载 v${version}（${progress}%）…`,
    updateNightlyDownloading: (
      /** @type {number | string} */ run,
      /** @type {number} */ progress,
    ) => `正在下载每日构建 #${run}（${progress}%）…`,
    updateDownloadEllipsis: (/** @type {string} */ version) => `下载更新 v${version}…`,
    updateRestartEllipsis: (/** @type {string} */ version) => `重启并更新到 v${version}…`,
    updateNightlyRestartEllipsis: (/** @type {number | string} */ run) =>
      `重启并更新到每日构建 #${run}…`,
    updateInstalling: "正在安装更新…",
    updateAvailable: "有可用更新",
    updateDownload: (/** @type {string} */ version) => `下载更新 v${version}`,
    updateRestart: (/** @type {string} */ version) => `重启并更新到 v${version}`,
    updateNightlyRestart: (/** @type {number | string} */ run) => `重启并更新到每日构建 #${run}`,
    updateReleaseNotes: "更新日志",
    updateViewChanges: "查看变更",
    updateNotNow: "暂不更新",
    cancel: "取消",
    ok: "好",
    open: "打开",
    updateFailedTitle: `${appName} 更新失败`,
    updateFailedMessage: "更新未能完成。请重试。",
    releaseNotesFailedTitle: "无法打开更新日志",
    releaseNotesFailedMessage: "无法打开更新日志。请重试。",
    updateUpToDate: `${appName} 已是最新版本。`,
    updateNightlyUpToDate: `${appName} 已是最新每日构建。`,
    updateViewReleases: "查看发布页",
    updateViewNightly: "查看每日构建",
    updateUnsupportedDetail: "Neha 的正式版本发布在 GitHub 上。",
    updateNightlyDetail: "每日构建可从官方每日构建源获取。",
    updateUnsupportedMessage: (/** @type {string} */ reason, /** @type {string} */ fallback) => {
      if (reason === "development") return "这是开发版，无法使用自动更新。";
      if (reason === "unsupported") return "此版本不支持自动更新。";
      if (reason === "nightly") return "当前每日构建未签名，不支持自动更新。";
      return fallback ?? "";
    },
    updateBetaAvailable: (/** @type {string} */ version) =>
      `${appName} v${version} 已可用（Beta）。`,
    updateBetaDetail: "Beta 版本只会在你选择后下载。更新前请先备份本地 Space 数据。",
    updateDownloadNow: "下载更新",
    updateRestartConfirm: (/** @type {string} */ version) => `重启 ${appName} 以安装 v${version}？`,
    updateNightlyRestartConfirm: (/** @type {number | string} */ run) =>
      `重启 ${appName} 以安装每日构建 #${run}？`,
    updateRestartAction: "重启并更新",
    updateStopDetail: "本地 Space 和本地电脑将临时停止。",
    updateStopDetailRemote: "本地 Space 和本地电脑将临时停止。当前的远程观看或控制会话将断开。",
    autoInstallUpdates: "自动安装更新",
    autoInstallNotificationTitle: `${appName} 更新已就绪`,
    autoInstallNotificationPermission: (/** @type {string} */ version) =>
      `请在电脑上点击「重启并更新」以完成 v${version} 安装。`,
    autoInstallNotificationFailed: (/** @type {string} */ version) =>
      `v${version} 自动安装失败，请手动点击「重启并更新」重试。`,
    quitFailedTitle: `${appName} 没有退出`,
    quitFailedMessage: `${appName} 无法停止本地 Space 或本地电脑。请再次退出以重试。`,
    keepRunningNoticeTitle: `${appName} 仍在运行`,
    keepRunningNoticeBody: `${appName} 仍在后台保持这台电脑在线；彻底离线请从菜单栏或托盘退出。`,
    portInUseWarning: (/** @type {number} */ port) =>
      `端口 ${port} 已被占用。请选择其他端口或停止占用该端口的程序，然后重试。`,
    portConflictMessage: (/** @type {number} */ port) =>
      `端口 ${port} 已被占用。远程访问需要这个端口。`,
    portConflictDetail: `另一个程序正在监听这个端口。请停止该程序、在远程访问设置中选择其他端口，或关闭远程访问。${appName} 不会自行切换端口。`,
    portConflictOpenSettings: "打开远程访问设置",
    portConflictDismiss: "暂不",
    pairConnect: "添加这台电脑",
    pairMessage: "把这台电脑添加到当前 Space？",
    pairDetail: (/** @type {string} */ origin, /** @type {string} */ workspace) =>
      [
        `Space 地址：${origin}`,
        `工作目录：${workspace}`,
        "",
        "只有你允许的 Bot 才能使用这台电脑上的文件和软件。",
        `退出 ${appName} 后，这台电脑会离线。`,
      ].join("\n"),
    startFailureTitle: `${appName} 无法启动`,
    startFailureDefault: "本地 Space 无法启动。请重试。",
    openInBrowserStartFailed: "本地 Space 无法启动。",
    openInBrowserNotRunning: "本地 Space 未在这台电脑上运行。",
    openInBrowserFailed: "无法在浏览器中打开本地 Space。",
    browserOpenFailed: "无法打开浏览器。",
    logsLabel: (/** @type {string} */ file) => `日志：${file}`,
    loadFailedTitle: "无法打开此页面",
    loadFailedMessage: `${appName} 无法加载此页面。请确认 Space 正在运行或可以连接，然后重试。`,
    windowRootTitle: `控制台 — ${appName}`,
    linkConfirmTitle: `在 ${appName} 中打开邀请`,
    linkConfirmMessage: `在 ${appName} 中打开这个邀请？`,
    linkConfirmDetail: (/** @type {string} */ origin) =>
      `来自 ${origin}。桌面端会使用该部署中已登录的账号。`,
    linkFailedTitle: "无法打开邀请",
    linkFailedMessage: "无法打开这个邀请",
    linkFailedDetail: (/** @type {string} */ origin) =>
      `来自 ${origin} 的链接可能已过期。请回到邀请页面再试一次。`,
    linkNameTakenTitle: "请为此 Space 换一个名称",
    linkNameTakenMessage: "你的显示名已在此 Space 中被使用",
    linkNameTakenDetail: (/** @type {string} */ origin) =>
      `请回到浏览器中 ${origin} 的邀请页面，选择「在浏览器中加入」并为此 Space 指定另一个显示名。`,
    linkOpenAddressTitle: `在 ${appName} 中打开地址`,
    linkOpenAddressMessage: `在 ${appName} 中打开这个地址？`,
    linkOpenFailedTitle: "无法打开该地址",
    linkOpenFailedMessage: "无法打开链接中的地址",
    linkOpenFailedDetail: (/** @type {string} */ origin, /** @type {string} */ reason) =>
      reason ? `${origin}：${reason}` : `${origin} 没有响应。`,
    monitorWaitApproval: (/** @type {string} */ bot) =>
      bot ? `${bot} 需要你的审批。` : "有待处理的审批。",
    monitorWaitQuestion: (/** @type {string} */ bot) =>
      bot ? `${bot} 有问题想问你。` : "有待回答的问题。",
    monitorWaitVault: (/** @type {string} */ bot) =>
      bot ? `${bot} 需要你提供凭证。` : "有待处理的凭证请求。",
    monitorWaitControlRequest: (/** @type {string} */ bot) =>
      bot ? `${bot} 请求你控制屏幕。` : "有待处理的屏幕控制请求。",
    monitorWaitDefault: (/** @type {string} */ bot) =>
      bot ? `${bot} 正在等你。` : "有待处理的事项。",
  });
}

const DEFAULT_APP_NAME = "Neha";
const MESSAGES = Object.freeze({
  "en-US": buildEnglishMessages(DEFAULT_APP_NAME),
  "zh-CN": buildChineseMessages(DEFAULT_APP_NAME),
});

/** @typedef {(typeof MESSAGES)[keyof typeof MESSAGES]} MessageTable */
/** @type {Map<string, MessageTable>} */
const BRANDED_MESSAGES = new Map();

/**
 * Returns the localized native shell message table for `locale` and optional
 * product `appName` (defaults to `"Neha"`).
 *
 * @param {unknown} locale
 * @param {string} [appName]
 * @returns {MessageTable}
 */
function messages(locale, appName = DEFAULT_APP_NAME) {
  const normalized = normalizeLocale(locale);
  const brand =
    typeof appName === "string" && appName.trim() !== "" ? appName.trim() : DEFAULT_APP_NAME;
  if (brand === DEFAULT_APP_NAME) return MESSAGES[normalized];
  const cacheKey = `${normalized}\0${brand}`;
  const cached = BRANDED_MESSAGES.get(cacheKey);
  if (cached !== undefined) return cached;
  const created =
    normalized === "zh-CN" ? buildChineseMessages(brand) : buildEnglishMessages(brand);
  BRANDED_MESSAGES.set(cacheKey, created);
  return created;
}

module.exports = {
  CHINESE_TIME_ZONES,
  detectSystemTimeZone,
  formatComputerStatus,
  matchSupportedLocale,
  messages,
  normalizeLocale,
  resolveLocale,
  resolveSystemLocale,
  validLocale,
  validTimeZone,
};
