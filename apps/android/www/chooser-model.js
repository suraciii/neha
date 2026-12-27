// Pure policies, normalization, and formatting rules for the Android Space
// chooser. Loaded as a classic defer script before chooser.js in WebView and
// imported directly as CommonJS by Node tests without a VM harness.
(() => {
  const DEFAULT_SPACE_LIMIT = 20;

  function isChineseLocale(navigatorLike) {
    const locale = navigatorLike?.languages?.[0] || navigatorLike?.language || "en";
    return String(locale).toLowerCase().startsWith("zh");
  }

  function labelFor(origin) {
    try {
      return new URL(origin).host || origin;
    } catch {
      return origin;
    }
  }

  function errorMessage(reason, fallback) {
    return typeof reason === "string" ? reason : reason?.message || fallback;
  }

  /** A native refusal of a connect code, with its own words for a declined confirmation. */
  function connectRefusal(reason, fallback, pairCancelled) {
    if (reason && reason.code === "DIRECT_PAIR_CANCELLED") {
      return { text: pairCancelled, cancelled: true };
    }
    return { text: errorMessage(reason, fallback), cancelled: false };
  }

  function normalizeSpaceLimit(limit, fallback = DEFAULT_SPACE_LIMIT) {
    return Number.isInteger(limit) && limit > 0 ? limit : fallback;
  }

  function normalizeState(state) {
    if (!state || typeof state !== "object") return [];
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

  function sameSavedState(spaces, active) {
    return JSON.stringify({
      active,
      spaces: spaces.map((space) => [space.origin, space.label, space.active, space.direct]),
    });
  }

  /**
   * Whether a refused scan result is a plain Space origin the reader may fix by
   * hand. Anything else - a direct connect code, a `pair=` link, an invitation
   * fragment, embedded credentials, or a path - carries a one-time secret and
   * must not be copied into a field, a draft, or a message.
   */
  function retypeableOrigin(value) {
    if (typeof value !== "string") return false;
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

  function hasPush(pushInfo) {
    const distributors = Array.isArray(pushInfo?.distributors) ? pushInfo.distributors : [];
    const spaces = Array.isArray(pushInfo?.spaces) ? pushInfo.spaces : [];
    const builtIn = pushInfo?.builtIn?.available === true;
    const anyEnabled = spaces.some((space) => space?.enabled === true);
    return spaces.length > 0 && (distributors.length > 0 || builtIn || anyEnabled);
  }

  /** The transport selected for the next per-Space enable; null when none is offered. */
  function selectedPushTransport(pushInfo) {
    const distributors = Array.isArray(pushInfo?.distributors) ? pushInfo.distributors : [];
    const builtIn = pushInfo?.builtIn?.available === true;
    const chosen = pushInfo?.transport || pushInfo?.defaultDistributor || null;
    if (chosen === "builtin" && builtIn) return "builtin";
    if (chosen && chosen !== "builtin") {
      if (distributors.some((dist) => dist?.pkg === chosen)) return chosen;
    }
    if (distributors.length > 0) return distributors[0].pkg;
    if (builtIn) return "builtin";
    return chosen && chosen !== "builtin" ? chosen : null;
  }

  /** Whether a Space can be turned on (or, when already on, turned off) with this transport. */
  function pushSpaceAvailable(space, transport) {
    if (!space || typeof space.origin !== "string") return false;
    if (space.enabled === true) return true;
    if (transport === "builtin") return space.builtInAvailable === true;
    return typeof transport === "string" && transport.length > 0;
  }

  /**
   * Whether the settings drawer shows the Notifications entry.
   *
   * The entry belongs to anyone with a saved Space, even without a UnifiedPush
   * distributor, so the notification panel can explain the browser and
   * distributor paths instead of hiding the feature. A first-run screen with
   * no saved Space keeps opening Version and updates directly.
   */
  function showNotifications(pushInfo) {
    const spaces = Array.isArray(pushInfo?.spaces) ? pushInfo.spaces : [];
    return spaces.length > 0;
  }

  /**
   * Whether a hostname is a loopback, private, link-local, or local-only name
   * that a public Web Push origin can never be. IPv6 literals arrive bracketed
   * from `URL.hostname`.
   */
  function isLocalHostName(rawHost) {
    let host = rawHost.toLowerCase();
    if (host.startsWith("[") && host.endsWith("]")) host = host.slice(1, -1);
    const bare = host.split("%")[0];
    if (
      bare === "localhost" ||
      bare.endsWith(".localhost") ||
      bare.endsWith(".local") ||
      bare.endsWith(".internal")
    ) {
      return true;
    }
    if (
      bare === "::1" ||
      bare === "::" ||
      bare.startsWith("::ffff:") ||
      /^(?:f[cd][0-9a-f]{2}|fe[89ab][0-9a-f]):/.test(bare)
    ) {
      return true;
    }
    const parts = bare.split(".");
    if (parts.length !== 4) return false;
    if (!parts.every((part) => /^\d{1,3}$/.test(part) && Number(part) <= 255)) return false;
    const [a, b] = parts.map(Number);
    if (a === 0 || a === 10 || a === 127) return true;
    if (a === 169 && b === 254) return true;
    if (a === 172 && b >= 16 && b <= 31) return true;
    if (a === 192 && b === 168) return true;
    return a === 100 && b >= 64 && b <= 127;
  }

  /**
   * The saved Space a browser Web Push link can open: a public HTTPS Hosted
   * Space, never a direct peer origin or a local address. The active Space
   * wins when it qualifies; otherwise the first qualifying saved Space.
   */
  function browserPushSpace(spaces) {
    const list = Array.isArray(spaces) ? spaces : [];
    const eligible = list.filter((space) => {
      if (!space || typeof space.origin !== "string" || space.direct === true) return false;
      let url;
      try {
        url = new URL(space.origin);
      } catch {
        return false;
      }
      if (url.protocol !== "https:") return false;
      const host = url.hostname.toLowerCase();
      if (isLocalHostName(host)) return false;
      if (host.endsWith(".p2p.neha.invalid")) return false;
      return true;
    });
    return eligible.find((space) => space.active) || eligible[0] || null;
  }

  function formattedSize(bytes, isChinese = false) {
    if (!Number.isFinite(bytes) || bytes <= 0) return "";
    const megabytes = bytes / (1024 * 1024);
    return `${new Intl.NumberFormat(isChinese ? "zh-CN" : "en-US", {
      maximumFractionDigits: 1,
    }).format(megabytes)} MB`;
  }

  function hasAvailableUpdate(update) {
    return Boolean(update?.availableVersion || update?.cached);
  }

  function describeUpdate(update, copy, options = {}) {
    const busy = options.busy === true;
    const overrideMessage = options.message || "";
    const isChinese = options.isChinese === true;
    let label = copy.check;
    let disabled = busy;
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
      label = copy.available(update.availableVersion, formattedSize(update.size, isChinese));
    }
    // `checkUpdate` resolves even when the check failed or this build has no
    // automatic updates, so only the reported status says what happened.
    let statusText = overrideMessage;
    if (!statusText && update?.status === "up_to_date") statusText = copy.upToDate;
    else if (!statusText && update?.status === "error") statusText = copy.failed;
    return { label, disabled, statusText };
  }

  function pushStatusLabel(space, copy) {
    if (!space?.enabled) return copy.pushOff;
    if (space.status === "active") return copy.pushOn;
    if (space.status === "signin_required") return copy.pushSigninRequired;
    if (space.status === "reconnect_required") return copy.pushReconnectRequired;
    if (space.status === "failed") return copy.pushFailed;
    return copy.pushRegistering;
  }

  function stripChooserQuery(href) {
    const url = new URL(href);
    const notice = url.searchParams.get("notice");
    if (!url.searchParams.has("choose") && !notice) {
      return { notice: null, cleanUrl: null };
    }
    url.searchParams.delete("choose");
    url.searchParams.delete("notice");
    return {
      notice,
      cleanUrl: url.pathname + url.search + url.hash,
    };
  }

  const api = {
    DEFAULT_SPACE_LIMIT,
    isChineseLocale,
    labelFor,
    errorMessage,
    connectRefusal,
    normalizeSpaceLimit,
    normalizeState,
    sameSavedState,
    retypeableOrigin,
    hasPush,
    selectedPushTransport,
    pushSpaceAvailable,
    showNotifications,
    browserPushSpace,
    formattedSize,
    hasAvailableUpdate,
    describeUpdate,
    pushStatusLabel,
    stripChooserQuery,
  };

  if (typeof module === "object" && module !== null && typeof module.exports === "object") {
    module.exports = api;
  } else {
    globalThis.NehaChooserModel = api;
  }
})();
