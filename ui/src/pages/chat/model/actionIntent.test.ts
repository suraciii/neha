import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { setLocale } from "@/shared/i18n";
import {
  clippedText,
  isFreeIntentSummary,
  liveActionResultHint,
  liveActionSummary,
  localizeResultHint,
  localizeScreenActFallback,
  normalizeFreeIntent,
  processSessionFromOutput,
} from "./actionIntent";

function useLocale(locale: "en-US" | "zh-CN") {
  flush(() => setLocale(locale));
}

beforeEach(() => {
  useLocale("en-US");
});

afterEach(() => {
  useLocale("en-US");
});

describe("liveActionSummary for built-in tools", () => {
  it("prefers a clean intent phrase for the broad tools and ignores bad values", () => {
    expect(liveActionSummary("shell", null, { command: "ls -la", summary: "  检查目录  " })).toBe(
      "检查目录",
    );
    expect(liveActionSummary("shell", null, { command: "ls -la", summary: " \n\t " })).toBe(
      "ls -la",
    );
    expect(liveActionSummary("shell", null, { command: "ls -la", summary: 42 })).toBe("ls -la");
    expect(
      liveActionSummary("screen_act", null, {
        summary: "点击登录按钮",
        actions: [{ kind: "left_click", x: 1, y: 2 }],
      }),
    ).toBe("点击登录按钮");
    expect(
      liveActionSummary("run_skill_script", null, {
        summary: "收集周报",
        skill: "weekly-report",
        script: "collect.sh",
      }),
    ).toBe("收集周报");
  });

  it("derives a shell phrase from the first command line, clipped at 80 characters", () => {
    expect(liveActionSummary("shell", null, { command: "\n  printf first  \nsecond line" })).toBe(
      "printf first",
    );
    expect(liveActionSummary("shell", null, { command: " \n " })).toBeNull();
    const long = liveActionSummary("shell", null, { command: "x".repeat(200) });
    expect(long?.endsWith("…")).toBe(true);
    expect(Array.from(long ?? "")).toHaveLength(80);
    const exact = "x".repeat(80);
    expect(liveActionSummary("shell", null, { command: exact })).toBe(exact);
  });

  it("derives a screen_act phrase from action kinds only", () => {
    expect(
      liveActionSummary("screen_act", null, {
        actions: [
          { kind: "left_click", x: 12, y: 34, text: "hunter2" },
          { kind: "type", text: "hunter2" },
          { kind: "key", key: "ENTER" },
        ],
      }),
    ).toBe("click → type → key");
    expect(
      liveActionSummary("screen_act", null, {
        actions: [
          { kind: "left_click", x: 1, y: 2 },
          { kind: "type", text: "hunter2" },
          { kind: "scroll", amount: 3 },
          { kind: "wait", ms: 100 },
        ],
      }),
    ).toBe("click → type → scroll → …");
    expect(
      liveActionSummary("screen_act", null, {
        actions: [{ kind: "type_secret", entry: "amazon-login", field: "password" }],
      }),
    ).toBe("type secret");
    expect(liveActionSummary("screen_act", null, { actions: [] })).toBeNull();
    const serialized = JSON.stringify([
      liveActionSummary("screen_act", null, {
        actions: [
          { kind: "left_click", x: 12, y: 34, text: "hunter2" },
          { kind: "type_secret", entry: "amazon-login", field: "password", text: "hunter2" },
        ],
      }),
    ]);
    for (const forbidden of ["hunter2", "amazon-login", "password", "12", "34"]) {
      expect(serialized).not.toContain(forbidden);
    }
  });

  it("reads process_start only from its label", () => {
    expect(
      liveActionSummary("process_start", null, {
        label: "  启动服务  ",
        summary: "ignored",
        command: "sleep 9",
      }),
    ).toBe("启动服务");
    expect(
      liveActionSummary("process_start", null, { label: " \t ", command: "sleep 9" }),
    ).toBeNull();
    expect(liveActionSummary("process_start", null, { label: 7, command: "sleep 9" })).toBeNull();
  });

  it("extracts process session ids from complete JSON output and rejects invalid or overlong values", () => {
    expect(processSessionFromOutput('{"session":"  sess-1  "}')).toBe("sess-1");
    expect(processSessionFromOutput('{"session":"   "}')).toBeNull();
    expect(processSessionFromOutput('{"session":42}')).toBeNull();
    expect(processSessionFromOutput('{"session_id":"sess-1"}')).toBeNull();
    expect(processSessionFromOutput("the action ran, but its output was withheld")).toBeNull();
    expect(processSessionFromOutput("not json")).toBeNull();
    expect(processSessionFromOutput("[]")).toBeNull();
    expect(processSessionFromOutput(null)).toBeNull();
    expect(processSessionFromOutput(undefined)).toBeNull();
    expect(processSessionFromOutput(JSON.stringify({ session: "x".repeat(128) }))).toBe(
      "x".repeat(128),
    );
    expect(processSessionFromOutput(JSON.stringify({ session: "x".repeat(129) }))).toBeNull();
  });

  it("propagates process_start labels to built-in process_read/write/stop without leaking session_id", () => {
    const labels = new Map<string, string>([["sess-1", "运行测试"]]);
    for (const tool of ["process_read", "process_write", "process_stop"]) {
      expect(liveActionSummary(tool, null, { session_id: "sess-1" }, labels)).toBe("运行测试");
      expect(liveActionSummary(tool, null, { session_id: "  sess-1  " }, labels)).toBe("运行测试");
      expect(liveActionSummary(tool, null, { session_id: "sess-unknown" }, labels)).toBeNull();
      expect(liveActionSummary(tool, null, { session_id: "  " }, labels)).toBeNull();
      expect(liveActionSummary(tool, null, { session_id: "sess-1" })).toBeNull();
    }
    // MCP tools with the same name never read built-in process labels.
    expect(liveActionSummary("process_read", "mcp-1", { session_id: "sess-1" }, labels)).toBe(
      "process_read · sess-1",
    );
  });

  it("summarizes file, transfer, skill, and secret-typing tools", () => {
    expect(liveActionSummary("read_file", null, { path: "notes.md" })).toBe("notes.md");
    expect(liveActionSummary("list_files", null, { path: "/home/user/project" })).toBe(
      "/home/user/project",
    );
    expect(
      liveActionSummary("transfer_file", null, {
        from_path: "/a/report.pdf",
        to_path: "C:\\shared\\report.pdf",
      }),
    ).toBe("report.pdf → report.pdf");
    expect(
      liveActionSummary("transfer_file", null, { from_path: "/a/report.pdf", to_path: "" }),
    ).toBe("report.pdf");
    expect(
      liveActionSummary("run_skill_script", null, {
        skill: "weekly-report",
        script: "collect.sh",
      }),
    ).toBe("weekly-report / collect.sh");
    expect(liveActionSummary("run_skill_script", null, { skill: "weekly-report" })).toBe(
      "weekly-report",
    );
    expect(liveActionSummary("skill", null, { name: "weekly-report" })).toBe("weekly-report");
    expect(liveActionSummary("app_type_secret", null, { entry: "amazon", field: "password" })).toBe(
      null,
    );
    expect(liveActionSummary("shell", null, { command: "true", summary: "x\u0000y\nz" })).toBe(
      "x y z",
    );
    expect(liveActionSummary("read_file", null, "not-an-object")).toBeNull();
  });
});

describe("liveActionSummary for MCP tools", () => {
  it("prefers semantic keys in order and skips blank values", () => {
    expect(
      liveActionSummary("search", "server-1", {
        query: "  ",
        q: "",
        keyword: "release notes",
        url: "https://example.com",
      }),
    ).toBe("search · release notes");
    expect(
      liveActionSummary("fetch", "server-1", { url: "https://example.com/page", path: "/x" }),
    ).toBe("fetch · https://example.com/page");
  });

  it("falls back to a short non-sensitive scalar and skips secrets and long values", () => {
    expect(liveActionSummary("tool", "s1", { token: "sekret", limit: 20 })).toBe("tool · 20");
    expect(
      liveActionSummary("tool", "s1", {
        password: "hunter2",
        apiKey: "abc",
        private_key: "xyz",
        "my-key": "zzz",
        Authorization: "Bearer",
        credential: "c",
        note: "ok",
      }),
    ).toBe("tool · ok");
    expect(
      liveActionSummary("tool", "s1", {
        secret: "hunter2",
        long: "x".repeat(121),
      }),
    ).toBeNull();
    expect(liveActionSummary("tool", "s1", { count: true })).toBe("tool · true");
    expect(liveActionSummary("tool", "s1", {})).toBeNull();
    expect(liveActionSummary("tool", "s1", { query: "a\u0000b" })).not.toContain("\u0000");
  });
});

describe("liveActionResultHint", () => {
  const base = { tool: "shell", server: null, status: "succeeded", output: "", truncated: false };

  it("reports a non-zero shell exit and stays silent on zero or no code", () => {
    expect(liveActionResultHint({ ...base, exitCode: 7 })).toBe("exit 7");
    expect(liveActionResultHint({ ...base, exitCode: 0 })).toBeNull();
    expect(liveActionResultHint({ ...base, exitCode: null })).toBeNull();
    expect(liveActionResultHint({ ...base, status: "failed", exitCode: 2 })).toBe("exit 2");
  });

  it("counts entries in a complete list_files result", () => {
    expect(
      liveActionResultHint({
        ...base,
        tool: "list_files",
        output: "a.txt\n\nb.txt\n",
      }),
    ).toBe("2 entries");
    expect(liveActionResultHint({ ...base, tool: "list_files", output: "only.txt\n" })).toBe(
      "1 entry",
    );
    expect(liveActionResultHint({ ...base, tool: "list_files", output: "" })).toBe("0 entries");
    expect(
      liveActionResultHint({ ...base, tool: "list_files", output: "a\nb", truncated: true }),
    ).toBeNull();
    expect(
      liveActionResultHint({
        ...base,
        tool: "list_files",
        output: "a\nb",
        omittedBytes: 4,
      }),
    ).toBeNull();
    expect(
      liveActionResultHint({ ...base, tool: "list_files", output: "a\nb", status: "failed" }),
    ).toBeNull();
  });

  it("counts Computers and Bots from complete JSON listings", () => {
    expect(
      liveActionResultHint({
        ...base,
        tool: "list_computers",
        output: JSON.stringify({ computers: [{ id: "c1" }, { id: "c2" }, { id: "c3" }] }),
      }),
    ).toBe("3 computers");
    expect(
      liveActionResultHint({
        ...base,
        tool: "space_list_computers",
        output: JSON.stringify({ computers: [{ id: "c1" }] }),
      }),
    ).toBe("1 computer");
    expect(
      liveActionResultHint({
        ...base,
        tool: "space_list_bots",
        output: JSON.stringify({ bots: [] }),
      }),
    ).toBe("0 bots");
    expect(
      liveActionResultHint({
        ...base,
        tool: "space_list_bots",
        output: JSON.stringify({ bots: [1, 2] }),
      }),
    ).toBe("2 bots");
    expect(
      liveActionResultHint({
        ...base,
        tool: "process_list",
        output: JSON.stringify({ sessions: [{ session: "s1" }] }),
      }),
    ).toBe("1 session");
    expect(
      liveActionResultHint({
        ...base,
        tool: "process_list",
        output: JSON.stringify({ sessions: [{ session: "s1" }, { session: "s2" }] }),
      }),
    ).toBe("2 sessions");
    expect(liveActionResultHint({ ...base, tool: "process_list", output: "not json" })).toBeNull();
    expect(
      liveActionResultHint({ ...base, tool: "space_list_bots", output: "not json" }),
    ).toBeNull();
    expect(
      liveActionResultHint({
        ...base,
        tool: "space_list_computers",
        output: JSON.stringify({ computers: "nope" }),
      }),
    ).toBeNull();
  });

  it("never reads a withheld Vault result or an MCP result as a hint", () => {
    for (const output of [
      "the action ran, but its output was withheld",
      "the action failed, and its output was withheld",
    ]) {
      expect(liveActionResultHint({ ...base, tool: "list_files", output })).toBeNull();
      expect(liveActionResultHint({ ...base, tool: "process_list", output })).toBeNull();
    }
    expect(
      liveActionResultHint({
        tool: "list_files",
        server: "server-1",
        status: "succeeded",
        output: "a\nb",
        truncated: false,
      }),
    ).toBeNull();
    expect(liveActionResultHint({ ...base, tool: "read_file", output: "notes" })).toBeNull();
  });
});

describe("clippedText boundaries", () => {
  it("returns text at or below the limit and clips only past it", () => {
    expect(clippedText("x".repeat(80), 80)).toBe("x".repeat(80));
    const clipped = clippedText("x".repeat(81), 80);
    expect(clipped).toBe(`${"x".repeat(79)}…`);
    expect(Array.from(clipped)).toHaveLength(80);
    expect(clippedText("abc", 3)).toBe("abc");
    expect(clippedText("abcd", 3)).toBe("ab…");
    expect(clippedText("ab", 1)).toBe("…");
    expect(clippedText("anything", 0)).toBe("");
    expect(clippedText("anything", -1)).toBe("");
  });
});

describe("localizeResultHint", () => {
  it("localizes the known cues in English and Chinese and passes unknown text through", () => {
    useLocale("en-US");
    expect(localizeResultHint("exit 1")).toBe("exit 1");
    expect(localizeResultHint("exit -2")).toBe("exit -2");
    expect(localizeResultHint("1 entry")).toBe("1 entry");
    expect(localizeResultHint("12 entries")).toBe("12 entries");
    expect(localizeResultHint("3 computers")).toBe("3 computers");
    expect(localizeResultHint("1 computer")).toBe("1 computer");
    expect(localizeResultHint("2 bots")).toBe("2 bots");
    expect(localizeResultHint("1 bot")).toBe("1 bot");
    expect(localizeResultHint("2 sessions")).toBe("2 sessions");
    expect(localizeResultHint("1 session")).toBe("1 session");
    expect(localizeResultHint("custom cue")).toBe("custom cue");
    expect(localizeResultHint("  custom cue  ")).toBe("custom cue");
    expect(localizeResultHint(null)).toBeNull();
    expect(localizeResultHint(undefined)).toBeNull();
    expect(localizeResultHint("")).toBeNull();
    expect(localizeResultHint("   ")).toBeNull();

    useLocale("zh-CN");
    expect(localizeResultHint("exit 1")).toBe("退出码 1");
    expect(localizeResultHint("exit -2")).toBe("退出码 -2");
    expect(localizeResultHint("1 entry")).toBe("1 项");
    expect(localizeResultHint("12 entries")).toBe("12 项");
    expect(localizeResultHint("3 computers")).toBe("3 台电脑");
    expect(localizeResultHint("1 computer")).toBe("1 台电脑");
    expect(localizeResultHint("2 bots")).toBe("2 个 Bot");
    expect(localizeResultHint("1 bot")).toBe("1 个 Bot");
    expect(localizeResultHint("2 sessions")).toBe("2 个会话");
    expect(localizeResultHint("1 session")).toBe("1 个会话");
    expect(localizeResultHint("custom cue")).toBe("custom cue");
  });
});

describe("localizeScreenActFallback", () => {
  it("localizes known English kind chains and leaves everything else alone", () => {
    useLocale("en-US");
    expect(localizeScreenActFallback("screen_act", "click → type → key")).toBe(
      "click → type → key",
    );
    expect(localizeScreenActFallback("screen_act", "click → type → key → …")).toBe(
      "click → type → key → …",
    );

    useLocale("zh-CN");
    expect(localizeScreenActFallback("screen_act", "click")).toBe("点击");
    expect(localizeScreenActFallback("screen_act", "type secret")).toBe("输入密钥");
    expect(localizeScreenActFallback("screen_act", "click → type → key")).toBe(
      "点击 → 输入 → 按键",
    );
    expect(localizeScreenActFallback("screen_act", "click → type → key → …")).toBe(
      "点击 → 输入 → 按键 → …",
    );
    expect(localizeScreenActFallback("screen_act", "点击登录按钮")).toBe("点击登录按钮");
    expect(localizeScreenActFallback("screen_act", "click → unknown")).toBe("click → unknown");
    expect(localizeScreenActFallback("screen_act", "click → … → key")).toBe("click → … → key");
    expect(localizeScreenActFallback("screen_act", "")).toBe("");
    expect(localizeScreenActFallback("screen_act", null)).toBeNull();
    expect(localizeScreenActFallback("screen_act", undefined)).toBeNull();
    expect(localizeScreenActFallback("shell", "click → type")).toBe("click → type");
    expect(localizeScreenActFallback("screen_act", "click → type", true)).toBe("click → type");
  });
});

describe("free intent classification", () => {
  it("separates model intent phrases from deterministic shell, screen, and skill fallbacks", () => {
    expect(isFreeIntentSummary("shell", null, "检查部署配置")).toBe(true);
    expect(isFreeIntentSummary("shell", null, "Check deployment config")).toBe(true);
    expect(isFreeIntentSummary("shell", null, "Write deploy notes")).toBe(true);
    for (const command of [
      "pytest",
      "pytest -q",
      "echo deploy-a",
      "sleep 14",
      "git status",
      "./deploy.sh",
      "printf hi > a.txt",
    ]) {
      expect(isFreeIntentSummary("shell", null, command), command).toBe(false);
    }
    expect(isFreeIntentSummary("process_start", null, "启动服务")).toBe(true);
    expect(isFreeIntentSummary("process_start", null, "sleep 14")).toBe(true);
    // A reopened Run can fall back to the tool name; that is not an intent.
    expect(isFreeIntentSummary("process_start", null, "process_start")).toBe(false);
    expect(isFreeIntentSummary("screen_act", null, "click → type → key")).toBe(false);
    expect(isFreeIntentSummary("screen_act", null, "点击登录按钮")).toBe(true);
    expect(isFreeIntentSummary("run_skill_script", null, "weekly-report / collect.sh")).toBe(false);
    expect(isFreeIntentSummary("run_skill_script", null, "收集周报")).toBe(true);
    expect(isFreeIntentSummary("read_file", null, "config.toml")).toBe(false);
    expect(isFreeIntentSummary("search", "server-1", "release notes")).toBe(false);
    expect(isFreeIntentSummary("shell", null, "")).toBe(false);
    expect(isFreeIntentSummary("shell", null, null)).toBe(false);
  });

  it("drops a leading 正在 from a free intent without losing the phrase", () => {
    expect(normalizeFreeIntent("  正在检查部署配置  ")).toBe("检查部署配置");
    expect(normalizeFreeIntent("正在 检查部署配置")).toBe("检查部署配置");
    expect(normalizeFreeIntent("检查部署配置")).toBe("检查部署配置");
    expect(normalizeFreeIntent("正在")).toBe("");
  });
});
