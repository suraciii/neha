// Pure validation and the Space list the desktop shell remembers.
//
// Keeping this Electron-free makes the multi-Space boundary testable: what a
// remote Space address may be, how a saved list reads and changes, and the one
// label a Space shows. The shell owns cookies, views, and sessions; this module
// owns the file's shape and its rules.

const { isIP } = require("node:net");
const { validLocale, validTimeZone } = require("./i18n");

/** The key the one Local Space's entry uses. */
const LOCAL_KEY = "local";

/**
 * The saved Remote Access settings.
 *
 * `relay` connects this computer to a self-hosted relay; `proxy` exposes the
 * fixed loopback port through an HTTPS reverse proxy. `relayUrl` and
 * `externalOrigin` each belong to one mode and are kept while the other is in
 * use, so switching back does not lose the last usable address.
 *
 * @typedef {"relay" | "proxy"} RemoteAccessMode
 * @typedef {{ enabled: boolean, mode: RemoteAccessMode, relayUrl: string, externalOrigin: string, port: number, preventSleep: boolean, trustedProxies: string, direct: boolean, directRelayUrl: string, directCaSha256: string }} RemoteAccessConfig
 * @typedef {{ version: 1, peerOrigin: string, stateFile: string, cookieName?: string | null, spaceId?: string, spaceAddress?: string, spaceName?: string }} DirectEntry
 * @typedef {{ url: string, label?: string, name?: string, addressMode?: "single_origin" | "subdomain", rootOrigin?: string, customDomain?: boolean, catalog?: boolean, localComputer?: boolean, direct?: DirectEntry }} RemoteEntry
 * @typedef {{ localComputer?: boolean }} LocalEntry
 * @typedef {{ enabled: boolean, orbVisible: boolean, shortcut: string | null, orbPosition: { x: number, y: number } | null, barPosition: { x: number, y: number } | null, lastBotBySpace: Record<string, string> }} CompanionConfig
 * @typedef {{ keepAwake: boolean, preventAutoLock: boolean }} DesktopPowerConfig
 * @typedef {{ local: LocalEntry | null, remotes: RemoteEntry[], dismissed: string[], roots: string[], last: string | null, quitOnClose: boolean, keepRunningNoticeSeen: boolean, locale: "en-US" | "zh-CN" | null, timeZone: string | null, theme: "light" | "dark" | null, remoteAccess: RemoteAccessConfig, companion: CompanionConfig, desktopPower: DesktopPowerConfig }} Model
 * @typedef {{ activeKey?: string | null, waiting?: Record<string, any>, online?: Record<string, any>, thisComputer?: Record<string, any>, computerOnline?: Record<string, any>, localLabel?: string, localHost?: string }} SpaceListState
 */

/**
 * The Remote Access settings before the User changes any of them.
 *
 * A file written by a shell that predates Remote Access has no record: it
 * reads as these defaults, so an upgrade never turns an unreachable public
 * address or a fixed port on by itself.
 *
 * @type {Readonly<RemoteAccessConfig>}
 */
const REMOTE_ACCESS_DEFAULTS = Object.freeze({
  enabled: false,
  mode: "relay",
  relayUrl: "",
  externalOrigin: "",
  port: 7337,
  preventSleep: true,
  trustedProxies: "127.0.0.1,::1",
  direct: true,
  directRelayUrl: "",
  directCaSha256: "",
});
/**
 * Default desktop companion settings.
 *
 * The companion surface (floating orb, global Quick Ask shortcut, and native
 * Point-and-Chat picker) starts off as a device-local experimental feature.
 * Once the user enables it, `orbVisible` defaults to `true` and `shortcut:
 * null` selects the platform default accelerator (`""` disables it explicitly).
 *
 * @type {Readonly<CompanionConfig>}
 */
const COMPANION_DEFAULTS = Object.freeze({
  enabled: false,
  orbVisible: true,
  shortcut: null,
  orbPosition: null,
  barPosition: null,
  lastBotBySpace: Object.freeze({}),
});
/**
 * Default desktop power settings.
 *
 * Tier 1 keeps the computer awake by default while a paired Space is online
 * and power is connected; tier 2 (keeping the desktop from auto-locking) is
 * always an explicit local choice and starts off.
 *
 * @type {Readonly<DesktopPowerConfig>}
 */
const DESKTOP_POWER_DEFAULTS = Object.freeze({
  keepAwake: true,
  preventAutoLock: false,
});
const COMPANION_MODIFIER_MAP = new Map([
  ["commandorcontrol", "CommandOrControl"],
  ["cmdorctrl", "CommandOrControl"],
  ["command", "Command"],
  ["cmd", "Command"],
  ["control", "Control"],
  ["ctrl", "Control"],
  ["alt", "Alt"],
  ["option", "Alt"],
  ["shift", "Shift"],
  ["super", "Super"],
  ["meta", "Super"],
]);
const COMPANION_MODIFIER_ORDER = [
  "CommandOrControl",
  "Command",
  "Control",
  "Alt",
  "Shift",
  "Super",
];
const COMPANION_SPECIAL_KEYS = new Map([
  ["space", "Space"],
  ["tab", "Tab"],
  ["enter", "Enter"],
  ["return", "Return"],
  ["backspace", "Backspace"],
  ["delete", "Delete"],
  ["insert", "Insert"],
  ["home", "Home"],
  ["end", "End"],
  ["pageup", "PageUp"],
  ["pagedown", "PageDown"],
  ["up", "Up"],
  ["down", "Down"],
  ["left", "Left"],
  ["right", "Right"],
  ["plus", "Plus"],
]);
const COMPANION_PUNCTUATION_KEY = /^[.,/;'[\]\\\-=`]$/;
const MAX_COMPANION_BOT_MEMORY = 32;
const MAX_SCREEN_COORD = 1_000_000;
const FORBIDDEN_OBJECT_KEYS = new Set(["__proto__", "constructor", "prototype"]);

/**
 * @param {unknown} raw
 * @returns {{ x: number, y: number } | null}
 */
function readScreenPoint(raw) {
  if (!raw || typeof raw !== "object") return null;
  const pos = /** @type {Record<string, unknown>} */ (raw);
  if (
    typeof pos.x !== "number" ||
    !Number.isFinite(pos.x) ||
    typeof pos.y !== "number" ||
    !Number.isFinite(pos.y) ||
    Math.abs(pos.x) > MAX_SCREEN_COORD ||
    Math.abs(pos.y) > MAX_SCREEN_COORD
  ) {
    return null;
  }
  return { x: Math.round(pos.x), y: Math.round(pos.y) };
}

/** @param {unknown} key */
function isSafeCompanionSpaceKey(key) {
  return (
    typeof key === "string" &&
    key.trim() !== "" &&
    key.length <= 256 &&
    !FORBIDDEN_OBJECT_KEYS.has(key)
  );
}

/**
 * The default global shortcut accelerator for one platform.
 * @param {string} platform
 * @returns {string}
 */
function defaultCompanionShortcut(platform) {
  return platform === "darwin" ? "Alt+Space" : "Control+Alt+Q";
}

/**
 * Normalizes a global shortcut accelerator string.
 *
 * Returns `""` when explicitly disabled, a canonical Electron accelerator
 * requiring at least one modifier plus one non-modifier key, or `null` when
 * the value is invalid.
 *
 * @param {unknown} value
 * @returns {string | null}
 */
function normalizeCompanionShortcut(value) {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  if (trimmed === "") return "";
  if (trimmed.length > 64) return null;
  const parts = trimmed.split("+").map((part) => part.trim());
  if (parts.length < 2 || parts.some((part) => part === "")) return null;
  const modifiers = new Set();
  /** @type {string | null} */
  let key = null;
  for (const part of parts) {
    const lower = part.toLowerCase();
    const mod = COMPANION_MODIFIER_MAP.get(lower);
    if (mod) {
      modifiers.add(mod);
      continue;
    }
    if (key !== null) return null;
    if (/^[a-z0-9]$/i.test(part)) {
      key = part.toUpperCase();
    } else if (/^f([1-9]|1[0-9]|2[0-4])$/i.test(part)) {
      key = part.toUpperCase();
    } else if (COMPANION_SPECIAL_KEYS.has(lower)) {
      key = COMPANION_SPECIAL_KEYS.get(lower) ?? null;
    } else if (COMPANION_PUNCTUATION_KEY.test(part)) {
      key = part;
    } else {
      return null;
    }
  }
  if (modifiers.size === 0 || key === null) return null;
  const ordered = COMPANION_MODIFIER_ORDER.filter((mod) => modifiers.has(mod));
  return [...ordered, key].join("+");
}

/** @returns {CompanionConfig} */
function emptyCompanion() {
  return {
    enabled: COMPANION_DEFAULTS.enabled,
    orbVisible: COMPANION_DEFAULTS.orbVisible,
    shortcut: COMPANION_DEFAULTS.shortcut,
    orbPosition: COMPANION_DEFAULTS.orbPosition,
    barPosition: COMPANION_DEFAULTS.barPosition,
    lastBotBySpace: {},
  };
}

/**
 * @param {unknown} raw
 * @returns {CompanionConfig}
 */
function readCompanion(raw) {
  const base = emptyCompanion();
  if (!raw || typeof raw !== "object") return base;
  const obj = /** @type {Record<string, unknown>} */ (raw);
  if (typeof obj.enabled === "boolean") base.enabled = obj.enabled;
  if (typeof obj.orbVisible === "boolean") base.orbVisible = obj.orbVisible;
  if (obj.shortcut === null) {
    base.shortcut = null;
  } else if (typeof obj.shortcut === "string") {
    const normalized = normalizeCompanionShortcut(obj.shortcut);
    if (normalized !== null) base.shortcut = normalized;
  }
  const orbPosition = readScreenPoint(obj.orbPosition);
  if (orbPosition !== null) base.orbPosition = orbPosition;
  const barPosition = readScreenPoint(obj.barPosition);
  if (barPosition !== null) base.barPosition = barPosition;
  if (
    obj.lastBotBySpace &&
    typeof obj.lastBotBySpace === "object" &&
    !Array.isArray(obj.lastBotBySpace)
  ) {
    const entries = Object.entries(/** @type {Record<string, unknown>} */ (obj.lastBotBySpace));
    for (const [key, botId] of entries.slice(0, MAX_COMPANION_BOT_MEMORY)) {
      if (
        isSafeCompanionSpaceKey(key) &&
        typeof botId === "string" &&
        botId.trim() !== "" &&
        botId.length <= 128
      ) {
        base.lastBotBySpace[key] = botId.trim();
      }
    }
  }
  return base;
}

/**
 * @param {CompanionConfig | null | undefined} companion
 * @returns {boolean}
 */
function isDefaultCompanion(companion) {
  if (!companion) return true;
  return (
    companion.enabled === COMPANION_DEFAULTS.enabled &&
    companion.orbVisible === COMPANION_DEFAULTS.orbVisible &&
    companion.shortcut === COMPANION_DEFAULTS.shortcut &&
    companion.orbPosition === null &&
    companion.barPosition === null &&
    Object.keys(companion.lastBotBySpace ?? {}).length === 0
  );
}
/** @returns {DesktopPowerConfig} */
function emptyDesktopPower() {
  return {
    keepAwake: DESKTOP_POWER_DEFAULTS.keepAwake,
    preventAutoLock: DESKTOP_POWER_DEFAULTS.preventAutoLock,
  };
}

/**
 * Reads a saved device-level desktop power block.
 *
 * A file written before this block existed keeps tier 1 on unless its old
 * Remote Access record explicitly turned sleep prevention off; tier 2 always
 * starts off.
 *
 * @param {unknown} raw
 * @param {boolean} [legacyKeepAwakeOff]
 * @returns {DesktopPowerConfig}
 */
function readDesktopPower(raw, legacyKeepAwakeOff = false) {
  const base = emptyDesktopPower();
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    if (legacyKeepAwakeOff === true) base.keepAwake = false;
    return base;
  }
  const saved = /** @type {Record<string, unknown>} */ (raw);
  if (typeof saved.keepAwake === "boolean") base.keepAwake = saved.keepAwake;
  if (typeof saved.preventAutoLock === "boolean") base.preventAutoLock = saved.preventAutoLock;
  return base;
}

/**
 * @param {DesktopPowerConfig | null | undefined} power
 * @returns {boolean}
 */
function isDefaultDesktopPower(power) {
  if (!power) return true;
  return (
    power.keepAwake === DESKTOP_POWER_DEFAULTS.keepAwake &&
    power.preventAutoLock === DESKTOP_POWER_DEFAULTS.preventAutoLock
  );
}

/**
 * The saved device-level desktop power settings.
 * @param {{ desktopPower?: unknown } | null | undefined} model
 * @returns {DesktopPowerConfig}
 */
function desktopPowerConfig(model) {
  return readDesktopPower(model?.desktopPower);
}

/**
 * Updates the device-level desktop power settings on the saved model.
 *
 * Tier 1 mirrors into the legacy Remote Access `preventSleep` field so an
 * older shell reading the same file keeps honoring the owner's choice.
 *
 * @param {Model} model
 * @param {{ keepAwake?: unknown, preventAutoLock?: unknown }} patch
 * @returns {Model}
 */
function setDesktopPower(model, patch) {
  const current = readDesktopPower(model.desktopPower);
  const source = patch && typeof patch === "object" ? patch : {};
  const next = {
    keepAwake: source.keepAwake === undefined ? current.keepAwake : source.keepAwake === true,
    preventAutoLock:
      source.preventAutoLock === undefined
        ? current.preventAutoLock
        : source.preventAutoLock === true,
  };
  return {
    ...model,
    desktopPower: next,
    remoteAccess: { ...readRemoteAccess(model.remoteAccess), preventSleep: next.keepAwake },
  };
}
/** The smallest and largest fixed port Remote Access may listen on. */
const REMOTE_ACCESS_PORT_MIN = 1024;
const REMOTE_ACCESS_PORT_MAX = 65535;
/** The longest trusted-proxy string the Space accepts. */
const TRUSTED_PROXIES_MAX = 512;
/** The most proxies one Space accepts; the server refuses more. */
const MAX_PROXIES = 64;
/** One DNS label: 1-63 letters, digits, or interior hyphens. */
const HOSTNAME_LABEL = /^[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?$/;
/** A decimal prefix length without a sign or leading zero. */
const PREFIX_LENGTH = /^(?:0|[1-9][0-9]*)$/;
/** A certificate fingerprint: 64 hexadecimal digits, in either case. */
const DIRECT_CA_SHA256 = /^[0-9a-fA-F]{64}$/;

/**
 * Whether one trusted-proxy entry is an IP address, an address with a prefix,
 * or a DNS hostname the Space's proxy parser accepts.
 *
 * @param {string} entry
 * @returns {boolean}
 */
function isTrustedProxyEntry(entry) {
  // Rust parses a bare IpAddr or a CIDR, neither of which carries an IPv6
  // zone identifier. Node's isIP accepts `fe80::1%eth0`, so reject the scope
  // here or the Space would refuse to start on the saved setting.
  if (entry.includes("%")) return false;
  const slash = entry.indexOf("/");
  if (slash !== -1) {
    if (entry.indexOf("/", slash + 1) !== -1) return false;
    const address = entry.slice(0, slash);
    const prefixLength = entry.slice(slash + 1);
    const family = isIP(address);
    if (family === 0 || !PREFIX_LENGTH.test(prefixLength)) return false;
    return Number(prefixLength) <= (family === 4 ? 32 : 128);
  }
  if (isIP(entry) !== 0) return true;
  if (entry.length === 0 || entry.length > 253) return false;
  return entry.split(".").every((label) => HOSTNAME_LABEL.test(label));
}

/**
 * Whether a trusted-proxy string is a CSV list the Space can parse.
 *
 * The empty string is a real setting: trust no proxy. In a non-empty list an
 * empty entry is refused rather than handed to the server, so a typo cannot
 * widen the trusted set.
 *
 * @param {unknown} value
 * @returns {boolean}
 */
function validTrustedProxies(value) {
  if (typeof value !== "string" || value.length > TRUSTED_PROXIES_MAX) return false;
  const entries = value.split(",").map((entry) => entry.trim());
  // The Space reads an empty list as trusting no proxy at all.
  if (entries.length === 1 && entries[0] === "") return true;
  if (entries.length > MAX_PROXIES) return false;
  return entries.every((entry) => entry !== "" && isTrustedProxyEntry(entry));
}

/**
 * @param {string} hostname
 */
function isLoopbackHost(hostname) {
  return (
    hostname === "127.0.0.1" ||
    hostname === "localhost" ||
    hostname === "[::1]" ||
    hostname === "::1" ||
    hostname.endsWith(".localhost")
  );
}

/**
 * Whether an external address names this computer rather than the proxy that
 * fronts it. A public HTTPS address on loopback cannot reach a phone.
 * @param {unknown} hostname
 */
function isExternalHost(hostname) {
  // A trailing dot names the same DNS host; IPv4-mapped IPv6 can still be
  // loopback, and a proxy on this machine is not a public address.
  const host = String(hostname).toLowerCase().replace(/\.$/, "");
  if (host === "localhost" || host.endsWith(".localhost")) return false;
  if (host === "::1" || host === "[::1]") return false;
  // The unspecified address routes to this machine on Linux.
  if (host === "[::]" || host === "0.0.0.0") return false;
  if (host.startsWith("[::ffff:")) return false;
  if (/^127\./.test(host)) return false;
  return true;
}

/**
 * Canonicalizes the HTTPS origin a reverse proxy serves for this Space.
 *
 * The Space repeats the validation and refuses anything else, so this is the
 * one rule the trusted launcher, the launcher's own start, and the probe share.
 * The stored form carries no trailing slash: `https://host`, never
 * `https://host/`.
 *
 * @param {unknown} value
 * @returns {string}
 * @param {unknown} value
 */
function normalizeExternalOrigin(value) {
  let url;
  try {
    url = new URL(String(value).trim());
  } catch {
    throw new Error("enter a remote address such as https://my-pc.tailnet.ts.net");
  }
  if (url.protocol !== "https:") {
    throw new Error(
      "Remote Access needs an https:// address; the proxy terminates TLS for this Space",
    );
  }
  if (url.username || url.password) {
    throw new Error("the remote address must not carry credentials");
  }
  if (!isExternalHost(url.hostname)) {
    throw new Error(
      "the remote address must not name this computer; use the public HTTPS name the proxy serves",
    );
  }
  if (url.pathname !== "/" || url.search || url.hash) {
    throw new Error("use only the origin: no path, query, or fragment");
  }
  // `origin` drops the default port and the trailing slash.
  return url.origin;
}

/**
 * Canonicalizes the HTTPS origin of the self-hosted relay this computer dials.
 *
 * A relay is a public DNS host that terminates TLS with a certificate for its
 * name; an IP literal, loopback name, credentials, path, query, or fragment
 * cannot be one. No official relay is prefilled: the saved form starts empty
 * and the User names the relay they run or trust.
 *
 * @param {unknown} value
 * @returns {string}
 * @param {unknown} value
 */
function normalizeRelayUrl(value) {
  const text = String(value).trim();
  if (text === "" || text.startsWith("/")) {
    throw new Error("enter a relay address such as https://relay.example.com");
  }
  // A bare DNS host defaults to https, the same rule the CLI's `--relay`
  // applies: a relay is always an HTTPS origin, and typing only its name is
  // the common case.
  const candidate = text.includes("://") ? text : `https://${text}`;
  let url;
  try {
    url = new URL(candidate);
  } catch {
    throw new Error("enter a relay address such as https://relay.example.com");
  }
  if (url.protocol !== "https:") {
    throw new Error("the relay address must use https");
  }
  if (url.username || url.password) {
    throw new Error("the relay address must not carry credentials");
  }
  if (url.pathname !== "/" || url.search || url.hash) {
    throw new Error("use only the relay origin: no path, query, or fragment");
  }
  const host = url.hostname.toLowerCase().replace(/^\[|\]$/g, "");
  if (isIP(host) !== 0) {
    throw new Error("the relay address must name a DNS host, not an IP address");
  }
  if (!isExternalHost(host)) {
    throw new Error(
      "the relay address must not name this computer; use your relay's public DNS name",
    );
  }
  const labels = host.split(".");
  if (
    host.length === 0 ||
    host.length > 253 ||
    labels.length < 2 ||
    !labels.every((label) => HOSTNAME_LABEL.test(label))
  ) {
    throw new Error("the relay address must name a public DNS host such as relay.example.com");
  }
  // `origin` drops the default port and the trailing slash.
  return url.origin;
}

/**
 * Canonicalizes the self-hosted relay a Local Space uses for direct access.
 *
 * Direct access is on by default, so an unset address simply lets devices
 * reach the Space over their local network. A set address is an https origin:
 * unlike the public web relay, a self-hosted direct relay may name an IP
 * address or a private host, because the User runs it themselves.
 *
 * @param {unknown} value
 * @returns {string}
 */
function normalizeDirectRelayUrl(value) {
  const text = String(value).trim();
  if (text === "")
    throw new Error("enter a direct relay address such as https://relay.example.com");
  let url;
  try {
    url = new URL(text);
  } catch {
    throw new Error("enter a direct relay address such as https://relay.example.com");
  }
  if (url.protocol !== "https:") {
    throw new Error("the direct relay address must use https");
  }
  if (url.username || url.password) {
    throw new Error("the direct relay address must not carry credentials");
  }
  if (url.pathname !== "/" || url.search || url.hash) {
    throw new Error("use only the direct relay origin: no path, query, or fragment");
  }
  return url.origin;
}

/**
 * Canonicalizes the fingerprint that pins a direct relay's certificate.
 *
 * The value is the SHA-256 digest of the certificate authority a self-hosted
 * relay uses instead of a public one. A reader may paste it in either case,
 * so it is compared without regard to case and saved in lower case. The
 * fingerprint is public data, never a secret, so it may travel on the
 * command line beside the relay address it belongs to.
 *
 * @param {unknown} value
 * @returns {string}
 */
function normalizeDirectCaSha256(value) {
  const text = String(value).trim();
  if (!DIRECT_CA_SHA256.test(text)) {
    throw new Error(
      "enter the relay certificate fingerprint as 64 hexadecimal digits, or leave it empty",
    );
  }
  return text.toLowerCase();
}

/**
 * A saved Remote Access record with every field present and usable.
 *
 * @returns {RemoteAccessConfig}
 */
function emptyRemoteAccess() {
  return { ...REMOTE_ACCESS_DEFAULTS };
}

/**
 * Reads a saved Remote Access record, filling anything missing from the
 * defaults. A malformed port or proxy list never reaches the Space.
 *
 * @param {unknown} value
 * @returns {RemoteAccessConfig}
 */
function readRemoteAccess(value) {
  if (typeof value !== "object" || value === null) return emptyRemoteAccess();
  const saved = /** @type {Record<string, any>} */ (value);
  const enabled = saved.enabled === true;
  // A record saved before modes existed with Remote Access on was a proxy
  // setting; an off record keeps the new default (relay) for the next enable.
  const mode =
    saved.mode === "relay" || saved.mode === "proxy" ? saved.mode : enabled ? "proxy" : "relay";
  const port =
    Number.isInteger(saved.port) &&
    saved.port >= REMOTE_ACCESS_PORT_MIN &&
    saved.port <= REMOTE_ACCESS_PORT_MAX
      ? saved.port
      : REMOTE_ACCESS_DEFAULTS.port;
  const trustedProxies =
    typeof saved.trustedProxies === "string" &&
    saved.trustedProxies.length <= TRUSTED_PROXIES_MAX &&
    validTrustedProxies(saved.trustedProxies)
      ? saved.trustedProxies
      : REMOTE_ACCESS_DEFAULTS.trustedProxies;
  let externalOrigin = "";
  if (typeof saved.externalOrigin === "string" && saved.externalOrigin.trim() !== "") {
    try {
      externalOrigin = normalizeExternalOrigin(saved.externalOrigin);
    } catch {
      // A hand-edited address the shell cannot use stays empty; the next
      // start refuses it explicitly instead of starting a broken proxy.
    }
  }
  let relayUrl = "";
  if (typeof saved.relayUrl === "string" && saved.relayUrl.trim() !== "") {
    try {
      relayUrl = normalizeRelayUrl(saved.relayUrl);
    } catch {
      // A hand-edited relay address stays empty; enabling relay mode then
      // asks for a usable address instead of dialing a broken one.
    }
  }
  let directRelayUrl = "";
  if (typeof saved.directRelayUrl === "string" && saved.directRelayUrl.trim() !== "") {
    try {
      directRelayUrl = normalizeDirectRelayUrl(saved.directRelayUrl);
    } catch {
      // A hand-edited direct relay address stays empty; direct access then
      // uses LAN and Tailscale hints only, which still work.
    }
  }
  // A fingerprint pins one relay's certificate, so it means nothing without
  // a relay address. A hand-edited fingerprint that is not 64 hexadecimal
  // digits stays empty; direct access then trusts the relay's public
  // certificate authority, which still works.
  let directCaSha256 = "";
  if (
    directRelayUrl !== "" &&
    typeof saved.directCaSha256 === "string" &&
    saved.directCaSha256.trim() !== ""
  ) {
    try {
      directCaSha256 = normalizeDirectCaSha256(saved.directCaSha256);
    } catch {
      // An unusable fingerprint stays empty rather than refusing the launch.
    }
  }
  return {
    enabled,
    mode,
    relayUrl,
    externalOrigin,
    port,
    preventSleep: saved.preventSleep !== false,
    trustedProxies,
    direct: saved.direct !== false,
    directRelayUrl,
    directCaSha256,
  };
}

/**
 * The Remote Access settings a saved model holds.
 *
 * @param {{ remoteAccess?: unknown } | null | undefined} model
 * @returns {RemoteAccessConfig}
 * @param {Model | null | undefined} model
 */
function remoteAccessConfig(model) {
  return readRemoteAccess(model?.remoteAccess);
}

/** Whether two Remote Access records ask for the same launch.
 * @param {unknown} left
 * @param {unknown} right
 */
function sameRemoteAccess(left, right) {
  const a = readRemoteAccess(left);
  const b = readRemoteAccess(right);
  return (
    a.enabled === b.enabled &&
    a.mode === b.mode &&
    a.relayUrl === b.relayUrl &&
    a.externalOrigin === b.externalOrigin &&
    a.port === b.port &&
    a.preventSleep === b.preventSleep &&
    a.trustedProxies === b.trustedProxies &&
    a.direct === b.direct &&
    a.directRelayUrl === b.directRelayUrl &&
    a.directCaSha256 === b.directCaSha256
  );
}

/**
 * Whether saving `next` must restart the running Local Space.
 *
 * Only a change the child fixes at launch matters: the enabled switch, the
 * direct relay address or its fingerprint while Direct access is on, or a
 * network-facing field while Remote Access stays on. The sleep switch and
 * drafts saved while Remote Access is off never restart a working Space.
 *
 * @param {unknown} previous
 * @param {unknown} next
 * @returns {boolean}
 */
function needsSpaceRestart(previous, next) {
  const a = readRemoteAccess(previous);
  const b = readRemoteAccess(next);
  if (a.direct !== b.direct) return true;
  if (
    b.direct &&
    (a.directRelayUrl !== b.directRelayUrl || a.directCaSha256 !== b.directCaSha256)
  ) {
    return true;
  }
  if (a.enabled !== b.enabled) return true;
  if (!b.enabled) return false;
  if (a.mode !== b.mode) return true;
  if (b.mode === "relay") return a.relayUrl !== b.relayUrl;
  return (
    a.port !== b.port ||
    a.externalOrigin !== b.externalOrigin ||
    a.trustedProxies !== b.trustedProxies
  );
}

/**
 * Checks Remote Access settings a trusted page asked to save.
 *
 * Returns the canonical record or a sentence the page shows as written. A
 * disabled record ignores the address but keeps the last usable one, so
 * turning Remote Access back on starts from where the User left it.
 *
 * @param {unknown} input
 * @param {unknown} [previous]
 * @returns {{ ok: true, config: RemoteAccessConfig } | { ok: false, message: string, code: string }}
 */
function validateRemoteAccess(input, previous = REMOTE_ACCESS_DEFAULTS) {
  const prior = readRemoteAccess(previous);
  const source = /** @type {Record<string, any>} */ (
    typeof input === "object" && input !== null ? input : {}
  );
  const enabled = source.enabled === true;
  /** @type {RemoteAccessMode} */
  let mode;
  if (source.mode !== undefined) {
    if (source.mode !== "relay" && source.mode !== "proxy") {
      return {
        ok: false,
        code: "remote_access.mode_invalid",
        message: "Remote Access mode must be relay or proxy",
      };
    }
    mode = source.mode;
  } else if (source.externalOrigin !== undefined && source.relayUrl === undefined) {
    // A payload from a shell or page that predates relay mode names only the
    // proxy address; it keeps validating as the proxy setting it is.
    mode = "proxy";
  } else if (source.relayUrl !== undefined && source.externalOrigin === undefined) {
    mode = "relay";
  } else {
    mode = prior.mode;
  }
  const port = source.port === undefined ? prior.port : source.port;
  if (!Number.isInteger(port) || port < REMOTE_ACCESS_PORT_MIN || port > REMOTE_ACCESS_PORT_MAX) {
    return {
      ok: false,
      code: "remote_access.port_invalid",
      message: `Choose a port between ${REMOTE_ACCESS_PORT_MIN} and ${REMOTE_ACCESS_PORT_MAX}`,
    };
  }
  const trustedProxies =
    source.trustedProxies === undefined ? prior.trustedProxies : source.trustedProxies;
  if (
    typeof trustedProxies !== "string" ||
    trustedProxies.length > TRUSTED_PROXIES_MAX ||
    !validTrustedProxies(trustedProxies)
  ) {
    return {
      ok: false,
      code: "remote_access.trusted_proxies_invalid",
      message:
        "The trusted proxies must be a comma-separated list of IP addresses, IP/prefix ranges, or hostnames (for example 127.0.0.1,::1), at most 512 characters.",
    };
  }
  const preventSleep =
    source.preventSleep === undefined ? prior.preventSleep : source.preventSleep === true;
  const direct = source.direct === undefined ? prior.direct : source.direct === true;
  let directRelayUrl = prior.directRelayUrl;
  if (source.directRelayUrl !== undefined) {
    if (typeof source.directRelayUrl !== "string") {
      return {
        ok: false,
        code: "remote_access.direct_relay_invalid",
        message: "The direct relay address must be text.",
      };
    }
    if (source.directRelayUrl.trim() === "") {
      directRelayUrl = "";
    } else {
      try {
        directRelayUrl = normalizeDirectRelayUrl(source.directRelayUrl);
      } catch (error) {
        return {
          ok: false,
          code: "remote_access.direct_relay_invalid",
          message: /** @type {{ message?: string }} */ (error).message ?? String(error),
        };
      }
    }
  }
  // A fingerprint pins one relay's certificate. With no relay address there
  // is nothing to pin, so the fingerprint is cleared and whatever the page
  // left in its field is neither validated nor refused.
  /** @type {string} */
  let directCaSha256 = prior.directCaSha256;
  if (directRelayUrl === "") {
    directCaSha256 = "";
  } else if (source.directCaSha256 !== undefined) {
    if (typeof source.directCaSha256 !== "string") {
      return {
        ok: false,
        code: "remote_access.direct_ca_invalid",
        message: "The relay certificate fingerprint must be text.",
      };
    }
    if (source.directCaSha256.trim() === "") {
      directCaSha256 = "";
    } else {
      try {
        directCaSha256 = normalizeDirectCaSha256(source.directCaSha256);
      } catch (error) {
        return {
          ok: false,
          code: "remote_access.direct_ca_invalid",
          message: /** @type {{ message?: string }} */ (error).message ?? String(error),
        };
      }
    }
  }
  /** @type {string} */
  let relayUrl;
  /** @type {string} */
  let externalOrigin;
  if (mode === "relay") {
    // The proxy address is dormant while relay mode is selected; keep the
    // last usable one so switching back does not start from an empty field.
    externalOrigin = prior.externalOrigin;
    if (typeof source.externalOrigin === "string" && source.externalOrigin.trim() !== "") {
      try {
        externalOrigin = normalizeExternalOrigin(source.externalOrigin);
      } catch {
        // Keep the saved proxy address.
      }
    }
    if (enabled) {
      const candidate = source.relayUrl === undefined ? prior.relayUrl : source.relayUrl;
      try {
        relayUrl = normalizeRelayUrl(candidate);
      } catch (error) {
        return {
          ok: false,
          code: "remote_access.relay_url_invalid",
          message: /** @type {{ message?: string }} */ (error).message ?? String(error),
        };
      }
    } else {
      relayUrl = prior.relayUrl;
      if (typeof source.relayUrl === "string" && source.relayUrl.trim() !== "") {
        try {
          relayUrl = normalizeRelayUrl(source.relayUrl);
        } catch {
          // Keep the saved relay address.
        }
      }
    }
  } else {
    relayUrl = prior.relayUrl;
    if (typeof source.relayUrl === "string" && source.relayUrl.trim() !== "") {
      try {
        relayUrl = normalizeRelayUrl(source.relayUrl);
      } catch {
        // Keep the saved relay address.
      }
    }
    if (enabled) {
      const candidate =
        source.externalOrigin === undefined ? prior.externalOrigin : source.externalOrigin;
      try {
        externalOrigin = normalizeExternalOrigin(candidate);
      } catch (error) {
        return {
          ok: false,
          code: "remote_access.origin_invalid",
          message: /** @type {{ message?: string }} */ (error).message ?? String(error),
        };
      }
    } else {
      // Keep the last usable address even while a partly typed field is left
      // behind: a disable must not erase what turning it on again needs.
      externalOrigin = prior.externalOrigin;
      if (typeof source.externalOrigin === "string" && source.externalOrigin.trim() !== "") {
        try {
          externalOrigin = normalizeExternalOrigin(source.externalOrigin);
        } catch {
          // Fall back to the saved address above.
        }
      }
    }
  }
  return {
    ok: true,
    config: {
      enabled,
      mode,
      relayUrl,
      externalOrigin,
      port,
      preventSleep,
      trustedProxies,
      direct,
      directRelayUrl,
      directCaSha256,
    },
  };
}

/** Writes one normalized Remote Access record into the saved model.
 * @param {Model} model
 * @param {unknown} config
 * @returns {Model}
 */
function withRemoteAccess(model, config) {
  const remoteAccess = readRemoteAccess(config);
  const desktopPower = {
    ...readDesktopPower(model?.desktopPower),
    keepAwake: remoteAccess.preventSleep,
  };
  return { ...model, remoteAccess, desktopPower };
}

/**
 * @param {unknown} value
 * @returns {string}
 */
function normalizeRemoteUrl(value) {
  let url;
  try {
    url = new URL(String(value).trim());
  } catch {
    throw new Error("enter a Space address such as https://space.example.com");
  }
  if (url.username || url.password) {
    throw new Error("the Space address must not carry credentials");
  }
  if (url.protocol !== "https:" && !(url.protocol === "http:" && isLoopbackHost(url.hostname))) {
    throw new Error("a remote Space must use https; only a loopback Space may use http");
  }
  // Keep the path and fragment: a remote invitation is an /invite#secret URL,
  // not just the origin. The shell loads this exact page so the Space's own
  // join screen receives the secret.
  return url.href;
}

/** One `neha-connect/1:` direct connect code, or null. */
const CONNECT_CODE_PATTERN = /^neha-connect\/1:[A-Za-z0-9_-]+$/;

/**
 * Extracts the one direct connect code a pasted code or mixed link carries.
 *
 * Mirrors the CLI's rule: either the whole line is a code, or a link's
 * fragment carries it as `p2p=<percent-encoded code>`. The link part of a
 * mixed invitation must still be an http(s) Space address, so arbitrary text
 * before `#p2p=` is not accepted.
 *
 * @param {unknown} value
 * @returns {string | null}
 */
function extractConnectCode(value) {
  if (typeof value !== "string") return null;
  const text = value.trim();
  if (text === "" || text.length > 16 * 1024) return null;
  if (CONNECT_CODE_PATTERN.test(text)) return text;
  let url;
  try {
    url = new URL(text);
  } catch {
    return null;
  }
  if (url.username || url.password || url.hostname === "") return null;
  if (url.protocol !== "https:" && url.protocol !== "http:") return null;
  const hash = url.hash.startsWith("#") ? url.hash.slice(1) : url.hash;
  if (hash === "") return null;
  for (const part of hash.split("&")) {
    if (!part.startsWith("p2p=")) continue;
    let decoded;
    try {
      decoded = decodeURIComponent(part.slice(4));
    } catch {
      continue;
    }
    const code = decoded.trim();
    if (CONNECT_CODE_PATTERN.test(code)) return code;
  }
  return null;
}

/**
 * Classifies what a User pasted into Add a Space.
 *
 * A direct connect code, or a link whose fragment carries `#p2p=`, pairs
 * through `neha bridge`; every other accepted line is an ordinary Space
 * address. The UI's `validSpaceUrl` applies the same rules before calling the
 * shell. Returns null for anything neither rule accepts, including a link
 * whose `#p2p=` fragment does not hold a valid code.
 *
 * @param {unknown} value
 * @returns {{ kind: "direct", code: string } | { kind: "url", url: string } | null}
 */
function classifySpaceInput(value) {
  if (typeof value !== "string") return null;
  const text = value.trim();
  if (text === "") return null;
  const code = extractConnectCode(text);
  if (code !== null) return { kind: "direct", code };
  let url;
  try {
    url = new URL(text);
  } catch {
    return null;
  }
  if (url.username || url.password || url.hostname === "") return null;
  if (url.protocol !== "https:" && url.protocol !== "http:") return null;
  const hash = url.hash.startsWith("#") ? url.hash.slice(1) : url.hash;
  if (hash.split("&").some((part) => part.startsWith("p2p="))) return null;
  return { kind: "url", url: url.href };
}

/**
 * Reads the saved direct-access metadata on one remote entry.
 *
 * The state file names the pairing this computer keeps for the Space; the
 * canonical peer origin is the stable identity of the Space across bridge
 * ports. Anything malformed is dropped rather than trusted at launch.
 *
 * @param {unknown} value
 * @returns {DirectEntry | null}
 */
function readDirectEntry(value) {
  if (typeof value !== "object" || value === null) return null;
  const saved = /** @type {Record<string, any>} */ (value);
  if (saved.version !== 1) return null;
  if (typeof saved.peerOrigin !== "string" || typeof saved.stateFile !== "string") return null;
  const stateFile = saved.stateFile.trim();
  if (stateFile === "" || stateFile.length > 4096) return null;
  let peer;
  try {
    peer = new URL(saved.peerOrigin);
  } catch {
    return null;
  }
  if (
    peer.protocol !== "https:" ||
    peer.username ||
    peer.password ||
    peer.pathname !== "/" ||
    peer.search ||
    peer.hash ||
    !/^[a-z0-9]+\.p2p\.neha\.invalid$/.test(peer.hostname)
  ) {
    return null;
  }
  /** @type {DirectEntry} */
  const entry = { version: 1, peerOrigin: `https://${peer.hostname}`, stateFile };
  if (
    saved.cookieName === null ||
    (typeof saved.cookieName === "string" && /^[A-Za-z0-9_-]+$/.test(saved.cookieName))
  ) {
    entry.cookieName = saved.cookieName;
  }
  for (const field of ["spaceId", "spaceAddress", "spaceName"]) {
    const raw = saved[field];
    if (typeof raw === "string" && raw.trim() !== "" && raw.length <= 512) {
      entry[/** @type {"spaceId" | "spaceAddress" | "spaceName"} */ (field)] = raw.trim();
    }
  }
  return entry;
}

/** A saved list with nothing in it.
 * @returns {Model}
 */
function emptyModel() {
  return {
    local: null,
    remotes: [],
    dismissed: [],
    roots: [],
    last: null,
    quitOnClose: false,
    keepRunningNoticeSeen: false,
    locale: null,
    timeZone: null,
    theme: null,
    remoteAccess: emptyRemoteAccess(),
    companion: emptyCompanion(),
    desktopPower: emptyDesktopPower(),
  };
}

/**
 * The key one remote address belongs to: its origin.
 *
 * The key is the origin rather than the address so an invitation's exact page
 * and the Space it settles on stay one entry.
 * @param {unknown} value
 */
function originKey(value) {
  try {
    return new URL(String(value)).origin;
  } catch {
    return null;
  }
}

/**
 * Whether `nextUrl` is the canonical host a loopback address redirects to.
 *
 * A local Space serves `127.0.0.1:<port>` and redirects the browser to the
 * hostname stable for its home, `neha-<hash>.localhost:<port>`. Both names reach
 * one Space, so one entry covers them.
 * @param {unknown} fromOrigin
 * @param {unknown} nextUrl
 */
function canonicalLocalRedirect(fromOrigin, nextUrl) {
  try {
    const current = new URL(/** @type {string | URL} */ (fromOrigin));
    const next = new URL(/** @type {string | URL} */ (nextUrl));
    if (current.protocol !== "http:" || next.protocol !== "http:") return false;
    if (current.username || current.password || next.username || next.password) return false;
    if (current.port !== next.port) return false;
    if (
      current.hostname !== "127.0.0.1" &&
      current.hostname !== "localhost" &&
      current.hostname !== "[::1]"
    ) {
      return false;
    }
    return /^neha-[a-f0-9]+\.localhost$/.test(next.hostname);
  } catch {
    return false;
  }
}

/**
 * The exact deployment root a request may carry credentials to.
 *
 * Accepts a clean HTTPS origin or a loopback HTTP origin, with no path, query,
 * fragment, or userinfo.
 * @param {unknown} value
 */
function normalizedRoot(value) {
  let url;
  try {
    url = new URL(String(value));
  } catch {
    return null;
  }
  if (url.username || url.password || url.search || url.hash) return null;
  if (url.pathname !== "/") return null;
  if (url.protocol === "https:") return url.origin;
  if (url.protocol !== "http:") return null;
  return isLoopbackHost(url.hostname) && !url.hostname.endsWith(".localhost") ? url.origin : null;
}

/**
 * Whether `spaceUrl` is a direct single-label subdomain of `rootOrigin` with
 * the same scheme and port.
 *
 * Also permits `*.localhost` under `http://localhost[:port]` ONLY when
 * explicitly declared via `rootOrigin`. Never accepts IP roots, credentials,
 * or multi-label descendants.
 * @param {unknown} spaceUrl
 * @param {unknown} rootOrigin
 */
function isDirectSubdomainOf(spaceUrl, rootOrigin) {
  const root = normalizedRoot(rootOrigin);
  if (root === null) return false;
  let rootParsed;
  let space;
  try {
    rootParsed = new URL(root);
    space = new URL(String(spaceUrl));
  } catch {
    return false;
  }
  if (space.username || space.password) return false;
  if (space.protocol !== rootParsed.protocol || space.port !== rootParsed.port) return false;
  if (space.origin === root) return false;
  const rootHost = rootParsed.hostname;
  if (isIP(rootHost.replace(/^\[|\]$/g, "")) !== 0) return false;
  const rootLabels = rootHost.split(".");
  if (!rootLabels.every((label) => HOSTNAME_LABEL.test(label))) return false;
  if (rootHost !== "localhost") {
    if (rootLabels.length < 2) return false;
    if (/^\d+$/.test(rootLabels[rootLabels.length - 1])) return false;
  }
  const suffix = `.${rootHost}`;
  if (!space.hostname.endsWith(suffix)) return false;
  const label = space.hostname.slice(0, space.hostname.length - suffix.length);
  return HOSTNAME_LABEL.test(label) && space.hostname === `${label}.${rootHost}`;
}

/**
 * Whether `spaceUrl` is a clean custom HTTPS origin distinct from `rootOrigin`
 * and its subdomain namespace (same port as `rootOrigin`, DNS hostname only,
 * no IP literal, localhost, or credentials).
 *
 * This checks syntax and namespace disjointness only; callers must never trust
 * a custom-domain Space ↔ rootOrigin link without mutual attestation from
 * `rootOrigin` (catalog sync or `GET /api/host/space-domain?host=...`).
 *
 * @param {unknown} spaceUrl
 * @param {unknown} rootOrigin
 * @returns {boolean}
 */
function isCustomSpaceOrigin(spaceUrl, rootOrigin) {
  const root = normalizedRoot(rootOrigin);
  if (root === null) return false;
  let space;
  let rootUrl;
  try {
    space = new URL(String(spaceUrl));
    rootUrl = new URL(root);
  } catch {
    return false;
  }
  if (
    space.protocol !== "https:" ||
    rootUrl.protocol !== "https:" ||
    space.username ||
    space.password ||
    space.origin === rootUrl.origin ||
    space.port !== rootUrl.port
  ) {
    return false;
  }
  const spaceHost = space.hostname.replace(/\.+$/, "").toLowerCase();
  const rootHost = rootUrl.hostname.replace(/\.+$/, "").toLowerCase();
  const isValidPublicDnsHost = (/** @type {string} */ host) => {
    if (
      !host ||
      host.length > 253 ||
      host === "localhost" ||
      host.endsWith(".localhost") ||
      isIP(host.replace(/^\[|\]$/g, "")) !== 0
    ) {
      return false;
    }
    const labels = host.split(".");
    if (labels.length < 2) return false;
    if (labels.some((label) => !HOSTNAME_LABEL.test(label))) return false;
    if (/^\d+$/.test(labels[labels.length - 1])) return false;
    return true;
  };
  if (
    !isValidPublicDnsHost(spaceHost) ||
    !isValidPublicDnsHost(rootHost) ||
    spaceHost === rootHost ||
    spaceHost.endsWith(`.${rootHost}`)
  ) {
    return false;
  }
  return true;
}

/**
 * Validates one `/api/space/bootstrap` answer against `spaceOrigin`.
 *
 * Subdomain mode fails closed unless `spaceOrigin` is a direct single-label
 * subdomain of `root_origin`, or the caller explicitly passed
 * `{ customDomainVerified: true }` after attesting `spaceOrigin` with
 * `root_origin` over HTTPS.
 *
 * @param {unknown} spaceOrigin
 * @param {unknown} body
 * @param {{ customDomainVerified?: boolean }} [options]
 * @returns {{ addressMode: "single_origin", rootOrigin: null, deploymentMode?: "local" | "standalone" | "cluster" } | { addressMode: "subdomain", rootOrigin: string, customDomain?: true, deploymentMode?: "local" | "standalone" | "cluster" } | null}
 */
function validateSpaceBootstrap(spaceOrigin, body, options = {}) {
  if (typeof body !== "object" || body === null) return null;
  let parsedSpace;
  try {
    parsedSpace = new URL(String(spaceOrigin));
  } catch {
    return null;
  }
  if (
    parsedSpace.username ||
    parsedSpace.password ||
    (parsedSpace.protocol !== "https:" && parsedSpace.protocol !== "http:")
  ) {
    return null;
  }
  const payload = /** @type {Record<string, any>} */ (body);
  /** @type {"local" | "standalone" | "cluster" | undefined} */
  let deploymentMode;
  if (payload.deployment_mode !== undefined) {
    if (
      typeof payload.deployment_mode !== "string" ||
      !["local", "standalone", "cluster"].includes(payload.deployment_mode)
    ) {
      return null;
    }
    deploymentMode = /** @type {"local" | "standalone" | "cluster"} */ (payload.deployment_mode);
  }
  if (payload.address_mode === "single_origin") {
    if (deploymentMode === undefined) return { addressMode: "single_origin", rootOrigin: null };
    return { addressMode: "single_origin", rootOrigin: null, deploymentMode };
  }
  if (payload.address_mode === "subdomain") {
    if (typeof payload.root_origin !== "string") return null;
    const root = normalizedRoot(payload.root_origin);
    if (root === null) return null;
    if (isDirectSubdomainOf(spaceOrigin, root)) {
      if (deploymentMode === undefined) return { addressMode: "subdomain", rootOrigin: root };
      return { addressMode: "subdomain", rootOrigin: root, deploymentMode };
    }
    if (options.customDomainVerified === true && isCustomSpaceOrigin(spaceOrigin, root)) {
      if (deploymentMode === undefined) {
        return { addressMode: "subdomain", rootOrigin: root, customDomain: true };
      }
      return { addressMode: "subdomain", rootOrigin: root, customDomain: true, deploymentMode };
    }
    return null;
  }
  return null;
}

/**
 * Validates the deployment topology named by a saved entry or a bootstrap.
 *
 * `{ clear: true }` means the metadata names a Local deployment, so callers
 * drop any stale Hosted SingleOrigin label saved before Local deployments were
 * distinguished. Hosted metadata is returned only after checking the root
 * against `url`; anything else proves nothing.
 *
 * @param {string} url
 * @param {unknown} entry
 * @returns {{ clear?: true, addressMode?: "single_origin" | "subdomain", rootOrigin?: string, customDomain?: true } | null}
 */
function readBootstrapTopology(url, entry) {
  if (typeof entry !== "object" || entry === null) return null;
  const payload = /** @type {Record<string, any>} */ (entry);
  if (payload.deploymentMode === "local" || payload.deployment_mode === "local") {
    // A Local deployment serves its Console inside its Space, never as a
    // Hosted SingleOrigin Console.
    return { clear: true };
  }
  if (payload.addressMode === "single_origin") {
    return { addressMode: "single_origin" };
  }
  if (payload.addressMode === "subdomain" && typeof payload.rootOrigin === "string") {
    const root = normalizedRoot(payload.rootOrigin);
    if (root !== null && isDirectSubdomainOf(url, root)) {
      return { addressMode: "subdomain", rootOrigin: root };
    }
    if (root !== null && payload.customDomain === true && isCustomSpaceOrigin(url, root)) {
      return { addressMode: "subdomain", rootOrigin: root, customDomain: true };
    }
  }
  return null;
}

/**
 * Describes the Hosted metadata one topology carries, or `{}` when it carries
 * none (including a Local deployment's clear signal).
 *
 * @param {ReturnType<typeof readBootstrapTopology>} topology
 * @returns {{ addressMode?: "single_origin" | "subdomain", rootOrigin?: string, customDomain?: true }}
 */
function hostedBootstrapFields(topology) {
  if (topology === null || topology.clear === true || topology.addressMode === undefined) {
    return {};
  }
  if (topology.addressMode === "subdomain" && typeof topology.rootOrigin === "string") {
    return topology.customDomain === true
      ? { addressMode: "subdomain", rootOrigin: topology.rootOrigin, customDomain: true }
      : { addressMode: "subdomain", rootOrigin: topology.rootOrigin };
  }
  if (topology.addressMode === "single_origin") return { addressMode: "single_origin" };
  return {};
}

/** Reads and validates optional bootstrap metadata stored on one remote entry.
 * @param {string} url
 * @param {unknown} entry
 * @returns {{ addressMode?: "single_origin" | "subdomain", rootOrigin?: string, customDomain?: true }}
 */
function readBootstrapFields(url, entry) {
  return hostedBootstrapFields(readBootstrapTopology(url, entry));
}

/** The verified deployment root a saved Space belongs to, or null.
 * @param {Model | null | undefined} model
 * @param {unknown} key
 */
function savedRootFor(model, key) {
  if (!model || !Array.isArray(model.remotes) || key === LOCAL_KEY || typeof key !== "string") {
    return null;
  }
  const normalizedKey = originKey(key);
  if (normalizedKey === null) return null;
  const entry = model.remotes.find((candidate) => originKey(candidate.url) === normalizedKey);
  if (entry?.addressMode !== "subdomain" || typeof entry.rootOrigin !== "string") {
    return null;
  }
  const root = normalizedRoot(entry.rootOrigin);
  if (root === null) return null;
  if (isDirectSubdomainOf(entry.url, root)) return root;
  if (entry.customDomain === true && isCustomSpaceOrigin(entry.url, root)) return root;
  return null;
}

/** Returns the set of verified custom-domain Space origins saved under `rootOrigin`.
 * @param {Model | null | undefined} model
 * @param {unknown} rootOrigin
 * @returns {Set<string>}
 */
function customSpaceOriginsForRoot(model, rootOrigin) {
  /** @type {Set<string>} */
  const origins = new Set();
  const root = normalizedRoot(rootOrigin);
  if (root === null || !model || !Array.isArray(model.remotes)) return origins;
  for (const entry of model.remotes) {
    if (
      entry?.addressMode === "subdomain" &&
      entry?.customDomain === true &&
      normalizedRoot(entry.rootOrigin) === root &&
      isCustomSpaceOrigin(entry.url, root)
    ) {
      const key = originKey(entry.url);
      if (key !== null) origins.add(key);
    }
  }
  return origins;
}

/**
 * The origin a SingleOrigin Hosted Space shares with its Console, or null.
 *
 * A SingleOrigin deployment serves the Console and its one Space from the same
 * origin, so the Space's own origin is also the Console's. A Subdomain
 * deployment serves the Console on its root origin instead, never on the
 * Space; those Spaces keep their console-looking paths for themselves.
 * @param {Model | null | undefined} model
 * @param {unknown} key
 */
function singleOriginRootFor(model, key) {
  if (!model || !Array.isArray(model.remotes) || key === LOCAL_KEY || typeof key !== "string") {
    return null;
  }
  const normalizedKey = originKey(key);
  if (normalizedKey === null) return null;
  const entry = model.remotes.find((candidate) => originKey(candidate.url) === normalizedKey);
  if (entry?.addressMode !== "single_origin") return null;
  return originKey(entry.url);
}

/** Whether `root` is the origin of a saved SingleOrigin Hosted Space.
 * @param {Model | null | undefined} model
 * @param {unknown} root
 */
function isSingleOriginRoot(model, root) {
  if (!model || !Array.isArray(model.remotes)) return false;
  const origin = normalizedRoot(root);
  if (origin === null) return false;
  return model.remotes.some(
    (entry) => entry?.addressMode === "single_origin" && originKey(entry.url) === origin,
  );
}

/**
 * Removes saved state a SingleOrigin Hosted Space can never have.
 *
 * A SingleOrigin deployment serves its Console and its one Space from the same
 * origin, so that origin is never a deployment root and has no subdomain
 * Spaces. Earlier builds remembered it as one; this drops the stale root and
 * any synthesized `default.<host>` row, returning the same model when clean.
 * @param {Model | null | undefined} model
 * @returns {Model | null | undefined}
 */
function healModel(model) {
  if (!model || !Array.isArray(model.remotes) || model.remotes.length === 0) return model;
  const origins = new Set();
  for (const entry of model.remotes) {
    if (entry?.addressMode !== "single_origin") continue;
    const origin = originKey(entry.url);
    if (origin !== null) origins.add(origin);
  }
  if (origins.size === 0) return model;
  const remotes = model.remotes.filter((entry) => {
    if (entry?.addressMode === "subdomain") {
      const root = typeof entry.rootOrigin === "string" ? normalizedRoot(entry.rootOrigin) : null;
      if (root !== null && origins.has(root)) return false;
    }
    if (entry?.catalog === true) {
      for (const origin of origins) {
        if (isDirectSubdomainOf(entry.url, origin)) return false;
      }
    }
    return true;
  });
  const hadRoots = Array.isArray(model.roots);
  const roots = hadRoots
    ? model.roots.filter((value) => {
        const root = normalizedRoot(value) ?? originKey(value);
        return root === null || !origins.has(root);
      })
    : model.roots;
  const remotesChanged = remotes.length !== model.remotes.length;
  const rootsChanged = hadRoots && roots.length !== model.roots.length;
  if (!remotesChanged && !rootsChanged) return model;
  let last = model.last;
  if (
    last !== null &&
    last !== LOCAL_KEY &&
    !remotes.some((entry) => originKey(entry.url) === last)
  ) {
    const gone = model.remotes.find((entry) => originKey(entry.url) === last);
    const root =
      gone && typeof gone.rootOrigin === "string" ? normalizedRoot(gone.rootOrigin) : null;
    last = root !== null && remotes.some((entry) => originKey(entry.url) === root) ? root : null;
  }
  return { ...model, remotes, roots, last };
}

/**
 * Whether `key` may be the Space a deployment root returns to.
 *
 * A Subdomain Space belongs to the root it was verified against. A
 * SingleOrigin Hosted Space shares its Console's origin, so that root names
 * the Space itself, exactly as the native menu's way back expects.
 * @param {Model} model
 * @param {unknown} rootOrigin
 * @param {unknown} key
 */
function rootReturnAllowed(model, rootOrigin, key) {
  const root = normalizedRoot(rootOrigin);
  if (root === null || key === null || key === LOCAL_KEY || typeof key !== "string") {
    return false;
  }
  const saved = savedRootFor(model, key);
  if (saved !== null) return saved === root;
  return singleOriginRootFor(model, key) === root;
}

/** Whether a root view may stay on `value` without leaving its own origin.
 * @param {unknown} rootOrigin
 * @param {unknown} value
 */
function rootNavigationAllowed(rootOrigin, value) {
  const root = normalizedRoot(rootOrigin);
  if (root === null) return false;
  try {
    const next = new URL(String(value));
    return (
      (next.protocol === "https:" || next.protocol === "http:") &&
      next.origin === root &&
      !next.username &&
      !next.password
    );
  } catch {
    return false;
  }
}

/**
 * The one Space handoff a root view may follow, or null.
 *
 * The code is returned only for the view's one load. The only other parameter
 * a Console settings link may carry is a single {@code to=settings}; the
 * {@code /__auth} page consumes it, so it stays in the returned URL rather
 * than becoming a field of its own. Callers remember the Space's origin, never
 * this URL.
 * @param {unknown} rootOrigin
 * @param {unknown} value
 * @param {Set<string>} [allowedCustomOrigins]
 * @returns {{ key: string, url: string, customDomain?: true } | null}
 */
function rootHandoff(rootOrigin, value, allowedCustomOrigins) {
  const root = normalizedRoot(rootOrigin);
  if (root === null) return null;
  const raw = String(value);
  if (raw.includes("#")) return null;
  let next;
  try {
    next = new URL(raw);
  } catch {
    return null;
  }
  if (next.pathname !== "/__auth" || next.origin === root || next.username || next.password) {
    return null;
  }
  const key = originKey(next.href);
  if (key === null) return null;
  const directSubdomain = isDirectSubdomainOf(next.href, root);
  const customDomain =
    !directSubdomain &&
    allowedCustomOrigins instanceof Set &&
    allowedCustomOrigins.has(key) &&
    isCustomSpaceOrigin(next.href, root);
  if (!directSubdomain && !customDomain) {
    return null;
  }
  const rawQuery = next.search === "" ? "" : next.search.slice(1);
  if (rawQuery === "") return null;
  if (rawQuery.split("&").some((segment) => segment === "")) return null;
  const params = new Map();
  for (const [name, paramValue] of next.searchParams) {
    if (params.has(name)) return null;
    params.set(name, paramValue);
  }
  for (const name of params.keys()) {
    if (name !== "code" && name !== "to") return null;
  }
  const code = params.get("code");
  if (code === undefined || code.trim() === "") return null;
  if (params.has("to") && params.get("to") !== "settings") return null;
  return customDomain ? { key, url: next.href, customDomain: true } : { key, url: next.href };
}

/**
 * Parses a syntactically valid custom-domain `/__auth?code=…` handoff candidate
 * so the shell can verify ownership with `rootOrigin` before opening it.
 *
 * @param {unknown} rootOrigin
 * @param {unknown} value
 * @returns {{ key: string, url: string, host: string } | null}
 */
function customHandoffCandidate(rootOrigin, value) {
  const root = normalizedRoot(rootOrigin);
  if (root === null) return null;
  const raw = String(value);
  if (raw.includes("#")) return null;
  let next;
  try {
    next = new URL(raw);
  } catch {
    return null;
  }
  if (!isCustomSpaceOrigin(next.href, root)) return null;
  const key = originKey(next.href);
  if (key === null) return null;
  const parsed = rootHandoff(root, raw, new Set([key]));
  if (parsed === null) return null;
  return { key: parsed.key, url: parsed.url, host: next.hostname.toLowerCase() };
}

/** The address a model may keep: a handoff code is never saved.
 * @param {unknown} value
 */
function rememberedRemoteUrl(value) {
  try {
    const url = new URL(String(value));
    return url.pathname === "/__auth" ? `${url.origin}/` : String(value);
  } catch {
    return null;
  }
}

/** Whether `nextUrl` is the one root-domain sign-in page for this Space's deployment root.
 * @param {unknown} knownRoot
 * @param {unknown} nextUrl
 */
function canonicalRootLogin(knownRoot, nextUrl) {
  if (!knownRoot) return false;
  const root = normalizedRoot(knownRoot);
  if (root === null) return false;
  let next;
  try {
    next = new URL(String(nextUrl));
  } catch {
    return false;
  }
  const space = next.searchParams.getAll("space");
  return (
    next.origin === root &&
    next.pathname === "/login" &&
    !next.username &&
    !next.password &&
    !next.href.includes("#") &&
    space.length === 1 &&
    space[0]?.trim().length > 0
  );
}

/**
 * Whether a Space navigation to `url` is an allowed handoff to its deployment
 * root's own pages (Console, sign-in, invitation, device, or invitation links).
 *
 * Mirrors Android's `SpaceBootstrap.isSpaceToRootTarget`: the URL must stay on
 * the verified root origin without credentials, and either be the canonical
 * root login or one of the root-owned paths. Console-looking paths on any other
 * origin, including the Space itself, are not root targets.
 * @param {unknown} spaceRoot
 * @param {unknown} url
 */
function isSpaceToRootTarget(spaceRoot, url) {
  const root = normalizedRoot(spaceRoot);
  if (root === null) return false;
  let next;
  try {
    next = new URL(String(url));
  } catch {
    return false;
  }
  if (next.username || next.password || next.origin !== root) return false;
  if (canonicalRootLogin(root, next.href)) return true;
  let pathname = next.pathname;
  if (pathname.length > 1 && pathname.endsWith("/")) {
    pathname = pathname.slice(0, -1);
  }
  return (
    isConsolePath(pathname) ||
    pathname === "/space-invite" ||
    pathname === "/invite" ||
    pathname === "/device"
  );
}

/** Whether a cookie is the SingleOrigin Host Session.
 * @param {string} name
 */
function isHostCookie(name) {
  return name === "neha_host" || name === "__Host-neha_host";
}

/**
 * Whether a URL path belongs to a Hosted deployment's Console.
 *
 * The Console owns `/console` and its sections, and the top-level pages
 * earlier releases used (`/admin*`, `/account`, `/your-spaces`). Matching is
 * strict about segment boundaries, so `/console-other`, `/administrator`, and
 * `/account-extra` stay ordinary Space pages; a trailing slash names the same
 * page. `/space-invite` is a root entry, never a Console page.
 * @param {unknown} pathname
 */
function isConsolePath(pathname) {
  const path = String(pathname).replace(/\/+$/, "") || "/";
  return (
    path === "/console" ||
    path === "/console.html" ||
    path === "/host.html" ||
    path.startsWith("/console/") ||
    path === "/admin" ||
    path.startsWith("/admin/") ||
    path === "/account" ||
    path === "/your-spaces"
  );
}

/** Whether a URL path is a deployment-root entry rather than a Space page.
 * @param {string} pathname
 */
function isRootEntryPath(pathname) {
  const path = String(pathname).replace(/\/+$/, "") || "/";
  return (
    isConsolePath(path) ||
    path === "/space-invite" ||
    path === "/invite" ||
    path === "/register" ||
    path === "/setup" ||
    path === "/login" ||
    path === "/reset" ||
    path === "/device"
  );
}

/** Whether a cookie belongs to a Space rather than the deployment root.
 * @param {string} name
 */
function isSpaceCookie(name) {
  return (
    name.startsWith("neha_session_") ||
    name.startsWith("neha_space_") ||
    name.startsWith("__Host-neha_space_")
  );
}

/**
 * Whether another open view shares this origin's hostname.
 *
 * Cookies ignore the port, so two saved loopback Spaces on one hostname can
 * expose each other's cookies to the main process. Such a view's cookie is not
 * safe to send or clear for one Space without a persisted Space id.
 * @param {Array<{ key?: string, origin?: unknown }>} views
 * @param {string} key
 * @param {string} origin
 */
function hasOtherViewOnHost(views, key, origin) {
  const host = new URL(origin).hostname;
  return views.some((view) => {
    if (view.key === key || typeof view.origin !== "string") return false;
    const other = originKey(view.origin);
    return other !== null && new URL(other).hostname === host;
  });
}

/** Every saved remote and the Local Space as cookie-ownership views.
 * @param {Model} model
 * @param {unknown} localOrigin
 */
function savedViews(model, localOrigin) {
  const views = [];
  for (const entry of model.remotes) {
    const origin = originKey(entry.url);
    if (origin !== null) views.push({ key: origin, origin });
  }
  if (typeof localOrigin === "string" && localOrigin) {
    views.push({ key: LOCAL_KEY, origin: localOrigin });
  }
  return views;
}

/** The saved entry that `url` belongs to, or -1.
 * @param {Model} model
 * @param {unknown} url
 */
function remoteIndexOf(model, url) {
  const key = originKey(url);
  if (key === null) return -1;
  return model.remotes.findIndex((entry) => {
    const entryKey = originKey(entry.url);
    return entryKey === key || canonicalLocalRedirect(entryKey, url);
  });
}

/** Reads the saved body into the model, or null when it names no list.
 * @param {unknown} body
 * @returns {Model | null}
 */
function readModel(body) {
  if (typeof body !== "object" || body === null) return null;
  const payload = /** @type {Record<string, any>} */ (body);
  if (payload.version === 3) return readV3(payload);
  if (payload.version === 2) return readV2(payload);
  if (payload.version === 1) return fromV1(payload);
  return null;
}

/**
 * @param {Record<string, any>} body
 * @returns {Model | null}
 */
function readV3(body) {
  const model = readV2(body);
  if (!model) return null;
  model.quitOnClose = body.quitOnClose === true;
  model.keepRunningNoticeSeen = body.keepRunningNoticeSeen === true;
  model.locale = validLocale(body.locale);
  model.timeZone = validTimeZone(body.timeZone);
  model.theme = validTheme(body.theme);
  model.companion = readCompanion(body.companion);
  const dismissed = new Set(model.dismissed);
  if (Array.isArray(body.dismissed)) {
    for (const value of body.dismissed) {
      if (typeof value !== "string") continue;
      const key = originKey(value);
      if (key !== null) dismissed.add(key);
    }
  }
  model.dismissed = [...dismissed];
  if (Array.isArray(body.roots)) {
    for (const value of body.roots) {
      if (typeof value !== "string") continue;
      const root = normalizedRoot(value);
      if (root !== null && !model.roots.includes(root)) model.roots.push(root);
    }
  }
  return model;
}

/** The address a saved remote opens: a SingleOrigin Console becomes its origin.
 * @param {string} url
 * @param {unknown} addressMode
 */
function savedSpaceUrl(url, addressMode) {
  if (addressMode !== "single_origin") return url;
  try {
    const parsed = new URL(url);
    if (!isConsolePath(parsed.pathname)) return url;
    return `${parsed.origin}/`;
  } catch {
    return url;
  }
}

/**
 * @param {Record<string, any>} body
 * @returns {Model | null}
 */
function readV2(body) {
  const model = emptyModel();
  // A file from before Remote Access existed reads the defaults.
  model.remoteAccess = readRemoteAccess(body.remoteAccess);
  model.desktopPower = readDesktopPower(
    body.desktopPower,
    body.remoteAccess?.preventSleep === false,
  );
  if (body.local && typeof body.local === "object") {
    model.local = {
      localComputer: body.local.localComputer === true,
    };
  }
  if (Array.isArray(body.remotes)) {
    for (const entry of body.remotes) {
      if (typeof entry?.url !== "string") return null;
      const url = rememberedRemoteUrl(entry.url);
      if (url === null) return null;
      const key = originKey(url);
      if (key === null) return null;
      const label = typeof entry.label === "string" ? entry.label.trim() : "";
      const name = typeof entry.name === "string" ? entry.name.trim() : "";
      const direct = readDirectEntry(entry.direct);
      const topology = readBootstrapTopology(url, entry);
      const bootstrap = hostedBootstrapFields(topology);
      // A Console address saved by an earlier build is not a Space page. A
      // SingleOrigin Hosted Space shares its Console's origin, so the saved
      // Space is that origin; the Console opens only in the bridge-less root
      // view, never from a Space view's first load.
      const savedUrl = savedSpaceUrl(url, bootstrap.addressMode);
      const known = model.remotes.find((candidate) => originKey(candidate.url) === key);
      if (known) {
        known.url = savedUrl;
        if (label) known.label = label;
        if (name) known.name = name;
        if (entry.catalog === true) known.catalog = true;
        if (entry.localComputer === true) known.localComputer = true;
        if (direct) known.direct = direct;
        if (topology?.clear === true) {
          delete known.addressMode;
          delete known.rootOrigin;
          delete known.customDomain;
        } else if (bootstrap.addressMode) {
          known.addressMode = bootstrap.addressMode;
          if (bootstrap.rootOrigin) known.rootOrigin = bootstrap.rootOrigin;
          else delete known.rootOrigin;
          if (bootstrap.customDomain) known.customDomain = true;
          else delete known.customDomain;
        }
      } else {
        model.remotes.push({
          url: savedUrl,
          ...(label ? { label } : {}),
          ...(name ? { name } : {}),
          ...(entry.catalog === true ? { catalog: true } : {}),
          ...(entry.localComputer === true ? { localComputer: true } : {}),
          ...(direct ? { direct } : {}),
          ...bootstrap,
        });
      }
    }
  }
  model.last = readLast(body.last, model);
  return model;
}

// The Local Space is the one entry whose address the Space itself prints at
// each start, so a saved list never stores it.
/**
 * @param {Record<string, any>} body
 * @returns {Model | null}
 */
function fromV1(body) {
  const model = emptyModel();
  if (body.mode === "local") {
    model.local = { localComputer: body.localComputer === true };
    model.last = LOCAL_KEY;
    return model;
  }
  if (body.mode === "remote" && typeof body.spaceUrl === "string") {
    const url = rememberedRemoteUrl(body.spaceUrl);
    const key = url === null ? null : originKey(url);
    if (key === null) return null;
    model.remotes.push({ url: /** @type {string} */ (url) });
    model.last = key;
    return model;
  }
  return null;
}

/**
 * @param {unknown} value
 * @param {Model} model
 */
function readLast(value, model) {
  if (typeof value !== "string") return null;
  if (value === LOCAL_KEY) return model.local ? LOCAL_KEY : null;
  const key = originKey(value);
  if (key === null) return null;
  return model.remotes.some((entry) => originKey(entry.url) === key) ? key : null;
}

/** The body the shell writes: the model with its version named.
 * @param {Model} model
 */
function serialize(model) {
  /** @type {Record<string, any>} */
  const body = { version: 3 };
  if (model.quitOnClose === true) body.quitOnClose = true;
  if (model.keepRunningNoticeSeen === true) body.keepRunningNoticeSeen = true;
  if (validLocale(model.locale) !== null) body.locale = model.locale;
  if (validTimeZone(model.timeZone) !== null) body.timeZone = model.timeZone;
  if (validTheme(model.theme) !== null) body.theme = model.theme;
  const companion = readCompanion(model.companion);
  if (!isDefaultCompanion(companion)) {
    /** @type {Record<string, unknown>} */
    const savedCompanion = {};
    if (companion.enabled !== COMPANION_DEFAULTS.enabled) {
      savedCompanion.enabled = companion.enabled;
    }
    if (companion.orbVisible !== COMPANION_DEFAULTS.orbVisible) {
      savedCompanion.orbVisible = companion.orbVisible;
    }
    if (companion.shortcut !== null) savedCompanion.shortcut = companion.shortcut;
    if (companion.orbPosition !== null) savedCompanion.orbPosition = companion.orbPosition;
    if (companion.barPosition !== null) savedCompanion.barPosition = companion.barPosition;
    if (Object.keys(companion.lastBotBySpace).length > 0) {
      savedCompanion.lastBotBySpace = companion.lastBotBySpace;
    }
    body.companion = savedCompanion;
  }
  body.remoteAccess = readRemoteAccess(model.remoteAccess);
  const desktopPower = readDesktopPower(model.desktopPower);
  if (!isDefaultDesktopPower(desktopPower)) {
    /** @type {Record<string, unknown>} */
    const savedPower = {};
    if (desktopPower.keepAwake !== DESKTOP_POWER_DEFAULTS.keepAwake) {
      savedPower.keepAwake = desktopPower.keepAwake;
    }
    if (desktopPower.preventAutoLock !== DESKTOP_POWER_DEFAULTS.preventAutoLock) {
      savedPower.preventAutoLock = desktopPower.preventAutoLock;
    }
    body.desktopPower = savedPower;
  }
  if (model.local) {
    body.local = {
      localComputer: model.local.localComputer === true,
    };
  }
  body.remotes = model.remotes.map((entry) => {
    const direct = readDirectEntry(entry.direct);
    return {
      url: entry.url,
      ...(entry.label ? { label: entry.label } : {}),
      ...(entry.name ? { name: entry.name } : {}),
      ...(entry.catalog === true ? { catalog: true } : {}),
      ...(entry.localComputer === true ? { localComputer: true } : {}),
      ...(direct ? { direct } : {}),
      ...readBootstrapFields(entry.url, entry),
    };
  });
  if (model.dismissed?.length) body.dismissed = model.dismissed;
  if (model.roots?.length) body.roots = model.roots;
  if (model.last) body.last = model.last;
  return body;
}

/** Sets whether closing the last window quits instead of hiding the app.
 * @param {Model} model
 * @param {unknown} value
 * @returns {Model}
 */
function setQuitOnClose(model, value) {
  return { ...model, quitOnClose: value === true };
}

/** Records that closing to the tray has already explained how to go offline.
 * @param {Model} model
 * @param {unknown} value
 * @returns {Model}
 */
function setKeepRunningNoticeSeen(model, value) {
  return { ...model, keepRunningNoticeSeen: value === true };
}

/**
 * Records the user's explicit UI locale preference when allowlisted.
 *
 * A null value clears the preference, so the shell follows the operating
 * system again; any other unsupported value leaves the saved choice untouched.
 * @param {Model} model
 * @param {unknown} value
 * @returns {Model}
 */
function setLocale(model, value) {
  if (value === null) return { ...model, locale: null };
  const safe = validLocale(value);
  if (safe === null) return model;
  return { ...model, locale: safe };
}

/**
 * Records the user's explicit IANA time zone when valid.
 *
 * A null value clears it, so the shell reads this computer's time zone again;
 * an invalid name leaves the saved choice untouched.
 * @param {Model} model
 * @param {unknown} value
 * @returns {Model}
 */
function setTimeZone(model, value) {
  if (value === null) return { ...model, timeZone: null };
  const safe = validTimeZone(value);
  if (safe === null) return model;
  return { ...model, timeZone: safe };
}

/**
 * Normalizes a persisted UI theme preference. Only explicit `"light"` and
 * `"dark"` values are stored; `"system"` or anything else resolves to `null`.
 * @param {unknown} value
 * @returns {"light" | "dark" | null}
 */
function validTheme(value) {
  return value === "light" || value === "dark" ? value : null;
}

/**
 * Records the user's explicit UI theme preference (`"light"` or `"dark"`), or
 * clears it to follow the operating system (`null` or `"system"`).
 * @param {Model} model
 * @param {unknown} value
 * @returns {Model}
 */
function setTheme(model, value) {
  if (value === null || value === "system") return { ...model, theme: null };
  const safe = validTheme(value);
  if (safe === null) return model;
  return { ...model, theme: safe };
}

/**
 * Updates desktop companion settings on the saved model.
 * @param {Model} model
 * @param {{ enabled?: unknown, orbVisible?: unknown, shortcut?: unknown, orbPosition?: unknown, barPosition?: unknown }} patch
 * @returns {Model}
 */
function setCompanion(model, patch) {
  const current = readCompanion(model.companion);
  if (!patch || typeof patch !== "object") return model;
  const next = {
    enabled: current.enabled,
    orbVisible: current.orbVisible,
    shortcut: current.shortcut,
    orbPosition: current.orbPosition ? { ...current.orbPosition } : null,
    barPosition: current.barPosition ? { ...current.barPosition } : null,
    lastBotBySpace: { ...current.lastBotBySpace },
  };
  if (typeof patch.enabled === "boolean") next.enabled = patch.enabled;
  if (typeof patch.orbVisible === "boolean") next.orbVisible = patch.orbVisible;
  if (patch.shortcut === null) {
    next.shortcut = null;
  } else if (typeof patch.shortcut === "string") {
    const normalized = normalizeCompanionShortcut(patch.shortcut);
    if (normalized !== null) next.shortcut = normalized;
  }
  if (patch.orbPosition === null) {
    next.orbPosition = null;
  } else {
    const orbPosition = readScreenPoint(patch.orbPosition);
    if (orbPosition !== null) next.orbPosition = orbPosition;
  }
  if (patch.barPosition === null) {
    next.barPosition = null;
  } else {
    const barPosition = readScreenPoint(patch.barPosition);
    if (barPosition !== null) next.barPosition = barPosition;
  }
  return { ...model, companion: next };
}

/**
 * Remembers the last Bot selected in the desktop companion for one Space.
 * @param {Model} model
 * @param {string} key
 * @param {string} botId
 * @returns {Model}
 */
function setCompanionLastBot(model, key, botId) {
  if (
    !isSafeCompanionSpaceKey(key) ||
    typeof botId !== "string" ||
    botId.trim() === "" ||
    botId.trim().length > 128
  ) {
    return model;
  }
  const current = readCompanion(model.companion);
  const trimmedBot = botId.trim();
  if (current.lastBotBySpace[key] === trimmedBot) return model;
  const entries = Object.entries(current.lastBotBySpace).filter(([existing]) => existing !== key);
  entries.push([key, trimmedBot]);
  /** @type {Record<string, string>} */
  const bounded = {};
  for (const [entryKey, entryBot] of entries.slice(-MAX_COMPANION_BOT_MEMORY)) {
    if (isSafeCompanionSpaceKey(entryKey)) bounded[entryKey] = entryBot;
  }
  return {
    ...model,
    companion: {
      ...current,
      lastBotBySpace: bounded,
    },
  };
}

/**
 * Adds or updates the remote Space at `url`, and makes it the last shown.
 *
 * The third argument may be a label string or a bootstrap/options object
 * `{ label?, addressMode?, rootOrigin? }` (or `null` when bootstrap probing
 * returned nothing). A fourth argument may also carry `{ addressMode, rootOrigin }`.
 *
 * @param {Model} model
 * @param {string} url
 * @param {string | { label?: string, name?: string, addressMode?: string, rootOrigin?: string | null, direct?: unknown } | null} [labelOrOptions]
 * @param {{ addressMode?: string, rootOrigin?: string | null, name?: string, direct?: unknown } | null} [bootstrap]
 */
function withRemote(model, url, labelOrOptions, bootstrap) {
  const remembered = rememberedRemoteUrl(url);
  if (remembered === null) return model;
  const key = originKey(remembered);
  if (key === null) return model;
  const index = remoteIndexOf(model, remembered);
  const remotes = model.remotes.map((entry) => ({ ...entry }));
  if (index >= 0) remotes[index] = { ...remotes[index], url: remembered };
  else remotes.push({ url: remembered });
  const entry = remotes[index >= 0 ? index : remotes.length - 1];
  const isObjectArg = typeof labelOrOptions === "object" && labelOrOptions !== null;
  const labelValue = isObjectArg
    ? labelOrOptions.label
    : typeof labelOrOptions === "string"
      ? labelOrOptions
      : undefined;
  if (labelValue !== undefined) {
    const trimmed = String(labelValue).trim();
    if (trimmed) entry.label = trimmed;
    else delete entry.label;
  }
  const metadata = bootstrap ?? (isObjectArg ? labelOrOptions : null);
  let appliedBootstrap = false;
  if (metadata && typeof metadata === "object") {
    if (typeof metadata.name === "string") {
      const named = metadata.name.trim();
      if (named) entry.name = named;
    }
    if (metadata.direct !== undefined) {
      const direct = readDirectEntry(metadata.direct);
      if (direct) entry.direct = direct;
    }
    const topology = readBootstrapTopology(remembered, metadata);
    if (topology?.clear === true) {
      delete entry.addressMode;
      delete entry.rootOrigin;
      delete entry.customDomain;
      appliedBootstrap = true;
    } else {
      const validated = hostedBootstrapFields(topology);
      if (validated.addressMode) {
        entry.addressMode = validated.addressMode;
        if (validated.rootOrigin) entry.rootOrigin = validated.rootOrigin;
        else delete entry.rootOrigin;
        if (validated.customDomain) entry.customDomain = true;
        else delete entry.customDomain;
        appliedBootstrap = true;
      }
    }
  }
  if (
    !appliedBootstrap &&
    entry.addressMode === "subdomain" &&
    !isDirectSubdomainOf(remembered, entry.rootOrigin) &&
    !(entry.customDomain === true && isCustomSpaceOrigin(remembered, entry.rootOrigin))
  ) {
    delete entry.addressMode;
    delete entry.rootOrigin;
    delete entry.customDomain;
  }
  return {
    ...model,
    remotes,
    dismissed: (model.dismissed ?? []).filter((value) => value !== key),
    last: key,
  };
}

/** Records the verified bootstrap metadata for one saved remote Space.
 * @param {Model} model
 * @param {unknown} key
 * @param {unknown} bootstrap
 * @returns {Model}
 */
function setRemoteBootstrap(model, key, bootstrap) {
  if (key === LOCAL_KEY || !bootstrap || typeof bootstrap !== "object") return model;
  const normalizedKey = originKey(key);
  if (normalizedKey === null) return model;
  let changed = false;
  const remotes = model.remotes.map((entry) => {
    if (originKey(entry.url) !== normalizedKey) return entry;
    const topology = readBootstrapTopology(entry.url, bootstrap);
    if (topology?.clear === true) {
      if (
        entry.addressMode === undefined &&
        entry.rootOrigin === undefined &&
        entry.customDomain === undefined
      ) {
        return entry;
      }
      changed = true;
      const next = { ...entry };
      delete next.addressMode;
      delete next.rootOrigin;
      delete next.customDomain;
      return next;
    }
    const validated = hostedBootstrapFields(topology);
    if (!validated.addressMode) return entry;
    if (
      entry.addressMode === validated.addressMode &&
      (entry.rootOrigin ?? null) === (validated.rootOrigin ?? null) &&
      (entry.customDomain ?? false) === (validated.customDomain ?? false)
    ) {
      return entry;
    }
    changed = true;
    const next = { ...entry, addressMode: validated.addressMode };
    if (validated.rootOrigin) next.rootOrigin = validated.rootOrigin;
    else delete next.rootOrigin;
    if (validated.customDomain) next.customDomain = true;
    else delete next.customDomain;
    return next;
  });
  return changed ? { ...model, remotes } : model;
}

/** Forgets the remote Space whose origin is `key`.
 * @param {Model} model
 * @param {string} key
 * @returns {Model}
 */
function withoutRemote(model, key) {
  const remotes = model.remotes.filter((entry) => originKey(entry.url) !== key);
  const last = model.last === key ? null : model.last;
  const dismissed = [...(model.dismissed ?? []).filter((value) => value !== key), key];
  const currentCompanion = readCompanion(model.companion);
  let companion = currentCompanion;
  if (Object.hasOwn(currentCompanion.lastBotBySpace, key)) {
    /** @type {Record<string, string>} */
    const nextBots = {};
    for (const [entryKey, entryBot] of Object.entries(currentCompanion.lastBotBySpace)) {
      if (entryKey !== key) nextBots[entryKey] = entryBot;
    }
    companion = { ...currentCompanion, lastBotBySpace: nextBots };
  }
  return { ...model, remotes, dismissed, last, companion };
}

/** Records whether one saved Space is also paired as a Local Computer here.
 * @param {Model} model
 * @param {unknown} key
 * @param {unknown} value
 * @returns {Model}
 */
function setRemoteLocalComputer(model, key, value) {
  const remotes = model.remotes.map((entry) => {
    if (originKey(entry.url) !== key) return entry;
    const next = { ...entry };
    if (value === true) next.localComputer = true;
    else delete next.localComputer;
    return next;
  });
  return { ...model, remotes };
}

/**
 * Merges the Spaces an Account can open at one deployment root.
 *
 * The list is a directory, not an authority: an existing label stays, a Space
 * the User removed here stays removed, and a Space that left the catalog stops
 * being listed for that root, unless the shell still has to clean it up: a key
 * in `keep` stays listed until the next pass. Other roots are untouched.
 *
 * A SingleOrigin Hosted deployment answers its own catalog with its one
 * default Space, whose address is not a subdomain. `singleOrigin` (or the
 * response's own Space URL, or a saved SingleOrigin Space at `root`) keeps the
 * shell from inventing `default.<host>` and cleans any stale root or row.
 * @param {Model} model
 * @param {unknown} root
 * @param {unknown} spaces
 * @param {{ keep?: string[], singleOrigin?: boolean }} [options]
 * @returns {Model}
 */
function mergeCatalog(model, root, spaces, { keep = [], singleOrigin = false } = {}) {
  if (!Array.isArray(spaces)) return model;
  const canonicalRoot = normalizedRoot(root);
  if (canonicalRoot === null) return model;
  const singleOriginDeployment =
    singleOrigin ||
    isSingleOriginRoot(model, canonicalRoot) ||
    spaces.some(
      (space) =>
        typeof space?.address === "string" &&
        space.address.trim().toLowerCase() === "default" &&
        typeof space?.url === "string" &&
        originKey(space.url) === canonicalRoot,
    );
  if (singleOriginDeployment) {
    const remotes = model.remotes.filter((entry) => {
      if (entry?.addressMode === "subdomain") {
        const entryRoot =
          typeof entry.rootOrigin === "string" ? normalizedRoot(entry.rootOrigin) : null;
        if (entryRoot === canonicalRoot) return false;
      }
      return !(entry?.catalog === true && isDirectSubdomainOf(entry.url, canonicalRoot));
    });
    const hadRoots = Array.isArray(model.roots);
    const roots = hadRoots
      ? model.roots.filter((value) => normalizedRoot(value) !== canonicalRoot)
      : model.roots;
    let last = model.last;
    if (
      last !== null &&
      last !== LOCAL_KEY &&
      !remotes.some((entry) => originKey(entry.url) === last)
    ) {
      last = remotes.some((entry) => originKey(entry.url) === canonicalRoot) ? canonicalRoot : null;
    }
    const cleaned = { ...model, remotes, roots, last };
    const healed = /** @type {Model} */ (healModel(cleaned));
    const changed =
      healed !== cleaned ||
      remotes.length !== model.remotes.length ||
      (hadRoots && roots.length !== model.roots.length) ||
      last !== model.last;
    return changed ? healed : model;
  }
  /** @type {Map<string, { name: string, customDomain: boolean }>} */
  const wanted = new Map();
  for (const space of /** @type {Array<Record<string, any>>} */ (spaces)) {
    if (typeof space?.address !== "string" || space.address.trim() === "") return model;
    if (space.status !== undefined && space.status !== "active") continue;
    const address = space.address.trim().toLowerCase();
    // One DNS label, as the root's own address rules require.
    if (!HOSTNAME_LABEL.test(address)) return model;
    let key = null;
    let customDomain = false;
    if (typeof space.url === "string" && space.url.trim() !== "") {
      const candidateKey = originKey(space.url);
      if (candidateKey !== null && isCustomSpaceOrigin(candidateKey, canonicalRoot)) {
        // Never allow one deployment's catalog to hijack an origin that is
        // already saved as SingleOrigin, Direct, unstamped, or owned by
        // another deployment root.
        const ownedElsewhere = model.remotes.some((existing) => {
          if (originKey(existing.url) !== candidateKey) return false;
          if (existing.direct !== undefined || existing.addressMode !== "subdomain") return true;
          const existingRoot =
            typeof existing.rootOrigin === "string" ? normalizedRoot(existing.rootOrigin) : null;
          return existingRoot !== canonicalRoot;
        });
        if (ownedElsewhere) continue;
        key = candidateKey;
        customDomain = true;
      }
    }
    if (key === null) {
      let url;
      try {
        const base = new URL(canonicalRoot);
        url = `${base.protocol}//${address}.${base.host}/`;
      } catch {
        return model;
      }
      const subKey = originKey(url);
      if (subKey === null || !isDirectSubdomainOf(url, canonicalRoot)) return model;
      key = subKey;
    }
    wanted.set(key, {
      name: typeof space.name === "string" ? space.name.trim() : "",
      customDomain,
    });
  }
  const dismissed = model.dismissed ?? [];
  /** @type {RemoteEntry[]} */
  const remotes = [];
  /** @type {Set<string>} */
  const seen = new Set();
  for (const entry of model.remotes) {
    const key = originKey(entry.url);
    if (key === null) continue;
    const underRoot =
      isDirectSubdomainOf(entry.url, canonicalRoot) ||
      (entry.customDomain === true && normalizedRoot(entry.rootOrigin) === canonicalRoot);
    if (underRoot && entry.catalog === true && !wanted.has(key) && !keep.includes(key)) continue;
    if (wanted.has(key)) {
      seen.add(key);
      const meta = /** @type {{ name: string, customDomain: boolean }} */ (wanted.get(key));
      const copy = /** @type {RemoteEntry} */ ({
        ...entry,
        addressMode: "subdomain",
        rootOrigin: canonicalRoot,
      });
      if (meta.customDomain) copy.customDomain = true;
      else delete copy.customDomain;
      if (meta.name) copy.name = meta.name;
      remotes.push(copy);
    } else {
      remotes.push(entry);
    }
  }
  for (const [key, meta] of wanted) {
    if (seen.has(key) || dismissed.includes(key)) continue;
    /** @type {RemoteEntry} */
    const added = {
      url: `${key}/`,
      ...(meta.name ? { name: meta.name } : {}),
      catalog: true,
      addressMode: "subdomain",
      rootOrigin: canonicalRoot,
      ...(meta.customDomain ? { customDomain: true } : {}),
    };
    remotes.push(added);
  }
  const last =
    model.last === LOCAL_KEY && model.local
      ? LOCAL_KEY
      : model.last !== null && remotes.some((entry) => originKey(entry.url) === model.last)
        ? model.last
        : null;
  const roots = model.roots.includes(canonicalRoot) ? model.roots : [...model.roots, canonicalRoot];
  return { ...model, remotes, roots, last };
}

/**
 * Records the one Local Space, or clears it when `local` is null.
 * @param {Model} model
 * @param {{ localComputer?: boolean } | null | undefined} local
 * @returns {Model}
 */
function withLocal(model, local) {
  if (!local) {
    return { ...model, local: null, last: model.last === LOCAL_KEY ? null : model.last };
  }
  return {
    ...model,
    local: {
      localComputer: local.localComputer !== false,
    },
    last: LOCAL_KEY,
  };
}

/** Renames one Space, or restores its host when the label is empty.
 * @param {Model} model
 * @param {string} key
 * @param {unknown} label
 * @returns {Model}
 */
function rename(model, key, label) {
  const trimmed = String(label ?? "").trim();
  if (key === LOCAL_KEY) return model;
  const remotes = model.remotes.map((entry) => {
    if (originKey(entry.url) !== key) return entry;
    const next = { ...entry };
    if (trimmed) next.label = trimmed;
    else delete next.label;
    return next;
  });
  return { ...model, remotes };
}

/** The address the shell loads for one key, or null when the key names none.
 * @param {Model} model
 * @param {string} key
 */
function addressOf(model, key) {
  if (key === LOCAL_KEY) return null;
  const entry = model.remotes.find((candidate) => originKey(candidate.url) === key);
  return entry ? entry.url : null;
}

/** The label a Space shows: this computer's name, the Account name, or its host.
 * @param {unknown} url
 * @param {unknown} label
 * @param {unknown} [name]
 */
function spaceLabel(url, label, name) {
  const local = typeof label === "string" ? label.trim() : "";
  if (local) return local;
  const account = typeof name === "string" ? name.trim() : "";
  if (account) return account;
  try {
    return new URL(/** @type {string | URL} */ (url)).host;
  } catch {
    return String(url ?? "");
  }
}

/** The host a Space shows under its label.
 * @param {unknown} url
 */
function spaceHost(url) {
  try {
    return new URL(/** @type {string | URL} */ (url)).host;
  } catch {
    return "";
  }
}

/**
 * The rows the launcher and the picker draw, in record order: the Local Space
 * first when one is saved, then the remote Spaces.
 *
 * `state` carries what only the shell knows: the active key, each key's waiting
 * count, whether a key's session still reaches it, and the shell's Local
 * Computer view: `thisComputer` (this machine is joined to the Space) and
 * `computerOnline` (that Space's daemon is connected) maps keyed like `waiting`.
 * @param {Model} model
 * @param {SpaceListState} [state]
 * @returns {Array<Record<string, any>>}
 */
function spaceEntries(model, state = {}) {
  const waiting = state.waiting ?? {};
  const online = state.online ?? {};
  const thisComputer = state.thisComputer ?? {};
  const computerOnline = state.computerOnline ?? {};
  const entries = [];
  if (model.local) {
    entries.push({
      key: LOCAL_KEY,
      label: state.localLabel ?? "This computer",
      host: state.localHost ?? "",
      kind: "local",
      active: state.activeKey === LOCAL_KEY,
      waiting: waiting[LOCAL_KEY] ?? 0,
      online: online[LOCAL_KEY] !== false,
      // The Local Space is this computer by definition.
      thisComputer: true,
      computerOnline: computerOnline[LOCAL_KEY] === true,
    });
  }
  for (const entry of model.remotes) {
    const key = originKey(entry.url);
    if (key === null) continue;
    entries.push({
      key,
      label: spaceLabel(entry.url, entry.label, entry.name),
      host: spaceHost(entry.url),
      kind: "remote",
      active: state.activeKey === key,
      waiting: waiting[key] ?? 0,
      online: online[key] !== false,
      thisComputer: thisComputer[key] === true,
      computerOnline: computerOnline[key] === true,
    });
  }
  return entries;
}

/**
 * The Space to show after one is forgotten: the last choice, and otherwise the
 * first the list still holds. Null means the start page.
 * @param {Model} model
 */
function nextAfterRemoval(model) {
  if (model.last) return model.last;
  const first = model.remotes[0];
  return first ? originKey(first.url) : model.local ? LOCAL_KEY : null;
}

/**
 * The Space whose view to drop, given each live view's last use.
 *
 * The Space on screen and the bundled Local Space stay: one is in use, and the
 * other holds the page its own invitation opened. Null means nothing evicts.
 * @param {Array<{ key: string, lastUsed: number }>} live
 * @param {string | null} activeKey
 */
function evictionVictim(live, activeKey) {
  let victim = null;
  for (const { key, lastUsed } of live) {
    if (key === activeKey) continue;
    if (key === LOCAL_KEY) continue;
    if (!victim || lastUsed < victim.lastUsed) victim = { key, lastUsed };
  }
  return victim ? victim.key : null;
}

/**
 * Returns the address to remember after a page `url` proves, or null.
 *
 * A saved address settles to the page the Space actually serves: joining turns
 * the invitation into the Space's own page, and a loopback address may redirect
 * to the canonical `*.localhost` host. Either way one entry names where the
 * Space lives now, so the cookies and the sign-out go to the right origin. The
 * invitation itself is never remembered: it works once.
 * @param {Model} model
 * @param {unknown} url
 */
function settledRemoteUrl(model, url) {
  let next;
  try {
    next = new URL(/** @type {string | URL} */ (url));
  } catch {
    return null;
  }
  if (next.pathname === "/__auth") return null;
  if (next.pathname.startsWith("/invite")) return null;
  if (next.pathname.startsWith("/space-invite")) return null;
  const index = remoteIndexOf(model, next.href);
  if (index < 0) return null;
  const saved = new URL(model.remotes[index].url);
  if (saved.href === next.href) return null;
  // Two changes say where the Space lives: the same page served from the host
  // it redirects to, and the invitation a join turned into the Space itself.
  // Any other page is a route inside the Space, not its address.
  const samePage = saved.pathname === next.pathname && saved.search === next.search;
  const joined =
    (saved.pathname.startsWith("/invite") || saved.pathname.startsWith("/space-invite")) &&
    next.pathname === "/";
  return samePage || joined ? next.href : null;
}

/**
 * The deployment roots worth reading for one saved list.
 *
 * Only a root the browser reached is kept. Saved Spaces never imply one,
 * because an inferred origin could receive a Session from another port.
 * @param {Model} model
 */
function catalogRoots(model) {
  // Only an origin the browser actually recorded as a deployment root may
  // receive its Session. A root merely inferred from a saved Space can point
  // at another port on that host, and browser cookies ignore the port.
  return [...new Set(model.roots ?? [])];
}

module.exports = {
  LOCAL_KEY,
  COMPANION_DEFAULTS,
  DESKTOP_POWER_DEFAULTS,
  REMOTE_ACCESS_DEFAULTS,
  addressOf,
  canonicalRootLogin,
  canonicalLocalRedirect,
  catalogRoots,
  classifySpaceInput,
  customHandoffCandidate,
  customSpaceOriginsForRoot,
  defaultCompanionShortcut,
  desktopPowerConfig,
  emptyCompanion,
  emptyDesktopPower,
  emptyModel,
  emptyRemoteAccess,
  evictionVictim,
  extractConnectCode,
  healModel,
  isCustomSpaceOrigin,
  isDirectSubdomainOf,
  isLoopbackHost,
  isSingleOriginRoot,
  isSpaceToRootTarget,
  normalizeCompanionShortcut,
  normalizeExternalOrigin,
  normalizeDirectCaSha256,
  normalizeDirectRelayUrl,
  normalizeRelayUrl,
  nextAfterRemoval,
  normalizeRemoteUrl,
  originKey,
  readCompanion,
  readDesktopPower,
  readRemoteAccess,
  isDefaultDesktopPower,
  isSpaceCookie,
  isHostCookie,
  isConsolePath,
  isRootEntryPath,
  readModel,
  remoteAccessConfig,
  rememberedRemoteUrl,
  rename,
  hasOtherViewOnHost,
  savedRootFor,
  singleOriginRootFor,
  savedViews,
  rootHandoff,
  rootNavigationAllowed,
  rootReturnAllowed,
  serialize,
  setCompanion,
  setCompanionLastBot,
  setDesktopPower,
  setLocale,
  setTimeZone,
  setTheme,
  validTheme,
  setQuitOnClose,
  setKeepRunningNoticeSeen,
  setRemoteBootstrap,
  sameRemoteAccess,
  settledRemoteUrl,
  spaceEntries,
  spaceLabel,
  setRemoteLocalComputer,
  validateRemoteAccess,
  validateSpaceBootstrap,
  withRemoteAccess,
  withLocal,
  withRemote,
  withoutRemote,
  mergeCatalog,
  needsSpaceRestart,
  normalizedRoot,
};
