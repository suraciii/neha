// Pure policies, normalization, and formatting rules for the Android Space
// chooser. Loaded as a classic defer script before chooser.js in WebView and
// imported directly as CommonJS by Node tests without a VM harness.
(() => {
  const DEFAULT_SPACE_LIMIT = 20;
  const UPDATE_LINKS = {
    releases: "https://github.com/suraciii/neha/releases",
    changes: "https://github.com/suraciii/neha/commits/main",
    nightly: "https://github.com/suraciii/neha/blob/main/docs/install.md#release-channels",
  };
  const NIGHTLY_VERSION = /^0\.0\.([1-9]\d*)-ci\.g[0-9a-f]{7}$/;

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

  function nightlyRun(version) {
    if (typeof version !== "string") return null;
    const match = NIGHTLY_VERSION.exec(version);
    if (!match) return null;
    const run = Number(match[1]);
    return run >= 1 && run <= 65535 ? run : null;
  }

  function isNightlyVersion(version) {
    return nightlyRun(version) !== null;
  }

  function isNightlyBuild(update) {
    return Boolean(update) && (update.nightly === true || isNightlyVersion(update.currentVersion));
  }

  function isDevBuild(update) {
    if (!update || isNightlyBuild(update)) return false;
    return update.channel === "debug" || update.currentVersion === "0.0.0-dev";
  }

  /** The compact target shown in the update panel: `#83` or `v2026.12.4`. */
  function updateTarget(version) {
    const run = nightlyRun(version);
    return run === null ? `v${version}` : `#${run}`;
  }

  function hasAvailableUpdate(update) {
    return update?.supported !== false && Boolean(update?.availableVersion || update?.cached);
  }

  function settingsValue(update, copy) {
    if (!update) return "";
    if (isNightlyBuild(update)) {
      const run = nightlyRun(update.currentVersion);
      return run === null ? copy.nightly : `${copy.nightly} #${run}`;
    }
    if (isDevBuild(update)) return copy.dev;
    return update.currentVersion ? `v${update.currentVersion}` : "";
  }

  function updateSecondaryLink(update) {
    if (!update || update.supported === false) return null;
    if (isNightlyBuild(update)) return { kind: "changes", href: UPDATE_LINKS.changes };
    const version = update.availableVersion;
    const href =
      version && !isNightlyVersion(version)
        ? `${UPDATE_LINKS.releases}/tag/v${version}`
        : UPDATE_LINKS.releases;
    return { kind: "notes", href };
  }

  function updateManualLink(update) {
    return isNightlyBuild(update) ? UPDATE_LINKS.nightly : UPDATE_LINKS.releases;
  }

  function describeUpdate(update, copy, options = {}) {
    const busy = options.busy === true;
    const overrideMessage = options.message || "";
    const isChinese = options.isChinese === true;
    const secondary = updateSecondaryLink(update);
    const failures = copy.failures || {};
    const base = {
      kind: "check",
      action: "check",
      label: copy.check,
      ariaLabel: copy.check,
      disabled: busy,
      busy: false,
      icon: null,
      statusText: "",
      alert: false,
      latest: false,
      href: "",
      secondary,
      target: "",
      sizeText: "",
    };
    const result = (next) => {
      const combined = { ...base, ...next };
      combined.statusText = overrideMessage || combined.statusText;
      combined.alert = Boolean(overrideMessage) || combined.alert;
      return combined;
    };

    // `supported` wins over every native status: an unsupported build never
    // offers a fake check, even if an older shell reports an error or candidate.
    if (update && update.supported === false) {
      return {
        ...base,
        kind: "unsupported",
        action: "manual",
        label: copy.manualDownload,
        ariaLabel: copy.manualDownload,
        disabled: false,
        statusText: copy.unsupported,
        href: updateManualLink(update),
        secondary: null,
      };
    }

    const status = update?.status || "idle";
    const availableVersion = update?.availableVersion || "";
    const target = availableVersion ? updateTarget(availableVersion) : "";
    const sizeText = availableVersion ? formattedSize(update?.size, isChinese) : "";
    const cached = update?.cached === true && Boolean(availableVersion);

    if (options.checking === true || status === "checking") {
      return result({
        kind: "checking",
        action: "none",
        label: copy.checking,
        ariaLabel: copy.checkingAria || copy.checking,
        disabled: true,
        busy: true,
      });
    }
    if (status === "up_to_date") {
      return result({
        kind: "latest",
        action: "check",
        label: copy.latest,
        ariaLabel: copy.check,
        disabled: busy,
        latest: true,
      });
    }
    if (status === "downloading" || status === "verifying") {
      return result({
        kind: "busy",
        action: "none",
        label: "",
        ariaLabel: status === "downloading" ? copy.downloading : copy.verifying,
        disabled: true,
        busy: true,
      });
    }
    if (status === "permission_required" || status === "installing") {
      return result({
        kind: "busy",
        action: "none",
        label: "",
        ariaLabel: copy.installing,
        disabled: true,
        busy: true,
      });
    }

    if (status === "error") {
      const failureKey = typeof update.failure === "string" ? update.failure : "";
      const failureText = failures[failureKey] || failures.check || "";
      let label = copy.retry;
      let ariaLabel = copy.retry;
      let icon = null;
      let errorSize = "";
      let action = "check";
      if (failureKey === "incompatible") {
        label = copy.check;
        ariaLabel = copy.check;
      } else if (failureKey === "check" || failureKey === "conflict") {
        label = copy.retry;
        ariaLabel = copy.retry;
      } else if (cached) {
        label = copy.install(target);
        ariaLabel = copy.installAria ? copy.installAria(target) : label;
        icon = "local";
        action = "start";
      } else if (availableVersion) {
        label = copy.available(target);
        ariaLabel = "";
        errorSize = sizeText;
        action = "start";
      }
      return result({
        kind: "error",
        action,
        label,
        ariaLabel,
        icon,
        disabled: busy,
        statusText: failureText,
        alert: true,
        target,
        sizeText: errorSize,
      });
    }

    if (cached) {
      return result({
        kind: "install",
        action: "start",
        label: copy.install(target),
        ariaLabel: copy.installAria ? copy.installAria(target) : copy.install(target),
        icon: "local",
        disabled: busy,
        target,
      });
    }
    if (availableVersion) {
      return result({
        kind: "available",
        action: "start",
        label: copy.available(target),
        ariaLabel: "",
        disabled: busy,
        target,
        sizeText,
      });
    }
    return result({});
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
    nightlyRun,
    isNightlyVersion,
    isNightlyBuild,
    isDevBuild,
    updateTarget,
    hasAvailableUpdate,
    settingsValue,
    updateSecondaryLink,
    updateManualLink,
    UPDATE_LINKS,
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
