import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import { flush } from "solid-js";
import { beforeEach, describe, expect, it } from "vitest";
import { setLocale } from "@/shared/i18n";
import { LEGACY_SCREEN_TOOLS } from "@/shared/lib/tools";
import { actionDetail, actionSummary, isBuiltInTool, toolDisplayName } from "./toolNames";

beforeEach(() => flush(() => setLocale("en-US")));

// The Space owns the management tool list; read it from the Rust sources
// rather than keeping a second hardcoded copy here, so a new tool cannot ship
// without a frontend name. The shared tool vocabulary lives in `neha::tool`,
// while the management list and its remaining names live in the loop.
function spaceManagementNames(): string[] {
  const source = [
    resolve(process.cwd(), "..", "crates", "neha", "src", "tool.rs"),
    resolve(process.cwd(), "..", "crates", "neha-loop", "src", "tools", "space_management.rs"),
  ]
    .map((path) => readFileSync(path, "utf8"))
    .join("\n");
  const constants = new Map<string, string>();
  for (const match of source.matchAll(/pub const (SPACE_[A-Z_]+): &str = "([a-z0-9_]+)";/g)) {
    const [, constant, name] = match;
    if (constant !== undefined && name !== undefined) constants.set(constant, name);
  }
  const list = /pub const SPACE_MANAGEMENT_NAMES: \[&str; \d+\] = \[([\s\S]*?)\];/.exec(source);
  const entries = list?.[1];
  if (entries === undefined) {
    throw new Error("SPACE_MANAGEMENT_NAMES is missing from the tool name sources");
  }
  return entries
    .split(",")
    .map((entry) => entry.replace(/\/\/.*$/gm, "").trim())
    .filter((entry) => entry !== "")
    .map((entry) => {
      const literal = /^"([a-z0-9_]+)"$/.exec(entry);
      if (literal?.[1] !== undefined) return literal[1];
      const name = constants.get(entry);
      if (name === undefined) {
        throw new Error(`SPACE_MANAGEMENT_NAMES names an unknown constant: ${entry}`);
      }
      return name;
    });
}

async function loadLocale(locale: "en-US" | "zh-CN") {
  flush(() => setLocale(locale));
  if (locale === "zh-CN") {
    // The catalog loads as a chunk; wait for it so assertions read Chinese
    // labels instead of the English fallback.
    for (let attempt = 0; attempt < 20; attempt += 1) {
      if (/[\u4e00-\u9fff]/.test(toolDisplayName("automation_create"))) break;
      await new Promise((resolve) => setTimeout(resolve, 0));
    }
  }
}

const CORE_BUILT_IN_TOOLS = [
  "automation_create",
  "automation_list",
  "automation_update",
  "automation_pause",
  "automation_delete",
  "automation_run",
  "handoff_to_bot",
  "remember",
  "forget",
  "task_create",
  "task_plan",
  "task_list",
  "task_release",
  "task_fail",
  "skill",
  "request_control",
  "load_tools",
  "load_mcp_tools",
  "process_start",
  "process_read",
  "process_write",
  "process_stop",
  "process_list",
  "list_computers",
  "transfer_file",
  "app_windows",
  "app_observe",
  "app_act",
  "browser_act",
];

describe("built-in tool names", () => {
  it("names every built-in, Space management, and retired screen tool in both languages without raw identifiers", async () => {
    const spaceTools = spaceManagementNames();
    expect(spaceTools.length).toBeGreaterThan(0);
    expect(spaceTools).toContain("space_info");
    expect(LEGACY_SCREEN_TOOLS.size).toBeGreaterThan(0);

    const allTools = [...new Set([...CORE_BUILT_IN_TOOLS, ...spaceTools, ...LEGACY_SCREEN_TOOLS])];
    const english = new Map<string, string>();
    for (const locale of ["en-US", "zh-CN"] as const) {
      await loadLocale(locale);
      for (const tool of allTools) {
        expect(isBuiltInTool(tool), `${tool} is built in`).toBe(true);
        const name = toolDisplayName(tool);
        expect(name.trim().length, `${tool} in ${locale} is non-empty`).toBeGreaterThan(0);
        expect(name, `${tool} in ${locale}`).not.toBe(tool);
        expect(name, `${tool} in ${locale}`).not.toMatch(/^tool\./);
        expect(name, `${tool} in ${locale}`).not.toMatch(/^[a-z0-9]+(?:_[a-z0-9]+)+$/);
        if (locale === "en-US") {
          english.set(tool, name);
        } else {
          expect(name, `${tool} localized in zh-CN`).not.toBe(english.get(tool));
        }
      }
      // The retired aliases share their current tool's display label.
      expect(toolDisplayName("load_mcp_tools")).toBe(toolDisplayName("load_tools"));
      expect(toolDisplayName("request_takeover")).toBe(toolDisplayName("request_control"));
      expect(toolDisplayName("space_create_invite")).toBe(
        toolDisplayName("space_create_invitation"),
      );
    }
  });

  it("leaves the screen tool names Neha never defined out of the built-in vocabulary", () => {
    for (const tool of ["middle_click", "type_text", "press_key", "key_combo", "hold_key"]) {
      expect(isBuiltInTool(tool), tool).toBe(false);
      expect(LEGACY_SCREEN_TOOLS.has(tool), tool).toBe(false);
      expect(toolDisplayName(tool), tool).toBe(tool);
    }
  });

  it("keeps an external MCP tool's own name even when it borrows a built-in one", () => {
    expect(toolDisplayName("automation_create", true)).toBe("automation_create");
    expect(toolDisplayName("process_start", true)).toBe("process_start");
    expect(toolDisplayName("0099\u202eevil", true)).not.toBe("Create automation");
  });
});

describe("action summaries", () => {
  it("does not repeat a bare tool identifier after the reader's name", () => {
    expect(actionSummary("automation_create", "automation_create")).toBe("Create automation");
    expect(actionDetail("automation_create", "automation_create")).toBe("Create automation");
    expect(actionDetail("automation_create", "")).toBe("Create automation");
  });

  it("replaces the identifier in the Space's two summary shapes", () => {
    expect(actionSummary("automation_create", "automation_create: every morning")).toBe(
      "Create automation: every morning",
    );
    expect(actionSummary("shell", "shell on this Computer")).toBe("Shell command on this Computer");
    expect(actionDetail("shell", "git status")).toBe("Shell command · git status");
  });

  it("localizes directory suffixes, omission markers, and secret prompts in Chinese", async () => {
    flush(() => setLocale("zh-CN"));
    for (let attempt = 0; attempt < 20; attempt += 1) {
      if (toolDisplayName("shell") === "终端命令") break;
      await new Promise((resolve) => setTimeout(resolve, 0));
    }
    expect(actionSummary("shell", "shell: dir (in C:\\work)")).toBe(
      "终端命令：dir（目录：C:\\work）",
    );
    expect(actionSummary("shell", "shell: dir (in C:\\Program Files (x86)\\MyApp)")).toBe(
      "终端命令：dir（目录：C:\\Program Files (x86)\\MyApp）",
    );
    expect(
      actionSummary("shell", "shell: dir (in C:\\work)", false, {
        cwd: "C:\\work",
        stripCwd: true,
      }),
    ).toBe("终端命令：dir");
    // When `cwd` is explicitly null, literal `(in ...)` inside the command is preserved.
    expect(
      actionSummary("shell", "shell: echo deployed (in staging)", false, {
        cwd: null,
        stripCwd: true,
      }),
    ).toBe("终端命令：echo deployed (in staging)");
    expect(actionSummary("shell", "shell on this Computer (in C:\\Program Files (x86)\\App)")).toBe(
      "这台电脑上的终端命令（目录：C:\\Program Files (x86)\\App）",
    );
    expect(actionSummary("shell", "shell: head… (812 bytes omitted) …tail")).toBe(
      "终端命令：head…（已省略 812 字节）…tail",
    );
    expect(
      actionSummary(
        "app_type_secret",
        'app_type_secret: type secret "Email" (password) into Settings, General',
      ),
    ).toBe(
      `${toolDisplayName("app_type_secret")}：向 Settings, General 输入密钥「Email」（password）`,
    );
    // An external MCP tool that shares a built-in name is never rewritten as a built-in secret action.
    expect(
      actionSummary("app_type_secret", 'app_type_secret: type secret "Email" into Login', true, {
        cwd: null,
        stripCwd: true,
      }),
    ).toBe('app_type_secret: type secret "Email" into Login');
  });
});
