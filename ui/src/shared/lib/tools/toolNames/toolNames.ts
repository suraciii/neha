// The one display vocabulary for the built-in tools.
//
// A tool's identifier is machine data: an action row, an Approval Card, the
// waiting line, and the lasting-scope sentence all name the same tool, so one
// map translates it for the User. A tool an MCP server owns keeps the name the
// server chose, with its control and bidi characters escaped: it is external
// text, not a built-in name.
import { type MessageKey, t } from "@/shared/i18n";
import { escapeControls } from "@/shared/lib/format";

// Every built-in tool a User can see in a card or a Run. The identifiers match
// the Space's own tool constants; a name missing here is either a record tool
// the client folds away or an external tool that keeps its own name.
const BUILT_IN_TOOLS: Record<string, MessageKey> = {
  shell: "tool.shell",
  process_start: "tool.processStart",
  process_read: "tool.processRead",
  process_write: "tool.processWrite",
  process_stop: "tool.processStop",
  process_list: "tool.processList",
  read_file: "tool.readFile",
  write_file: "tool.writeFile",
  edit_file: "tool.editFile",
  list_files: "tool.listFiles",
  list_computers: "tool.listComputers",
  transfer_file: "tool.transferFile",
  run_skill_script: "tool.runSkillScript",
  screenshot: "tool.screenshot",
  screen_act: "tool.screenAct",
  // Screen tools retired from the active set still appear in older rules and
  // records, so their identifiers keep a readable name.
  left_click: "tool.leftClick",
  right_click: "tool.rightClick",
  double_click: "tool.doubleClick",
  triple_click: "tool.tripleClick",
  left_click_drag: "tool.leftClickDrag",
  mouse_move: "tool.mouseMove",
  scroll: "tool.scroll",
  left_mouse_down: "tool.leftMouseDown",
  left_mouse_up: "tool.leftMouseUp",
  type: "tool.type",
  key: "tool.key",
  cursor_position: "tool.cursorPosition",
  wait: "tool.wait",
  space_list_bots: "tool.spaceListBots",
  space_list_computers: "tool.spaceListComputers",
  space_list_groups: "tool.spaceListGroups",
  space_list_boards: "tool.spaceListBoards",
  space_read_board: "tool.spaceReadBoard",
  space_read_context: "tool.spaceReadContext",
  space_list_capabilities: "tool.spaceListCapabilities",
  space_info: "tool.spaceInfo",
  space_install_mcp_url: "tool.spaceInstallMcpUrl",
  space_create_bot: "tool.spaceCreateBot",
  space_update_bot: "tool.spaceUpdateBot",
  space_delete_bot: "tool.spaceDeleteBot",
  space_create_group: "tool.spaceCreateGroup",
  space_update_group: "tool.spaceUpdateGroup",
  space_add_group_member: "tool.spaceAddGroupMember",
  space_remove_group_member: "tool.spaceRemoveGroupMember",
  space_set_group_grant: "tool.spaceSetGroupGrant",
  space_revoke_group_grant: "tool.spaceRevokeGroupGrant",
  space_subscribe_group_bot: "tool.spaceSubscribeGroupBot",
  space_create_board: "tool.spaceCreateBoard",
  space_update_board: "tool.spaceUpdateBoard",
  space_delete_board: "tool.spaceDeleteBoard",
  space_route_to_board: "tool.spaceRouteToBoard",
  space_add_computer: "tool.spaceAddComputer",
  space_add_ssh_computer: "tool.spaceAddSshComputer",
  space_grant_computer: "tool.spaceGrantComputer",
  space_ungrant_computer: "tool.spaceUngrantComputer",
  space_move_bot: "tool.spaceMoveBot",
  space_update_computer: "tool.spaceUpdateComputer",
  space_attention_summary: "tool.spaceAttentionSummary",
  space_list_members: "tool.spaceListMembers",
  space_create_invitation: "tool.spaceCreateInvitation",
  // A recorded call from before the rename keeps its label.
  space_create_invite: "tool.spaceCreateInvitation",
  present_action: "tool.presentAction",
  present_card: "tool.presentCard",
  app_windows: "tool.appWindows",
  app_observe: "tool.appObserve",
  app_act: "tool.appAct",
  browser_act: "tool.browserAct",
  app_snapshot: "tool.appSnapshot",
  app_click: "tool.appClick",
  app_type: "tool.appType",
  app_type_secret: "tool.appTypeSecret",
  app_set_value: "tool.appSetValue",
  app_scroll: "tool.appScroll",
  skill: "tool.skill",
  load_tools: "tool.loadMcpTools",
  // A recorded call from before the rename keeps its label.
  load_mcp_tools: "tool.loadMcpTools",
  handoff_to_bot: "tool.handoffToBot",
  remember: "tool.remember",
  forget: "tool.forget",
  task_create: "tool.taskCreate",
  task_plan: "tool.taskPlan",
  task_list: "tool.taskList",
  task_release: "tool.taskRelease",
  task_fail: "tool.taskFail",
  automation_create: "tool.automationCreate",
  automation_list: "tool.automationList",
  automation_update: "tool.automationUpdate",
  automation_pause: "tool.automationPause",
  automation_delete: "tool.automationDelete",
  automation_run: "tool.automationRun",
  request_control: "tool.requestControl",
  // A recorded call from before the rename keeps its label.
  request_takeover: "tool.requestControl",
  web_search: "tool.webSearch",
  web_fetch: "tool.webFetch",
};

/**
 * Whether this surface may use the built-in vocabulary for the tool.
 *
 * The app-control tools are built-in, so the Space records no server for them
 * and they read in the reader's language. A tool an MCP server names keeps the
 * server's spelling even when it borrows a built-in or app name.
 */
function namesBuiltIn(tool: string, external: boolean): boolean {
  return isBuiltInTool(tool) && !external;
}

/** Whether a tool name belongs to Neha's built-in set. */
export function isBuiltInTool(tool: string): boolean {
  return tool in BUILT_IN_TOOLS;
}

// The built-in tools whose action reaches a file path.
const FILE_TOOLS = new Set(["read_file", "write_file", "edit_file", "list_files"]);

/**
 * The name a surface shows for a tool.
 *
 * A tool an MCP server owns is passed with `external`, because a server may
 * name a tool after a built-in one and only the server's identity decides
 * which vocabulary applies.
 */
export function toolDisplayName(tool: string, external = false): string {
  const key = BUILT_IN_TOOLS[tool];
  if (key === undefined || !namesBuiltIn(tool, external)) return escapeControls(tool);
  return t(key);
}

const SECRET_ACTION_TOOLS = new Set(["screen_act", "app_act", "app_type_secret"]);

function localizeSummaryClauses(tool: string, text: string, external: boolean): string {
  let out = text.replace(/… \((\d+) bytes omitted\) …/g, (_match, count: string) =>
    t("tool.summary.bytesOmitted", { count }),
  );
  if (namesBuiltIn(tool, external) && SECRET_ACTION_TOOLS.has(tool)) {
    if (tool === "app_type_secret") {
      // `app_type_secret` formats one single secret action and never joins
      // multiple secrets with commas, so keep commas inside window/control
      // target names intact.
      out = out.replace(
        /^type secret "([^"]+)" \(([^)]+)\) into (.+)$/,
        (_match, entry: string, field: string, target: string) =>
          t("tool.summary.typeSecretFieldInto", { entry, field, target: target.trim() }),
      );
      out = out.replace(
        /^type secret "([^"]+)" into (.+)$/,
        (_match, entry: string, target: string) =>
          t("tool.summary.typeSecretInto", { entry, target: target.trim() }),
      );
    }
    out = out.replace(
      /type secret "([^"]+)" \(([^)]+)\)/g,
      (_match, entry: string, field: string) => t("tool.summary.typeSecretField", { entry, field }),
    );
    out = out.replace(/type secret "([^"]+)"/g, (_match, entry: string) =>
      t("tool.summary.typeSecret", { entry }),
    );
  }
  return out;
}

export interface ActionSummaryOptions {
  /**
   * The approval's recorded `cwd` when the caller knows it (`null` when the
   * action had no `cwd`). When provided, directory suffix stripping/localization
   * only touches an actual recorded `cwd` suffix and never rewrites literal
   * command text such as `echo deployed (in staging)`.
   */
  cwd?: string | null;
  /** Strip a matching ` (in <cwd>)` suffix instead of localizing it inline. */
  stripCwd?: boolean;
}

function splitSummaryDirectory(
  text: string,
  options?: ActionSummaryOptions,
): { body: string; dirSuffix: string } {
  const hasExplicitCwd = options !== undefined && "cwd" in options;
  if (hasExplicitCwd) {
    const cleanCwd = options.cwd ? escapeControls(options.cwd) : null;
    if (!cleanCwd) return { body: text, dirSuffix: "" };
    const exactSuffix = ` (in ${cleanCwd})`;
    if (text.endsWith(exactSuffix)) {
      return {
        body: text.slice(0, -exactSuffix.length),
        dirSuffix: options.stripCwd ? "" : t("tool.summary.inDir", { dir: cleanCwd }),
      };
    }
    // `browser_act` clips long recorded working directories at 128 bytes with
    // a trailing `…`, so match a clipped prefix of the known `cwd` as well.
    if (text.endsWith(")")) {
      const marker = text.lastIndexOf(" (in ");
      if (marker >= 0) {
        const inner = text.slice(marker + 5, -1);
        if (inner.endsWith("…")) {
          const prefix = inner.slice(0, -1);
          if (prefix.length > 0 && cleanCwd.startsWith(prefix)) {
            return {
              body: text.slice(0, marker),
              dirSuffix: options.stripCwd ? "" : t("tool.summary.inDir", { dir: inner }),
            };
          }
        }
      }
    }
    return { body: text, dirSuffix: "" };
  }
  // Callers without a separate `cwd` field locate the last ` (in ...)` suffix
  // by scanning for `lastIndexOf(" (in ")` + trailing `)`, which preserves
  // directories containing parentheses like `C:\Program Files (x86)\MyApp`.
  if (text.endsWith(")")) {
    const marker = text.lastIndexOf(" (in ");
    if (marker >= 0) {
      const dir = text.slice(marker + 5, -1);
      if (dir.length > 0) {
        return {
          body: text.slice(0, marker),
          dirSuffix: t("tool.summary.inDir", { dir }),
        };
      }
    }
  }
  return { body: text, dirSuffix: "" };
}

/**
 * The Space's one-line action summary, with the built-in tool's identifier
 * replaced by the reader's word for it. The Space writes two shapes:
 * `"{tool}: {detail}"` and `"{tool} on this Computer"`, optionally followed by
 * `" (in {cwd})"`.
 */
export function actionSummary(
  tool: string,
  summary: string,
  external = false,
  options?: ActionSummaryOptions,
): string {
  const escaped = escapeControls(summary);
  const { body, dirSuffix } = splitSummaryDirectory(escaped, options);
  if (!namesBuiltIn(tool, external)) {
    return `${localizeSummaryClauses(tool, body, external)}${dirSuffix}`;
  }
  const name = toolDisplayName(tool);
  if (body === tool) return `${name}${dirSuffix}`;
  const detail = body.startsWith(`${tool}:`) ? body.slice(tool.length + 1) : null;
  if (detail !== null) {
    return `${t("tool.summary", {
      tool: name,
      detail: localizeSummaryClauses(tool, detail.trim(), external),
    })}${dirSuffix}`;
  }
  if (body === `${tool} on this Computer`) {
    return `${t("tool.summary.computer", { tool: name })}${dirSuffix}`;
  }
  return `${localizeSummaryClauses(tool, body, external)}${dirSuffix}`;
}

/**
 * A waiting line's name for one action: the Space's summary when it already
 * names the tool, and the tool followed by that summary when it does not.
 */
export function actionDetail(
  tool: string,
  summary: string,
  external = false,
  options?: ActionSummaryOptions,
): string {
  const escaped = escapeControls(summary);
  const { body, dirSuffix } = splitSummaryDirectory(escaped, options);
  if (!namesBuiltIn(tool, external)) {
    return `${localizeSummaryClauses(tool, body, external)}${dirSuffix}`;
  }
  const name = toolDisplayName(tool);
  if (body.startsWith(`${tool}:`)) {
    return `${t("tool.summary", {
      tool: name,
      detail: localizeSummaryClauses(tool, body.slice(tool.length + 1).trim(), external),
    })}${dirSuffix}`;
  }
  if (body === `${tool} on this Computer`) {
    return `${t("tool.summary.computer", { tool: name })}${dirSuffix}`;
  }
  if (body === tool) return `${name}${dirSuffix}`;
  return body === ""
    ? `${name}${dirSuffix}`
    : `${name} · ${localizeSummaryClauses(tool, body, external)}${dirSuffix}`;
}

/**
 * The short name a folded activity line gives one action: a file tool goes by
 * the last segment of the path it reached, so a reply that wrote `docs/report.md`
 * reads as `report.md`.
 */
export function actionLabel(tool: string, path?: string | null, external = false): string {
  if (!namesBuiltIn(tool, external)) return escapeControls(tool);
  if (path && FILE_TOOLS.has(tool)) {
    const last = path
      .split(/[\\/]/)
      .filter((part) => part !== "")
      .pop();
    if (last !== undefined) return escapeControls(last);
  }
  return toolDisplayName(tool);
}
