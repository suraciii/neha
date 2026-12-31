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

  it("localizes offline and unavailable computer refusals in both locales", () => {
    flush(() => setLocale("zh-CN"));
    expect(
      actionErrorLine(
        action({
          status: "failed",
          error: "pluto is offline, so nothing can run there now",
        }),
        undefined,
        "pluto",
      ),
    ).toBe("pluto 当前离线，暂时无法执行。");
    expect(
      actionErrorLine(
        action({
          status: "failed",
          error: "the source Computer is offline, so nothing can be read there now",
        }),
      ),
    ).toBe("目标电脑当前离线，暂时无法执行。");

    flush(() => setLocale("en-US"));
    expect(
      actionErrorLine(
        action({
          status: "failed",
          error: "Desk Mac is offline, so nothing can run there now",
        }),
      ),
    ).toBe("Desk Mac is offline right now.");
    // A failed granted-Computer call records no action computer, so the
    // reader's Home Computer name must not replace the name the refusal states.
    expect(
      actionErrorLine(
        action({
          status: "failed",
          error: "pluto is offline, so nothing can run there now",
        }),
        undefined,
        "Home Computer",
      ),
    ).toBe("pluto is offline right now.");
    expect(
      actionErrorLine(
        action({
          status: "failed",
          error: "the source Computer is offline, so nothing can be read there now",
        }),
      ),
    ).toBe("The target computer is offline right now.");
  });

  it("localizes update-required and space-outdated refusals with their real reason", () => {
    flush(() => setLocale("zh-CN"));
    expect(
      actionErrorLine(
        action({
          status: "failed",
          error:
            "pluto needs an update before it can be used again; update Neha on that computer, then reconnect it",
        }),
      ),
    ).toBe("pluto 上的 Neha 需要更新才能继续使用。请更新那台电脑上的 Neha，然后重新连接。");
    expect(
      actionErrorLine(
        action({
          status: "failed",
          error:
            "needs an update before it can be used again; update Neha on that computer, then reconnect it",
        }),
      ),
    ).toBe("目标电脑上的 Neha 需要更新才能继续使用。请更新那台电脑上的 Neha，然后重新连接。");
    expect(
      actionErrorLine(
        action({
          status: "failed",
          error:
            "pluto runs a newer Neha version than this Space; update this Space, then reconnect that computer",
        }),
      ),
    ).toBe("pluto 上的 Neha 版本比这个 Space 新。请更新这个 Space，然后重新连接那台电脑。");
    expect(
      actionErrorLine(
        action({
          status: "failed",
          error:
            "runs a newer Neha version than this Space; update this Space, then reconnect that computer",
        }),
      ),
    ).toBe("目标电脑上的 Neha 版本比这个 Space 新。请更新这个 Space，然后重新连接那台电脑。");

    flush(() => setLocale("en-US"));
    expect(
      actionErrorLine(
        action({
          status: "failed",
          error:
            "Desk Mac needs an update before it can be used again; update Neha on that computer, then reconnect it",
        }),
      ),
    ).toBe(
      "Desk Mac needs an update before it can be used again. Update Neha on that computer, then reconnect it.",
    );
    expect(
      actionErrorLine(
        action({
          status: "failed",
          error:
            "needs an update before it can be used again; update Neha on that computer, then reconnect it",
        }),
      ),
    ).toBe(
      "The target computer needs an update before it can be used again. Update Neha on that computer, then reconnect it.",
    );
    expect(
      actionErrorLine(
        action({
          status: "failed",
          error:
            "Desk Mac runs a newer Neha version than this Space; update this Space, then reconnect that computer",
        }),
      ),
    ).toBe(
      "Desk Mac runs a newer Neha version than this Space. Update this Space, then reconnect that computer.",
    );
    expect(
      actionErrorLine(
        action({
          status: "failed",
          error:
            "runs a newer Neha version than this Space; update this Space, then reconnect that computer",
        }),
      ),
    ).toBe(
      "The target computer runs a newer Neha version than this Space. Update this Space, then reconnect that computer.",
    );
  });

  it("localizes missing-grant refusals with and without a computer name", () => {
    const noGrant =
      'this Bot has no grant for "pluto". Do not substitute the Bot\'s Home Computer "Space Computer" for "pluto"; tell the User to grant "pluto" to this Bot or move this Bot there';
    flush(() => setLocale("zh-CN"));
    expect(actionErrorLine(action({ status: "failed", error: noGrant }), undefined, "pluto")).toBe(
      "这个 Bot 还没有操作 pluto 的权限。请在「设置 → 电脑」中授权。",
    );
    expect(
      actionErrorLine(
        action({ status: "failed", error: "this Bot has no grant for that Computer" }),
      ),
    ).toBe("这个 Bot 还没有操作这台电脑的权限。请在「设置 → 电脑」中授权。");

    flush(() => setLocale("en-US"));
    expect(actionErrorLine(action({ status: "failed", error: noGrant }))).toBe(
      "This Bot does not have access to pluto. Grant access in Settings → Computers.",
    );
    expect(
      actionErrorLine(action({ status: "failed", error: noGrant }), undefined, "Home Computer"),
    ).toBe("This Bot does not have access to pluto. Grant access in Settings → Computers.");
    expect(
      actionErrorLine(
        action({
          status: "failed",
          error:
            "this Bot has no grant for that Computer. Do not substitute another Computer for it; tell the User to grant that Computer to this Bot or move this Bot there",
        }),
      ),
    ).toBe("This Bot does not have access to that computer. Grant access in Settings → Computers.");
  });

  it("parses escaped computer names in quoted refusals", () => {
    const quoted = String.raw`this Bot has no grant for "Desk \"Pro\"". Do not substitute the Bot's Home Computer "Home" for "Desk \"Pro\""; tell the User to grant "Desk \"Pro\"" to this Bot or move this Bot there`;
    const backslash = String.raw`this Bot has no grant for "Studio\\Mac". Do not substitute the Bot's Home Computer "Home" for "Studio\\Mac"; tell the User to grant "Studio\\Mac" to this Bot or move this Bot there`;
    flush(() => setLocale("zh-CN"));
    expect(actionErrorLine(action({ status: "failed", error: quoted }))).toBe(
      '这个 Bot 还没有操作 Desk "Pro" 的权限。请在「设置 → 电脑」中授权。',
    );
    expect(actionErrorLine(action({ status: "failed", error: backslash }))).toBe(
      "这个 Bot 还没有操作 Studio\\Mac 的权限。请在「设置 → 电脑」中授权。",
    );
    expect(
      actionErrorLine(
        action({
          status: "failed",
          error: String.raw`there is no Computer named "Desk \"Pro\"" available to this Run; do not substitute the Bot's Home Computer "Home" for it without asking the User`,
        }),
      ),
    ).toBe("当前运行找不到这台电脑，请核对名称。");

    flush(() => setLocale("en-US"));
    expect(actionErrorLine(action({ status: "failed", error: quoted }))).toBe(
      'This Bot does not have access to Desk "Pro". Grant access in Settings → Computers.',
    );
    expect(actionErrorLine(action({ status: "failed", error: backslash }))).toBe(
      "This Bot does not have access to Studio\\Mac. Grant access in Settings → Computers.",
    );
    expect(
      actionErrorLine(
        action({
          status: "failed",
          error: String.raw`there is no Computer named "Studio\\Mac" available to this Run; do not substitute the Bot's Home Computer "Home" for it without asking the User`,
        }),
      ),
    ).toBe("That computer is not available to this run. Check its name.");
  });

  it("localizes owner-only, restricted-trigger, and missing-computer refusals", () => {
    const restricted =
      "a granted Computer applies only in the owner's own Chat, solo Group, or solo Board during an owner-watched Run or the owner's own clean Schedule Automation (never a Watcher, Webhook, or externally tainted Run)";
    flush(() => setLocale("zh-CN"));
    expect(
      actionErrorLine(
        action({
          status: "failed",
          error:
            "only the Bot's owner may use its granted Computers. Do not substitute another Computer for the requested Computer; use a Bot you own to act on a Computer you own, or ask the Bot's owner to run this from their own Chat",
        }),
      ),
    ).toBe("只有电脑所有者本人才能使用已授权的电脑。");
    expect(actionErrorLine(action({ status: "failed", error: restricted }))).toBe(
      "当前运行不能使用已授权的电脑。请改用个人对话中的定时日程，或把 Bot 迁移到那台电脑。",
    );
    expect(
      actionErrorLine(
        action({
          status: "failed",
          error:
            'there is no Computer named "ghost" available to this Run; do not substitute the Bot\'s Home Computer "Space Computer" for it without asking the User',
        }),
      ),
    ).toBe("当前运行找不到这台电脑，请核对名称。");

    flush(() => setLocale("en-US"));
    expect(
      actionErrorLine(
        action({
          status: "failed",
          error:
            "the Computer belongs to someone else. Do not substitute another Computer for it; ask the User to pick a Computer they own",
        }),
      ),
    ).toBe("Only the owner of this computer can use it here.");
    expect(
      actionErrorLine(
        action({
          status: "failed",
          error: `${restricted}. Do not substitute the Bot's Home Computer "Space Computer" for "pluto"; report this to the User and suggest using a clean Schedule in their own Chat or moving a dedicated Bot onto "pluto"`,
        }),
      ),
    ).toBe(
      "This run cannot use a granted computer. Use a scheduled automation in your own chat, or move the Bot to that computer.",
    );
    expect(
      actionErrorLine(
        action({
          status: "failed",
          error:
            "that Computer does not exist. Do not substitute another Computer for it without asking the User",
        }),
      ),
    ).toBe("That computer is not available to this run. Check its name.");
  });

  it("leaves ordinary command stderr that mentions a computer untouched", () => {
    for (const error of [
      "bash: pluto is offline",
      "stderr: that Computer does not exist in the config file",
      "the tool said: a granted Computer applies only in the owner's own Chat",
      "only the Bot's owner may use its granted Computers sometimes",
    ]) {
      expect(actionErrorLine(action({ status: "failed", error })), error).toBe(error);
    }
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
