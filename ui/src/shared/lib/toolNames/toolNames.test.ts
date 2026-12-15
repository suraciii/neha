import { beforeEach, describe, expect, it } from "vitest";
import { setLocale } from "@/shared/i18n";
import { actionDetail, actionSummary, isBuiltInTool, toolDisplayName } from "./toolNames";

beforeEach(() => setLocale("en-US"));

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
});
