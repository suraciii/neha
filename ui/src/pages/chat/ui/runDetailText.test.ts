import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import type { ActionDetail, ApprovalCard, TraceAction } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { toolDisplayName } from "@/shared/lib/tools";
import {
  actionErrorDetail,
  actionErrorLine,
  actionHeadline,
  actionStatusLabel,
  approvalTargetText,
  argumentText,
  processStartSession,
} from "./runDetailText";

function action(overrides: Partial<TraceAction> = {}): TraceAction {
  return {
    action: "a1",
    tool: "shell",
    status: "succeeded",
    summary: "printf hello",
    arguments: { text: '{"command":"printf hello"}', inlined: true, bytes: 26 },
    output: { text: "hello", inlined: true, bytes: 5 },
    truncated: false,
    omitted_bytes: 0,
    ...overrides,
  };
}

afterEach(() => flush(() => setLocale("en-US")));

describe("actionHeadline", () => {
  it("splits a shell summary into its verb and command", () => {
    expect(actionHeadline(action())).toEqual({
      lead: "Shell command",
      body: "printf hello",
      hint: null,
    });
  });

  it("folds a legacy tool prefix and drops a repeated result hint", () => {
    expect(actionHeadline(action({ summary: "shell: printf hi", result_hint: "exit 2" }))).toEqual({
      lead: "Shell command",
      body: "printf hi",
      hint: "exit 2",
    });
    expect(
      actionHeadline(
        action({ tool: "read_file", summary: "config.toml · exit 2", result_hint: "exit 2" }),
      ).hint,
    ).toBeNull();
  });

  it("keeps an MCP summary whole and localizes the hint", () => {
    flush(() => setLocale("zh-CN"));
    const headline = actionHeadline(
      action({
        tool: "space_list_computers",
        summary: "space_list_computers",
        result_hint: "3 computers",
      }),
    );
    expect(headline.lead).toBe("列出电脑");
    expect(headline.hint).toBe("3 台电脑");
  });

  it("localizes app and browser action chains and hides recorded app handles", () => {
    flush(() => setLocale("zh-CN"));
    expect(actionHeadline(action({ tool: "app_act", summary: "click → type" }))).toEqual({
      lead: "操作应用",
      body: "点击 → 输入",
      hint: null,
    });
    expect(actionHeadline(action({ tool: "browser_act", summary: "click → fill → …" }))).toEqual({
      lead: "浏览器操作",
      body: "点击 → 填写 → …",
      hint: null,
    });
    expect(
      actionHeadline(
        action({ tool: "app_observe", summary: "Google Chrome · 天眼日志（后台查看）" }),
      ),
    ).toEqual({
      lead: "查看应用",
      body: "Google Chrome · 天眼日志（后台查看）",
      hint: null,
    });
    expect(actionHeadline(action({ tool: "app_observe", summary: "app-1 window 12345" }))).toEqual({
      lead: "查看应用",
      body: null,
      hint: null,
    });
    expect(actionHeadline(action({ tool: "app_click", summary: "@snap-1:e1" }))).toEqual({
      lead: toolDisplayName("app_click"),
      body: null,
      hint: null,
    });
    expect(actionHeadline(action({ tool: "app_snapshot", summary: "window notes" }))).toEqual({
      lead: toolDisplayName("app_snapshot"),
      body: null,
      hint: null,
    });
    expect(
      actionHeadline(action({ tool: "app_snapshot", summary: "app_snapshot: window w1" })),
    ).toEqual({
      lead: toolDisplayName("app_snapshot"),
      body: null,
      hint: null,
    });
    expect(actionHeadline(action({ tool: "app_observe", summary: "window notes" }))).toEqual({
      lead: "查看应用",
      body: null,
      hint: null,
    });
    for (const summary of [
      'type secret "bank" into @obs-1:e4',
      'type secret "bank" into @snap-1:e1',
      'type secret "bank" (password) into window notes',
    ]) {
      expect(actionHeadline(action({ tool: "app_type_secret", summary })), summary).toEqual({
        lead: toolDisplayName("app_type_secret"),
        body: null,
        hint: null,
      });
    }
    expect(
      actionHeadline(action({ tool: "app_observe", summary: "Close the window settings" })),
    ).toEqual({
      lead: "查看应用",
      body: "Close the window settings",
      hint: null,
    });
  });
});

describe("argumentText", () => {
  it("unwraps a shell command from its JSON arguments", () => {
    expect(argumentText(action())).toBe("printf hello");
    expect(
      argumentText(action({ arguments: { text: "plain command", inlined: true, bytes: 13 } })),
    ).toBe("plain command");
  });

  it("prefers the loaded detail arguments and pretty-prints objects", () => {
    const detail: ActionDetail = {
      action: "a1",
      tool: "read_file",
      arguments: { path: "notes.txt" },
      output: "hi",
      truncated: false,
      omitted_bytes: 0,
    };
    expect(argumentText(action({ tool: "read_file" }), detail)).toBe('{\n  "path": "notes.txt"\n}');
  });
  it("shows write_file content as plain lines instead of JSON escapes", () => {
    const content = Array.from({ length: 300 }, (_, index) => `line ${index + 1}`).join("\n");
    expect(
      argumentText(action({ tool: "write_file" }), {
        action: "a1",
        tool: "write_file",
        arguments: { path: "big.txt", content },
        output: "ok",
        truncated: false,
        omitted_bytes: 0,
      }),
    ).toBe(content);
    expect(
      argumentText(
        action({
          tool: "write_file",
          arguments: {
            text: JSON.stringify({ path: "big.txt", content }),
            inlined: true,
            bytes: 10,
          },
        }),
      ),
    ).toBe(content);
  });

  it("does not unwrap shell or write_file arguments for MCP tools with colliding names", () => {
    const shellArgs = '{"command":"printf hi","extra":1}';
    expect(
      argumentText(
        action({
          tool: "shell",
          server: "mcp-1",
          arguments: { text: shellArgs, inlined: true, bytes: shellArgs.length },
        }),
      ),
    ).toBe(shellArgs);

    expect(
      argumentText(action({ tool: "write_file", server: "mcp-1" }), {
        action: "a1",
        tool: "write_file",
        arguments: { path: "big.txt", content: "hello" },
        output: "ok",
        truncated: false,
        omitted_bytes: 0,
      }),
    ).toBe('{\n  "path": "big.txt",\n  "content": "hello"\n}');
  });
});

describe("actionErrorLine and actionErrorDetail", () => {
  it("keeps actionErrorLine single-line while actionErrorDetail preserves newlines and escapes controls", () => {
    const failed = action({
      status: "failed",
      exit_code: 101,
      error: "mismatched types in read.rs\n\u202emore detail\u0007",
    });
    expect(actionErrorLine(failed)).toBe("exit 101 · mismatched types in read.rs");
    expect(actionErrorDetail(failed)).toBe(
      "exit 101 · mismatched types in read.rs\n\\u{202e}more detail\\u{7}",
    );
  });

  it("localizes a queue-exhausted error and prefers detail fields", () => {
    flush(() => setLocale("zh-CN"));
    const line = actionErrorLine(action({ status: "failed", exit_code: 2 }), {
      action: "a1",
      tool: "shell",
      arguments: {},
      output: "",
      error: "the Hosted Computer is busy and could not start right now",
      exit_code: 2,
      truncated: false,
      omitted_bytes: 0,
    });
    expect(line).toBe("退出码 2 · 托管电脑正忙，暂时无法启动。");
  });

  it("localizes wake-timeout and lost-computer errors and strips duplicate exit prefixes", () => {
    flush(() => setLocale("zh-CN"));
    expect(
      actionErrorLine(
        action({
          status: "failed",
          error: "the Computer did not come online in time",
        }),
        undefined,
        "Space Computer",
      ),
    ).toBe("Space Computer 未及时上线。");
    expect(
      actionErrorLine(
        action({
          status: "failed",
          error: "I lost my Computer before the action returned.",
        }),
      ),
    ).toBe("电脑在操作完成前断开了连接。");
    expect(
      actionErrorLine(
        action({
          status: "failed",
          exit_code: 1,
          error: "exit code: 1\nstdout:\n7.6.10",
        }),
      ),
    ).toBe("退出码 1 · stdout:");
    expect(
      actionErrorLine(
        action({
          status: "failed",
          exit_code: 1,
          error: "exit code: 1",
        }),
      ),
    ).toBe("退出码 1");
  });

  it("falls back to an unrepeated result hint", () => {
    expect(
      actionErrorLine(action({ status: "failed", summary: "check deploy", result_hint: "exit 1" })),
    ).toBe("exit 1");
    expect(
      actionErrorLine(
        action({ status: "failed", summary: "check deploy · exit 1", result_hint: "exit 1" }),
      ),
    ).toBe("");
  });
});

describe("processStartSession", () => {
  it("reads a session only from a whole JSON object", () => {
    expect(processStartSession('{"session":"session-dsh"}')).toBe("session-dsh");
    expect(processStartSession('{"session":"  "}')).toBeNull();
    expect(processStartSession('{"session":"session-dsh"')).toBeNull();
    expect(processStartSession("plain text")).toBeNull();
    expect(processStartSession("null")).toBeNull();
  });
});

describe("actionStatusLabel", () => {
  it("localizes each action status", () => {
    expect(actionStatusLabel(action())).toBe("Succeeded");
    flush(() => setLocale("zh-CN"));
    expect(actionStatusLabel(action({ status: "failed" }))).toBe("失败");
    expect(actionStatusLabel(action({ status: "timed_out" }))).toBe("已超时");
  });
});

describe("approvalTargetText", () => {
  const card = (overrides: Record<string, unknown>) =>
    ({
      approval: "ap1",
      run: "r1",
      bot: "b1",
      chat: "h1",
      action: "a1",
      step: 1,
      tool: "shell",
      summary: "shell: rm -rf target",
      reason: "rule",
      ...overrides,
    }) as unknown as ApprovalCard;

  it("strips the tool prefix from a shell approval summary", () => {
    expect(approvalTargetText(card({}))).toBe("rm -rf target");
  });

  it("falls back to the command or compact JSON arguments when the summary is empty", () => {
    expect(approvalTargetText(card({ summary: "", arguments: { command: "echo hi" } }))).toBe(
      "echo hi",
    );
    expect(approvalTargetText(card({ summary: "", arguments: { path: "notes.txt" } }))).toBe(
      '{\n  "path": "notes.txt"\n}',
    );
    expect(approvalTargetText(null)).toBe("");
  });

  it("escapes control and bidi characters in argument fallbacks", () => {
    expect(approvalTargetText(card({ summary: "", arguments: "echo \u202ehi\u0007" }))).toBe(
      "echo \\u{202e}hi\\u{7}",
    );
    expect(approvalTargetText(card({ summary: "", arguments: { command: "rm \u202e-rf" } }))).toBe(
      "rm \\u{202e}-rf",
    );
    expect(approvalTargetText(card({ summary: "", arguments: { path: "a\u202eb" } }))).toBe(
      '{\n  "path": "a\\u{202e}b"\n}',
    );
  });
});
