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
  read_file: "tool.readFile",
  write_file: "tool.writeFile",
  list_files: "tool.listFiles",
  run_skill_script: "tool.runSkillScript",
  screenshot: "tool.screenshot",
  left_click: "tool.leftClick",
  right_click: "tool.rightClick",
  double_click: "tool.doubleClick",
  triple_click: "tool.tripleClick",
  mouse_move: "tool.mouseMove",
  left_click_drag: "tool.leftClickDrag",
  scroll: "tool.scroll",
  cursor_position: "tool.cursorPosition",
  wait: "tool.wait",
  type: "tool.type",
  key: "tool.key",
  left_mouse_down: "tool.leftMouseDown",
  left_mouse_up: "tool.leftMouseUp",
  space_list_bots: "tool.spaceListBots",
  space_list_computers: "tool.spaceListComputers",
  space_list_groups: "tool.spaceListGroups",
  space_list_capabilities: "tool.spaceListCapabilities",
  space_create_bot: "tool.spaceCreateBot",
  space_update_bot: "tool.spaceUpdateBot",
  space_delete_bot: "tool.spaceDeleteBot",
  space_create_group: "tool.spaceCreateGroup",
  space_add_group_member: "tool.spaceAddGroupMember",
  space_remove_group_member: "tool.spaceRemoveGroupMember",
  space_set_group_grant: "tool.spaceSetGroupGrant",
  space_revoke_group_grant: "tool.spaceRevokeGroupGrant",
  space_subscribe_group_bot: "tool.spaceSubscribeGroupBot",
};

/** Whether a tool name belongs to Neha's built-in set. */
export function isBuiltInTool(tool: string): boolean {
  return tool in BUILT_IN_TOOLS;
}

// The built-in tools whose action reaches a file path.
const FILE_TOOLS = new Set(["read_file", "write_file", "list_files"]);

/**
 * The name a surface shows for a tool.
 *
 * A tool an MCP server owns is passed with `external`, because a server may
 * name a tool after a built-in one and only the server's identity decides
 * which vocabulary applies.
 */
export function toolDisplayName(tool: string, external = false): string {
  if (external) return escapeControls(tool);
  const key = BUILT_IN_TOOLS[tool];
  return key === undefined ? escapeControls(tool) : t(key);
}

/**
 * The Space's one-line action summary, with the built-in tool's identifier
 * replaced by the reader's word for it. The Space writes two shapes:
 * `"{tool}: {detail}"` and `"{tool} on this Computer"`.
 */
export function actionSummary(tool: string, summary: string, external = false): string {
  if (external || !isBuiltInTool(tool)) return escapeControls(summary);
  const name = toolDisplayName(tool);
  const detail = summary.startsWith(`${tool}:`) ? summary.slice(tool.length + 1) : null;
  if (detail !== null) return t("tool.summary", { tool: name, detail: detail.trim() });
  if (summary === `${tool} on this Computer`) {
    return t("tool.summary.computer", { tool: name });
  }
  return escapeControls(summary);
}

/**
 * A waiting line's name for one action: the Space's summary when it already
 * names the tool, and the tool followed by that summary when it does not.
 */
export function actionDetail(tool: string, summary: string, external = false): string {
  if (external || !isBuiltInTool(tool)) return escapeControls(summary);
  const name = toolDisplayName(tool);
  if (summary.startsWith(`${tool}:`)) {
    return t("tool.summary", { tool: name, detail: summary.slice(tool.length + 1).trim() });
  }
  if (summary === `${tool} on this Computer`) {
    return t("tool.summary.computer", { tool: name });
  }
  return summary === "" ? name : `${name} · ${escapeControls(summary)}`;
}

/**
 * The short name a folded activity line gives one action: a file tool goes by
 * the last segment of the path it reached, so a reply that wrote `docs/report.md`
 * reads as `report.md`.
 */
export function actionLabel(tool: string, path?: string | null): string {
  if (path && FILE_TOOLS.has(tool)) {
    const last = path
      .split(/[\\/]/)
      .filter((part) => part !== "")
      .pop();
    if (last !== undefined) return last;
  }
  return toolDisplayName(tool);
}
