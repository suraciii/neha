// Whether a built-in tool executes on a Computer rather than inside the Space
// or on an external MCP server.
const COMPUTER_TOOL =
  /^(shell|read_file|write_file|edit_file|list_files|run_skill_script|screenshot|screen_act|transfer_file|process_|app_)/;

// The screen tools Neha retired from the active set. Older rules and records
// can still name them, so one authoritative set serves the tool vocabulary,
// rule grouping, and Computer-tool detection.
export const LEGACY_SCREEN_TOOLS: ReadonlySet<string> = new Set([
  "left_click",
  "right_click",
  "double_click",
  "triple_click",
  "left_click_drag",
  "mouse_move",
  "scroll",
  "left_mouse_down",
  "left_mouse_up",
  "type",
  "key",
  "cursor_position",
  "wait",
]);

export function isComputerTool(tool: string, server?: string | null): boolean {
  return server == null && (COMPUTER_TOOL.test(tool) || LEGACY_SCREEN_TOOLS.has(tool));
}
