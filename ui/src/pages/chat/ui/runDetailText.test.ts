import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import type { ActionDetail, ApprovalCard, TraceAction } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import {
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
});

describe("actionErrorLine", () => {
  it("joins the exit code and first error line", () => {
    expect(
      actionErrorLine(
        action({
          status: "failed",
          exit_code: 101,
          error: "mismatched types in read.rs\nmore detail",
        }),
      ),
    ).toBe("exit 101 · mismatched types in read.rs");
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
});
