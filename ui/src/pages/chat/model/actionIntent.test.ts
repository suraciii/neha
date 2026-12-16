import { describe, expect, it } from "vitest";
import { liveActionResultHint, liveActionSummary } from "./actionIntent";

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
