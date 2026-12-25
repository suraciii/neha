// Pure parser for Computer-local MCP snippets: Claude/Cursor/Neha `mcpServers`
// JSON blocks, single-server JSON objects, and raw `npx` / `uvx` / `node`
// command lines. Also recognizes pasted remote HTTP URLs so the Computer MCP
// form can point them back to Plugins, and lets Plugins → Manual add detect
// pasted local commands so it can route the user to their Personal Computer.
import type { ComputerMcpServerConfig } from "@/shared/api";

export interface ParsedRemoteUrlHint {
  name?: string;
  url: string;
}

export type ParsedMcpSnippet =
  | { kind: "empty" }
  | { kind: "servers"; servers: ComputerMcpServerConfig[]; remoteUrls: ParsedRemoteUrlHint[] }
  | { kind: "remote_only"; remoteUrls: ParsedRemoteUrlHint[] }
  | { kind: "invalid"; reason: "json" | "shape" | "command" };

const MAX_NAME_CHARS = 64;
const MAX_IDLE_TIMEOUT_SECS = 86_400;
const MAX_STARTUP_TIMEOUT_SECS = 300;
const MAX_CALL_TIMEOUT_SECS = 600;
const REMOTE_URL_RE = /^https?:\/\/\S+$/i;
const ENV_ASSIGNMENT_RE = /^[A-Za-z_][A-Za-z0-9_]*=(.*)$/;
const LOCAL_RUNNERS = new Set([
  "npx",
  "uvx",
  "uv",
  "bunx",
  "bun",
  "node",
  "python",
  "python3",
  "deno",
  "docker",
  "podman",
  "xcrun",
  "dsh",
  "pnpm",
  "npm",
  "yarn",
  "cargo",
  "go",
]);
const PACKAGE_RUNNERS = new Set(["npx", "uvx", "bunx", "pnpm", "npm", "yarn"]);
const RUNNER_SUBCOMMANDS = new Set(["dlx", "exec", "run", "tool", "x"]);
const RUNNER_VALUE_FLAGS = new Set([
  "-p",
  "--package",
  "--from",
  "--with",
  "--python",
  "-C",
  "--dir",
]);

function stripCodeFence(raw: string): string {
  const trimmed = raw.trim();
  const multi = trimmed.match(/^```[a-zA-Z0-9_-]*\r?\n([\s\S]*?)\r?\n```$/);
  if (multi) return (multi[1] ?? "").trim();
  // Single-line inputs (such as `<input>`) strip newlines on paste, collapsing
  // fenced blocks into ```json { ... } ``` or ```npx -y ...```. Restrict the
  // optional inline language tag to known fence tags so bare ```npx ...```
  // never eats the command word itself.
  const inlineTagged = trimmed.match(
    /^```(?:jsonc?|sh|bash|zsh|shell|cmd|powershell|ps1|txt|text)\s+([\s\S]*?)\s*```$/i,
  );
  if (inlineTagged) return (inlineTagged[1] ?? "").trim();
  const inlineBare = trimmed.match(/^```\s*([\s\S]*?)\s*```$/);
  return inlineBare ? (inlineBare[1] ?? "").trim() : trimmed;
}

/**
 * Strips JSONC comments (`//`, `/* ... *\/`) and trailing commas outside
 * double-quoted strings so Cursor / VS Code snippets parse reliably.
 */
function normalizeJsonc(input: string): string {
  let noComments = "";
  let inString = false;
  let escaped = false;
  for (let index = 0; index < input.length; index += 1) {
    const ch = input[index] ?? "";
    const next = input[index + 1] ?? "";
    if (inString) {
      noComments += ch;
      if (escaped) {
        escaped = false;
      } else if (ch === "\\") {
        escaped = true;
      } else if (ch === '"') {
        inString = false;
      }
      continue;
    }
    if (ch === '"') {
      inString = true;
      noComments += ch;
      continue;
    }
    if (ch === "/" && next === "/") {
      index += 2;
      while (index < input.length && input[index] !== "\n") index += 1;
      if (index < input.length) noComments += "\n";
      continue;
    }
    if (ch === "/" && next === "*") {
      index += 2;
      while (index + 1 < input.length && !(input[index] === "*" && input[index + 1] === "/")) {
        index += 1;
      }
      index += 1;
      continue;
    }
    noComments += ch;
  }

  // Remove trailing commas immediately before `}` or `]` outside strings.
  let out = "";
  inString = false;
  escaped = false;
  for (let index = 0; index < noComments.length; index += 1) {
    const ch = noComments[index] ?? "";
    if (inString) {
      out += ch;
      if (escaped) escaped = false;
      else if (ch === "\\") escaped = true;
      else if (ch === '"') inString = false;
      continue;
    }
    if (ch === '"') {
      inString = true;
      out += ch;
      continue;
    }
    if (ch === ",") {
      let lookahead = index + 1;
      while (lookahead < noComments.length && /\s/.test(noComments[lookahead] ?? "")) {
        lookahead += 1;
      }
      const closer = noComments[lookahead];
      if (closer === "}" || closer === "]") continue;
    }
    out += ch;
  }
  return out;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Normalizes any string into a valid Computer MCP server name (1..=64 chars). */
export function sanitizeMcpServerName(raw: string, fallback = "mcp-server"): string {
  const cleaned = raw
    .trim()
    .toLowerCase()
    .replace(/^@/, "")
    .replace(/[\\/\s:]+/g, "-")
    .replace(/[^a-z0-9._-]+/g, "-")
    .replace(/-{2,}/g, "-")
    .replace(/^[^a-z0-9]+/, "")
    .replace(/[-_.]+$/, "");
  const chosen = cleaned === "" ? fallback : cleaned;
  return chosen.slice(0, MAX_NAME_CHARS);
}

function commandBasename(command: string): string {
  const parts = command.replace(/\\/g, "/").split("/");
  const base = parts[parts.length - 1] ?? command;
  return base.replace(/\.(exe|cmd|bat|sh|js|mjs|cjs|ts|py)$/i, "");
}

function packageNameCandidate(arg: string): string {
  // Strip `@version` tag at the end (preserving a leading npm scope `@scope/pkg`).
  const withoutVersion = arg.replace(/^(@[^/]+\/[^@]+|[^@]+)@.+$/, "$1");
  // Drop generic prefixes like `@modelcontextprotocol/server-` or `@playwright/`.
  const parts = withoutVersion.split("/");
  const leaf = parts[parts.length - 1] ?? withoutVersion;
  const scope = parts.length > 1 ? (parts[0] ?? "").replace(/^@/, "") : "";
  if (leaf === "mcp" && scope !== "") return `${scope}-mcp`;
  return leaf.replace(/^server-/, "") || leaf;
}

/** Derives a readable default server name from a command and its arguments. */
export function deriveMcpServerName(command: string, args: string[]): string {
  const base = commandBasename(command).toLowerCase();
  if (PACKAGE_RUNNERS.has(base)) {
    for (let index = 0; index < args.length; index += 1) {
      const token = args[index] ?? "";
      if (token === "--") continue;
      if (RUNNER_VALUE_FLAGS.has(token)) {
        if (token === "-p" || token === "--package" || token === "--from") {
          const pkg = args[index + 1];
          if (pkg) return sanitizeMcpServerName(packageNameCandidate(pkg));
        }
        index += 1;
        continue;
      }
      if (token.startsWith("-")) continue;
      if (RUNNER_SUBCOMMANDS.has(token.toLowerCase())) continue;
      return sanitizeMcpServerName(packageNameCandidate(token));
    }
  }
  if (
    base === "node" ||
    base === "python" ||
    base === "python3" ||
    base === "deno" ||
    base === "bun"
  ) {
    const script = args.find((token) => !token.startsWith("-") && token.trim() !== "");
    if (script) return sanitizeMcpServerName(commandBasename(script));
  }
  if (base === "uv") {
    const target = args.find(
      (token) => !token.startsWith("-") && !RUNNER_SUBCOMMANDS.has(token.toLowerCase()),
    );
    if (target) return sanitizeMcpServerName(packageNameCandidate(target));
  }
  return sanitizeMcpServerName(base || "mcp-server");
}

function remoteUrlFromObject(entry: Record<string, unknown>): string | null {
  for (const key of ["url", "serverUrl", "httpUrl", "endpoint"]) {
    const value = entry[key];
    if (typeof value === "string" && REMOTE_URL_RE.test(value.trim())) {
      return value.trim();
    }
  }
  return null;
}

function boundedTimeout(value: unknown, max: number): number | undefined {
  if (typeof value !== "number" || !Number.isFinite(value)) return undefined;
  const floored = Math.floor(value);
  if (floored < 1 || floored > max) return undefined;
  return floored;
}

function parseServerEntry(
  rawName: string | null,
  entry: Record<string, unknown>,
): { server?: ComputerMcpServerConfig; remote?: ParsedRemoteUrlHint } | null {
  const commandRaw = entry.command;
  if (typeof commandRaw === "string" && commandRaw.trim() !== "") {
    const command = commandRaw.trim();
    const args = Array.isArray(entry.args)
      ? entry.args.filter((item): item is string => typeof item === "string")
      : [];
    const env: Record<string, string> = {};
    if (isRecord(entry.env)) {
      for (const [key, value] of Object.entries(entry.env)) {
        const trimmedKey = key.trim();
        if (trimmedKey === "") continue;
        if (typeof value === "string") env[trimmedKey] = value;
        else if (typeof value === "number" || typeof value === "boolean") {
          env[trimmedKey] = String(value);
        }
      }
    }
    const nameFromField =
      typeof entry.name === "string" && entry.name.trim() !== "" ? entry.name : null;
    const name = sanitizeMcpServerName(
      rawName ?? nameFromField ?? deriveMcpServerName(command, args),
    );
    const server: ComputerMcpServerConfig = { name, command };
    if (args.length > 0) server.args = args;
    if (Object.keys(env).length > 0) server.env = env;
    if (typeof entry.cwd === "string" && entry.cwd.trim() !== "") {
      server.cwd = entry.cwd.trim();
    }
    const idle = boundedTimeout(entry.idle_timeout_secs, MAX_IDLE_TIMEOUT_SECS);
    const startup = boundedTimeout(entry.startup_timeout_secs, MAX_STARTUP_TIMEOUT_SECS);
    const call = boundedTimeout(entry.call_timeout_secs, MAX_CALL_TIMEOUT_SECS);
    if (idle !== undefined) server.idle_timeout_secs = idle;
    if (startup !== undefined) server.startup_timeout_secs = startup;
    if (call !== undefined) server.call_timeout_secs = call;
    return { server };
  }
  const url = remoteUrlFromObject(entry);
  if (url !== null) {
    const hint: ParsedRemoteUrlHint = { url };
    if (rawName !== null && rawName.trim() !== "") hint.name = rawName.trim();
    else if (typeof entry.name === "string" && entry.name.trim() !== "") {
      hint.name = entry.name.trim();
    }
    return { remote: hint };
  }
  return null;
}

function deduplicateNames(servers: ComputerMcpServerConfig[]): ComputerMcpServerConfig[] {
  const seen = new Set<string>();
  return servers.map((server) => {
    let candidate = server.name;
    let suffix = 2;
    while (seen.has(candidate)) {
      const tag = `-${suffix}`;
      candidate = `${server.name.slice(0, MAX_NAME_CHARS - tag.length)}${tag}`;
      suffix += 1;
    }
    seen.add(candidate);
    return candidate === server.name ? server : { ...server, name: candidate };
  });
}

function parseJsonObject(parsed: Record<string, unknown>): ParsedMcpSnippet {
  const servers: ComputerMcpServerConfig[] = [];
  const remoteUrls: ParsedRemoteUrlHint[] = [];

  const mapContainer = isRecord(parsed.mcpServers)
    ? parsed.mcpServers
    : isRecord(parsed.servers)
      ? parsed.servers
      : null;

  if (mapContainer !== null) {
    for (const [key, value] of Object.entries(mapContainer)) {
      if (!isRecord(value)) continue;
      const entry = parseServerEntry(key, value);
      if (entry?.server) servers.push(entry.server);
      if (entry?.remote) remoteUrls.push(entry.remote);
    }
  } else if (typeof parsed.command === "string" || remoteUrlFromObject(parsed) !== null) {
    const entry = parseServerEntry(null, parsed);
    if (entry?.server) servers.push(entry.server);
    if (entry?.remote) remoteUrls.push(entry.remote);
  } else {
    // Bare map of `{ "playwright": { "command": ... }, ... }`.
    const entries = Object.entries(parsed);
    const looksLikeServerMap =
      entries.length > 0 &&
      entries.every(
        ([, value]) =>
          isRecord(value) &&
          (typeof value.command === "string" || remoteUrlFromObject(value) !== null),
      );
    if (looksLikeServerMap) {
      for (const [key, value] of entries) {
        if (!isRecord(value)) continue;
        const entry = parseServerEntry(key, value);
        if (entry?.server) servers.push(entry.server);
        if (entry?.remote) remoteUrls.push(entry.remote);
      }
    }
  }

  if (servers.length > 0) {
    return { kind: "servers", servers: deduplicateNames(servers), remoteUrls };
  }
  if (remoteUrls.length > 0) {
    return { kind: "remote_only", remoteUrls };
  }
  return { kind: "invalid", reason: "shape" };
}

/** Splits one shell command line respecting single quotes, double quotes, and escapes. */
function tokenizeCommandLine(input: string): string[] | null {
  const tokens: string[] = [];
  let current = "";
  let inToken = false;
  let quote: "'" | '"' | null = null;
  for (let index = 0; index < input.length; index += 1) {
    const ch = input[index] ?? "";
    if (quote !== null) {
      if (ch === quote) {
        quote = null;
      } else if (quote === '"' && ch === "\\" && index + 1 < input.length) {
        index += 1;
        current += input[index] ?? "";
      } else {
        current += ch;
      }
      continue;
    }
    if (ch === "'" || ch === '"') {
      quote = ch;
      inToken = true;
      continue;
    }
    if (ch === "\\" && index + 1 < input.length) {
      const next = input[index + 1] ?? "";
      // Only treat backslash as an escape before whitespace, quotes, or another
      // backslash so unquoted Windows paths like `C:\Users\ada\mcp.exe` stay intact.
      if (/\s/.test(next) || next === "'" || next === '"' || next === "\\") {
        index += 1;
        current += next;
        inToken = true;
        continue;
      }
    }
    if (/\s/.test(ch)) {
      if (inToken) {
        tokens.push(current);
        current = "";
        inToken = false;
      }
      continue;
    }
    current += ch;
    inToken = true;
  }
  if (quote !== null) return null;
  if (inToken) tokens.push(current);
  return tokens;
}

function parseClaudeMcpAdd(tokens: string[]): ParsedMcpSnippet | null {
  if (
    tokens.length < 4 ||
    commandBasename(tokens[0] ?? "").toLowerCase() !== "claude" ||
    tokens[1] !== "mcp" ||
    tokens[2] !== "add"
  ) {
    return null;
  }
  let transport: string | null = null;
  const env: Record<string, string> = {};
  const positionals: string[] = [];
  let commandTokens: string[] | null = null;
  for (let index = 3; index < tokens.length; index += 1) {
    const token = tokens[index] ?? "";
    if (token === "--") {
      commandTokens = tokens.slice(index + 1);
      break;
    }
    if (token === "-t" || token === "--transport") {
      transport = (tokens[index + 1] ?? "").toLowerCase();
      index += 1;
      continue;
    }
    if (token.startsWith("--transport=")) {
      transport = token.slice("--transport=".length).toLowerCase();
      continue;
    }
    if (token === "-s" || token === "--scope" || token === "-H" || token === "--header") {
      index += 1;
      continue;
    }
    if (
      token.startsWith("--scope=") ||
      token.startsWith("--header=") ||
      token.startsWith("--client-") ||
      token === "--callback-port"
    ) {
      if (!token.includes("=")) index += 1;
      continue;
    }
    if (token === "-e" || token === "--env") {
      const pair = tokens[index + 1] ?? "";
      const eq = pair.indexOf("=");
      if (eq > 0) env[pair.slice(0, eq)] = pair.slice(eq + 1);
      index += 1;
      continue;
    }
    if (token.startsWith("--env=")) {
      const pair = token.slice("--env=".length);
      const eq = pair.indexOf("=");
      if (eq > 0) env[pair.slice(0, eq)] = pair.slice(eq + 1);
      continue;
    }
    if (token.startsWith("-")) continue;
    positionals.push(token);
    // In `claude mcp add <name> <command> [args...]` without `--`, every token
    // from `<command>` onward belongs to the child command verbatim so flags
    // like `-y`, `-m`, `--rm`, or child `-e` are never stripped.
    if (
      positionals.length === 2 &&
      transport !== "http" &&
      transport !== "sse" &&
      !REMOTE_URL_RE.test(token)
    ) {
      commandTokens = tokens.slice(index);
      break;
    }
  }
  const rawName = positionals[0];
  if (!rawName) return { kind: "invalid", reason: "command" };
  const target = positionals[1];
  if (
    transport === "http" ||
    transport === "sse" ||
    (commandTokens === null && target !== undefined && REMOTE_URL_RE.test(target))
  ) {
    const remoteUrl = target && REMOTE_URL_RE.test(target) ? target : null;
    if (remoteUrl !== null) {
      return { kind: "remote_only", remoteUrls: [{ name: rawName, url: remoteUrl }] };
    }
    return { kind: "invalid", reason: "command" };
  }
  const rest = commandTokens ?? positionals.slice(1);
  if (rest.length === 0) return { kind: "invalid", reason: "command" };
  let start = 0;
  if (rest[start] === "env") start += 1;
  while (start < rest.length) {
    const token = rest[start] ?? "";
    if (!ENV_ASSIGNMENT_RE.test(token)) break;
    const eq = token.indexOf("=");
    env[token.slice(0, eq)] = token.slice(eq + 1);
    start += 1;
  }
  const command = rest[start];
  if (!command || REMOTE_URL_RE.test(command)) {
    return { kind: "invalid", reason: "command" };
  }
  const args = rest.slice(start + 1);
  const server: ComputerMcpServerConfig = {
    name: sanitizeMcpServerName(rawName),
    command,
  };
  if (args.length > 0) server.args = args;
  if (Object.keys(env).length > 0) server.env = env;
  return { kind: "servers", servers: [server], remoteUrls: [] };
}

function parseCommandLine(raw: string): ParsedMcpSnippet {
  // Collapse shell line continuations (`\` + newline) and trim optional `$ ` prompt.
  const normalized = raw
    .replace(/\\\r?\n/g, " ")
    .trim()
    .replace(/^\$\s+/, "");
  if (normalized === "" || /[\r\n]/.test(normalized)) {
    return { kind: "invalid", reason: "command" };
  }
  const tokens = tokenizeCommandLine(normalized);
  if (tokens === null || tokens.length === 0) {
    return { kind: "invalid", reason: "command" };
  }
  const claudeParsed = parseClaudeMcpAdd(tokens);
  if (claudeParsed !== null) return claudeParsed;

  const env: Record<string, string> = {};
  let start = 0;
  if (tokens[start] === "env") start += 1;
  while (start < tokens.length) {
    const token = tokens[start] ?? "";
    const match = token.match(ENV_ASSIGNMENT_RE);
    if (!match) break;
    const eq = token.indexOf("=");
    env[token.slice(0, eq)] = token.slice(eq + 1);
    start += 1;
  }
  const command = tokens[start];
  if (!command || REMOTE_URL_RE.test(command)) {
    return { kind: "invalid", reason: "command" };
  }
  const args = tokens.slice(start + 1);
  const name = deriveMcpServerName(command, args);
  const server: ComputerMcpServerConfig = { name, command };
  if (args.length > 0) server.args = args;
  if (Object.keys(env).length > 0) server.env = env;
  return { kind: "servers", servers: [server], remoteUrls: [] };
}

/**
 * Parses a pasted MCP configuration snippet into Computer-local server entries,
 * remote URL hints, or a structured validation failure.
 */
export function parseMcpSnippet(raw: string): ParsedMcpSnippet {
  const cleaned = stripCodeFence(raw);
  if (cleaned === "") return { kind: "empty" };
  if (REMOTE_URL_RE.test(cleaned)) {
    return { kind: "remote_only", remoteUrls: [{ url: cleaned }] };
  }

  // Strip leading JSONC comments before deciding whether the snippet is JSON.
  const jsonCandidate = normalizeJsonc(cleaned).trim();
  const looksLikeJson = jsonCandidate.startsWith("{") || /^"[^"]+"\s*:\s*\{/.test(jsonCandidate);
  if (looksLikeJson) {
    const wrapped = jsonCandidate.startsWith("{")
      ? jsonCandidate
      : `{${jsonCandidate.replace(/,\s*$/, "")}}`;
    try {
      const parsed: unknown = JSON.parse(wrapped);
      if (!isRecord(parsed)) return { kind: "invalid", reason: "shape" };
      return parseJsonObject(parsed);
    } catch {
      return { kind: "invalid", reason: "json" };
    }
  }

  return parseCommandLine(cleaned);
}

/**
 * Returns the parsed local MCP snippet when input pasted into the remote MCP
 * URL field clearly represents a local `stdio` command or `mcpServers` JSON,
 * rather than a remote HTTPS URL or partial domain name.
 */
export function detectLocalMcpInput(
  raw: string,
): { servers: ComputerMcpServerConfig[]; remoteUrls: ParsedRemoteUrlHint[] } | null {
  const cleaned = stripCodeFence(raw);
  if (cleaned === "" || REMOTE_URL_RE.test(cleaned)) return null;

  const jsonCandidate = normalizeJsonc(cleaned).trim();
  const looksLikeJson = jsonCandidate.startsWith("{") || /^"[^"]+"\s*:\s*\{/.test(jsonCandidate);
  if (looksLikeJson) {
    const parsed = parseMcpSnippet(cleaned);
    return parsed.kind === "servers"
      ? { servers: parsed.servers, remoteUrls: parsed.remoteUrls }
      : null;
  }

  // Only trigger on command lines that include a recognized local runner or
  // explicit executable path with arguments, never on bare hostnames.
  const parsed = parseCommandLine(cleaned);
  if (parsed.kind !== "servers") return null;
  const first = parsed.servers[0];
  if (!first) return null;
  const base = commandBasename(first.command).toLowerCase();
  const hasPath =
    first.command.startsWith("/") ||
    first.command.startsWith("./") ||
    /^[A-Za-z]:[\\/]/.test(first.command);
  const hasArgs = (first.args?.length ?? 0) > 0;
  // `claude mcp add <name> -- <cmd>` already proves local stdio intent.
  const isClaudeStdio = /^\s*(?:\$\s+)?claude\s+mcp\s+add\b/i.test(cleaned);
  if (isClaudeStdio) return { servers: parsed.servers, remoteUrls: [] };
  if (!LOCAL_RUNNERS.has(base) && !(hasPath && hasArgs)) return null;
  if (LOCAL_RUNNERS.has(base) && !hasArgs) return null;
  return { servers: parsed.servers, remoteUrls: [] };
}
