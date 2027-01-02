// The action targets an `action` Card or a deep link can name. Every target
// is a fixed kind the client knows how to navigate to; a URL, a raw path, or
// any field outside the contract's whitelist is refused outright.
import { isEntityId } from "@/shared/lib/primitives";

export const ACTION_SETTINGS_SECTIONS = [
  "preferences",
  "models",
  "computers",
  "channels",
  "approvals",
  "usage",
  "vault",
  "account",
  "general",
  "members",
  "labs",
] as const;

export type ActionSettingsSection = (typeof ACTION_SETTINGS_SECTIONS)[number];

export type ActionTarget =
  | {
      kind: "settings";
      section: ActionSettingsSection;
      add?: true;
      computer_id?: string;
    }
  | { kind: "remote_access" }
  | { kind: "plugins"; tab: "discover" | "added" }
  | { kind: "plugins"; plugin: string }
  | { kind: "plugins"; add_url: string; name?: string }
  | { kind: "automations" }
  | { kind: "board"; board_id: string; open: "view" | "share" }
  | { kind: "group"; group_id: string; open: "view" | "members" };

// Control, zero-width, and bidi characters: a plugin name carrying one could
// reorder or hide the words around it, so the parser refuses it. This matches
// the record's `is_unprintable_character`; ordinary internal spaces stay.
function isUnprintable(codepoint: number): boolean {
  return (
    codepoint <= 0x1f ||
    (codepoint >= 0x7f && codepoint <= 0x9f) ||
    (codepoint >= 0x200b && codepoint <= 0x200f) ||
    (codepoint >= 0x202a && codepoint <= 0x202e) ||
    (codepoint >= 0x2060 && codepoint <= 0x206f) ||
    codepoint === 0xfeff ||
    codepoint === 0x61c
  );
}

function hasUnprintable(value: string): boolean {
  for (const character of value) {
    if (isUnprintable(character.codePointAt(0) ?? 0)) return true;
  }
  return false;
}

const MAX_PLUGIN_LENGTH = 80;
const MAX_CONVERSATION_URL_BYTES = 512;
// JavaScript's `\s` covers Rust's `char::is_whitespace` set; the C1 rest
// (for example U+0085) is a control character that `hasUnprintable` refuses.
const URL_WHITESPACE = /\s/u;
const DNS_LABEL = /^[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?$/;

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function isUuid(value: unknown): value is string {
  return isEntityId(value);
}

function containsNull(value: unknown): boolean {
  if (value === null) return true;
  if (Array.isArray(value)) return value.some(containsNull);
  if (typeof value === "object" && value !== null) {
    return Object.values(value as Record<string, unknown>).some(containsNull);
  }
  return false;
}

function isSettingsSection(value: unknown): value is ActionSettingsSection {
  return (
    typeof value === "string" && (ACTION_SETTINGS_SECTIONS as readonly string[]).includes(value)
  );
}

// A plugin target is a short, printable name the Space can resolve either as
// an installed plugin or a built-in package.
export function readablePluginTarget(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  if (trimmed === "" || Array.from(trimmed).length > MAX_PLUGIN_LENGTH) return null;
  if (hasUnprintable(trimmed)) return null;
  return trimmed;
}

function isUsablePort(value: string): boolean {
  if (value === "" || value.length > 5 || !/^\d+$/.test(value)) return false;
  const port = Number(value);
  return port > 0 && port <= 65535;
}

// The record's `McpServerAdded::valid_conversation_url`. The URL constructor
// owns address syntax, including IPv6; the checks around it mirror the
// record's extra limits: https or loopback http, a DNS host, and no query,
// fragment, userinfo, whitespace, control, or bidi spoofing. Userinfo is
// refused in the authority only, so a path may still name an `@org`.
function readableConversationUrl(value: unknown): string | null {
  if (typeof value !== "string" || value === "") return null;
  if (new TextEncoder().encode(value).length > MAX_CONVERSATION_URL_BYTES) return null;
  if (/[?#\\]/.test(value) || URL_WHITESPACE.test(value) || hasUnprintable(value)) return null;

  const scheme = value.startsWith("https://")
    ? "https"
    : value.startsWith("http://")
      ? "http"
      : null;
  if (scheme === null) return null;
  const rest = value.slice(scheme.length + "://".length);
  const authority = rest.split(/[/?#]/, 1)[0] ?? "";
  if (authority === "" || authority.includes("@")) return null;

  let host = authority;
  let port: string | undefined;
  if (authority.startsWith("[")) {
    const close = authority.indexOf("]");
    if (close < 0) return null;
    host = authority.slice(1, close);
    const after = authority.slice(close + 1);
    if (after !== "") {
      if (!after.startsWith(":")) return null;
      port = after.slice(1);
    }
  } else {
    const colon = authority.lastIndexOf(":");
    if (colon >= 0) {
      host = authority.slice(0, colon);
      port = authority.slice(colon + 1);
    }
  }
  if (host === "" || (port !== undefined && !isUsablePort(port))) return null;
  const loopback = host === "localhost" || host === "127.0.0.1" || host === "::1";
  if (scheme === "http" && !loopback) return null;
  if (!host.includes(":") && !host.split(".").every((label) => DNS_LABEL.test(label))) return null;

  try {
    if (new URL(value).protocol !== `${scheme}:`) return null;
  } catch {
    return null;
  }
  return value;
}

function exactKeys(value: Record<string, unknown>, allowed: readonly string[]): boolean {
  return Object.keys(value).every((key) => allowed.includes(key));
}

function parseSettings(value: Record<string, unknown>): ActionTarget | null {
  if (!exactKeys(value, ["kind", "section", "add", "computer_id"])) return null;
  if (!isSettingsSection(value.section)) return null;
  if (value.add !== undefined) {
    if (value.add !== true || value.section !== "computers") return null;
    if (value.computer_id !== undefined) return null;
    return { kind: "settings", section: value.section, add: true };
  }
  if (value.computer_id !== undefined) {
    if (value.section !== "computers" || !isUuid(value.computer_id)) return null;
    return { kind: "settings", section: value.section, computer_id: value.computer_id };
  }
  return { kind: "settings", section: value.section };
}

function parsePlugins(value: Record<string, unknown>): ActionTarget | null {
  const hasTab = "tab" in value;
  const hasPlugin = "plugin" in value;
  const hasAddUrl = "add_url" in value;
  if (Number(hasTab) + Number(hasPlugin) + Number(hasAddUrl) !== 1) return null;
  if (hasTab) {
    if (!exactKeys(value, ["kind", "tab"])) return null;
    if (value.tab !== "discover" && value.tab !== "added") return null;
    return { kind: "plugins", tab: value.tab };
  }
  if (hasPlugin) {
    if (!exactKeys(value, ["kind", "plugin"])) return null;
    const plugin = readablePluginTarget(value.plugin);
    if (plugin === null) return null;
    return { kind: "plugins", plugin };
  }
  if (!exactKeys(value, ["kind", "add_url", "name"])) return null;
  const add_url = readableConversationUrl(value.add_url);
  if (add_url === null) return null;
  if (value.name === undefined) return { kind: "plugins", add_url };
  const name = readablePluginTarget(value.name);
  if (name === null) return null;
  return { kind: "plugins", add_url, name };
}

function parseBoard(value: Record<string, unknown>): ActionTarget | null {
  if (!exactKeys(value, ["kind", "board_id", "open"])) return null;
  if (!isUuid(value.board_id)) return null;
  const open = value.open === undefined ? "view" : value.open;
  if (open !== "view" && open !== "share") return null;
  return { kind: "board", board_id: value.board_id, open };
}

function parseGroup(value: Record<string, unknown>): ActionTarget | null {
  if (!exactKeys(value, ["kind", "group_id", "open"])) return null;
  if (!isUuid(value.group_id)) return null;
  const open = value.open === undefined ? "view" : value.open;
  if (open !== "view" && open !== "members") return null;
  return { kind: "group", group_id: value.group_id, open };
}

// The strict JSON shape a Card's `target` field or a deep link names, or null
// when anything outside the contract appears.
export function parseActionTarget(value: unknown): ActionTarget | null {
  if (!isPlainObject(value) || containsNull(value)) return null;
  const kind = value.kind;
  if (kind === "settings") return parseSettings(value);
  if (kind === "remote_access") {
    return exactKeys(value, ["kind"]) ? { kind: "remote_access" } : null;
  }
  if (kind === "plugins") return parsePlugins(value);
  if (kind === "automations") {
    return exactKeys(value, ["kind"]) ? { kind: "automations" } : null;
  }
  if (kind === "board") return parseBoard(value);
  if (kind === "group") return parseGroup(value);
  return null;
}

// The compact textual spelling a chat channel and a startup URL carry, e.g.
// `settings:models`, `plugins:added`, `plugin:gmail`, `board:<id>:share`.
export function parseActionDsl(dsl: string): ActionTarget | null {
  if (typeof dsl !== "string") return null;
  const value = dsl.trim();
  if (value === "" || hasUnprintable(value)) return null;
  if (value === "remote_access") return { kind: "remote_access" };
  if (value === "automations") return { kind: "automations" };
  if (value.startsWith("settings:")) {
    const parts = value.split(":");
    if (parts.length === 2) {
      const section = parts[1];
      return isSettingsSection(section) ? { kind: "settings", section } : null;
    }
    if (parts.length === 3 && parts[1] === "computers") {
      if (parts[2] === "add") return { kind: "settings", section: "computers", add: true };
      if (isUuid(parts[2])) {
        return { kind: "settings", section: "computers", computer_id: parts[2] };
      }
    }
    return null;
  }
  if (value === "plugins:discover" || value === "plugins:added") {
    return { kind: "plugins", tab: value === "plugins:discover" ? "discover" : "added" };
  }
  if (value.startsWith("plugin:")) {
    const plugin = readablePluginTarget(value.slice("plugin:".length));
    return plugin === null ? null : { kind: "plugins", plugin };
  }
  if (value.startsWith("board:")) {
    const parts = value.split(":");
    if (parts.length !== 2 && parts.length !== 3) return null;
    if (!isUuid(parts[1])) return null;
    if (parts.length === 2) return { kind: "board", board_id: parts[1], open: "view" };
    if (parts[2] !== "share") return null;
    return { kind: "board", board_id: parts[1], open: "share" };
  }
  if (value.startsWith("group:")) {
    const parts = value.split(":");
    if (parts.length !== 2 && parts.length !== 3) return null;
    if (!isUuid(parts[1])) return null;
    if (parts.length === 2) return { kind: "group", group_id: parts[1], open: "view" };
    if (parts[2] !== "members") return null;
    return { kind: "group", group_id: parts[1], open: "members" };
  }
  return null;
}
