// The app's first screen, and the screen Back returns to from a Space's root.
// The native plugin owns address validation and the saved list; the Space owns
// sign-in and its session.
(() => {
  const form = document.getElementById("form");
  const input = document.getElementById("address");
  const submit = document.getElementById("submit");
  const scan = document.getElementById("scan");
  const cancel = document.getElementById("cancel");
  const add = document.getElementById("add");
  const error = document.getElementById("error");
  const note = document.getElementById("note");
  const empty = document.getElementById("empty");
  const spacesSection = document.getElementById("spaces-section");
  const spaces = document.getElementById("spaces");
  const updateFooter = document.getElementById("update-footer");
  const updateVersion = document.getElementById("update-version");
  const updateAction = document.getElementById("update-action");
  const updateChannel = document.getElementById("update-channel");
  const updateBeta = document.getElementById("update-beta");
  const rows = new Map();

  let savedSpaces = [];
  let activeOrigin = null;
  let confirmation = null;
  let spaceLimit = 20;
  let update = null;
  let updateBusy = false;
  let scanning = false;
  let connectHandedOff = false;
  const chinese = navigator.languages?.[0] || navigator.language || "en";
  const isChinese = chinese.toLowerCase().startsWith("zh");
  const copy = isChinese
    ? {
        lede: "选择一个 Space。",
        spacesTitle: "已保存的 Space",
        empty: "还没有保存的 Space。",
        add: "添加另一个 Space",
        addressLabel: "Space 地址",
        hint: "邀请链接或浏览器地址栏中就有这个地址。",
        scan: "扫码连接",
        scanning: "正在打开相机…",
        scanCancelled: "已取消扫码。你仍可手动输入地址。",
        scanFailed: "无法读取二维码。你仍可手动输入地址。",
        submit: "继续",
        connecting: "正在连接…",
        cancel: "取消",
        spaceLimitReached: "已达到 Space 数量上限",
        spaceLimitHint: (limit) => `最多可保存 ${limit} 个 Space。`,
        active: "当前",
        open: "打开",
        switch: "切换",
        openLabel: (label) => `打开 ${label}`,
        switchLabel: (label) => `切换到 ${label}`,
        remove: "移除",
        removeLabel: (label) => `移除并退出登录 ${label}`,
        opening: "正在打开…",
        confirmRemoveLabel: (label) => `确认移除并退出登录 ${label}`,
        confirmRemoveText: (label) =>
          `从 Neha 移除 ${label}？当该 Space 响应时，这会让此设备退出登录。这不会离开或删除该 Space。`,
        confirmRemoveDirectText: (label) =>
          `从 Neha 移除 ${label}？在你在电脑上移除此设备之前，电脑仍会把它记为已配对。这不会离开或删除该 Space。`,
        removing: "正在移除…",
        logoutUnconfirmed: "已从此设备移除，但无法确认退出登录。",
        refreshFailed: "Space 已移除，但无法刷新已保存的列表。",
        loadFailed: "无法加载已保存的 Space。你仍然可以添加一个 Space。",
        loginFallback: "请在 Neha 应用中打开此页面以加载你的 Space。",
        switchFallback: "请在 Neha 应用中打开此页面以切换 Space。",
        openFailed: "无法打开那个 Space。",
        removeFallback: "请在 Neha 应用中打开此页面以移除 Space。",
        removeFailed: "无法移除那个 Space。",
        scanFallback: "请在 Neha 应用中打开此页面以扫描二维码。",
        emptyAddress: "请输入你的 Space 地址。",
        connectFallback: "请在 Neha 应用中打开此页面以连接。",
        connectFailed: "该地址不是 Space。",
        pairCancelled: "已取消连接。你仍可以输入地址或重新扫码。",
        webOnlyNote: "此页面在 Neha 应用内运行。",
        check: "检查更新",
        checking: "正在检查更新…",
        downloading: "正在下载…",
        installing: "正在安装…",
        install: (version) => `安装 v${version}`,
        available: (version, size) => `更新到 v${version}（${size}）`,
        failed: "无法检查更新",
        beta: "接收 Beta 预览版",
        betaHint:
          "Beta 版只会在你点按更新后安装。关闭后会在下一个正式版回到 Stable 通道，不会降级。",
      }
    : {
        lede: "Choose a Space.",
        spacesTitle: "Saved Spaces",
        empty: "No saved Spaces yet.",
        add: "Add another",
        addressLabel: "Space address",
        hint: "The invitation link or your browser's address bar holds it.",
        scan: "Scan QR code",
        scanning: "Opening camera…",
        scanCancelled: "Scan cancelled. You can still type the address.",
        scanFailed: "That QR code could not be read. You can still type the address.",
        submit: "Continue",
        connecting: "Connecting…",
        cancel: "Cancel",
        spaceLimitReached: "Space limit reached",
        spaceLimitHint: (limit) => `You can save up to ${limit} Spaces.`,
        active: "Active",
        open: "Open",
        switch: "Switch",
        openLabel: (label) => `Open ${label}`,
        switchLabel: (label) => `Switch to ${label}`,
        remove: "Remove",
        removeLabel: (label) => `Remove and sign out ${label}`,
        opening: "Opening…",
        confirmRemoveLabel: (label) => `Confirm removing and signing out ${label}`,
        confirmRemoveText: (label) =>
          `Remove ${label} from Neha? This signs this device out when the Space answers. It does not leave or delete the Space.`,
        confirmRemoveDirectText: (label) =>
          `Remove ${label} from Neha? Its computer keeps this device paired until you remove it there. It does not leave or delete the Space.`,
        removing: "Removing…",
        logoutUnconfirmed: "Removed from this device, but sign-out could not be confirmed.",
        refreshFailed: "Space removed, but the saved list could not be refreshed.",
        loadFailed: "Saved Spaces could not be loaded. You can still add a Space.",
        loginFallback: "Open this screen in the Neha app to load your Spaces.",
        switchFallback: "Open this screen in the Neha app to switch Spaces.",
        openFailed: "That Space could not be opened.",
        removeFallback: "Open this screen in the Neha app to remove a Space.",
        removeFailed: "That Space could not be removed.",
        scanFallback: "Open this screen in the Neha app to scan a QR code.",
        emptyAddress: "Enter the address of your Space.",
        connectFallback: "Open this screen in the Neha app to connect.",
        connectFailed: "That address is not a Space.",
        pairCancelled: "Connecting was cancelled. You can still type the address or scan again.",
        webOnlyNote: "This screen runs inside the Neha app.",
        check: "Check for updates",
        checking: "Checking for updates…",
        downloading: "Downloading…",
        installing: "Installing…",
        install: (version) => `Install v${version}`,
        available: (version, size) => `Update to v${version} (${size})`,
        failed: "Could not check for updates",
        beta: "Receive Beta previews",
        betaHint:
          "Beta builds install only when you press Update. Turning this off returns to the Stable channel with the next Stable release; it never downgrades.",
      };

  function writeText(id, text) {
    const node = document.getElementById(id);
    if (node) node.textContent = text;
  }

  function setSwitchState(input, checked) {
    input.checked = checked;
    input.setAttribute("aria-checked", String(checked));
  }

  // Write every static string before the page leaves its booting state so the
  // English markup in the HTML never flashes in front of a Chinese reader.
  writeText("lede", copy.lede);
  writeText("spaces-title", copy.spacesTitle);
  writeText("address-label", copy.addressLabel);
  writeText("hint", copy.hint);
  writeText("submit", copy.submit);
  writeText("cancel", copy.cancel);
  writeText("empty", copy.empty);
  writeText("add", copy.add);
  writeText("scan", copy.scan);
  writeText("update-action", copy.check);
  writeText("update-beta-label", copy.beta);
  writeText("update-beta-hint", copy.betaHint);
  if (document.documentElement) document.documentElement.lang = isChinese ? "zh-CN" : "en";

  const nativePlugin = () => window.Capacitor?.Plugins?.NehaSpace || null;

  /** The page-facing API, including the Java keyword `switch`. */
  function plugin() {
    const bridge = nativePlugin();
    if (!bridge) return null;
    return {
      state: () => bridge.state(),
      // The catalog sync arrived with the Your Spaces release; an older shell
      // fails the call and the chooser silently keeps its saved list.
      syncCatalog: () => {
        try {
          return Promise.resolve(bridge.syncCatalog());
        } catch {
          return Promise.resolve(null);
        }
      },
      connect: (options) => bridge.connect(options),
      scanQr: () => bridge.scanQr(),
      switch: (options) => {
        // Capacitor's PluginMethod annotation cannot alias a method name, and
        // Java cannot declare a method named `switch`. The Capacitor proxy
        // fabricates a function for every property, so call the real name
        // directly rather than probing for an alias.
        return bridge.switchSpace(options);
      },
      forget: (options) => bridge.forget(options),
      updateState: () => bridge.updateState(),
      checkUpdate: () => bridge.checkUpdate(),
      startUpdate: () => bridge.startUpdate(),
      setReceiveBeta: (options) => bridge.setReceiveBeta(options),
      pushState: () =>
        typeof bridge.pushState === "function" ? bridge.pushState() : Promise.resolve(null),
      setPushEnabled: (options) => bridge.setPushEnabled(options),
      setPushDistributor: (options) => bridge.setPushDistributor(options),
    };
  }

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

  /** Unlocks the form after a connect failed; a declined pairing is a note, not an error. */
  function showConnectRefusal(reason) {
    setFormBusy(false);
    const refusal = connectRefusal(reason, copy.connectFailed);
    if (refusal.cancelled) {
      showNote(refusal.text);
    } else {
      showError(refusal.text, true);
      input.focus();
    }
  }

  function showError(text, invalid = false) {
    error.textContent = text;
    error.hidden = false;
    if (invalid) input.setAttribute("aria-invalid", "true");
    error.scrollIntoView({ block: "nearest" });
  }

  function clearError() {
    error.hidden = true;
    error.textContent = "";
    input.removeAttribute("aria-invalid");
  }

  function showNote(text) {
    note.textContent = text;
    note.hidden = false;
  }

  function hideNote() {
    note.hidden = true;
    note.textContent = "";
  }

  function setFormBusy(busy) {
    submit.disabled = busy;
    scan.disabled = busy;
    cancel.disabled = busy;
    input.disabled = busy;
    submit.textContent = busy ? copy.connecting : copy.submit;
    form.setAttribute("aria-busy", String(busy));
    updateAddButton();
  }

  /**
   * Locks the whole chooser form while the native scanner owns the screen, so
   * a submit, cancel, or Back cannot race the pending scan result. The flag is
   * released from the scan flow's finally, including a synchronous bridge error.
   */
  function setScanLock(locked) {
    scanning = locked;
    scan.disabled = locked;
    submit.disabled = locked;
    cancel.disabled = locked;
    input.disabled = locked;
    form.setAttribute("aria-busy", String(locked));
    updateAddButton();
  }

  function updateAddButton() {
    const full = savedSpaces.length >= spaceLimit;
    add.disabled = full || submit.disabled;
    add.textContent = full ? copy.spaceLimitReached : copy.add;
    add.title = full ? copy.spaceLimitHint(spaceLimit) : "";
  }

  function control(label, className, onClick) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = className;
    button.textContent = label;
    button.addEventListener("click", onClick);
    return button;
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
    if (savedSpaces.length) {
      hideForm();
    } else {
      showForm(false);
    }
  }

  function sameSavedState(spaces, active) {
    const describe = (list, current) =>
      JSON.stringify({
        active: current,
        spaces: list.map((space) => [space.origin, space.label, space.active, space.direct]),
      });
    return describe(spaces, active);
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

  function renderSpaces() {
    rows.clear();
    confirmation = null;
    spaces.replaceChildren();
    for (const space of savedSpaces) {
      const row = document.createElement("li");
      row.className = "space-row";
      if (space.active) row.setAttribute("aria-current", "true");

      const description = document.createElement("div");
      description.className = "space-copy";
      const nameLine = document.createElement("div");
      nameLine.className = "space-name-line";
      const name = document.createElement("span");
      name.className = "space-name";
      name.textContent = space.label;
      nameLine.append(name);
      if (space.active) {
        const active = document.createElement("span");
        active.className = "active-mark";
        active.textContent = copy.active;
        nameLine.append(active);
      }
      description.append(nameLine);

      const actions = document.createElement("div");
      actions.className = "space-actions";
      const open = control(
        space.active ? copy.open : copy.switch,
        "quiet row-action switch-action",
        () => {
          void switchTo(space);
        },
      );
      open.setAttribute(
        "aria-label",
        space.active ? copy.openLabel(space.label) : copy.switchLabel(space.label),
      );
      const remove = control(copy.remove, "quiet row-action remove-action", () => {
        armRemove(space, row, remove);
      });
      remove.setAttribute("aria-label", copy.removeLabel(space.label));
      actions.append(open, remove);

      row.append(description, actions);
      spaces.append(row);
      rows.set(space.origin, row);
    }
    updateAddButton();
  }

  function showForm(focus = true) {
    form.hidden = false;
    cancel.hidden = savedSpaces.length === 0;
    spacesSection.hidden = true;
    add.hidden = true;
    empty.hidden = savedSpaces.length !== 0;
    if (focus) input.focus();
  }

  function hideForm() {
    form.hidden = true;
    input.value = "";
    connectHandedOff = false;
    setFormBusy(false);
    clearError();
    hideNote();
    spacesSection.hidden = savedSpaces.length === 0;
    add.hidden = savedSpaces.length === 0;
    empty.hidden = savedSpaces.length !== 0;
  }

  function setRowBusy(row, busy) {
    row.classList.toggle("is-busy", busy);
    row.querySelectorAll("button").forEach((button) => {
      button.disabled = busy;
    });
  }

  function focusAction(origin, selector) {
    const row = rows.get(origin);
    const button = row?.querySelector(selector);
    if (button) button.focus();
  }

  async function refresh() {
    const bridge = plugin();
    if (!bridge) throw new Error(copy.loginFallback);
    applyState(await bridge.state());
    void refreshPush();
    void syncSpaces();
  }

  function formattedSize(bytes) {
    if (!Number.isFinite(bytes) || bytes <= 0) return "";
    const megabytes = bytes / (1024 * 1024);
    return `${new Intl.NumberFormat(isChinese ? "zh-CN" : "en-US", {
      maximumFractionDigits: 1,
    }).format(megabytes)} MB`;
  }

  function renderUpdate() {
    if (!update) {
      updateFooter.hidden = true;
      return;
    }
    updateFooter.hidden = false;
    updateChannel.hidden = false;
    updateVersion.textContent = `Neha v${update.currentVersion}`;
    setSwitchState(updateBeta, update.receiveBeta === true);
    updateBeta.disabled = updateBusy || !update.supported;
    let label = copy.check;
    let disabled = updateBusy;
    if (update.status === "checking") {
      label = copy.checking;
      disabled = true;
    } else if (update.status === "downloading" || update.status === "verifying") {
      label = copy.downloading;
      disabled = true;
    } else if (update.status === "installing" || update.status === "permission_required") {
      label = copy.installing;
      disabled = true;
    } else if (update.cached && update.availableVersion) {
      label = copy.install(update.availableVersion);
    } else if (update.availableVersion) {
      label = copy.available(update.availableVersion, formattedSize(update.size));
    }
    updateAction.textContent = label;
    updateAction.disabled = disabled;
  }

  async function refreshUpdate() {
    const bridge = plugin();
    if (!bridge || updateBusy) return;
    try {
      update = await bridge.updateState();
      renderUpdate();
    } catch {
      update = null;
      renderUpdate();
    }
  }

  function listenForUpdates() {
    const bridge = nativePlugin();
    if (!bridge) return;
    void bridge.addListener("updateChanged", () => {
      void refreshUpdate();
    });
  }

  updateAction.addEventListener("click", async () => {
    if (updateBusy) return;
    const bridge = plugin();
    if (!bridge) return;
    if (update && (update.cached || update.availableVersion)) {
      try {
        await bridge.startUpdate();
      } catch {
        showError(copy.failed);
        return;
      }
      // The native dialog owns the next steps; this keeps the footer in step
      // with the state the call just entered.
      await refreshUpdate();
      return;
    }
    updateBusy = true;
    renderUpdate();
    try {
      update = await bridge.checkUpdate();
    } catch {
      showError(copy.failed);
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
    updateBeta.disabled = true;
    try {
      update = await bridge.setReceiveBeta({ enabled });
    } catch {
      setSwitchState(updateBeta, !enabled);
      showError(copy.failed);
    } finally {
      updateBusy = false;
      renderUpdate();
    }
  });

  async function switchTo(space) {
    clearError();
    const bridge = plugin();
    if (!bridge) {
      showError(copy.switchFallback);
      return;
    }
    const row = rows.get(space.origin);
    if (!row) return;
    setRowBusy(row, true);
    row.querySelector(".switch-action").textContent = copy.opening;
    try {
      await bridge.switch({ origin: space.origin });
    } catch (reason) {
      renderSpaces();
      focusAction(space.origin, ".switch-action");
      showError(message(reason, copy.openFailed));
    }
  }

  function armRemove(space, row, removeButton) {
    clearError();
    if (confirmation) cancelConfirmation(false);
    const actions = row.querySelector(".space-actions");
    actions.hidden = true;

    const panel = document.createElement("div");
    panel.className = "confirm";
    panel.setAttribute("role", "group");
    panel.setAttribute("aria-label", copy.confirmRemoveLabel(space.label));
    const text = document.createElement("p");
    text.textContent = space.direct
      ? copy.confirmRemoveDirectText(space.label)
      : copy.confirmRemoveText(space.label);
    const buttons = document.createElement("div");
    buttons.className = "confirm-actions";
    const cancelButton = control(copy.cancel, "quiet row-action", () => cancelConfirmation());
    const confirmButton = control(copy.remove, "quiet row-action danger", () => {
      void forgetSpace(space, row);
    });
    confirmButton.setAttribute("aria-label", copy.removeLabel(space.label));
    buttons.append(cancelButton, confirmButton);
    panel.append(text, buttons);
    row.append(panel);
    confirmation = { row, actions, panel, removeButton };
    cancelButton.focus();
  }

  function cancelConfirmation(restoreFocus = true) {
    if (!confirmation) return;
    const current = confirmation;
    confirmation = null;
    current.panel.remove();
    current.actions.hidden = false;
    if (restoreFocus) current.removeButton.focus();
  }

  async function forgetSpace(space, row) {
    clearError();
    const bridge = plugin();
    if (!bridge) {
      showError(copy.removeFallback);
      return;
    }
    setRowBusy(row, true);
    const confirmButton = row.querySelector(".confirm .danger");
    if (confirmButton) confirmButton.textContent = copy.removing;
    let logoutConfirmed = true;
    try {
      const result = await bridge.forget({ origin: space.origin });
      logoutConfirmed = result?.logoutConfirmed !== false;
    } catch (reason) {
      renderSpaces();
      focusAction(space.origin, ".remove-action");
      showError(message(reason, copy.removeFailed));
      return;
    }
    // Forgetting the active Space makes the native shell reload this page.
    if (space.origin === activeOrigin) return;
    let refreshed = false;
    try {
      await refresh();
      refreshed = true;
    } catch {
      savedSpaces = savedSpaces.filter((saved) => saved.origin !== space.origin);
      renderSpaces();
      void refreshPush();
    }
    if (refreshed) clearError();
    add.focus();
    if (!logoutConfirmed) {
      showError(copy.logoutUnconfirmed);
    } else if (!refreshed) {
      showError(copy.refreshFailed);
    }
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

  async function start() {
    const notice = cleanChooserQuery();
    const bridge = plugin();
    if (!bridge) {
      showForm(false);
      empty.hidden = true;
      showNote(copy.webOnlyNote);
      document.body.classList.remove("booting");
      return;
    }
    listenForUpdates();
    listenForPush();
    listenForAuth();
    try {
      await refresh();
      if (notice === "logout-unconfirmed") {
        showError(copy.logoutUnconfirmed);
      }
    } catch {
      showForm(false);
      empty.hidden = true;
      showError(copy.loadFailed);
    }
    void refreshUpdate();
    document.body.classList.remove("booting");
  }

  async function scanForAddress() {
    if (scanning || submit.disabled || scan.disabled) return;
    clearError();
    hideNote();
    const bridge = plugin();
    if (!bridge) {
      showError(copy.scanFallback, true);
      return;
    }
    setScanLock(true);
    scan.textContent = copy.scanning;
    let connected = false;
    try {
      const result = await bridge.scanQr();
      if (result && typeof result.value === "string" && result.value) {
        // The native side validates and opens the exact page; preserving the
        // /connect?pair=... path and query is what signs the phone in.
        input.value = result.value;
        setFormBusy(true);
        try {
          await bridge.connect({ address: result.value });
          connected = true;
          connectHandedOff = true;
        } catch (reason) {
          showConnectRefusal(reason);
        }
      } else if (result?.cancelled) {
        showNote(copy.scanCancelled);
      } else {
        showError(copy.scanFailed);
      }
    } catch (reason) {
      const text = message(reason, copy.scanFailed);
      if (reason && reason.code === "CAMERA_PERMISSION_DENIED") {
        // Manual entry stays untouched; the note explains the refusal.
        showNote(text);
      } else {
        showError(text);
      }
    } finally {
      scan.textContent = copy.scan;
      if (connected) {
        scanning = false;
      } else {
        setScanLock(false);
      }
    }
  }

  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (scanning) return;
    clearError();
    hideNote();
    const address = input.value.trim();
    if (!address) {
      showError(copy.emptyAddress, true);
      input.focus();
      return;
    }
    const bridge = plugin();
    if (!bridge) {
      showError(copy.connectFallback, true);
      return;
    }
    setFormBusy(true);
    try {
      await bridge.connect({ address });
      connectHandedOff = true;
    } catch (reason) {
      showConnectRefusal(reason);
    }
  });

  add.addEventListener("click", () => {
    if (confirmation) cancelConfirmation(false);
    clearError();
    hideNote();
    showForm();
  });

  scan.addEventListener("click", () => {
    void scanForAddress();
  });

  cancel.addEventListener("click", () => {
    if (scanning || submit.disabled) return;
    hideForm();
    add.focus();
  });

  input.addEventListener("input", () => {
    hideNote();
    clearError();
  });

  window.nehaChooserBack = () => {
    // Consume Back/Escape while the scanner is pending instead of closing the
    // Add another form or leaving the app out from under the scan result.
    if (scanning) return true;
    if (confirmation) {
      cancelConfirmation();
      return true;
    }
    if (!form.hidden && savedSpaces.length && !submit.disabled) {
      hideForm();
      add.focus();
      return true;
    }
    return false;
  };

  document.addEventListener("keydown", (event) => {
    if (event.key !== "Escape") return;
    if (window.nehaChooserBack()) event.preventDefault();
  });

  function releaseHandedOffConnect() {
    if (!connectHandedOff || scanning) return;
    connectHandedOff = false;
    setFormBusy(false);
    void refresh().catch(() => {});
  }

  function listenForAuth() {
    const bridge = nativePlugin();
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

  // The native updater pushes every state change. This fallback covers a page
  // that missed an event while its bridge was reconnecting, and also unlocks
  // the form if the user returned from a cancelled/declined Custom Tabs flow.
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) {
      releaseHandedOffConnect();
      void refreshUpdate();
      void refreshPush();
      void syncSpaces();
    }
  });

  // --- UnifiedPush notifications section (physically separated at bottom) ---
  const pushSection = document.getElementById("push-section");
  const pushDistributorRow = document.getElementById("push-distributor-row");
  const pushDistributorSelect = document.getElementById("push-distributor");
  const pushSpacesList = document.getElementById("push-spaces");
  let pushInfo = null;
  let pushBusy = false;

  const pushCopy = isChinese
    ? {
        title: "通知（UnifiedPush）",
        distributor: "UnifiedPush 分发器",
        on: "已开启",
        registering: "连接中…",
        failed: "未连接",
        off: "已关闭",
        error: "无法更改通知设置。",
      }
    : {
        title: "Notifications (UnifiedPush)",
        distributor: "UnifiedPush distributor",
        on: "On",
        registering: "Connecting…",
        failed: "Failed",
        off: "Off",
        error: "The notification setting could not be changed.",
      };

  writeText("push-title", pushCopy.title);
  writeText("push-distributor-label", pushCopy.distributor);

  function pushStatusLabel(space) {
    if (!space.enabled) return pushCopy.off;
    if (space.status === "active") return pushCopy.on;
    if (space.status === "failed") return pushCopy.failed;
    return pushCopy.registering;
  }

  function renderPush() {
    if (!pushSection || !pushSpacesList || !pushDistributorRow || !pushDistributorSelect) return;
    const distributors = Array.isArray(pushInfo?.distributors) ? pushInfo.distributors : [];
    const list = Array.isArray(pushInfo?.spaces) ? pushInfo.spaces : [];
    // Stay completely silent and hidden when no UnifiedPush distributor is installed.
    if (distributors.length === 0 || list.length === 0) {
      pushSection.hidden = true;
      return;
    }
    pushSection.hidden = false;
    pushDistributorRow.hidden = false;
    pushDistributorSelect.replaceChildren();
    for (const dist of distributors) {
      const option = document.createElement("option");
      option.value = dist.pkg;
      option.textContent = dist.label || dist.pkg;
      pushDistributorSelect.append(option);
    }
    if (pushInfo.defaultDistributor) {
      pushDistributorSelect.value = pushInfo.defaultDistributor;
    }
    pushDistributorSelect.disabled = pushBusy;

    pushSpacesList.replaceChildren();
    for (const space of list) {
      const row = document.createElement("li");
      row.className = "push-space-row";
      const labelEl = document.createElement("label");
      labelEl.className = "push-space-toggle";
      const checkbox = document.createElement("input");
      checkbox.type = "checkbox";
      checkbox.setAttribute("role", "switch");
      setSwitchState(checkbox, space.enabled === true);
      checkbox.disabled = pushBusy;
      checkbox.addEventListener("change", () => {
        const enabled = checkbox.checked === true;
        setSwitchState(checkbox, enabled);
        void toggleSpacePush(space.origin, enabled, checkbox);
      });
      const name = document.createElement("span");
      name.className = "push-space-name";
      name.textContent = space.label || labelFor(space.origin);
      labelEl.append(checkbox, name);

      const status = document.createElement("span");
      status.className = "push-space-status";
      status.textContent = pushStatusLabel(space);
      row.append(labelEl, status);
      pushSpacesList.append(row);
    }
  }

  async function refreshPush() {
    const bridge = plugin();
    if (!bridge || pushBusy) return;
    try {
      pushInfo = await bridge.pushState();
      renderPush();
    } catch {
      pushInfo = null;
      renderPush();
    }
  }

  function listenForPush() {
    const bridge = nativePlugin();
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

  async function toggleSpacePush(origin, enabled, checkbox) {
    if (pushBusy) return;
    const bridge = plugin();
    if (!bridge) return;
    clearError();
    hideNote();
    pushBusy = true;
    checkbox.disabled = true;
    try {
      const distributor = pushDistributorSelect?.value || pushInfo?.defaultDistributor || undefined;
      pushInfo = await bridge.setPushEnabled({ origin, enabled, distributor });
    } catch (reason) {
      setSwitchState(checkbox, !enabled);
      const text = message(reason, pushCopy.error);
      if (reason && reason.code === "NOTIFICATION_PERMISSION_DENIED") {
        showNote(text);
      } else {
        showError(text);
      }
    } finally {
      pushBusy = false;
      renderPush();
    }
  }

  if (pushDistributorSelect) {
    pushDistributorSelect.addEventListener("change", async () => {
      if (pushBusy) return;
      const bridge = plugin();
      if (!bridge) return;
      pushBusy = true;
      pushDistributorSelect.disabled = true;
      try {
        pushInfo = await bridge.setPushDistributor({ distributor: pushDistributorSelect.value });
      } catch (reason) {
        showError(message(reason, pushCopy.error));
      } finally {
        pushBusy = false;
        renderPush();
      }
    });
  }

  void start();
})();
