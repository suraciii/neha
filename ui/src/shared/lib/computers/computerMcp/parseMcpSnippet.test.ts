import { describe, expect, it } from "vitest";
import { detectLocalMcpInput, parseMcpSnippet } from "./parseMcpSnippet";

describe("parseMcpSnippet", () => {
  it("parses standard mcpServers JSON with multiple servers and env values", () => {
    const input = JSON.stringify({
      mcpServers: {
        playwright: {
          command: "npx",
          args: ["-y", "@playwright/mcp@latest", "--headless"],
          env: { PLAYWRIGHT_BROWSERS_PATH: "/cache/pw", DEBUG_PORT: 9222 },
        },
        filesystem: {
          command: "/opt/homebrew/bin/npx",
          args: ["-y", "@modelcontextprotocol/server-filesystem", "/Users/ada/Projects"],
          cwd: "/Users/ada",
          startup_timeout_secs: 90,
        },
      },
    });
    const parsed = parseMcpSnippet(input);
    expect(parsed).toEqual({
      kind: "servers",
      remoteUrls: [],
      servers: [
        {
          name: "playwright",
          command: "npx",
          args: ["-y", "@playwright/mcp@latest", "--headless"],
          env: { PLAYWRIGHT_BROWSERS_PATH: "/cache/pw", DEBUG_PORT: "9222" },
        },
        {
          name: "filesystem",
          command: "/opt/homebrew/bin/npx",
          args: ["-y", "@modelcontextprotocol/server-filesystem", "/Users/ada/Projects"],
          cwd: "/Users/ada",
          startup_timeout_secs: 90,
        },
      ],
    });
  });

  it("parses Neha mcp.json `servers` shape, single-entry fragments, and markdown fences", () => {
    const fenced =
      '```json\n"chrome-devtools": { "command": "npx", "args": ["-y", "chrome-devtools-mcp@latest"] },\n```';
    const parsed = parseMcpSnippet(fenced);
    expect(parsed).toEqual({
      kind: "servers",
      remoteUrls: [],
      servers: [
        {
          name: "chrome-devtools",
          command: "npx",
          args: ["-y", "chrome-devtools-mcp@latest"],
        },
      ],
    });

    const single = parseMcpSnippet(
      JSON.stringify({
        command: "npx",
        args: ["-y", "@playwright/mcp@latest"],
      }),
    );
    expect(single).toEqual({
      kind: "servers",
      remoteUrls: [],
      servers: [
        {
          name: "playwright-mcp",
          command: "npx",
          args: ["-y", "@playwright/mcp@latest"],
        },
      ],
    });
  });

  it("parses raw shell commands with quotes and leading env assignments", () => {
    const parsed = parseMcpSnippet(
      '$ API_TOKEN="secret value" npx -y @modelcontextprotocol/server-filesystem "/Users/ada/My Projects"',
    );
    expect(parsed).toEqual({
      kind: "servers",
      remoteUrls: [],
      servers: [
        {
          name: "filesystem",
          command: "npx",
          args: ["-y", "@modelcontextprotocol/server-filesystem", "/Users/ada/My Projects"],
          env: { API_TOKEN: "secret value" },
        },
      ],
    });
  });

  it("recognizes pasted remote HTTP URLs and JSON url entries as remote_only", () => {
    expect(parseMcpSnippet("https://mcp.example.com/mcp")).toEqual({
      kind: "remote_only",
      remoteUrls: [{ url: "https://mcp.example.com/mcp" }],
    });
    expect(
      parseMcpSnippet(
        JSON.stringify({
          mcpServers: {
            linear: { url: "https://mcp.linear.app/mcp" },
          },
        }),
      ),
    ).toEqual({
      kind: "remote_only",
      remoteUrls: [{ name: "linear", url: "https://mcp.linear.app/mcp" }],
    });
  });

  it("keeps remote URL hints alongside command servers in mixed JSON", () => {
    const parsed = parseMcpSnippet(
      JSON.stringify({
        mcpServers: {
          playwright: { command: "npx", args: ["-y", "@playwright/mcp@latest"] },
          linear: { serverUrl: "https://mcp.linear.app/mcp" },
        },
      }),
    );
    expect(parsed.kind).toBe("servers");
    if (parsed.kind === "servers") {
      expect(parsed.servers.map((s) => s.name)).toEqual(["playwright"]);
      expect(parsed.remoteUrls).toEqual([{ name: "linear", url: "https://mcp.linear.app/mcp" }]);
    }
  });

  it("reports structured failures on malformed JSON or empty objects", () => {
    expect(parseMcpSnippet("{ not valid json")).toEqual({ kind: "invalid", reason: "json" });
    expect(parseMcpSnippet("{}")).toEqual({ kind: "invalid", reason: "shape" });
    expect(parseMcpSnippet("   ")).toEqual({ kind: "empty" });
  });
});

describe("detectLocalMcpInput", () => {
  it("detects npx, uvx, and mcpServers JSON pasted into a remote URL input", () => {
    expect(detectLocalMcpInput("npx -y @playwright/mcp@latest")?.servers[0]?.name).toBe(
      "playwright-mcp",
    );
    expect(detectLocalMcpInput("uvx mcp-server-fetch")?.servers[0]?.name).toBe("mcp-server-fetch");
    expect(
      detectLocalMcpInput('{"mcpServers":{"files":{"command":"npx","args":["-y","fs-mcp"]}}}')
        ?.servers[0]?.name,
    ).toBe("files");
  });

  it("drops fractional zero and out-of-range timeouts and preserves Windows executable paths", () => {
    const parsed = parseMcpSnippet(
      JSON.stringify({
        command: "npx",
        args: ["-y", "local-mcp"],
        idle_timeout_secs: 0.5,
        startup_timeout_secs: 999,
        call_timeout_secs: 300,
      }),
    );
    expect(parsed).toEqual({
      kind: "servers",
      remoteUrls: [],
      servers: [
        {
          name: "local-mcp",
          command: "npx",
          args: ["-y", "local-mcp"],
          call_timeout_secs: 300,
        },
      ],
    });

    const winCmd = detectLocalMcpInput(String.raw`C:\Users\ada\bin\mcp.exe --stdio`);
    expect(winCmd?.servers).toEqual([
      {
        name: "mcp",
        command: String.raw`C:\Users\ada\bin\mcp.exe`,
        args: ["--stdio"],
      },
    ]);
  });

  it("parses claude mcp add, env prefixes, JSONC comments/trailing commas, and inline fences", () => {
    const claudeStdio = parseMcpSnippet(
      "claude mcp add -e API_KEY=secret playwright -- npx -y @playwright/mcp@latest",
    );
    expect(claudeStdio).toEqual({
      kind: "servers",
      remoteUrls: [],
      servers: [
        {
          name: "playwright",
          command: "npx",
          args: ["-y", "@playwright/mcp@latest"],
          env: { API_KEY: "secret" },
        },
      ],
    });
    expect(
      detectLocalMcpInput("claude mcp add playwright -- npx -y @playwright/mcp@latest")?.servers[0]
        ?.name,
    ).toBe("playwright");

    const claudeHttp = parseMcpSnippet(
      "claude mcp add --transport http notion https://mcp.notion.com/mcp",
    );
    expect(claudeHttp).toEqual({
      kind: "remote_only",
      remoteUrls: [{ name: "notion", url: "https://mcp.notion.com/mcp" }],
    });
    expect(
      detectLocalMcpInput("claude mcp add --transport http notion https://mcp.notion.com/mcp"),
    ).toBeNull();

    const envPrefix = parseMcpSnippet("env FOO=bar npx -y fs-mcp");
    expect(envPrefix).toEqual({
      kind: "servers",
      remoteUrls: [],
      servers: [{ name: "fs-mcp", command: "npx", args: ["-y", "fs-mcp"], env: { FOO: "bar" } }],
    });

    const jsonc = parseMcpSnippet(`// VS Code MCP config
{
  "mcpServers": {
    "github": {
      "command": "npx",
      "args": ["-y", "github-mcp",], // trailing comma
    },
  },
}`);
    expect(jsonc).toEqual({
      kind: "servers",
      remoteUrls: [],
      servers: [{ name: "github", command: "npx", args: ["-y", "github-mcp"] }],
    });

    // Without `--`, command flags such as `-y` and `--env=KEY=VAL` stay intact.
    const claudeNoSeparator = parseMcpSnippet(
      "claude mcp add --env=TOKEN=abc playwright npx -y @playwright/mcp@latest --headless",
    );
    expect(claudeNoSeparator).toEqual({
      kind: "servers",
      remoteUrls: [],
      servers: [
        {
          name: "playwright",
          command: "npx",
          args: ["-y", "@playwright/mcp@latest", "--headless"],
          env: { TOKEN: "abc" },
        },
      ],
    });

    // Bare inline fence without a language tag must not strip the command word.
    const bareInlineFence = detectLocalMcpInput("```npx -y @playwright/mcp@latest```");
    expect(bareInlineFence?.servers).toEqual([
      { name: "playwright-mcp", command: "npx", args: ["-y", "@playwright/mcp@latest"] },
    ]);

    // Inline code fence (as happens when a single-line `<input>` strips newlines).
    const inlineFence = detectLocalMcpInput(
      '```json {"mcpServers":{"files":{"command":"npx","args":["-y","fs-mcp"]}}} ```',
    );
    expect(inlineFence?.servers[0]?.name).toBe("files");
  });

  it("ignores normal remote URLs and bare hostnames", () => {
    expect(detectLocalMcpInput("https://mcp.example.com/mcp")).toBeNull();
    expect(detectLocalMcpInput("http://127.0.0.1:8787/mcp")).toBeNull();
    expect(detectLocalMcpInput("mcp.example.com")).toBeNull();
    expect(detectLocalMcpInput("npx")).toBeNull();
  });
});
