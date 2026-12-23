// The app's first screen, and the screen Back returns to from a Space's root.
// The native plugin owns address validation, the saved list, scanning, and
// updates; the Space owns sign-in and its session. This page only chooses.
(() => {
  const screenEl = document.getElementById("screen");
  const homeEl = document.getElementById("home");
  const savedEl = document.getElementById("saved");
  const lede = document.getElementById("lede");
  const scanButton = document.getElementById("scan");
  const scanLabel = document.getElementById("scan-label");
  const manualButton = document.getElementById("manual");
  const helpButton = document.getElementById("help");
  const spacesList = document.getElementById("spaces");
  const addButton = document.getElementById("add");
  const addLabel = document.getElementById("add-label");
  const navBack = document.getElementById("nav-back");
  const settingsOpen = document.getElementById("settings-open");
  const updateDot = document.getElementById("update-dot");
  const errorEl = document.getElementById("error");
  const noteEl = document.getElementById("note");

  const shade = document.getElementById("shade");
  const sheet = document.getElementById("sheet");
  const sheetTitle = document.getElementById("sheet-title");
  const sheetClose = document.getElementById("sheet-close");

  const form = document.getElementById("form");
  const field = document.getElementById("field");
  const input = document.getElementById("address");
  const clearButton = document.getElementById("clear");
  const hint = document.getElementById("hint");
  const submit = document.getElementById("submit");

  const helpScan = document.getElementById("help-scan");
  const helpManual = document.getElementById("help-manual");

  const settingsVersion = document.getElementById("settings-version");
  const settingsVersionValue = document.getElementById("settings-version-value");
  const settingsNotifications = document.getElementById("settings-notifications");

  const updateVersion = document.getElementById("update-version");
  const updateChannel = document.getElementById("update-channel");
  const updateBeta = document.getElementById("update-beta");
  const updateAction = document.getElementById("update-action");
  const updateStatus = document.getElementById("update-status");

  const pushDistributorRow = document.getElementById("push-distributor-row");
  const pushDistributorSelect = document.getElementById("push-distributor");
  const pushSpacesList = document.getElementById("push-spaces");
  const pushNote = document.getElementById("push-note");

  const manageRemove = document.getElementById("manage-remove");
  const removeText = document.getElementById("remove-text");
  const removeError = document.getElementById("remove-error");
  const removeConfirm = document.getElementById("remove-confirm");
  const removeCancel = document.getElementById("remove-cancel");

  const PANELS = {
    address: document.getElementById("panel-address"),
    help: document.getElementById("panel-help"),
    settings: document.getElementById("panel-settings"),
    version: document.getElementById("panel-version"),
    notifications: document.getElementById("panel-notifications"),
    manage: document.getElementById("panel-manage"),
    remove: document.getElementById("panel-remove"),
  };

  const chinese = navigator.languages?.[0] || navigator.language || "en";
  const isChinese = chinese.toLowerCase().startsWith("zh");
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
        versionValue: (version) => `v${version}`,
        updateAvailableShort: "有新版本",
        notificationsTitle: "通知",
        check: "检查更新",
        checking: "正在检查更新…",
        downloading: "正在下载…",
        installing: "正在安装…",
        install: (version) => `安装 v${version}`,
        available: (version, size) => `更新到 v${version}（${size}）`,
        failed: "无法检查更新",
        upToDate: "已是最新版本。",
        beta: "接收 Beta 预览版",
        betaHint: "需要你确认后才会安装。关闭后会在下个正式版回到稳定通道，不会降级。",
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
        pushDistributor: "UnifiedPush 分发器",
        pushOn: "已开启",
        pushRegistering: "连接中…",
        pushFailed: "未连接",
        pushOff: "已关闭",
        pushError: "无法更改通知设置。",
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
        versionValue: (version) => `v${version}`,
        updateAvailableShort: "Update available",
        notificationsTitle: "Notifications",
        check: "Check for updates",
        checking: "Checking for updates…",
        downloading: "Downloading…",
        installing: "Installing…",
        install: (version) => `Install v${version}`,
        available: (version, size) => `Update to v${version} (${size})`,
        failed: "Could not check for updates",
        upToDate: "Neha is up to date.",
        beta: "Receive Beta previews",
        betaHint:
          "Beta builds install only when you press Update. Turning this off returns to the Stable channel with the next Stable release; it never downgrades.",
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
        pushDistributor: "UnifiedPush distributor",
        pushOn: "On",
        pushRegistering: "Connecting…",
        pushFailed: "Failed",
        pushOff: "Off",
        pushError: "The notification setting could not be changed.",
      };

  let savedSpaces = [];
  let activeOrigin = null;
  let spaceLimit = 20;
  let selectedSpace = null;
  let update = null;
  let pushInfo = null;
  let draft = "";
  let view = "home";
  let stack = [];
  let connectHandedOff = false;
  let updateBusy = false;
  // A one-off message the panel shows above the native status, for the two
  // failures the update state itself cannot express.
  let updateMessage = "";
  let pushBusy = false;
  const busy = { scanning: false, connecting: false, switching: null, removing: false };
  const rows = new Map();

  function writeText(id, text) {
    const node = document.getElementById(id);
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
    const svg = document.createElementNS(namespace, "svg");
    svg.setAttribute("class", className);
    svg.setAttribute("aria-hidden", "true");
    const use = document.createElementNS(namespace, "use");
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
  writeText("update-beta-label", copy.beta);
  writeText("update-beta-hint", copy.betaHint);
  writeText("push-distributor-label", copy.pushDistributor);
  writeText("manage-remove-label", copy.removeThisSpace);
  writeText("remove-confirm", copy.remove);
  writeText("remove-cancel", copy.cancel);
  input.placeholder = copy.addressPlaceholder;
  setLabel(clearButton, copy.clear);
  setLabel(sheetClose, copy.close);
  setLabel(navBack, copy.back);
  setLabel(settingsOpen, copy.settings);
  if (document.documentElement) document.documentElement.lang = isChinese ? "zh-CN" : "en";

  const plugin = () => window.Capacitor?.Plugins?.NehaSpace || null;

  function labelFor(origin) {
    try {
      return new URL(origin).host || origin;
    } catch {
      return origin;
    }
  }

  function message(reason, fallback) {
    return typeof reason === "string" ? reason : reason?.message || fallback;
  }

  /** A native refusal of a connect code, with its own words for a declined confirmation. */
  function connectRefusal(reason, fallback) {
    if (reason && reason.code === "DIRECT_PAIR_CANCELLED")
      return { text: copy.pairCancelled, cancelled: true };
    return { text: message(reason, fallback), cancelled: false };
  }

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
      const item = document.createElement("li");
      item.className = "space";
      item.setAttribute("data-origin", space.origin);

      const open = document.createElement("button");
      open.type = "button";
      open.className = "space-open";
      if (space.active) open.setAttribute("aria-current", "true");
      open.setAttribute(
        "aria-label",
        space.active ? copy.openLabel(space.label) : copy.switchLabel(space.label),
      );

      const diamond = document.createElement("span");
      diamond.className = "diamond";
      diamond.append(icon(space.direct ? "desktop" : "global"));

      const rowCopy = document.createElement("span");
      rowCopy.className = "row-copy";
      const name = document.createElement("b");
      name.textContent = space.label;
      rowCopy.append(name);
      if (space.active) {
        const marker = document.createElement("small");
        marker.className = "active-mark";
        marker.textContent = copy.active;
        rowCopy.append(marker);
      }

      open.append(diamond, rowCopy);

      const more = document.createElement("button");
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

  function normalizeState(state) {
    const active = typeof state.active === "string" ? state.active : state.origin || null;
    let spaces = Array.isArray(state.spaces) ? state.spaces.slice() : [];
    // Older shells returned only { origin }. Keep that shape readable while the
    // native and web halves are updated together.
    if (!spaces.length && state.origin) {
      spaces = [{ origin: state.origin, label: labelFor(state.origin), active: true }];
    }
    return spaces
      .filter((space) => space && typeof space.origin === "string" && space.origin)
      .map((space) => ({
        origin: space.origin,
        label: space.label || labelFor(space.origin),
        active: space.origin === active,
        direct: space.direct === true,
      }));
  }

  function applyState(state) {
    spaceLimit = Number.isInteger(state.limit) && state.limit > 0 ? state.limit : 20;
    savedSpaces = normalizeState(state);
    const active = savedSpaces.find((space) => space.active);
    activeOrigin = active ? active.origin : null;
    renderSpaces();
    if (!savedSpaces.length) view = "home";
    else if (view === "home") view = "saved";
    renderRoot();
    renderSettings();
  }

  function sameSavedState(spaces, active) {
    return JSON.stringify({
      active,
      spaces: spaces.map((space) => [space.origin, space.label, space.active, space.direct]),
    });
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
    const limit = Number.isInteger(next.limit) && next.limit > 0 ? next.limit : spaceLimit;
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
    sheetTitle.textContent = sheetTitleFor(panel);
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

  /**
   * Whether a refused scan result is a plain Space origin the reader may fix by
   * hand. Anything else - a direct connect code, a `pair=` link, an invitation
   * fragment, embedded credentials, or a path - carries a one-time secret and
   * must not be copied into a field, a draft, or a message.
   */
  function retypeableOrigin(value) {
    let url;
    try {
      url = new URL(value);
    } catch {
      return false;
    }
    if (url.protocol !== "https:" && url.protocol !== "http:") return false;
    if (!url.host || url.username || url.password) return false;
    if (url.search || url.hash) return false;
    return url.pathname === "/" || url.pathname === "";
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
      const text = message(reason, copy.scanFailed);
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
      const refusal = connectRefusal(reason, copy.connectFailed);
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
      const refusal = connectRefusal(reason, copy.connectFailed);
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
    const distributors = Array.isArray(pushInfo?.distributors) ? pushInfo.distributors : [];
    const spaces = Array.isArray(pushInfo?.spaces) ? pushInfo.spaces : [];
    return distributors.length > 0 && spaces.length > 0;
  }

  function renderSettings() {
    const version = update?.currentVersion;
    const newer = Boolean(update?.availableVersion || update?.cached);
    settingsVersionValue.textContent = newer
      ? copy.updateAvailableShort
      : version
        ? copy.versionValue(version)
        : "";
    updateDot.hidden = !newer;
    settingsOpen.setAttribute(
      "aria-label",
      newer ? copy.settings + copy.settingsUpdateHint : copy.settings,
    );
    settingsNotifications.hidden = !hasPush();
  }

  function openSettings(opener) {
    renderSettings();
    // A shell without a UnifiedPush distributor has exactly one setting left,
    // so a same-meaning menu would only add a level of navigation.
    if (!hasPush()) {
      openVersion(opener);
      return;
    }
    pushPanel("settings", opener);
  }

  function openVersion(opener) {
    updateMessage = "";
    pushPanel("version", opener);
    renderUpdate();
    void refreshUpdate();
  }

  function formattedSize(bytes) {
    if (!Number.isFinite(bytes) || bytes <= 0) return "";
    const megabytes = bytes / (1024 * 1024);
    return `${new Intl.NumberFormat(isChinese ? "zh-CN" : "en-US", {
      maximumFractionDigits: 1,
    }).format(megabytes)} MB`;
  }

  function renderUpdate() {
    updateVersion.textContent = update?.currentVersion
      ? copy.versionValue(update.currentVersion)
      : "";
    updateChannel.hidden = !update;
    if (update) {
      setSwitchState(updateBeta, update.receiveBeta === true);
      updateBeta.disabled = updateBusy || !update.supported;
    }
    let label = copy.check;
    let disabled = updateBusy;
    if (update?.status === "checking") {
      label = copy.checking;
      disabled = true;
    } else if (update?.status === "downloading" || update?.status === "verifying") {
      label = copy.downloading;
      disabled = true;
    } else if (update?.status === "installing" || update?.status === "permission_required") {
      label = copy.installing;
      disabled = true;
    } else if (update?.cached && update.availableVersion) {
      label = copy.install(update.availableVersion);
    } else if (update?.availableVersion) {
      label = copy.available(update.availableVersion, formattedSize(update.size));
    }
    updateAction.textContent = label;
    updateAction.disabled = disabled;
    // `checkUpdate` resolves even when the check failed or this build has no
    // automatic updates, so only the reported status says what happened.
    let statusText = updateMessage;
    if (!statusText && update?.status === "up_to_date") statusText = copy.upToDate;
    else if (!statusText && update?.status === "error") statusText = copy.failed;
    updateStatus.textContent = statusText;
    updateStatus.hidden = !statusText;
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

  updateAction.addEventListener("click", async () => {
    if (updateBusy) return;
    const bridge = plugin();
    if (!bridge) return;
    updateMessage = "";
    if (update && (update.cached || update.availableVersion)) {
      updateBusy = true;
      renderUpdate();
      try {
        await bridge.startUpdate();
      } catch {
        updateMessage = copy.failed;
      } finally {
        updateBusy = false;
      }
      // The native dialog owns the next steps; this keeps the panel in step
      // with the state the call just entered.
      await refreshUpdate();
      return;
    }
    updateBusy = true;
    renderUpdate();
    try {
      update = await bridge.checkUpdate();
    } catch {
      updateMessage = copy.failed;
    } finally {
      updateBusy = false;
      renderUpdate();
    }
  });

  updateBeta.addEventListener("change", async () => {
    if (updateBusy) return;
    const enabled = updateBeta.checked === true;
    setSwitchState(updateBeta, enabled);
    const bridge = plugin();
    if (!bridge) return;
    updateBusy = true;
    // Do not repaint from the stale `update` object before the native call
    // returns: it would snap the checkbox back to its old value and flicker.
    updateMessage = "";
    updateBeta.disabled = true;
    updateAction.disabled = true;
    try {
      update = await bridge.setReceiveBeta({ enabled });
    } catch {
      setSwitchState(updateBeta, !enabled);
      updateMessage = copy.failed;
    } finally {
      updateBusy = false;
      renderUpdate();
    }
  });

  function pushStatusLabel(space) {
    if (!space.enabled) return copy.pushOff;
    if (space.status === "active") return copy.pushOn;
    if (space.status === "failed") return copy.pushFailed;
    return copy.pushRegistering;
  }

  function showPushMessage(text) {
    pushNote.textContent = text;
    pushNote.hidden = false;
  }

  function hidePushMessage() {
    pushNote.textContent = "";
    pushNote.hidden = true;
  }

  function renderPush() {
    pushDistributorRow.hidden = !hasPush();
    pushSpacesList.replaceChildren();
    if (!hasPush()) {
      settingsNotifications.hidden = !hasPush();
      return;
    }
    const distributors = pushInfo.distributors;
    const list = pushInfo.spaces;
    pushDistributorSelect.replaceChildren();
    for (const dist of distributors) {
      const option = document.createElement("option");
      option.value = dist.pkg;
      option.textContent = dist.label || dist.pkg;
      pushDistributorSelect.append(option);
    }
    if (pushInfo.defaultDistributor) pushDistributorSelect.value = pushInfo.defaultDistributor;
    pushDistributorSelect.disabled = pushBusy;
    for (const space of list) {
      const row = document.createElement("li");
      row.className = "push-row";
      const label = document.createElement("label");
      label.className = "push-toggle";
      const checkbox = document.createElement("input");
      checkbox.type = "checkbox";
      checkbox.className = "toggle";
      checkbox.setAttribute("role", "switch");
      setSwitchState(checkbox, space.enabled === true);
      checkbox.disabled = pushBusy;
      checkbox.addEventListener("change", () => {
        const enabled = checkbox.checked === true;
        setSwitchState(checkbox, enabled);
        void toggleSpacePush(space.origin, enabled);
      });
      const name = document.createElement("span");
      name.className = "push-name";
      name.textContent = space.label || labelFor(space.origin);
      label.append(checkbox, name);
      const status = document.createElement("span");
      status.className = "push-status";
      status.textContent = pushStatusLabel(space);
      row.append(label, status);
      pushSpacesList.append(row);
    }
    settingsNotifications.hidden = false;
  }

  async function refreshPush() {
    const bridge = plugin();
    if (!bridge || pushBusy) return;
    try {
      pushInfo = await bridge.pushState();
    } catch {
      pushInfo = null;
    }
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
      const distributor = pushDistributorSelect?.value || pushInfo?.defaultDistributor || undefined;
      pushInfo = await bridge.setPushEnabled({ origin, enabled, distributor });
    } catch (reason) {
      // The notification panel owns its own feedback: the address and version
      // panels are not on screen when this fails.
      showPushMessage(message(reason, copy.pushError));
    } finally {
      pushBusy = false;
      renderPush();
    }
  }

  pushDistributorSelect.addEventListener("change", async () => {
    if (pushBusy) return;
    const bridge = plugin();
    if (!bridge) return;
    hidePushMessage();
    pushBusy = true;
    pushDistributorSelect.disabled = true;
    try {
      pushInfo = await bridge.setPushDistributor({
        distributor: pushDistributorSelect.value,
      });
    } catch (reason) {
      showPushMessage(message(reason, copy.pushError));
    } finally {
      pushBusy = false;
      renderPush();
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
      showError(message(reason, copy.openFailed));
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
      removeError.textContent = message(reason, copy.removeFailed);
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

  window.nehaChooserBack = () => {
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

  document.addEventListener("keydown", (event) => {
    if (event.key !== "Escape") return;
    if (window.nehaChooserBack()) event.preventDefault();
  });

  async function refresh() {
    const bridge = plugin();
    if (!bridge) throw new Error(copy.loginFallback);
    applyState(await bridge.state());
    void refreshPush();
    void syncSpaces();
  }

  function cleanChooserQuery() {
    const url = new URL(window.location.href);
    const notice = url.searchParams.get("notice");
    if (!url.searchParams.has("choose") && !notice) return null;
    url.searchParams.delete("choose");
    url.searchParams.delete("notice");
    history.replaceState(null, "", url.pathname + url.search + url.hash);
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
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) return;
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
      document.body.classList.remove("booting");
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
    document.body.classList.remove("booting");
  }

  void start();
})();
