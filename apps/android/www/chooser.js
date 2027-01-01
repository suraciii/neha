// The app's first screen, and the screen Back returns to from a Space's root.
// The native plugin owns address validation, the saved list, scanning, and
// updates; the Space owns sign-in and its session. This page only chooses.
(() => {
  const isCommonJs =
    typeof module === "object" &&
    module !== null &&
    typeof module.exports === "object" &&
    typeof require === "function";

  const defaultModel = isCommonJs ? require("./chooser-model.js") : globalThis.NehaChooserModel;

  function initChooser(env = {}) {
    const win = env.window ?? globalThis;
    const doc = env.document ?? win.document;
    const nav = env.navigator ?? win.navigator;
    const hist = env.history ?? win.history;
    const loc = env.location ?? win.location;
    const model = env.model ?? defaultModel;

    const {
      DEFAULT_SPACE_LIMIT,
      isChineseLocale,
      labelFor,
      errorMessage,
      connectRefusal,
      normalizeSpaceLimit,
      normalizeState,
      sameSavedState,
      retypeableOrigin,
      hasPush: hasPushSupport,
      selectedPushTransport,
      pushSpaceAvailable,
      showNotifications: showNotificationsSupport,
      browserPushSpace,
      isNightlyBuild,
      isDevBuild,
      hasAvailableUpdate,
      settingsValue,
      UPDATE_LINKS,
      describeUpdate,
      pushStatusLabel,
      stripChooserQuery,
    } = model;

    const screenEl = doc.getElementById("screen");
    const homeEl = doc.getElementById("home");
    const savedEl = doc.getElementById("saved");
    const lede = doc.getElementById("lede");
    const scanButton = doc.getElementById("scan");
    const scanLabel = doc.getElementById("scan-label");
    const manualButton = doc.getElementById("manual");
    const helpButton = doc.getElementById("help");
    const spacesList = doc.getElementById("spaces");
    const addButton = doc.getElementById("add");
    const addLabel = doc.getElementById("add-label");
    const navBack = doc.getElementById("nav-back");
    const settingsOpen = doc.getElementById("settings-open");
    const updateDot = doc.getElementById("update-dot");
    const errorEl = doc.getElementById("error");
    const noteEl = doc.getElementById("note");

    const shade = doc.getElementById("shade");
    const sheet = doc.getElementById("sheet");
    const sheetHead = doc.getElementById("sheet-head");
    const sheetTitle = doc.getElementById("sheet-title");
    const sheetClose = doc.getElementById("sheet-close");

    const form = doc.getElementById("form");
    const field = doc.getElementById("field");
    const input = doc.getElementById("address");
    const clearButton = doc.getElementById("clear");
    const hint = doc.getElementById("hint");
    const submit = doc.getElementById("submit");

    const helpScan = doc.getElementById("help-scan");
    const helpManual = doc.getElementById("help-manual");

    const settingsVersion = doc.getElementById("settings-version");
    const settingsVersionValue = doc.getElementById("settings-version-value");
    const settingsVersionDot = doc.getElementById("settings-version-dot");
    const settingsNotifications = doc.getElementById("settings-notifications");

    const versionBadge = doc.getElementById("version-badge");
    const versionBadgeText = doc.getElementById("version-badge-text");
    const versionDevBadge = doc.getElementById("version-dev-badge");
    const channelHelp = doc.getElementById("channel-help");
    const channelHelpText = doc.getElementById("channel-help-text");
    const getRelease = doc.getElementById("get-release");
    const getReleaseLabel = doc.getElementById("get-release-label");
    const versionClose = doc.getElementById("version-close");
    const updateVersion = doc.getElementById("update-version");
    const updateAction = doc.getElementById("update-action");
    const updateActionIcon = doc.getElementById("update-action-icon");
    const updateActionLabel = doc.getElementById("update-action-label");
    const updateActionSize = doc.getElementById("update-action-size");
    const updateResult = doc.getElementById("update-result");
    const updateLatestText = doc.getElementById("update-latest-text");
    const updateRefresh = doc.getElementById("update-refresh");
    const updateManual = doc.getElementById("update-manual");
    const updateManualLabel = doc.getElementById("update-manual-label");
    const updateStatus = doc.getElementById("update-status");
    const updateReferences = doc.getElementById("update-references");
    const updateLink = doc.getElementById("update-link");
    const updateLinkLabel = doc.getElementById("update-link-label");

    const pushDistributorRow = doc.getElementById("push-distributor-row");
    const pushDistributorSelect = doc.getElementById("push-distributor");
    const pushRealtimeRow = doc.getElementById("push-realtime-row");
    const pushRealtime = doc.getElementById("push-realtime");
    const pushBatteryRow = doc.getElementById("push-battery-row");
    const pushBatteryText = doc.getElementById("push-battery-text");
    const pushBatterySettings = doc.getElementById("push-battery-settings");
    const pushSpacesList = doc.getElementById("push-spaces");
    const pushNote = doc.getElementById("push-note");
    const pushGuide = doc.getElementById("push-guide");
    const pushGuideBrowser = doc.getElementById("push-guide-browser");
    const pushGuideAction = doc.getElementById("push-guide-action");
    const pushGuideDistributor = doc.getElementById("push-guide-distributor");
    const pushCustom = doc.getElementById("push-custom");
    const pushCustomHint = doc.getElementById("push-custom-hint");
    const pushCustomUrlInput = doc.getElementById("push-custom-url");
    const pushCustomTokenInput = doc.getElementById("push-custom-token");
    const pushCustomStatus = doc.getElementById("push-custom-status");
    const pushCustomSave = doc.getElementById("push-custom-save");
    const pushCustomClear = doc.getElementById("push-custom-clear");

    const manageRemove = doc.getElementById("manage-remove");
    const removeText = doc.getElementById("remove-text");
    const removeError = doc.getElementById("remove-error");
    const removeConfirm = doc.getElementById("remove-confirm");
    const removeCancel = doc.getElementById("remove-cancel");

    const PANELS = {
      address: doc.getElementById("panel-address"),
      help: doc.getElementById("panel-help"),
      settings: doc.getElementById("panel-settings"),
      version: doc.getElementById("panel-version"),
      notifications: doc.getElementById("panel-notifications"),
      manage: doc.getElementById("panel-manage"),
      remove: doc.getElementById("panel-remove"),
    };

    const isChinese = isChineseLocale(nav);
    const copy = isChinese
      ? {
          welcomeLede: "连接你的 Space",
          addLede: "添加另一个 Space",
          scan: "扫码连接",
          scanning: "正在打开相机…",
          manual: "输入地址或邀请链接",
          help: "在哪里找到二维码？",
          spacesTitle: "选择 Space",
          active: "当前",
          add: "添加 Space",
          spaceLimitReached: "已达到 Space 数量上限",
          spaceLimitHint: (limit) => `最多可保存 ${limit} 个 Space。`,
          openLabel: (label) => `打开 ${label}`,
          switchLabel: (label) => `切换到 ${label}`,
          manageLabel: (label) => `管理 ${label}`,
          back: "返回",
          settings: "应用设置",
          settingsUpdateHint: "，有新版本",
          close: "关闭",
          addressTitle: "Space 地址或邀请链接",
          addressPlaceholder: "https://space.example.com",
          clear: "清空地址",
          hint: "从浏览器地址栏复制，或粘贴邀请链接。",
          submit: "继续",
          connecting: "正在连接…",
          emptyAddress: "请输入 Space 地址或邀请链接。",
          helpTitle: "在哪里找到二维码？",
          helpDesktopTitle: "Neha 桌面版",
          helpDesktopDetail: "打开「远程访问」，选择「连接设备」。",
          helpWebTitle: "已登录的网页版",
          helpWebDetail: "在「设备与连接」或「账号与安全」中选择「连接手机」。",
          helpScan: "扫码连接",
          helpManual: "我有地址或邀请链接",
          settingsTitle: "应用设置",
          versionTitle: "版本与更新",
          updateAvailableShort: "有新版本",
          notificationsTitle: "通知",
          check: "检查更新",
          checking: "检查中",
          checkingAria: "正在检查更新…",
          downloading: "正在下载…",
          verifying: "校验中",
          installing: "正在安装…",
          latest: "已是最新",
          retry: "重试",
          install: (target) => `安装 ${target}`,
          installAria: (target) => `安装${target}，已下载`,
          available: (target) => `更新到 ${target}`,
          manualDownload: "手动下载",
          unsupported: "不支持自动更新",
          nightly: "Nightly",
          dev: "开发版",
          nightlyInfo: "关于 Nightly",
          nightlyHelp:
            "仅接收 Nightly 更新，正式版需手动安装。签名一致时，覆盖安装可保留登录与 Space。",
          getRelease: "下载正式版",
          notes: "更新说明",
          changes: "查看变更",
          failures: {
            check: "检查失败，请检查网络",
            incompatible: "需要更高版本的 Android",
            download: "下载失败，请检查网络和存储空间",
            verify: "校验失败，安装包已删除",
            storage: "存储空间不足",
            conflict: "签名不一致，无法覆盖安装",
            permission: "无法打开安装权限设置",
            install: "安装失败",
          },
          removeTitle: "从此设备移除？",
          removeThisSpace: "移除此 Space",
          remove: "移除",
          removing: "正在移除…",
          cancel: "取消",
          confirmRemoveText: (label) =>
            `从 Neha 移除 ${label}？当该 Space 响应时，这会让此设备退出登录。这不会离开或删除该 Space。`,
          confirmRemoveDirectText: (label) =>
            `从 Neha 移除 ${label}？电脑会保留配对记录，直到你在电脑上移除此设备。这不会离开或删除该 Space。`,
          logoutUnconfirmed: "已从此设备移除，但无法确认退出登录。",
          refreshFailed: "Space 已移除，但无法刷新已保存的列表。",
          removeFailed: "无法移除那个 Space。",
          scanCancelled: "已取消扫码。你仍可手动输入地址。",
          scanFailed: "无法读取二维码。你仍可手动输入地址。",
          pairCancelled: "已取消连接。你仍可以输入地址或重新扫码。",
          connectFailed: "该地址不是 Space。",
          loadFailed: "无法加载已保存的 Space。你仍然可以添加一个 Space。",
          loginFallback: "请在 Neha 应用中打开此页面以加载你的 Space。",
          switchFallback: "请在 Neha 应用中打开此页面以切换 Space。",
          openFailed: "无法打开那个 Space。",
          removeFallback: "请在 Neha 应用中打开此页面以移除 Space。",
          scanFallback: "请在 Neha 应用中打开此页面以扫描二维码。",
          connectFallback: "请在 Neha 应用中打开此页面以连接。",
          webOnlyNote: "此页面在 Neha 应用内运行。",
          pushTransport: "通知方式",
          pushBuiltIn: "内置通知（推荐）",
          pushOn: "已开启",
          pushRegistering: "连接中…",
          pushFailed: "未连接",
          pushOff: "已关闭",
          pushSigninRequired: "请重新登录",
          pushReconnectRequired: "需重新连接",
          pushUnavailable: "此 Space 不可用",
          pushRealtime: "实时接收",
          pushRealtimeHint:
            "开启时显示一条低干扰的常驻通知，消息即时送达；关闭后改为每 15 分钟检查一次，不显示常驻通知。",
          pushBatteryHint: "系统正在限制 Neha 的后台电池使用，可能延迟通知。",
          pushBatteryAction: "电池优化设置",
          pushCustomTitle: "自定义 Push Relay",
          pushCustomHint:
            "本机、直连或未宣告中继的托管 Space 可填写自建的 Neha Push Relay 地址与邀请令牌，保存后即可选择「内置通知」并按 Space 开启。",
          pushCustomUrl: "Relay 地址",
          pushCustomToken: "邀请令牌",
          pushCustomSave: "保存",
          pushCustomClear: "清除",
          pushCustomConfigured: (url) => `当前使用：${url}`,
          pushCustomNotConfigured: "尚未配置自定义 Push Relay。",
          pushCustomInvalid: "请输入 https 的 Push Relay 地址与邀请令牌。",
          pushError: "无法更改通知设置。",
          pushGuideBrowser:
            "在系统浏览器中打开这个 Space，可添加到主屏幕并使用 Web Push。部分网络环境下浏览器推送可能不可用。",
          pushGuideBrowserAction: (label) => `在浏览器中打开 ${label}`,
          pushGuideLocalOnly: "已保存的 Space 是本机或直连地址，无法使用浏览器 Web Push。",
          pushGuideDistributor:
            "本机或直连 Space 无法使用内置通知，可安装 UnifiedPush 分发器（例如 ntfy 或 NextPush），装好后返回这里选择分发器并按 Space 开启通知。",
        }
      : {
          welcomeLede: "Connect your Space",
          addLede: "Add another Space",
          scan: "Scan QR code",
          scanning: "Opening camera…",
          manual: "Enter address or invitation link",
          help: "Where do I find the QR code?",
          spacesTitle: "Choose a Space",
          active: "Current",
          add: "Add a Space",
          spaceLimitReached: "Space limit reached",
          spaceLimitHint: (limit) => `You can save up to ${limit} Spaces.`,
          openLabel: (label) => `Open ${label}`,
          switchLabel: (label) => `Switch to ${label}`,
          manageLabel: (label) => `Manage ${label}`,
          back: "Back",
          settings: "App settings",
          settingsUpdateHint: ", update available",
          close: "Close",
          addressTitle: "Space address or invitation link",
          addressPlaceholder: "https://space.example.com",
          clear: "Clear address",
          hint: "Copy it from the browser's address bar, or paste an invitation link.",
          submit: "Continue",
          connecting: "Connecting…",
          emptyAddress: "Enter a Space address or invitation link.",
          helpTitle: "Where do I find the QR code?",
          helpDesktopTitle: "Neha for desktop",
          helpDesktopDetail: "Open Remote access settings, then choose Connect a device.",
          helpWebTitle: "Neha in the browser",
          helpWebDetail: "Choose Connect phone under Devices & security or Account & security.",
          helpScan: "Scan QR code",
          helpManual: "I have an address or invitation link",
          settingsTitle: "App settings",
          versionTitle: "Version and updates",
          updateAvailableShort: "Update available",
          notificationsTitle: "Notifications",
          check: "Check for updates",
          checking: "Checking",
          checkingAria: "Checking for updates…",
          downloading: "Downloading…",
          verifying: "Verifying",
          installing: "Installing…",
          latest: "Up to date",
          retry: "Retry",
          install: (target) => `Install ${target}`,
          installAria: (target) => `Install ${target}, already downloaded`,
          available: (target) => `Update to ${target}`,
          manualDownload: "Download manually",
          unsupported: "Auto-update unavailable",
          nightly: "Nightly",
          dev: "Dev",
          nightlyInfo: "About Nightly",
          nightlyHelp:
            "Receives Nightly updates only; install Release manually. Same-signature installs keep your login and Spaces.",
          getRelease: "Download Release",
          notes: "Release notes",
          changes: "View changes",
          failures: {
            check: "Check failed. Check your connection.",
            incompatible: "A newer Android version is required.",
            download: "Download failed. Check your connection and storage.",
            verify: "Verification failed. File deleted.",
            storage: "Not enough storage",
            conflict: "Signature mismatch. Can’t update in place.",
            permission: "Can’t open install permission settings",
            install: "Installation failed",
          },
          removeTitle: "Remove from this device?",
          removeThisSpace: "Remove this Space",
          remove: "Remove",
          removing: "Removing…",
          cancel: "Cancel",
          confirmRemoveText: (label) =>
            `Remove ${label} from Neha? This signs this device out when the Space answers. It does not leave or delete the Space.`,
          confirmRemoveDirectText: (label) =>
            `Remove ${label} from Neha? Its computer keeps this device paired until you remove it there. It does not leave or delete the Space.`,
          logoutUnconfirmed: "Removed from this device, but sign-out could not be confirmed.",
          refreshFailed: "Space removed, but the saved list could not be refreshed.",
          removeFailed: "That Space could not be removed.",
          scanCancelled: "Scan cancelled. You can still type the address.",
          scanFailed: "That QR code could not be read. You can still type the address.",
          pairCancelled: "Connecting was cancelled. You can still type the address or scan again.",
          connectFailed: "That address is not a Space.",
          loadFailed: "Saved Spaces could not be loaded. You can still add a Space.",
          loginFallback: "Open this screen in the Neha app to load your Spaces.",
          switchFallback: "Open this screen in the Neha app to switch Spaces.",
          openFailed: "That Space could not be opened.",
          removeFallback: "Open this screen in the Neha app to remove a Space.",
          scanFallback: "Open this screen in the Neha app to scan a QR code.",
          connectFallback: "Open this screen in the Neha app to connect.",
          webOnlyNote: "This screen runs inside the Neha app.",
          pushTransport: "Notification method",
          pushBuiltIn: "Built-in notifications (recommended)",
          pushOn: "On",
          pushRegistering: "Connecting…",
          pushFailed: "Failed",
          pushOff: "Off",
          pushSigninRequired: "Sign in again",
          pushReconnectRequired: "Reconnect needed",
          pushUnavailable: "Not available for this Space",
          pushRealtime: "Real-time notifications",
          pushRealtimeHint:
            "Keeps one quiet ongoing notification for instant delivery. Turn off to check every 15 minutes without an ongoing notification.",
          pushBatteryHint:
            "Android is limiting Neha's background battery use and may delay notifications.",
          pushBatteryAction: "Battery settings",
          pushCustomTitle: "Custom Push Relay",
          pushCustomHint:
            "For Local or Direct Spaces, or a Hosted Space without its own relay, enter a self-hosted Neha Push Relay address and invite token, then choose Built-in notifications per Space.",
          pushCustomUrl: "Relay URL",
          pushCustomToken: "Invite token",
          pushCustomSave: "Save",
          pushCustomClear: "Clear",
          pushCustomConfigured: (url) => `Configured: ${url}`,
          pushCustomNotConfigured: "No custom relay configured.",
          pushCustomInvalid: "Enter an https Push Relay address and invite token.",
          pushError: "The notification setting could not be changed.",
          pushGuideBrowser:
            "Open this Space in your browser to install it to the Home Screen and use Web Push. Browser push may be unavailable on some networks.",
          pushGuideBrowserAction: (label) => `Open ${label} in browser`,
          pushGuideLocalOnly:
            "Saved Spaces here are local or direct addresses, so they cannot use browser Web Push.",
          pushGuideDistributor:
            "Local or direct Spaces cannot use built-in notifications. Install a UnifiedPush distributor such as ntfy or NextPush, then return here to pick it and enable notifications per Space.",
        };

    let savedSpaces = [];
    let activeOrigin = null;
    let spaceLimit = DEFAULT_SPACE_LIMIT;
    let selectedSpace = null;
    let update = null;
    let pushInfo = null;
    let draft = "";
    let view = "home";
    let stack = [];
    let connectHandedOff = false;
    let updateBusy = false;
    let checkPending = false;
    let updateActionMode = "check";
    let channelExpanded = false;
    // A one-off message the panel shows above the native status, for the two
    // failures the update state itself cannot express.
    let updateMessage = "";
    let pushBusy = false;
    let pushFailed = false;
    const busy = { scanning: false, connecting: false, switching: null, removing: false };
    const rows = new Map();

    function writeText(id, text) {
      const node = doc.getElementById(id);
      if (node) node.textContent = text;
    }

    function setLabel(node, text) {
      if (node) node.setAttribute("aria-label", text);
    }

    /**
     * Builds one sprite-backed icon. `createElement("svg")` would create an
     * HTML unknown element, so the namespace-aware constructor is required for
     * the rows the script adds after load.
     */
    function icon(name, className = "i") {
      const namespace = "http://www.w3.org/2000/svg";
      const svg = doc.createElementNS(namespace, "svg");
      svg.setAttribute("class", className);
      svg.setAttribute("aria-hidden", "true");
      const use = doc.createElementNS(namespace, "use");
      use.setAttribute("href", `#i-${name}`);
      svg.append(use);
      return svg;
    }

    function setSwitchState(toggle, checked) {
      toggle.checked = checked;
      toggle.setAttribute("aria-checked", String(checked));
    }

    // Write every static string before the page leaves its booting state so the
    // English markup in the HTML never flashes in front of a Chinese reader.
    writeText("lede", copy.welcomeLede);
    writeText("scan-label", copy.scan);
    writeText("manual-label", copy.manual);
    writeText("help-label", copy.help);
    writeText("spaces-title", copy.spacesTitle);
    writeText("add-label", copy.add);
    writeText("hint", copy.hint);
    writeText("submit", copy.submit);
    writeText("help-desktop-title", copy.helpDesktopTitle);
    writeText("help-desktop-detail", copy.helpDesktopDetail);
    writeText("help-web-title", copy.helpWebTitle);
    writeText("help-web-detail", copy.helpWebDetail);
    writeText("help-scan-label", copy.helpScan);
    writeText("help-manual-label", copy.helpManual);
    writeText("settings-version-title", copy.versionTitle);
    writeText("settings-notifications-title", copy.notificationsTitle);
    writeText("update-action-label", copy.check);
    writeText("update-latest-text", copy.latest);
    writeText("update-manual-label", copy.manualDownload);
    writeText("update-link-label", copy.notes);
    writeText("channel-help-text", copy.nightlyHelp);
    writeText("get-release-label", copy.getRelease);
    writeText("version-badge-text", copy.nightly);
    writeText("version-dev-badge", copy.dev);
    writeText("push-distributor-label", copy.pushTransport);
    writeText("push-realtime-label", copy.pushRealtime);
    writeText("push-realtime-hint", copy.pushRealtimeHint);
    writeText("push-battery-settings", copy.pushBatteryAction);
    writeText("push-custom-summary", copy.pushCustomTitle);
    writeText("push-custom-hint", copy.pushCustomHint);
    writeText("push-custom-url-label", copy.pushCustomUrl);
    writeText("push-custom-token-label", copy.pushCustomToken);
    writeText("push-custom-save", copy.pushCustomSave);
    writeText("push-custom-clear", copy.pushCustomClear);
    writeText("push-guide-browser", copy.pushGuideBrowser);
    writeText("push-guide-distributor", copy.pushGuideDistributor);
    writeText("manage-remove-label", copy.removeThisSpace);
    writeText("remove-confirm", copy.remove);
    writeText("remove-cancel", copy.cancel);
    input.placeholder = copy.addressPlaceholder;
    setLabel(clearButton, copy.clear);
    setLabel(sheetClose, copy.close);
    setLabel(versionClose, copy.close);
    setLabel(versionBadge, copy.nightlyInfo);
    setLabel(updateRefresh, copy.check);
    setLabel(navBack, copy.back);
    setLabel(settingsOpen, copy.settings);
    if (doc.documentElement) doc.documentElement.lang = isChinese ? "zh-CN" : "en";

    const plugin = () => win.Capacitor?.Plugins?.NehaSpace || null;

    // --- messages -------------------------------------------------------------

    function showError(text) {
      noteEl.hidden = true;
      noteEl.textContent = "";
      errorEl.textContent = text;
      errorEl.hidden = false;
    }

    function clearError() {
      errorEl.hidden = true;
      errorEl.textContent = "";
    }

    function showNote(text) {
      clearError();
      noteEl.textContent = text;
      noteEl.hidden = false;
    }

    function clearNote() {
      noteEl.hidden = true;
      noteEl.textContent = "";
    }

    function clearMessages() {
      clearError();
      clearNote();
    }

    function showHint(text) {
      field.classList.remove("invalid");
      input.removeAttribute("aria-invalid");
      hint.classList.remove("error");
      hint.textContent = text;
    }

    function showAddressError(text) {
      field.classList.add("invalid");
      input.setAttribute("aria-invalid", "true");
      hint.classList.add("error");
      hint.textContent = text;
    }

    function resetHint() {
      showHint(copy.hint);
    }

    // --- controls -------------------------------------------------------------

    function atLimit() {
      return savedSpaces.length >= spaceLimit;
    }

    function syncControls() {
      const handingOff = busy.connecting || busy.scanning;
      scanButton.disabled = handingOff;
      manualButton.disabled = handingOff;
      helpButton.disabled = handingOff;
      helpScan.disabled = handingOff;
      helpManual.disabled = handingOff;
      addButton.disabled = atLimit() || handingOff || busy.switching !== null;
      navBack.disabled = handingOff;
      settingsOpen.disabled = handingOff || busy.switching !== null;
      for (const row of rows.values()) {
        row.open.disabled = busy.switching !== null;
        row.more.disabled = busy.switching !== null;
      }
      sheetClose.disabled = busy.connecting || busy.removing;
      versionClose.disabled = busy.connecting || busy.removing;
      input.disabled = handingOff;
      submit.disabled = handingOff || !draft.trim();
      clearButton.disabled = handingOff;
      manageRemove.disabled = busy.removing;
      removeConfirm.disabled = busy.removing;
      removeCancel.disabled = busy.removing;
      scanLabel.textContent = busy.scanning
        ? copy.scanning
        : busy.connecting && !stack.length
          ? copy.connecting
          : copy.scan;
    }

    // --- root views -----------------------------------------------------------

    function renderRoot() {
      const showSaved = view === "saved" && savedSpaces.length > 0;
      homeEl.hidden = showSaved;
      savedEl.hidden = !showSaved;
      lede.textContent = view === "add" ? copy.addLede : copy.welcomeLede;
      navBack.hidden = view !== "add";
      addButton.hidden = !showSaved;
      syncControls();
    }

    function renderSpaces() {
      rows.clear();
      spacesList.replaceChildren();
      for (const space of savedSpaces) {
        const item = doc.createElement("li");
        item.className = "space";
        item.setAttribute("data-origin", space.origin);

        const open = doc.createElement("button");
        open.type = "button";
        open.className = "space-open";
        if (space.active) open.setAttribute("aria-current", "true");
        open.setAttribute(
          "aria-label",
          space.active ? copy.openLabel(space.label) : copy.switchLabel(space.label),
        );

        const diamond = doc.createElement("span");
        diamond.className = "diamond";
        diamond.append(icon(space.direct ? "desktop" : "global"));

        const rowCopy = doc.createElement("span");
        rowCopy.className = "row-copy";
        const name = doc.createElement("b");
        name.textContent = space.label;
        if (space.label === labelFor(space.origin)) name.classList.add("mono");
        rowCopy.append(name);
        if (space.active) {
          const marker = doc.createElement("small");
          marker.className = "active-mark";
          marker.textContent = copy.active;
          rowCopy.append(marker);
        }

        open.append(diamond, rowCopy);

        const more = doc.createElement("button");
        more.type = "button";
        more.className = "space-more";
        more.setAttribute("aria-label", copy.manageLabel(space.label));
        more.append(icon("dots"));

        open.addEventListener("click", () => {
          void switchTo(space);
        });
        more.addEventListener("click", () => {
          openManage(space, more);
        });

        item.append(open, more);
        spacesList.append(item);
        rows.set(space.origin, { open, more });
      }
      addLabel.textContent = atLimit() ? copy.spaceLimitReached : copy.add;
      addButton.setAttribute("aria-label", atLimit() ? copy.spaceLimitHint(spaceLimit) : copy.add);
      syncControls();
    }

    function applyState(state) {
      spaceLimit = normalizeSpaceLimit(state.limit, DEFAULT_SPACE_LIMIT);
      savedSpaces = normalizeState(state);
      const active = savedSpaces.find((space) => space.active);
      activeOrigin = active ? active.origin : null;
      renderSpaces();
      if (!savedSpaces.length) view = "home";
      else if (view === "home") view = "saved";
      renderRoot();
      renderSettings();
    }

    /**
     * Refreshes the Hosted Deployment catalogs through the native shell.
     *
     * The saved list is already on screen; a same-origin, offline, signed-out,
     * or older-shell answer leaves it exactly as it is, and a server-added or
     * dropped Space re-renders only when the list really changed.
     */
    async function syncSpaces() {
      const bridge = plugin();
      if (!bridge || typeof bridge.syncCatalog !== "function") return;
      let next;
      try {
        next = await bridge.syncCatalog();
      } catch {
        return;
      }
      if (!next || !Array.isArray(next.spaces)) return;
      const normalized = normalizeState(next);
      const active = normalized.find((space) => space.active)?.origin ?? null;
      const limit = normalizeSpaceLimit(next.limit, spaceLimit);
      if (
        limit === spaceLimit &&
        sameSavedState(normalized, active) === sameSavedState(savedSpaces, activeOrigin)
      ) {
        return;
      }
      applyState(next);
    }

    // --- bottom sheet ---------------------------------------------------------

    function sheetTitleFor(panel) {
      if (panel === "address") return copy.addressTitle;
      if (panel === "help") return copy.helpTitle;
      if (panel === "settings") return copy.settingsTitle;
      if (panel === "version") return copy.versionTitle;
      if (panel === "notifications") return copy.notificationsTitle;
      if (panel === "manage") return selectedSpace?.label || copy.settingsTitle;
      if (panel === "remove") return copy.removeTitle;
      return copy.settingsTitle;
    }

    function showPanel(panel) {
      for (const [name, node] of Object.entries(PANELS)) {
        if (node) node.hidden = name !== panel;
      }
      const title = sheetTitleFor(panel);
      sheetTitle.textContent = title;
      sheet.setAttribute("aria-label", title);
      sheetHead.hidden = panel === "version";
      sheet.classList.toggle("sheet-version", panel === "version");
      if (panel !== "version" && channelExpanded) {
        channelExpanded = false;
        channelHelp.hidden = true;
        versionBadge.setAttribute("aria-expanded", "false");
      }
      sheetTitle.classList.toggle(
        "mono",
        panel === "manage" &&
          Boolean(selectedSpace && selectedSpace.label === labelFor(selectedSpace.origin)),
      );
    }

    function pushPanel(panel, opener) {
      clearMessages();
      stack.push({ panel, opener });
      shade.hidden = false;
      showPanel(panel);
      sheet.scrollTop = 0;
      sheet.focus({ preventScroll: true });
      screenEl.inert = true;
      screenEl.setAttribute("aria-hidden", "true");
    }

    function closeSheet(restoreFocus = true) {
      if (!stack.length) return;
      // A catalog refresh may have replaced the row while its menu was open.
      const opener =
        stack[0].panel === "manage"
          ? (rows.get(selectedSpace?.origin)?.more ?? (savedEl.hidden ? scanButton : addButton))
          : stack[0].opener;
      stack = [];
      shade.hidden = true;
      screenEl.removeAttribute("aria-hidden");
      screenEl.inert = false;
      for (const node of Object.values(PANELS)) {
        if (node) node.hidden = true;
      }
      // A half-typed address survives closing the sheet: Back, Escape, and a
      // cancelled scan must not destroy the reader's input.
      removeError.hidden = true;
      removeError.textContent = "";
      channelExpanded = false;
      channelHelp.hidden = true;
      versionBadge.setAttribute("aria-expanded", "false");
      busy.connecting = false;
      connectHandedOff = false;
      submit.textContent = copy.submit;
      resetHint();
      syncControls();
      if (restoreFocus && opener) opener.focus();
    }

    /** One level of Back inside the sheet; returns whether a level was consumed. */
    function sheetBack() {
      if (!stack.length) return false;
      if (busy.connecting || busy.removing) return true;
      if (stack[stack.length - 1].panel === "version" && channelExpanded) {
        setChannelExpanded(false, true);
        return true;
      }
      if (stack.length === 1) {
        closeSheet();
        return true;
      }
      const current = stack.pop();
      showPanel(stack[stack.length - 1].panel);
      sheet.scrollTop = 0;
      if (current.opener) current.opener.focus();
      return true;
    }

    // --- address and scan -----------------------------------------------------

    function setDraft(value) {
      draft = value;
      input.value = value;
      clearButton.hidden = !value;
      resetHint();
      syncControls();
    }

    function openAddress(opener) {
      setDraft(draft);
      if (stack.length && stack[stack.length - 1].panel === "address") {
        input.focus();
        return;
      }
      pushPanel("address", opener);
      input.focus();
    }

    async function scanForAddress(opener) {
      if (busy.scanning || busy.connecting) return;
      clearMessages();
      const bridge = plugin();
      if (!bridge) {
        showNote(copy.scanFallback);
        return;
      }
      // The native scanner is a full screen of its own, so the sheet closes and
      // the reader's message lands on the surface they come back to. The typed
      // draft survives, so reopening the sheet resumes their entry.
      if (stack.length) closeSheet(false);
      busy.scanning = true;
      syncControls();
      try {
        const result = await bridge.scanQr();
        if (result && typeof result.value === "string" && result.value.trim()) {
          // Enable the editable address field before focusing it on a refusal.
          busy.scanning = false;
          await connectScanned(result.value.trim(), opener);
        } else if (result?.cancelled) {
          showNote(copy.scanCancelled);
        } else {
          showNote(copy.scanFailed);
        }
      } catch (reason) {
        // A camera refusal leaves manual entry one tap away and says so in the
        // native words; a broken scanner is an error, not an explanation.
        const text = errorMessage(reason, copy.scanFailed);
        if (reason && reason.code === "CAMERA_PERMISSION_DENIED") showNote(text);
        else showError(text);
      } finally {
        busy.scanning = false;
        syncControls();
        if (!busy.connecting && !stack.length) opener.focus();
      }
    }

    /**
     * Hands the exact scanned text to the native connect flow. The chooser never
     * interprets or echoes it: the native side confirms pairing, opens the
     * Space, and only then does the page treat the call as a handoff.
     */
    async function connectScanned(value, opener) {
      const bridge = plugin();
      if (!bridge) {
        showNote(copy.scanFallback);
        return;
      }
      busy.connecting = true;
      submit.textContent = copy.connecting;
      syncControls();
      try {
        await bridge.connect({ address: value });
        connectHandedOff = true;
      } catch (reason) {
        busy.connecting = false;
        submit.textContent = copy.submit;
        syncControls();
        const refusal = connectRefusal(reason, copy.connectFailed, copy.pairCancelled);
        if (refusal.cancelled) {
          showNote(refusal.text);
          return;
        }
        // A refused pairing keeps its words on the root. Only a plain Space
        // origin is worth keeping for correction; a code or link is not.
        if (!retypeableOrigin(value)) {
          showError(refusal.text);
          return;
        }
        openAddress(opener || scanButton);
        setDraft(value);
        showAddressError(refusal.text);
      }
    }

    async function submitAddress() {
      if (busy.connecting || busy.scanning) return;
      const address = draft.trim();
      if (!address) {
        showAddressError(copy.emptyAddress);
        input.focus();
        return;
      }
      const bridge = plugin();
      if (!bridge) {
        showAddressError(copy.connectFallback);
        return;
      }
      clearMessages();
      resetHint();
      busy.connecting = true;
      submit.textContent = copy.connecting;
      syncControls();
      try {
        await bridge.connect({ address });
        connectHandedOff = true;
      } catch (reason) {
        busy.connecting = false;
        submit.textContent = copy.submit;
        syncControls();
        const refusal = connectRefusal(reason, copy.connectFailed, copy.pairCancelled);
        if (refusal.cancelled) showHint(refusal.text);
        else {
          showAddressError(refusal.text);
          input.focus();
        }
      }
    }

    form.addEventListener("submit", (event) => {
      event.preventDefault();
      void submitAddress();
    });

    input.addEventListener("input", () => {
      setDraft(input.value);
    });

    clearButton.addEventListener("click", () => {
      setDraft("");
      input.focus();
    });

    // --- settings, updates, notifications ------------------------------------

    function hasPush() {
      return hasPushSupport(pushInfo);
    }

    function notificationsAvailable() {
      return showNotificationsSupport({ spaces: savedSpaces });
    }

    function renderSettings() {
      const newer = hasAvailableUpdate(update);
      const value = settingsValue(update, copy);
      settingsVersionValue.textContent = newer ? "" : value;
      settingsVersionValue.hidden = newer;
      settingsVersionDot.hidden = !newer;
      updateDot.hidden = !newer;
      settingsVersion.setAttribute(
        "aria-label",
        newer
          ? copy.versionTitle + copy.settingsUpdateHint
          : value
            ? `${copy.versionTitle}, ${value}`
            : copy.versionTitle,
      );
      settingsOpen.setAttribute(
        "aria-label",
        newer ? copy.settings + copy.settingsUpdateHint : copy.settings,
      );
      settingsNotifications.hidden = !notificationsAvailable();
    }

    function openSettings(opener) {
      renderSettings();
      // A first-run screen with no saved Space has only one setting to offer,
      // so a same-meaning menu would add a level of navigation for nothing.
      if (!notificationsAvailable()) {
        openVersion(opener);
        return;
      }
      pushPanel("settings", opener);
    }

    function openVersion(opener) {
      updateMessage = "";
      channelExpanded = false;
      pushPanel("version", opener);
      renderUpdate();
      void refreshUpdate();
    }

    function setChannelExpanded(expanded, focusBadge) {
      channelExpanded = expanded;
      channelHelp.hidden = !expanded;
      versionBadge.setAttribute("aria-expanded", String(expanded));
      if (focusBadge) versionBadge.focus();
    }

    function renderUpdate() {
      const nightly = isNightlyBuild(update);
      const dev = isDevBuild(update);
      versionBadge.hidden = !nightly;
      versionDevBadge.hidden = !dev;
      versionBadgeText.textContent = copy.nightly;
      versionDevBadge.textContent = copy.dev;
      setLabel(versionBadge, copy.nightlyInfo);
      if (!nightly) channelExpanded = false;
      channelHelp.hidden = !nightly || !channelExpanded;
      versionBadge.setAttribute("aria-expanded", String(nightly && channelExpanded));
      channelHelpText.textContent = copy.nightlyHelp;
      getReleaseLabel.textContent = copy.getRelease;
      getRelease.setAttribute("href", UPDATE_LINKS.releases);
      updateVersion.textContent = update?.currentVersion ? `v${update.currentVersion}` : "";

      const viewState = describeUpdate(update, copy, {
        busy: updateBusy,
        checking: updateBusy && checkPending,
        message: updateMessage,
        isChinese,
      });
      updateActionMode = viewState.action;
      const latest = viewState.kind === "latest";
      const unsupported = viewState.kind === "unsupported";
      updateResult.hidden = !latest;
      updateAction.hidden = latest || unsupported;
      updateManual.hidden = !unsupported;
      if (latest) {
        updateLatestText.textContent = copy.latest;
        updateRefresh.disabled = updateBusy;
        setLabel(updateRefresh, copy.check);
      }
      if (unsupported) {
        updateManualLabel.textContent = viewState.label;
        updateManual.setAttribute("href", viewState.href);
      }
      if (!latest && !unsupported) {
        updateAction.disabled = viewState.disabled;
        updateAction.classList.toggle("busy", viewState.busy === true);
        updateAction.classList.toggle("has-size", Boolean(viewState.sizeText));
        updateActionLabel.textContent = viewState.label;
        updateActionLabel.hidden = !viewState.label;
        updateActionSize.textContent = viewState.sizeText || "";
        updateActionSize.hidden = !viewState.sizeText;
        updateActionIcon.replaceChildren();
        updateActionIcon.hidden = !viewState.icon;
        if (viewState.icon) updateActionIcon.append(icon(viewState.icon));
        if (viewState.ariaLabel) updateAction.setAttribute("aria-label", viewState.ariaLabel);
        else updateAction.removeAttribute("aria-label");
      } else {
        updateAction.classList.remove("busy");
        updateAction.classList.remove("has-size");
      }
      updateStatus.textContent = viewState.statusText;
      updateStatus.hidden = !viewState.statusText;
      updateStatus.classList.toggle("error-banner", viewState.alert === true);
      updateStatus.setAttribute("role", viewState.alert === true ? "alert" : "status");
      const secondary = viewState.secondary;
      updateReferences.hidden = !secondary;
      if (secondary) {
        updateLink.setAttribute("href", secondary.href);
        updateLinkLabel.textContent = secondary.kind === "changes" ? copy.changes : copy.notes;
      }
      renderSettings();
    }

    async function refreshUpdate() {
      const bridge = plugin();
      if (!bridge || updateBusy) return;
      try {
        update = await bridge.updateState();
      } catch {
        update = null;
      }
      renderUpdate();
    }

    function listenForUpdates() {
      const bridge = plugin();
      if (!bridge || typeof bridge.addListener !== "function") return;
      try {
        Promise.resolve(
          bridge.addListener("updateChanged", () => {
            void refreshUpdate();
          }),
        ).catch(() => {
          // Older shells without the update channel stay silent.
        });
      } catch {
        // Ignore bridge startup races.
      }
    }

    async function runManualCheck() {
      if (updateBusy) return;
      const bridge = plugin();
      if (!bridge) return;
      updateMessage = "";
      updateBusy = true;
      checkPending = true;
      renderUpdate();
      try {
        update = await bridge.checkUpdate();
      } catch {
        updateMessage = copy.failures.check;
      } finally {
        updateBusy = false;
        checkPending = false;
        renderUpdate();
      }
    }

    async function runStartUpdate() {
      if (updateBusy) return;
      const bridge = plugin();
      if (!bridge) return;
      updateMessage = "";
      updateBusy = true;
      checkPending = false;
      renderUpdate();
      try {
        await bridge.startUpdate();
      } catch {
        updateMessage = copy.failures.install;
      } finally {
        updateBusy = false;
      }
      // The native dialog owns the transaction; this keeps the panel in step
      // with the state the call just entered.
      await refreshUpdate();
    }

    updateAction.addEventListener("click", () => {
      if (updateBusy) return;
      if (updateActionMode === "start") void runStartUpdate();
      else if (updateActionMode === "check") void runManualCheck();
    });

    updateRefresh.addEventListener("click", () => {
      void runManualCheck();
    });

    versionBadge.addEventListener("click", () => {
      if (versionBadge.hidden) return;
      setChannelExpanded(!channelExpanded, true);
    });

    versionClose.addEventListener("click", () => {
      if (busy.connecting || busy.removing) return;
      closeSheet();
    });

    function showPushMessage(text) {
      pushNote.textContent = text;
      pushNote.hidden = false;
    }

    function hidePushMessage() {
      pushNote.textContent = "";
      pushNote.hidden = true;
    }

    function renderPush() {
      const available = notificationsAvailable();
      settingsNotifications.hidden = !available;
      pushSpacesList.replaceChildren();
      renderCustomRelay();
      if (!hasPush()) {
        pushDistributorRow.hidden = true;
        pushRealtimeRow.hidden = true;
        pushBatteryRow.hidden = true;
        if (pushFailed) {
          pushGuide.hidden = true;
          showPushMessage(copy.pushError);
          return;
        }
        renderPushGuide();
        return;
      }
      pushGuide.hidden = true;
      const distributors = Array.isArray(pushInfo.distributors) ? pushInfo.distributors : [];
      const builtIn = pushInfo.builtIn || {};
      const builtInOffered = builtIn.available === true;
      const list = Array.isArray(pushInfo.spaces) ? pushInfo.spaces : [];
      pushDistributorRow.hidden = !builtInOffered && distributors.length === 0;
      pushDistributorSelect.replaceChildren();
      if (builtInOffered) {
        const option = doc.createElement("option");
        option.value = "builtin";
        option.textContent = copy.pushBuiltIn;
        pushDistributorSelect.append(option);
      }
      for (const dist of distributors) {
        const option = doc.createElement("option");
        option.value = dist.pkg;
        option.textContent = dist.label || dist.pkg;
        pushDistributorSelect.append(option);
      }
      const selected = selectedPushTransport(pushInfo);
      if (selected) pushDistributorSelect.value = selected;
      pushDistributorSelect.disabled = pushBusy;
      const builtinActive =
        selected === "builtin" ||
        list.some((space) => space.enabled === true && space.transport === "builtin");
      pushRealtimeRow.hidden = !builtinActive;
      setSwitchState(pushRealtime, builtIn.realtime !== false);
      pushRealtime.disabled = pushBusy;
      const showBattery =
        builtinActive && builtIn.realtime !== false && builtIn.batteryOptimizationIgnored === false;
      pushBatteryRow.hidden = !showBattery;
      if (showBattery) pushBatteryText.textContent = copy.pushBatteryHint;
      for (const space of list) {
        const row = doc.createElement("li");
        row.className = "push-row";
        const label = doc.createElement("label");
        label.className = "push-toggle";
        const checkbox = doc.createElement("input");
        checkbox.type = "checkbox";
        checkbox.className = "toggle";
        checkbox.setAttribute("role", "switch");
        setSwitchState(checkbox, space.enabled === true);
        const spaceAvailable = pushSpaceAvailable(space, selected);
        checkbox.disabled = pushBusy || !spaceAvailable;
        checkbox.addEventListener("change", () => {
          const enabled = checkbox.checked === true;
          setSwitchState(checkbox, enabled);
          void toggleSpacePush(space.origin, enabled);
        });
        const name = doc.createElement("span");
        const labelText = space.label || labelFor(space.origin);
        name.className = "push-name";
        if (labelText === labelFor(space.origin)) name.classList.add("mono");
        name.textContent = labelText;
        label.append(checkbox, name);
        const status = doc.createElement("span");
        status.className = "push-status";
        status.textContent = spaceAvailable ? pushStatusLabel(space, copy) : copy.pushUnavailable;
        row.append(label, status);
        pushSpacesList.append(row);
      }
    }

    function renderCustomRelay() {
      const custom = pushInfo?.customRelay || {};
      const configured = custom.configured === true;
      pushCustom.hidden = false;
      pushCustomHint.textContent = copy.pushCustomHint;
      pushCustomStatus.textContent = configured
        ? copy.pushCustomConfigured(custom.url || "")
        : copy.pushCustomNotConfigured;
      if (
        configured &&
        typeof custom.url === "string" &&
        custom.url &&
        doc.activeElement !== pushCustomUrlInput
      ) {
        pushCustomUrlInput.value = custom.url;
      }
      pushCustomUrlInput.disabled = pushBusy;
      pushCustomTokenInput.disabled = pushBusy;
      pushCustomSave.disabled = pushBusy;
      pushCustomClear.disabled = pushBusy || !configured;
    }

    function renderPushGuide() {
      const space = browserPushSpace(savedSpaces);
      pushGuideAction.replaceChildren();
      if (space) {
        const label = space.label || labelFor(space.origin);
        pushGuideBrowser.textContent = copy.pushGuideBrowser;
        const link = doc.createElement("a");
        link.className = "action plain";
        link.setAttribute("href", space.origin);
        link.textContent = copy.pushGuideBrowserAction(label);
        pushGuideAction.append(link);
        pushGuideAction.hidden = false;
      } else {
        pushGuideBrowser.textContent = copy.pushGuideLocalOnly;
        pushGuideAction.hidden = true;
      }
      pushGuideDistributor.textContent = copy.pushGuideDistributor;
      pushGuide.hidden = false;
    }

    async function refreshPush() {
      const bridge = plugin();
      if (!bridge || pushBusy) return;
      const recovered = pushFailed;
      try {
        pushInfo = await bridge.pushState();
        pushFailed = false;
      } catch {
        pushInfo = null;
        pushFailed = true;
      }
      if (recovered && !pushFailed) hidePushMessage();
      renderPush();
    }

    function listenForPush() {
      const bridge = plugin();
      if (!bridge || typeof bridge.addListener !== "function") return;
      try {
        Promise.resolve(
          bridge.addListener("pushChanged", () => {
            void refreshPush();
          }),
        ).catch(() => {
          // Older shells without UnifiedPush stay silent.
        });
      } catch {
        // Ignore bridge startup races.
      }
    }

    async function toggleSpacePush(origin, enabled) {
      if (pushBusy) return;
      const bridge = plugin();
      if (!bridge) return;
      hidePushMessage();
      pushBusy = true;
      try {
        const transport = selectedPushTransport(pushInfo) || undefined;
        pushInfo = await bridge.setPushEnabled({ origin, enabled, transport });
      } catch (reason) {
        // The notification panel owns its own feedback: the address and version
        // panels are not on screen when this fails.
        showPushMessage(errorMessage(reason, copy.pushError));
      } finally {
        pushBusy = false;
        renderPush();
      }
    }

    pushCustomSave.addEventListener("click", async () => {
      if (pushBusy) return;
      const bridge = plugin();
      if (!bridge || typeof bridge.setPushCustomRelay !== "function") return;
      const url = pushCustomUrlInput.value.trim();
      const token = pushCustomTokenInput.value.trim();
      hidePushMessage();
      if (!url || !token) {
        showPushMessage(copy.pushCustomInvalid);
        return;
      }
      pushBusy = true;
      try {
        pushInfo = await bridge.setPushCustomRelay({ url, token });
        pushCustomTokenInput.value = "";
      } catch (reason) {
        showPushMessage(errorMessage(reason, copy.pushError));
      } finally {
        pushBusy = false;
        renderPush();
      }
    });

    pushCustomClear.addEventListener("click", async () => {
      if (pushBusy) return;
      const bridge = plugin();
      if (!bridge || typeof bridge.clearPushCustomRelay !== "function") return;
      hidePushMessage();
      pushBusy = true;
      try {
        pushInfo = await bridge.clearPushCustomRelay();
      } catch (reason) {
        showPushMessage(errorMessage(reason, copy.pushError));
      } finally {
        pushBusy = false;
        renderPush();
      }
    });

    pushDistributorSelect.addEventListener("change", async () => {
      if (pushBusy) return;
      const bridge = plugin();
      if (!bridge) return;
      const transport = pushDistributorSelect.value;
      hidePushMessage();
      pushBusy = true;
      pushDistributorSelect.disabled = true;
      try {
        if (typeof bridge.setPushTransport === "function") {
          pushInfo = await bridge.setPushTransport({ transport });
        } else if (transport !== "builtin" && typeof bridge.setPushDistributor === "function") {
          // Older shells only know external UnifiedPush distributors.
          pushInfo = await bridge.setPushDistributor({ distributor: transport });
        } else {
          throw new Error(copy.pushError);
        }
      } catch (reason) {
        showPushMessage(errorMessage(reason, copy.pushError));
      } finally {
        pushBusy = false;
        renderPush();
      }
    });

    pushRealtime.addEventListener("change", async () => {
      if (pushBusy) return;
      const bridge = plugin();
      if (!bridge || typeof bridge.setPushRealtime !== "function") return;
      const enabled = pushRealtime.checked === true;
      setSwitchState(pushRealtime, enabled);
      hidePushMessage();
      pushBusy = true;
      try {
        pushInfo = await bridge.setPushRealtime({ enabled });
      } catch (reason) {
        showPushMessage(errorMessage(reason, copy.pushError));
      } finally {
        pushBusy = false;
        renderPush();
      }
    });

    pushBatterySettings.addEventListener("click", async () => {
      const bridge = plugin();
      if (!bridge || typeof bridge.openBatterySettings !== "function") return;
      hidePushMessage();
      try {
        await bridge.openBatterySettings();
      } catch (reason) {
        showPushMessage(errorMessage(reason, copy.pushError));
      }
    });

    // --- saved Spaces ---------------------------------------------------------

    async function switchTo(space) {
      clearMessages();
      const bridge = plugin();
      if (!bridge) {
        showError(copy.switchFallback);
        return;
      }
      if (busy.switching) return;
      busy.switching = space.origin;
      syncControls();
      try {
        await bridge.switchSpace({ origin: space.origin });
      } catch (reason) {
        busy.switching = null;
        syncControls();
        showError(errorMessage(reason, copy.openFailed));
        focusRow(space.origin);
      }
    }

    function focusRow(origin) {
      const row = rows.get(origin);
      if (row) row.open.focus();
    }

    function openManage(space, opener) {
      selectedSpace = space;
      clearMessages();
      pushPanel("manage", opener);
    }

    function openRemoveConfirm(opener) {
      if (!selectedSpace) return;
      removeError.hidden = true;
      removeError.textContent = "";
      removeText.textContent = selectedSpace.direct
        ? copy.confirmRemoveDirectText(selectedSpace.label)
        : copy.confirmRemoveText(selectedSpace.label);
      removeConfirm.textContent = copy.remove;
      pushPanel("remove", opener);
      removeCancel.focus();
    }

    async function forgetSpace() {
      if (!selectedSpace || busy.removing) return;
      const space = selectedSpace;
      const bridge = plugin();
      if (!bridge) {
        closeSheet(false);
        showError(copy.removeFallback);
        return;
      }
      busy.removing = true;
      removeConfirm.textContent = copy.removing;
      removeError.hidden = true;
      syncControls();
      let logoutConfirmed = true;
      try {
        const result = await bridge.forget({ origin: space.origin });
        logoutConfirmed = result?.logoutConfirmed !== false;
      } catch (reason) {
        busy.removing = false;
        removeConfirm.textContent = copy.remove;
        syncControls();
        removeError.textContent = errorMessage(reason, copy.removeFailed);
        removeError.hidden = false;
        return;
      }
      busy.removing = false;
      // Forgetting the active Space makes the native shell reload this page.
      if (space.origin === activeOrigin) return;
      closeSheet(false);
      let refreshed = false;
      try {
        await refresh();
        refreshed = true;
      } catch {
        savedSpaces = savedSpaces.filter((saved) => saved.origin !== space.origin);
        renderSpaces();
        renderRoot();
      }
      if (!logoutConfirmed) showError(copy.logoutUnconfirmed);
      else if (!refreshed) showError(copy.refreshFailed);
      addButton.focus();
    }

    // --- events ---------------------------------------------------------------

    scanButton.addEventListener("click", () => {
      void scanForAddress(scanButton);
    });

    helpScan.addEventListener("click", () => {
      void scanForAddress(helpButton);
    });

    manualButton.addEventListener("click", () => {
      clearMessages();
      openAddress(manualButton);
    });

    helpManual.addEventListener("click", () => {
      clearMessages();
      openAddress(helpManual);
    });

    helpButton.addEventListener("click", () => {
      pushPanel("help", helpButton);
    });

    addButton.addEventListener("click", () => {
      if (atLimit()) return;
      clearMessages();
      view = "add";
      setDraft("");
      renderRoot();
      navBack.focus();
    });

    navBack.addEventListener("click", () => {
      if (busy.scanning || busy.connecting) return;
      view = savedSpaces.length ? "saved" : "home";
      renderRoot();
      addButton.focus();
    });

    settingsOpen.addEventListener("click", () => {
      if (busy.scanning || busy.connecting) return;
      openSettings(settingsOpen);
    });

    settingsVersion.addEventListener("click", () => {
      openVersion(settingsVersion);
    });

    settingsNotifications.addEventListener("click", () => {
      hidePushMessage();
      pushPanel("notifications", settingsNotifications);
      renderPush();
      void refreshPush();
    });

    manageRemove.addEventListener("click", () => {
      openRemoveConfirm(manageRemove);
    });

    removeConfirm.addEventListener("click", () => {
      void forgetSpace();
    });

    removeCancel.addEventListener("click", () => {
      sheetBack();
    });

    sheetClose.addEventListener("click", () => {
      if (busy.connecting || busy.removing) return;
      closeSheet();
    });

    shade.addEventListener("click", (event) => {
      if (event.target !== shade) return;
      if (busy.connecting || busy.removing) return;
      closeSheet();
    });

    win.nehaChooserBack = () => {
      // Consume Back/Escape while the scanner is pending instead of moving the
      // page out from under the native result.
      if (busy.scanning || busy.connecting || busy.switching !== null) return true;
      if (stack.length) return sheetBack();
      if (view === "add") {
        view = savedSpaces.length ? "saved" : "home";
        renderRoot();
        addButton.focus();
        return true;
      }
      return false;
    };

    doc.addEventListener("keydown", (event) => {
      if (event.key !== "Escape") return;
      if (win.nehaChooserBack()) event.preventDefault();
    });

    async function refresh() {
      const bridge = plugin();
      if (!bridge) throw new Error(copy.loginFallback);
      applyState(await bridge.state());
      void refreshPush();
      void syncSpaces();
    }

    function cleanChooserQuery() {
      const { notice, cleanUrl } = stripChooserQuery(loc.href);
      if (cleanUrl !== null) hist.replaceState(null, "", cleanUrl);
      return notice;
    }

    function listenForAuth() {
      const bridge = plugin();
      if (!bridge || typeof bridge.addListener !== "function") return;
      try {
        Promise.resolve(
          bridge.addListener("authEnded", () => {
            releaseHandedOffConnect();
            void syncSpaces();
          }),
        ).catch(() => {
          // Older shells without Custom Tabs OIDC stay silent.
        });
      } catch {
        // Ignore bridge startup races.
      }
    }

    function releaseHandedOffConnect() {
      if (!connectHandedOff || busy.scanning) return;
      connectHandedOff = false;
      busy.connecting = false;
      submit.textContent = copy.submit;
      syncControls();
      void refresh().catch(() => {});
    }

    // The native updater pushes every state change. This fallback covers a page
    // that missed an event while its bridge was reconnecting, and also unlocks
    // the address panel if the reader returned from a cancelled or declined
    // Custom Tabs flow.
    doc.addEventListener("visibilitychange", () => {
      if (doc.hidden) return;
      releaseHandedOffConnect();
      // A switch that succeeded is only visible once the reader comes back; the
      // row is usable again even though the native call never rejected.
      busy.switching = null;
      syncControls();
      void refreshUpdate();
      void refreshPush();
      void syncSpaces();
    });

    async function start() {
      const notice = cleanChooserQuery();
      const bridge = plugin();
      renderRoot();
      if (!bridge) {
        showNote(copy.webOnlyNote);
        doc.body.classList.remove("booting");
        return;
      }
      listenForUpdates();
      listenForPush();
      listenForAuth();
      try {
        await refresh();
        if (notice === "logout-unconfirmed") showError(copy.logoutUnconfirmed);
      } catch {
        showError(copy.loadFailed);
      }
      void refreshUpdate();
      doc.body.classList.remove("booting");
    }

    const ready = start();
    return {
      back: win.nehaChooserBack,
      ready,
    };
  }

  if (isCommonJs) {
    module.exports = { initChooser };
  } else {
    initChooser();
  }
})();
