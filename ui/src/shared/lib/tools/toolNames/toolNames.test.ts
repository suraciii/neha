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

describe("built-in tool names", () => {
  it("names the Automation, task, memory, and handoff tools in the reader's language", () => {
    const expected = {
      automation_create: "Create automation",
      automation_list: "List automations",
      automation_update: "Update automation",
      automation_pause: "Pause automation",
      automation_delete: "Delete automation",
      automation_run: "Run automation",
      handoff_to_bot: "Hand off to another Bot",
      remember: "Remember",
      forget: "Forget",
      task_create: "Create task",
      task_plan: "Plan tasks",
      task_list: "List tasks",
      task_release: "Release task",
      task_fail: "Fail task",
      skill: "Load skill",
      request_takeover: "Request screen control",
      load_tools: "Load tools",
      load_mcp_tools: "Load tools",
      process_start: "Start process",
      process_read: "Read process",
      process_write: "Write process",
      process_stop: "Stop process",
      process_list: "List processes",
      list_computers: "List computers",
      transfer_file: "Transfer file",
      app_windows: "List app windows",
      app_observe: "Observe app",
      app_act: "Act in app",
    };
    for (const [tool, name] of Object.entries(expected)) {
      expect(isBuiltInTool(tool)).toBe(true);
      expect(toolDisplayName(tool)).toBe(name);
    }
  });

  it("names the new tools in Chinese once that catalog loads", async () => {
    setLocale("zh-CN");
    // The catalog loads as a chunk; the first tick after `setLocale` may still
    // read the English fallback.
    for (let attempt = 0; attempt < 20; attempt += 1) {
      if (toolDisplayName("automation_create") === "创建自动化") break;
      await new Promise((resolve) => setTimeout(resolve, 0));
    }
    expect(toolDisplayName("automation_create")).toBe("创建自动化");
    expect(toolDisplayName("remember")).toBe("记住");
    expect(toolDisplayName("load_tools")).toBe("加载工具");
    expect(toolDisplayName("load_mcp_tools")).toBe("加载工具");
    expect(toolDisplayName("process_start")).toBe("启动进程");
    expect(toolDisplayName("process_read")).toBe("读取进程");
    expect(toolDisplayName("process_write")).toBe("写入进程");
    expect(toolDisplayName("process_stop")).toBe("停止进程");
    expect(toolDisplayName("process_list")).toBe("列出进程");
    expect(toolDisplayName("list_computers")).toBe("列出电脑");
    expect(toolDisplayName("transfer_file")).toBe("传输文件");
  });

  it("names the Primary Bot's Space tools in both languages", () => {
    for (const locale of ["en-US", "zh-CN"] as const) {
      flush(() => setLocale(locale));
      const expected =
        locale === "en-US"
          ? {
              space_info: "Space info",
              space_read_context: "Read context",
              space_update_group: "Update Group",
              space_add_computer: "Add Computer",
              space_add_ssh_computer: "Add SSH Computer",
              space_grant_computer: "Grant Computer access",
              space_ungrant_computer: "Revoke Computer access",
              space_move_bot: "Move Bot",
              space_update_computer: "Update Computer",
              space_attention_summary: "Summarize waiting work",
            }
          : {
              space_info: "查看 Space 信息",
              space_read_context: "读取上下文",
              space_update_group: "更新群组",
              space_add_computer: "添加电脑",
              space_add_ssh_computer: "添加 SSH 电脑",
              space_grant_computer: "授予电脑访问权限",
              space_ungrant_computer: "撤销电脑访问权限",
              space_move_bot: "移动 Bot",
              space_update_computer: "更新电脑",
              space_attention_summary: "查看待办进展",
            };
      for (const [tool, name] of Object.entries(expected)) {
        expect(isBuiltInTool(tool), tool).toBe(true);
        expect(toolDisplayName(tool), `${tool} in ${locale}`).toBe(name);
      }
    }
  });

  it("names every retired screen tool in both languages without a raw identifier", async () => {
    const expected = {
      "en-US": {
        left_click: "Left click",
        right_click: "Right click",
        double_click: "Double click",
        triple_click: "Triple click",
        left_click_drag: "Drag",
        mouse_move: "Move pointer",
        scroll: "Scroll",
        left_mouse_down: "Press left mouse button",
        left_mouse_up: "Release left mouse button",
        type: "Type text",
        key: "Press key",
        cursor_position: "Read cursor position",
        wait: "Wait on screen",
      },
      "zh-CN": {
        left_click: "左键点击",
        right_click: "右键点击",
        double_click: "双击",
        triple_click: "三击",
        left_click_drag: "拖拽",
        mouse_move: "移动光标",
        scroll: "滚动",
        left_mouse_down: "按下鼠标左键",
        left_mouse_up: "松开鼠标左键",
        type: "输入文字",
        key: "按键",
        cursor_position: "读取光标位置",
        wait: "等待画面",
      },
    } as const;
    expect([...LEGACY_SCREEN_TOOLS].sort()).toEqual(Object.keys(expected["en-US"]).sort());
    for (const locale of ["en-US", "zh-CN"] as const) {
      flush(() => setLocale(locale));
      if (locale === "zh-CN") {
        // The catalog loads as a chunk; the first tick after `setLocale` may
        // still read the English fallback.
        for (let attempt = 0; attempt < 20; attempt += 1) {
          if (toolDisplayName("left_click") === "左键点击") break;
          await new Promise((resolve) => setTimeout(resolve, 0));
        }
      }
      for (const [tool, name] of Object.entries(expected[locale])) {
        expect(isBuiltInTool(tool), `${tool} is built in`).toBe(true);
        expect(toolDisplayName(tool), `${tool} in ${locale}`).toBe(name);
        expect(toolDisplayName(tool), `${tool} in ${locale}`).not.toMatch(
          /^[a-z0-9]+(?:_[a-z0-9]+)+$/,
        );
      }
    }
  });

  it("leaves the screen tool names Neha never defined out of the built-in vocabulary", () => {
    for (const tool of ["middle_click", "type_text", "press_key", "key_combo", "hold_key"]) {
      expect(isBuiltInTool(tool), tool).toBe(false);
      expect(LEGACY_SCREEN_TOOLS.has(tool), tool).toBe(false);
      expect(toolDisplayName(tool), tool).toBe(tool);
    }
  });

  it("names every Space management tool the Space defines in both languages", () => {
    const tools = spaceManagementNames();
    expect(tools.length).toBeGreaterThan(0);
    expect(tools).toContain("space_info");
    for (const locale of ["en-US", "zh-CN"] as const) {
      flush(() => setLocale(locale));
      for (const tool of tools) {
        expect(isBuiltInTool(tool), `${tool} is built in`).toBe(true);
        const name = toolDisplayName(tool);
        expect(name, `${tool} in ${locale}`).not.toBe(tool);
        expect(name, `${tool} in ${locale}`).not.toMatch(/^tool\./);
      }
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
