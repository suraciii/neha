// Whether a built-in tool executes on a Computer rather than inside the Space
// or on an external MCP server.
const COMPUTER_TOOL =
  /^(shell|read_file|write_file|list_files|run_skill_script|screenshot|screen_act|transfer_file|process_|app_)/;

export function isComputerTool(tool: string, server?: string | null): boolean {
  return server == null && COMPUTER_TOOL.test(tool);
}
