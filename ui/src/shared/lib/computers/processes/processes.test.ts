import { createRoot, createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { type Commands, ProtocolError } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import {
  canAdjustBackgroundLimit,
  codingAgentKind,
  codingAgentLabel,
  commandHeadline,
  createProcessList,
  detectCodingAgent,
  ENDED_PROCESS_LIMIT,
  listedProcesses,
  type ProcessList,
  type ProcessListFilter,
  processBotName,
  processConversationName,
  processCwd,
  processDetail,
  processDuration,
  processTitle,
  resolveCodingAgent,
  runningProcessCountsByThread,
  runningProcesses,
  sessionsOf,
  shortCwd,
  watchProcessChanges,
} from "./processes";

type Item = Parameters<typeof processTitle>[0];

function item(overrides: Partial<Item> = {}): Item {
  return {
    session_id: "session-0000000000000001",
    computer: "p1",
    bot: "b1",
    status: "running",
    started_at: "2026-01-01T00:00:00.000Z",
    can_inspect: true,
    can_stop: true,
    ...overrides,
  };
}

afterEach(() => {
  setLocale("en-US");
});

describe("process list reading", () => {
  it("reads a list answer defensively", () => {
    expect(sessionsOf({ sessions: [item()] })).toHaveLength(1);
    expect(sessionsOf({ sessions: undefined })).toEqual([]);
    expect(sessionsOf(null)).toEqual([]);
    expect(sessionsOf("nonsense")).toEqual([]);
  });

  it("counts only running sessions and keeps a capped run of ended ones", () => {
    const running = item({ session_id: "running", status: "running" });
    const ended = Array.from({ length: ENDED_PROCESS_LIMIT + 3 }, (_, index) =>
      item({ session_id: `ended-${index}`, status: "exited", exit_code: 0 }),
    );
    expect(runningProcesses([running, ...ended])).toEqual([running]);
    const listed = listedProcesses([running, ...ended]);
    expect(listed[0]).toBe(running);
    expect(listed).toHaveLength(1 + ENDED_PROCESS_LIMIT);
    expect(listedProcesses(ended)).toHaveLength(ENDED_PROCESS_LIMIT);
  });
});

describe("process wording", () => {
  it("names a row by its label, then its command's first line, then its session", () => {
    expect(processTitle(item({ label: "Dev server", command: "bun dev" }))).toBe("Dev server");
    expect(processTitle(item({ command: "bun dev --port 4000\nignored" }))).toBe(
      "bun dev --port 4000",
    );
    expect(processTitle(item({ can_inspect: false }))).toBe("Another user's process");
    // The redaction wins before any field is read: a record an older Space
    // left labelled must still read as another User's process.
    expect(
      processTitle(item({ can_inspect: false, label: "Leaked label", command: "leaked" })),
    ).toBe("Another user's process");
    expect(commandHeadline("  npm test  ")).toBe("npm test");
  });

  it("keeps only the last two working-directory segments", () => {
    expect(shortCwd("/workspace/neha/ui")).toBe("…/neha/ui");
    expect(shortCwd("/work")).toBe("/work");
    expect(shortCwd("C:\\Users\\ada\\app")).toBe("…\\ada\\app");
    expect(processCwd(item({ cwd: "/workspace/neha/ui" }))).toBe("…/neha/ui");
    expect(processCwd(item({ can_inspect: false, cwd: "/workspace/neha/ui" }))).toBeNull();
    expect(processCwd(item())).toBeNull();
  });

  it("reports uptime for a running session and a code for an ended one", () => {
    const now = Date.parse("2026-01-01T00:05:00.000Z");
    expect(processDuration(item(), now)).toBe("5m 0s");
    expect(processDetail(item(), now)).toBe("5m 0s");
    expect(processDetail(item({ status: "exited", exit_code: 2 }), now)).toBe("Exit code 2");
    expect(processDetail(item({ status: "exited" }), now)).toBeNull();
    expect(processDuration(item({ started_at: undefined }), now)).toBeNull();
  });
});

describe("coding agent detection", () => {
  it("recognizes the six tools behind common command wrappers", () => {
    expect(
      detectCodingAgent(
        item({
          command:
            'cd /workspace/neha && env NODE_ENV=test /usr/local/bin/dsh --profile headless --session-id=session-abc --json "fix it"',
        }),
      ),
    ).toEqual({
      tool: "dsh",
      sessionId: "session-abc",
      copyValue: "session-abc",
      copyKind: "session",
    });
    expect(
      detectCodingAgent(
        item({ command: "npx pi -p --mode json --session-id session-pi --session ignored" }),
      ),
    ).toEqual({
      tool: "pi",
      sessionId: "session-pi",
      copyValue: "pi --session session-pi",
      copyKind: "resume",
    });
    expect(detectCodingAgent(item({ command: "pnpm exec pi --session=session-two" }))).toEqual({
      tool: "pi",
      sessionId: "session-two",
      copyValue: "pi --session session-two",
      copyKind: "resume",
    });
    expect(
      detectCodingAgent(item({ command: "pnpm exec /opt/bin/codex exec resume codex-one" })),
    ).toEqual({
      tool: "Codex",
      sessionId: "codex-one",
      copyValue: "codex resume codex-one",
      copyKind: "resume",
    });
    expect(detectCodingAgent(item({ command: "codex resume codex-two" }))).toEqual({
      tool: "Codex",
      sessionId: "codex-two",
      copyValue: "codex resume codex-two",
      copyKind: "resume",
    });
    expect(
      detectCodingAgent(item({ command: "env FOO=bar claude --session-id=claude-one" })),
    ).toEqual({
      tool: "Claude",
      sessionId: "claude-one",
      copyValue: "claude --resume claude-one",
      copyKind: "resume",
    });
    expect(detectCodingAgent(item({ command: 'claude --resume "claude two"' }))).toEqual({
      tool: "Claude",
      sessionId: null,
      copyValue: null,
      copyKind: null,
    });
    expect(detectCodingAgent(item({ command: "claude --resume claude-two" }))).toEqual({
      tool: "Claude",
      sessionId: "claude-two",
      copyValue: "claude --resume claude-two",
      copyKind: "resume",
    });
    expect(detectCodingAgent(item({ command: 'claude -r claude-short -p "continue"' }))).toEqual({
      tool: "Claude",
      sessionId: "claude-short",
      copyValue: "claude --resume claude-short",
      copyKind: "resume",
    });
    expect(
      detectCodingAgent(
        item({ command: 'env FOO=bar agy --resume conv-123 -p "continue auth fix"' }),
      ),
    ).toEqual({
      tool: "Antigravity",
      sessionId: "conv-123",
      copyValue: "agy --resume conv-123",
      copyKind: "resume",
    });
    expect(
      detectCodingAgent(item({ command: 'agy --conversation conv-456 -p "inspect tests"' })),
    ).toEqual({
      tool: "Antigravity",
      sessionId: "conv-456",
      copyValue: "agy --resume conv-456",
      copyKind: "resume",
    });
    expect(detectCodingAgent(item({ command: 'agy -r conv-789 -p "follow up"' }))).toEqual({
      tool: "Antigravity",
      sessionId: "conv-789",
      copyValue: "agy --resume conv-789",
      copyKind: "resume",
    });
    expect(
      detectCodingAgent(
        item({
          command:
            'cd /repo && opencode run --standalone --format json --auto -s ses_fix_auth "task"',
        }),
      ),
    ).toEqual({
      tool: "OpenCode",
      sessionId: "ses_fix_auth",
      copyValue: "opencode -s ses_fix_auth",
      copyKind: "resume",
    });
    expect(detectCodingAgent(item({ command: "opencode --session ses_123" }))).toEqual({
      tool: "OpenCode",
      sessionId: "ses_123",
      copyValue: "opencode -s ses_123",
      copyKind: "resume",
    });
    expect(detectCodingAgent(item({ command: "opencode -s ses_456" }))).toEqual({
      tool: "OpenCode",
      sessionId: "ses_456",
      copyValue: "opencode -s ses_456",
      copyKind: "resume",
    });
  });

  it("reads the recommended command line for each tool", () => {
    expect(
      detectCodingAgent(
        item({
          command:
            'dsh --profile headless --session-id session-abc --json --approval-policy never "task"',
        }),
      ),
    ).toEqual({
      tool: "dsh",
      sessionId: "session-abc",
      copyValue: "session-abc",
      copyKind: "session",
    });
    expect(
      detectCodingAgent(item({ command: 'pi --session-id pi-fix-auth -p --mode json "task"' })),
    ).toEqual({
      tool: "pi",
      sessionId: "pi-fix-auth",
      copyValue: "pi --session pi-fix-auth",
      copyKind: "resume",
    });
    expect(
      detectCodingAgent(item({ command: 'codex exec resume thread-123 --json "follow-up"' })),
    ).toEqual({
      tool: "Codex",
      sessionId: "thread-123",
      copyValue: "codex resume thread-123",
      copyKind: "resume",
    });
    expect(
      detectCodingAgent(
        item({
          command:
            'claude --resume claude-123 -p --output-format json --permission-mode acceptEdits "follow-up"',
        }),
      ),
    ).toEqual({
      tool: "Claude",
      sessionId: "claude-123",
      copyValue: "claude --resume claude-123",
      copyKind: "resume",
    });
    expect(detectCodingAgent(item({ command: 'agy --resume conv_abc -p "continue"' }))).toEqual({
      tool: "Antigravity",
      sessionId: "conv_abc",
      copyValue: "agy --resume conv_abc",
      copyKind: "resume",
    });
    expect(
      detectCodingAgent(
        item({
          command: 'opencode run --standalone --format json --auto -s ses_fix_auth "task"',
        }),
      ),
    ).toEqual({
      tool: "OpenCode",
      sessionId: "ses_fix_auth",
      copyValue: "opencode -s ses_fix_auth",
      copyKind: "resume",
    });
  });

  it("reads a codex resume id after its leading global options", () => {
    for (const [command, id] of [
      ["codex -a never exec resume codex-approval", "codex-approval"],
      ["codex --sandbox workspace-write resume codex-sandbox", "codex-sandbox"],
      ["codex -m gpt-5 --ask-for-approval=never -c k=v resume codex-combined", "codex-combined"],
      [
        "codex -p work -C /tmp -s read-only -a on-request -c k=v -m gpt-5 exec resume codex-short",
        "codex-short",
      ],
      [
        "codex --model gpt-5 --config k=v --profile work --cd /tmp --sandbox read-only resume codex-long",
        "codex-long",
      ],
      ["codex --oss --search resume codex-boolean", "codex-boolean"],
      ["codex --approve-for-me --worktree --strict-config resume codex-modern", "codex-modern"],
      [
        "codex --no-daemon --add-dir /tmp -i shot.png --enable beta resume codex-more",
        "codex-more",
      ],
      [
        "codex --remote ws://localhost:9000 --local-provider ollama --disable alpha exec resume codex-remote",
        "codex-remote",
      ],
      [
        "codex --add-dir=/tmp --remote-auth-token-env=T --no-alt-screen resume codex-equals",
        "codex-equals",
      ],
      [
        "codex --full-auto --dangerously-bypass-approvals-and-sandbox exec resume codex-skip",
        "codex-skip",
      ],
      ["C:\\tools\\codex.exe -a never exec resume codex-win", "codex-win"],
    ] as const) {
      expect(detectCodingAgent(item({ command })), command).toEqual({
        tool: "Codex",
        sessionId: id,
        copyValue: `codex resume ${id}`,
        copyKind: "resume",
      });
    }
  });

  it("refuses to guess a codex resume id across boundaries or operators", () => {
    for (const command of [
      "codex -- resume codex-after-boundary",
      "codex -a never -- exec resume codex-after-boundary",
      "codex resume -- codex-double-dash",
      "codex -a",
      "codex -a resume codex-missing",
      "codex -a never exec",
      "codex -a never exec review codex-review",
      "codex --unknown resume codex-unknown",
      "codex exec --json resume codex-not-first",
      "codex resume abc;echo x",
      "codex resume abc|cat",
      "codex -a never resume abc&&id",
      "codex -a never;resume abc",
      "codex -a never&&resume abc",
      "codex -a never resume --json",
    ]) {
      expect(detectCodingAgent(item({ command })), command).toEqual({
        tool: "Codex",
        sessionId: null,
        copyValue: null,
        copyKind: null,
      });
    }
  });

  it("keeps the tool when no safe session flag is present", () => {
    expect(detectCodingAgent(item({ command: 'dsh --profile headless "fix"' }))).toEqual({
      tool: "dsh",
      sessionId: null,
      copyValue: null,
      copyKind: null,
    });
    expect(detectCodingAgent(item({ command: "bun dev --port 4000" }))).toBeNull();
    expect(
      detectCodingAgent(item({ command: "claude --resume first\nclaude --resume second" })),
    ).toEqual({
      tool: "Claude",
      sessionId: "first",
      copyValue: "claude --resume first",
      copyKind: "resume",
    });
  });

  it("never reads a process the caller may not inspect", () => {
    expect(
      detectCodingAgent(item({ can_inspect: false, command: "claude --resume session-one" })),
    ).toBeNull();
    expect(detectCodingAgent(item({ command: undefined }))).toBeNull();
  });

  it("drops a truncated quote fragment instead of copying half an identifier", () => {
    for (const command of [
      'dsh --session-id "session-abc',
      "claude --resume 'claude-abc",
      'codex exec resume "codex-abc',
      'dsh --prompt "unclosed --session-id session-abc',
    ]) {
      const found = detectCodingAgent(item({ command }));
      expect(found, command).not.toBeNull();
      expect(found?.sessionId, command).toBeNull();
      expect(found?.copyValue, command).toBeNull();
      expect(found?.copyKind, command).toBeNull();
    }
    // A complete token before the truncated tail still identifies the session.
    expect(
      detectCodingAgent(item({ command: 'dsh --session-id session-ok --prompt "truncated' }))
        ?.sessionId,
    ).toBe("session-ok");
  });

  it("keeps escaped quotes inside one literal prompt token", () => {
    expect(
      detectCodingAgent(
        item({
          command: 'dsh --prompt "fix \\" --session-id fake-id \\" bug" --session-id real-id',
        }),
      ),
    ).toEqual({
      tool: "dsh",
      sessionId: "real-id",
      copyValue: "real-id",
      copyKind: "session",
    });
    expect(
      detectCodingAgent(item({ command: 'dsh --prompt "fix \\" --session-id fake-id \\" bug"' })),
    ).toEqual({ tool: "dsh", sessionId: null, copyValue: null, copyKind: null });
  });

  it("skips prompt values and stops flag scanning at shell boundaries", () => {
    expect(detectCodingAgent(item({ command: 'claude -p "--resume=example"' }))).toEqual({
      tool: "Claude",
      sessionId: null,
      copyValue: null,
      copyKind: null,
    });
    expect(detectCodingAgent(item({ command: "claude -p --resume=example" }))).toEqual({
      tool: "Claude",
      sessionId: null,
      copyValue: null,
      copyKind: null,
    });
    expect(detectCodingAgent(item({ command: 'agy -p "--resume fake"' }))).toEqual({
      tool: "Antigravity",
      sessionId: null,
      copyValue: null,
      copyKind: null,
    });
    expect(detectCodingAgent(item({ command: "agy -p --resume fake" }))).toEqual({
      tool: "Antigravity",
      sessionId: null,
      copyValue: null,
      copyKind: null,
    });
    expect(detectCodingAgent(item({ command: 'opencode run --prompt "--session fake"' }))).toEqual({
      tool: "OpenCode",
      sessionId: null,
      copyValue: null,
      copyKind: null,
    });
    expect(
      detectCodingAgent(item({ command: 'dsh "build" && other --session-id wrong-123' })),
    ).toEqual({ tool: "dsh", sessionId: null, copyValue: null, copyKind: null });
    expect(
      detectCodingAgent(item({ command: 'dsh "build"; other --session-id wrong-123' })),
    ).toEqual({ tool: "dsh", sessionId: null, copyValue: null, copyKind: null });
    expect(detectCodingAgent(item({ command: "claude -p -- --resume foo" }))).toEqual({
      tool: "Claude",
      sessionId: null,
      copyValue: null,
      copyKind: null,
    });
    expect(
      detectCodingAgent(item({ command: "dsh --session-id good && other --session-id wrong" })),
    ).toEqual({
      tool: "dsh",
      sessionId: "good",
      copyValue: "good",
      copyKind: "session",
    });
  });

  it("skips cd directories and wrapper options before the program", () => {
    expect(detectCodingAgent(item({ command: "cd -P /tmp/claude" }))).toBeNull();
    expect(
      detectCodingAgent(item({ command: "cd -P /tmp && claude --resume claude-after-cd" })),
    ).toEqual({
      tool: "Claude",
      sessionId: "claude-after-cd",
      copyValue: "claude --resume claude-after-cd",
      copyKind: "resume",
    });
    expect(detectCodingAgent(item({ command: "cd /tmp; pi --session pi-after-cd" }))).toEqual({
      tool: "pi",
      sessionId: "pi-after-cd",
      copyValue: "pi --session pi-after-cd",
      copyKind: "resume",
    });
    expect(detectCodingAgent(item({ command: "/usr/bin/env npx -y pi --session-id s1" }))).toEqual({
      tool: "pi",
      sessionId: "s1",
      copyValue: "pi --session s1",
      copyKind: "resume",
    });
    expect(
      detectCodingAgent(
        item({ command: "/usr/bin/env -u HOME -i -- npx --yes dsh --session-id s2" }),
      ),
    ).toEqual({
      tool: "dsh",
      sessionId: "s2",
      copyValue: "s2",
      copyKind: "session",
    });
  });

  it("recognizes Windows program names and shim suffixes", () => {
    expect(
      detectCodingAgent(item({ command: "C:\\Users\\ada\\bin\\dsh.exe --session-id session-win" })),
    ).toEqual({
      tool: "dsh",
      sessionId: "session-win",
      copyValue: "session-win",
      copyKind: "session",
    });
    expect(detectCodingAgent(item({ command: "claude.cmd --resume claude-win" }))).toEqual({
      tool: "Claude",
      sessionId: "claude-win",
      copyValue: "claude --resume claude-win",
      copyKind: "resume",
    });
    expect(detectCodingAgent(item({ command: "PI.EXE --session-id pi-win" }))).toEqual({
      tool: "pi",
      sessionId: "pi-win",
      copyValue: "pi --session pi-win",
      copyKind: "resume",
    });
    expect(detectCodingAgent(item({ command: "codex.cmd resume codex-win" }))).toEqual({
      tool: "Codex",
      sessionId: "codex-win",
      copyValue: "codex resume codex-win",
      copyKind: "resume",
    });
    expect(
      detectCodingAgent(item({ command: 'C:\\Users\\ada\\bin\\agy.exe --resume agy-win -p "go"' })),
    ).toEqual({
      tool: "Antigravity",
      sessionId: "agy-win",
      copyValue: "agy --resume agy-win",
      copyKind: "resume",
    });
    expect(
      detectCodingAgent(item({ command: 'C:\\tools\\opencode.exe run -s ses_win "task"' })),
    ).toEqual({
      tool: "OpenCode",
      sessionId: "ses_win",
      copyValue: "opencode -s ses_win",
      copyKind: "resume",
    });
  });

  it("rejects identifiers that could inject a command or a flag", () => {
    const malicious = [
      'dsh --session-id "$(rm -rf /)"',
      "pi --session 'abc;rm -rf /'",
      "codex resume 'abc|cat'",
      "claude --resume 'a b'",
      "claude --resume=../../etc/passwd",
      "claude --resume=abc&calc",
      "claude --resume abc;rm",
      "claude --resume --dangerously-skip-permissions",
      "claude -r 'bad;id'",
      'agy --resume "$(rm -rf /)"',
      "agy --conversation 'conv;ls'",
      "agy -r -flag",
      'opencode run -s "$(whoami)" "task"',
      "opencode --session 'ses;rm -rf /'",
      "opencode -s ../../etc/passwd",
      "dsh --session-id -abc",
      `dsh --session-id ${"a".repeat(129)}`,
    ];
    for (const command of malicious) {
      const found = detectCodingAgent(item({ command }));
      expect(found, command).not.toBeNull();
      expect(found?.sessionId, command).toBeNull();
      expect(found?.copyValue, command).toBeNull();
      expect(found?.copyKind, command).toBeNull();
    }
    expect(
      detectCodingAgent(item({ command: `dsh --session-id ${"a".repeat(128)}` }))?.sessionId,
    ).toHaveLength(128);
  });
});

describe("coding agent rows", () => {
  it("names each tool in the reader's words", () => {
    expect(
      ["dsh", "pi", "codex", "claude", "agy", "opencode"].map((kind) =>
        codingAgentLabel(kind as Parameters<typeof codingAgentLabel>[0]),
      ),
    ).toEqual(["dsh", "pi", "Codex", "Claude", "Antigravity", "OpenCode"]);
  });

  it("trusts the backend's tool and session over the recorded command line", () => {
    // The starter passed the session through a wrapper the client cannot read:
    // the row still names the tool and copies the resume command it now knows.
    const wrapped = item({
      command: "node run-agent.mjs --task-file /tmp/task.txt",
      agent_tool: "claude",
      agent_session_id: "session-from-stream",
    });
    expect(codingAgentKind(wrapped)).toBe("claude");
    expect(resolveCodingAgent(wrapped)).toEqual({
      kind: "claude",
      tool: "Claude",
      sessionId: "session-from-stream",
      copyValue: "claude --resume session-from-stream",
      copyKind: "resume",
    });
  });

  it("keeps the backend's tool apart from an unrelated command", () => {
    expect(codingAgentKind(item({ command: "bun dev", agent_tool: "opencode" }))).toBe("opencode");
    expect(resolveCodingAgent(item({ command: "bun dev", agent_tool: "opencode" }))).toEqual({
      kind: "opencode",
      tool: "OpenCode",
      sessionId: null,
      copyValue: null,
      copyKind: null,
    });
  });

  it("falls back to the command's session when the Space names none", () => {
    expect(
      resolveCodingAgent(item({ command: "codex exec resume thread-9", agent_tool: "codex" })),
    ).toEqual({
      kind: "codex",
      tool: "Codex",
      sessionId: "thread-9",
      copyValue: "codex resume thread-9",
      copyKind: "resume",
    });
  });

  it("never shows or copies an unsafe backend identifier", () => {
    const unsafe = item({
      command: "dsh --profile headless",
      agent_tool: "dsh",
      agent_session_id: "bad id; rm -rf /",
    });
    expect(resolveCodingAgent(unsafe)).toEqual({
      kind: "dsh",
      tool: "dsh",
      sessionId: null,
      copyValue: null,
      copyKind: null,
    });
    // A safe command-line identifier must not stand in for a rejected backend one.
    expect(
      resolveCodingAgent(
        item({
          command: "claude --resume safe-from-command",
          agent_tool: "claude",
          agent_session_id: "$(whoami)",
        }),
      )?.sessionId,
    ).toBeNull();
  });

  it("reads nothing from a process the caller may not inspect", () => {
    const redacted = item({
      can_inspect: false,
      command: "claude --resume session-one",
      agent_tool: "claude",
      agent_session_id: "session-one",
    });
    expect(codingAgentKind(redacted)).toBeNull();
    expect(resolveCodingAgent(redacted)).toBeNull();
  });
});

function deferred<T = unknown>() {
  let resolve = (_value: T) => {};
  let reject = (_reason: unknown) => {};
  const promise = new Promise<T>((settle, fail) => {
    resolve = settle;
    reject = fail;
  });
  return { promise, resolve, reject };
}

async function settle() {
  flush();
  for (let index = 0; index < 4; index += 1) await Promise.resolve();
  flush();
}

function setupProcessList(
  answer: (name: string, args?: Record<string, unknown>) => unknown | Promise<unknown>,
  initial: { filter?: ProcessListFilter | null; supported?: boolean } = {},
) {
  const calls: Array<{ name: string; args?: Record<string, unknown> }> = [];
  const [filter, setFilter] = createSignal<ProcessListFilter | null>(
    initial.filter === undefined ? { chat: "c1" } : initial.filter,
  );
  const [revision, setRevision] = createSignal(0);
  let supported = initial.supported ?? true;
  const setSupported = (next: boolean) => {
    supported = next;
  };
  const commands = {
    command: vi.fn(async (name: string, args?: Record<string, unknown>) => {
      calls.push({ name, args });
      return (await answer(name, args)) as never;
    }),
    connectionRevision: () => revision(),
    supportsBackgroundProcesses: () => supported,
  } as unknown as Commands;
  let list: ProcessList | undefined;
  const dispose = createRoot((cleanup) => {
    list = createProcessList(commands, filter);
    return cleanup;
  });
  if (list === undefined) throw new Error("process list was not created");
  return { list, calls, setFilter, setRevision, setSupported, dispose };
}

describe("process list state", () => {
  it("pages older ended rows with the cursor and reports whether more exist", async () => {
    const h = setupProcessList((name, args) => {
      if (name !== "background_process_list") return {};
      if (args?.before_started_at !== undefined) {
        return {
          sessions: [
            item({ session_id: "running", status: "running" }),
            item({
              session_id: "ended-3",
              status: "exited",
              started_at: "2026-01-01T00:00:03.000Z",
            }),
          ],
          has_more_ended: false,
        };
      }
      return {
        sessions: [
          item({ session_id: "running", status: "running" }),
          item({
            session_id: "ended-2",
            status: "exited",
            started_at: "2026-01-01T00:00:02.000Z",
          }),
          item({
            session_id: "ended-1",
            status: "exited",
            started_at: "2026-01-01T00:00:01.000Z",
          }),
        ],
        has_more_ended: true,
      };
    });
    await settle();
    expect(h.list.hasEarlier()).toBe(true);
    expect(h.list.items().map((row) => row.session_id)).toEqual(["running", "ended-2", "ended-1"]);

    flush(() => h.list.loadEarlier());
    await settle();
    expect(h.calls.at(-1)).toEqual({
      name: "background_process_list",
      args: {
        chat: "c1",
        before_started_at: "2026-01-01T00:00:01.000Z",
        before_session: "ended-1",
      },
    });
    expect(h.list.items().map((row) => row.session_id)).toEqual([
      "running",
      "ended-2",
      "ended-1",
      "ended-3",
    ]);
    expect(h.list.hasEarlier()).toBe(false);
    expect(h.list.loadingEarlier()).toBe(false);
    h.dispose();
  });

  it("carries the computer background limit and clears it when the scope changes", async () => {
    let call = 0;
    const h = setupProcessList(
      () => (call++ === 0 ? { sessions: [], computer_background_limit: 25 } : { sessions: [] }),
      { filter: { computer: "p1" } },
    );
    await settle();
    expect(h.list.computerBackgroundLimit()).toBe(25);
    flush(() => h.setFilter({ computer: "p2" }));
    expect(h.list.computerBackgroundLimit()).toBeNull();
    await settle();
    expect(h.list.computerBackgroundLimit()).toBeNull();
    h.dispose();

    const old = setupProcessList(() => ({ sessions: [] }), { filter: { computer: "p1" } });
    await settle();
    expect(old.list.computerBackgroundLimit()).toBeNull();
    old.dispose();
  });

  it("keeps two computers' equal session ids apart and updates each row in place", async () => {
    const first = deferred();
    const second = deferred();
    let read = 0;
    const h = setupProcessList(() => (read++ === 0 ? first.promise : second.promise));
    await settle();
    expect(h.calls).toEqual([{ name: "background_process_list", args: { chat: "c1" } }]);
    expect(h.list.loading()).toBe(true);
    expect(h.list.loaded()).toBe(false);

    first.resolve({
      sessions: [
        item({ computer: "p1", session_id: "same", label: "One" }),
        item({ computer: "p2", session_id: "same", label: "Two" }),
      ],
    });
    await settle();
    expect(h.list.loading()).toBe(false);
    expect(h.list.loaded()).toBe(true);
    expect(h.list.failure()).toBeNull();
    expect(h.list.items().map((row) => row.label)).toEqual(["One", "Two"]);
    const before = h.list.items();
    const one = before.find((row) => row.computer === "p1");
    const two = before.find((row) => row.computer === "p2");
    expect(one?.label).toBe("One");
    expect(two?.label).toBe("Two");

    h.list.refresh();
    await settle();
    expect(h.calls).toHaveLength(2);
    expect(h.list.loading()).toBe(true);
    second.resolve({
      sessions: [
        item({ computer: "p2", session_id: "same", label: "Two again" }),
        item({ computer: "p1", session_id: "same", label: "One again" }),
      ],
    });
    await settle();
    const after = h.list.items();
    expect(after).toHaveLength(2);
    expect(after.find((row) => row.computer === "p1")?.label).toBe("One again");
    expect(after.find((row) => row.computer === "p2")?.label).toBe("Two again");
    // The same Computer + session id keeps its reactive row across reads.
    expect(after.find((row) => row.computer === "p1")).toBe(one);
    expect(after.find((row) => row.computer === "p2")).toBe(two);
    h.dispose();
  });

  it("clears the old scope's rows and state when the filter changes", async () => {
    const first = deferred();
    const second = deferred();
    let read = 0;
    const h = setupProcessList(() => (read++ === 0 ? first.promise : second.promise));
    await settle();
    first.resolve({ sessions: [item({ session_id: "c1-row", chat: "c1" })] });
    await settle();
    expect(h.list.items()).toHaveLength(1);
    expect(h.list.loaded()).toBe(true);

    h.setFilter({ chat: "c2" });
    await settle();
    expect(h.calls).toHaveLength(2);
    expect(h.calls[1]?.args).toEqual({ chat: "c2" });
    expect(h.list.items()).toEqual([]);
    expect(h.list.loaded()).toBe(false);
    expect(h.list.failure()).toBeNull();
    expect(h.list.loading()).toBe(true);

    second.resolve({ sessions: [item({ session_id: "c2-row", chat: "c2" })] });
    await settle();
    expect(h.list.items().map((row) => row.session_id)).toEqual(["c2-row"]);
    expect(h.list.loaded()).toBe(true);
    expect(h.list.loading()).toBe(false);
    h.dispose();
  });

  it("reports a first failure as unloaded and offline, keeping no rows", async () => {
    const h = setupProcessList(() => Promise.reject(new Error("the socket closed")));
    await settle();
    expect(h.list.items()).toEqual([]);
    expect(h.list.loaded()).toBe(false);
    expect(h.list.loading()).toBe(false);
    expect(h.list.failure()).toBe("offline");
    h.dispose();
  });

  it("keeps the last same-scope rows through an offline refresh and clears the failure on success", async () => {
    const first = deferred();
    const failure = deferred();
    const success = deferred();
    const answers = [first.promise, failure.promise, success.promise];
    const h = setupProcessList(() => answers.shift());
    await settle();
    first.resolve({ sessions: [item({ session_id: "kept" })] });
    await settle();
    const kept = h.list.items()[0];
    expect(kept?.session_id).toBe("kept");

    h.list.refresh();
    await settle();
    failure.reject(new ProtocolError("unavailable", "the Computer is unreachable"));
    await settle();
    expect(h.list.items().map((row) => row.session_id)).toEqual(["kept"]);
    expect(h.list.loaded()).toBe(true);
    expect(h.list.failure()).toBe("offline");
    expect(h.list.loading()).toBe(false);

    h.list.refresh();
    await settle();
    success.resolve({ sessions: [item({ session_id: "fresh" })] });
    await settle();
    expect(h.list.items().map((row) => row.session_id)).toEqual(["fresh"]);
    expect(h.list.failure()).toBeNull();
    expect(h.list.loaded()).toBe(true);
    h.dispose();
  });

  it("clears rows and marks denied for a refused, missing, or unredactable read", async () => {
    for (const code of ["forbidden", "not_found", "redaction_unavailable"]) {
      let read = 0;
      const h = setupProcessList(() => {
        read += 1;
        if (read === 2) throw new ProtocolError(code, "cannot read this list");
        return { sessions: [item({ session_id: `read-${read}` })] };
      });
      await settle();
      expect(h.list.items()).toHaveLength(1);
      h.list.refresh();
      await settle();
      expect(h.calls).toHaveLength(2);
      expect(h.list.items()).toEqual([]);
      // The scope had already answered once, so loaded stays true while the
      // refusal clears every row; a first denied read leaves it false.
      expect(h.list.loaded()).toBe(true);
      expect(h.list.failure()).toBe("denied");
      expect(h.list.loading()).toBe(false);

      // A readable answer clears the refusal and restores the list.
      h.list.refresh();
      await settle();
      expect(h.list.failure()).toBeNull();
      expect(h.list.loaded()).toBe(true);
      expect(h.list.items().map((row) => row.session_id)).toEqual(["read-3"]);
      h.dispose();
    }
  });

  it("recovers from a first denied read on a later successful read", async () => {
    let read = 0;
    const h = setupProcessList(() => {
      read += 1;
      if (read === 1) throw new ProtocolError("forbidden", "not yours");
      return { sessions: [item({ session_id: "visible" })] };
    });
    await settle();
    expect(h.list.failure()).toBe("denied");
    expect(h.list.items()).toEqual([]);
    expect(h.list.loaded()).toBe(false);
    h.list.refresh();
    await settle();
    expect(h.list.failure()).toBeNull();
    expect(h.list.loaded()).toBe(true);
    expect(h.list.items().map((row) => row.session_id)).toEqual(["visible"]);
    h.dispose();
  });

  it("stays quiet when the Space does not offer processes and reads once it does", async () => {
    const quiet = setupProcessList(() => ({ sessions: [] }), { supported: false });
    await settle();
    expect(quiet.calls).toEqual([]);
    expect(quiet.list.items()).toEqual([]);
    expect(quiet.list.loaded()).toBe(false);
    expect(quiet.list.loading()).toBe(false);
    expect(quiet.list.failure()).toBeNull();
    quiet.list.refresh();
    await settle();
    expect(quiet.calls).toEqual([]);
    quiet.setSupported(true);
    quiet.setRevision(1);
    await settle();
    expect(quiet.calls).toHaveLength(1);
    quiet.dispose();
  });

  it("re-reads when the contact hello changes or refresh is asked", async () => {
    let read = 0;
    const h = setupProcessList(() => {
      read += 1;
      return { sessions: [item({ session_id: `row-${read}` })] };
    });
    await settle();
    expect(h.calls).toHaveLength(1);
    expect(h.list.items()[0]?.session_id).toBe("row-1");

    h.setRevision(1);
    await settle();
    expect(h.calls).toHaveLength(2);
    expect(h.list.items()[0]?.session_id).toBe("row-2");

    h.list.refresh();
    await settle();
    expect(h.calls).toHaveLength(3);
    expect(h.list.items()[0]?.session_id).toBe("row-3");
    h.dispose();
  });

  it("ignores a slow answer from the scope the list already left", async () => {
    const oldScope = deferred();
    const newScope = deferred();
    let read = 0;
    const h = setupProcessList(() => (read++ === 0 ? oldScope.promise : newScope.promise));
    await settle();
    h.setFilter({ chat: "c2" });
    await settle();
    expect(h.calls).toHaveLength(2);

    newScope.resolve({ sessions: [item({ session_id: "new" })] });
    await settle();
    expect(h.list.items().map((row) => row.session_id)).toEqual(["new"]);

    oldScope.resolve({ sessions: [item({ session_id: "old" })] });
    await settle();
    expect(h.list.items().map((row) => row.session_id)).toEqual(["new"]);
    expect(h.list.loaded()).toBe(true);
    expect(h.list.ready()).toBe(true);
    expect(h.list.failure()).toBeNull();
    h.dispose();
  });

  it("tracks ready per filter key, on unsupported Spaces, and counts running processes by Thread", async () => {
    const first = deferred();
    const second = deferred();
    let call = 0;
    const h = setupProcessList(() => (call++ === 0 ? first.promise : second.promise), {
      filter: { all: true },
    });
    // Before the first read completes, ready is false.
    expect(h.list.ready()).toBe(false);
    await settle();
    expect(h.calls[0]?.args).toEqual({});
    expect(h.list.ready()).toBe(false);

    first.resolve({
      sessions: [
        item({ session_id: "s1", status: "running", thread: "t1" }),
        item({ session_id: "s2", status: "running", thread: "t1" }),
        item({ session_id: "s3", status: "exited", thread: "t1" }),
        item({ session_id: "s4", status: "running", thread: undefined }),
      ],
    });
    await settle();
    expect(h.list.ready()).toBe(true);
    expect(runningProcessCountsByThread(h.list.running())).toEqual(new Map([["t1", 2]]));

    // Switching scope drops ready before the new read settles.
    flush(() => h.setFilter({ chat: "c2" }));
    expect(h.list.ready()).toBe(false);
    await settle();
    expect(h.list.ready()).toBe(false);
    second.resolve({ sessions: [] });
    await settle();
    expect(h.list.ready()).toBe(true);
    h.dispose();

    const unsupported = setupProcessList(() => ({ sessions: [] }), { supported: false });
    expect(unsupported.list.ready()).toBe(true);
    unsupported.dispose();
  });
});

describe("process change fan-out", () => {
  it("delivers one transport wake to every surface and gives the slot back", () => {
    const commands = { onBackgroundProcessesChanged: null } as unknown as Commands;
    const first = vi.fn();
    const second = vi.fn();
    const stopFirst = watchProcessChanges(commands, first);
    const stopSecond = watchProcessChanges(commands, second);

    commands.onBackgroundProcessesChanged?.("p1");
    expect(first).toHaveBeenCalledWith("p1");
    expect(second).toHaveBeenCalledWith("p1");

    stopFirst();
    commands.onBackgroundProcessesChanged?.("p2");
    expect(first).toHaveBeenCalledTimes(1);
    expect(second).toHaveBeenLastCalledWith("p2");

    stopSecond();
    expect(commands.onBackgroundProcessesChanged).toBeNull();
  });
});

describe("process attribution and limit editability", () => {
  it("reads attribution defensively and keeps another user's conversation name hidden", () => {
    expect(processBotName(item({ bot_name: " Scout " }))).toBe("Scout");
    expect(processBotName(item())).toBeNull();
    expect(processConversationName(item({ conversation_name: "Release notes" }))).toBe(
      "Release notes",
    );
    expect(
      processConversationName(
        item({ can_inspect: false, conversation_name: "Should never render" }),
      ),
    ).toBeNull();
    expect(processConversationName(item({ conversation_name: "  " }))).toBeNull();
  });

  it("allows only an online unpinned Local Computer owner to adjust the limit", () => {
    const local = {
      kind: "local" as const,
      owner: "u1",
      online: true,
      max_background_processes: 20,
      max_background_processes_pinned: false,
    };
    expect(canAdjustBackgroundLimit(local, "u1")).toBe(true);
    expect(canAdjustBackgroundLimit({ ...local, online: false }, "u1")).toBe(false);
    expect(
      canAdjustBackgroundLimit({ ...local, max_background_processes_pinned: true }, "u1"),
    ).toBe(false);
    expect(canAdjustBackgroundLimit({ ...local, max_background_processes: undefined }, "u1")).toBe(
      false,
    );
    expect(canAdjustBackgroundLimit({ ...local, kind: "hosted" as const }, "u1")).toBe(false);
    expect(canAdjustBackgroundLimit({ ...local, owner: "u2" }, "u1")).toBe(false);
    expect(canAdjustBackgroundLimit(local, null)).toBe(false);
  });
});
