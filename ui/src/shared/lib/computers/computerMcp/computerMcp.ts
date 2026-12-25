// Computer-local MCP wording shared by Settings and the Bot panel: one state
// label per daemon state, one tool-count sentence, and the cleaner that keeps
// a daemon's internal configuration paths out of a User-facing refusal.
import type { Computer, McpServerState } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";

// The neutral phrase that takes the place of a daemon's configuration file
// name or machine path in a refusal. The daemon's own error text is English,
// so the replacement stays a neutral English noun phrase in both locales.
const MCP_CONFIGURATION_PHRASE = "the MCP configuration";

// Authoritative check for whether one Computer supports Computer-local MCP
// (an actively paired Local Computer, or a Worker-backed Hosted Computer).
export function supportsComputerMcp(computer: Computer, computeSupported: boolean): boolean {
  if (computer.kind === "local") return computer.paired !== false;
  if (computer.kind === "hosted") return computeSupported;
  return false;
}

export function mcpStateKey(state: McpServerState): MessageKey {
  if (state === "running") return "settings.computers.mcp.state.running";
  if (state === "failed") return "settings.computers.mcp.state.failed";
  return "settings.computers.mcp.state.idle";
}

export function mcpToolsLabel(toolCount: number | null | undefined): string {
  if (toolCount == null) return t("settings.computers.mcp.toolsUnknown");
  return t(
    toolCount === 1 ? "settings.computers.mcp.tools.one" : "settings.computers.mcp.tools.other",
    { count: toolCount },
  );
}

// Removes the daemon's configuration file names and machine paths from one
// refusal, so a User reads what failed without internal paths or file names.
export function cleanMcpError(error: string): string {
  const phrase = MCP_CONFIGURATION_PHRASE;
  const cleaned = error
    // The private-file hint names the exact path to chmod; drop the CLI hint.
    .replace(/\s*\(run\s+`chmod[^`]*`\)/gi, "")
    // "the Computer's mcp.json" reads as one possessive phrase, not a doubled noun.
    .replace(/\b(Computer['’]s)\s+`?mcp(?:-timeouts)?\.json`?/gi, `$1 MCP configuration`)
    // Any absolute, home-relative, Windows, or bracketed machine path.
    .replace(
      /(^|[\s("'`=])((?:[A-Za-z]:[\\/]|~[\\/]|\/|<[^<>]+>[\\/])[^\s"'`()<>]*)/g,
      (matched, lead: string, path: string) => {
        const trailing = path.match(/[.,;:]+$/)?.[0] ?? "";
        const body = trailing === "" ? path : path.slice(0, -trailing.length);
        return matched.slice(0, lead.length) + (body === "" ? "" : phrase) + trailing;
      },
    )
    // A bare file name that did not travel inside a path.
    .replace(/\b`?mcp(?:-timeouts)?\.json`?\b/gi, phrase)
    .replace(/\s+/g, " ")
    .trim();
  return cleaned === "" ? phrase : cleaned;
}

// The one sentence every surface shows for a refused Computer MCP
// configuration, with the daemon's reason cleaned of internal names.
export function mcpConfigErrorText(error: string): string {
  return t("settings.computers.mcp.configError", { error: cleanMcpError(error) });
}
