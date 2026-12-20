import { describe, expect, it } from "vitest";
import type { Approval, ApprovalAudienceView, RecordEvent } from "@/shared/api";
import {
  APPROVAL_EXPAND_DETAILS_KEY,
  approvalAudience,
  approvalIntent,
  approvalRequested,
  cautionsOf,
  isHighRiskApproval,
  localScope,
  mergeGroupApprovals,
  parentOf,
  readApprovalExpandDetails,
  rememberApprovalExpandDetails,
} from "@/shared/lib/chat";
import { escapeControls } from "@/shared/lib/format";

// An approval whose summary is prose for the User, not a tool-prefixed action.
const shell: Approval = {
  approval: "a1",
  run: "r1",
  bot: "b1",
  chat: "h1",
  action: "act1",
  step: 1,
  tool: "shell",
  summary: 'git status  "two words"',
  reason: "first_use_local",
  rule: null,
};

const scopeShell = (prefix: string) => ({ key: "approval.scope.shell", params: { prefix } });
const scopeFiles = (path: string) => ({ key: "approval.scope.files", params: { path } });
const scopeRoot = { key: "approval.scope.root", params: {} };

describe("approvals", () => {
  it("accepts a live first app-control approval and its Local scope", () => {
    const event: RecordEvent = {
      seq: "1",
      kind: "neha.approval.requested",
      version: 1,
      at: "2026-01-01T00:00:00.000Z",
      author: { kind: "user", id: "u1" },
      data: {
        approval: "a1",
        run: "r1",
        bot: "b1",
        chat: "h1",
        action: "act1",
        tool: "app_click",
        summary: "Click Save",
        reason: "first_app_control",
        lasting_scope: { app_control: { computer: "p1" } },
      },
    } as unknown as RecordEvent;
    expect(approvalRequested(event)).toMatchObject({
      reason: "first_app_control",
      lasting_scope: { app_control: { computer: "p1" } },
      seq: "1",
    });
  });

  it("shows a live SSH and transfer card, which each carry their own reason", () => {
    for (const [reason, tool, scope] of [
      ["ssh_action", "shell", { shell: { prefix: "uname" } }],
      ["cross_computer_pivot", "transfer_file", null],
    ] as const) {
      const event = {
        seq: "9",
        kind: "neha.approval.requested",
        version: 1,
        at: "2026-01-01T00:00:00.000Z",
        author: { kind: "user", id: "u1" },
        data: {
          approval: "a9",
          run: "r9",
          bot: "b9",
          chat: "h1",
          action: "act9",
          tool,
          summary: "run it",
          reason,
          ...(scope ? { lasting_scope: scope } : {}),
        },
      } as unknown as RecordEvent;
      // A reason this parser does not name is a Card the browser never shows.
      expect(approvalRequested(event)).toMatchObject({ reason, tool });
    }
  });

  it("carries an outgoing draft through the request and audience projections", () => {
    const outgoingDraft = {
      source: "email",
      kind: "email",
      values: {
        to: "ada@example.com",
        subject: "Weekly update",
        body: "Hello.",
      },
      binding: { flags: { to: "--to", subject: "--subject", body: "--body" } },
    };
    const event = {
      seq: "10",
      kind: "neha.approval.requested",
      version: 2,
      at: "2026-01-01T00:00:00.000Z",
      author: { kind: "bot", id: "b1" },
      data: {
        approval: "a1",
        run: "r1",
        bot: "b1",
        chat: "h1",
        action: "act1",
        tool: "run_skill_script",
        summary: "run_skill_script: mail-send",
        reason: "rule",
        outgoing_draft: outgoingDraft,
      },
    } as unknown as RecordEvent;
    expect(approvalRequested(event)).toMatchObject({
      approval: "a1",
      outgoing_draft: outgoingDraft,
    });

    // The old event version strips the field; the card keeps the ordinary
    // shape and never invents a draft.
    const legacy = {
      ...event,
      version: 1,
      data: { ...(event.data as Record<string, unknown>) },
    } as unknown as RecordEvent;
    delete (legacy.data as Record<string, unknown>).outgoing_draft;
    expect(approvalRequested(legacy)?.outgoing_draft).toBeUndefined();

    const audience = {
      ...event,
      data: {
        approval: "a1",
        conversation: "g1",
        bot: "b1",
        tool: "run_skill_script",
        cautions: [],
        waiting_on: "u1",
        decided: true,
        can_answer: false,
        outgoing_draft: outgoingDraft,
        decided_outgoing_draft: {
          to: "final@example.com",
          subject: "Final",
          body: "Sent.",
        },
      },
    } as unknown as RecordEvent;
    expect(approvalAudience(audience)).toMatchObject({
      outgoing_draft: outgoingDraft,
      decided_outgoing_draft: {
        to: "final@example.com",
        subject: "Final",
        body: "Sent.",
      },
    });

    // A malformed draft is ignored rather than rendered half-read.
    const malformed = {
      ...event,
      data: { ...(event.data as Record<string, unknown>), outgoing_draft: { source: "email" } },
    } as unknown as RecordEvent;
    expect(approvalRequested(malformed)?.outgoing_draft).toBeUndefined();
  });

  it("shows the cautions the Space names, and invents none", () => {
    expect(cautionsOf({ ...shell, cautions: ["not_undoable", "shares_data"] })).toEqual([
      "not_undoable",
      "shares_data",
    ]);
    // The client never derives a caution from the tool: a record that names
    // none shows none, whatever the tool.
    expect(cautionsOf({ ...shell, cautions: [] })).toEqual([]);
    expect(cautionsOf({ ...shell, tool: "write_file" })).toEqual([]);
    expect(cautionsOf(shell)).toEqual([]);
    // A caution written by a later build is dropped rather than shown as an
    // identifier the reader cannot understand.
    expect(
      cautionsOf({
        ...shell,
        cautions: ["not_undoable", "changes_everything"],
      } as unknown as Approval),
    ).toEqual(["not_undoable"]);
  });

  it("derives the scope an Always allow would cover, as the Space does", () => {
    const file = (path: unknown, summary = "write_file: logs/out.txt") => ({
      ...shell,
      tool: "write_file",
      arguments: { path },
      summary,
    });

    // The arguments come first; the summary only speaks when they are absent.
    expect(
      localScope({ ...shell, arguments: { command: "git status" }, summary: "shell: rm -rf /" }),
    ).toEqual(scopeShell("git status"));
    expect(localScope(file("cache/tmp.txt"))).toEqual(scopeFiles("cache"));
    expect(
      localScope({ ...shell, tool: "write_file", arguments: { path: "out/report.pdf" } }),
    ).toEqual(scopeFiles("out"));
    // A summary names the action after its tool; other prose names nothing.
    expect(
      localScope({ ...shell, tool: "write_file", summary: "write_file: logs/out.txt" }),
    ).toEqual(scopeFiles("logs"));
    expect(localScope({ ...shell, summary: "shell: printf hi" })).toEqual(scopeShell("printf"));
    expect(
      localScope({ ...shell, tool: "read_file", summary: "read_file on this Computer" }),
    ).toBeNull();
    expect(localScope(shell)).toBeNull();
    // A bare name sits in the Workspace root, which has its own words.
    expect(localScope(file("notes.txt"))).toEqual(scopeRoot);
    expect(localScope(file(""))).toEqual(scopeRoot);
    expect(localScope(file("/etc/passwd"))).toEqual(scopeFiles("/etc"));
    // The machine reads the path once, so "." steps and doubled separators go.
    expect(localScope(file("logs/./a//b.txt"))).toEqual(scopeFiles("logs/a"));
    // A directory that differs by a trailing space stays its own.
    expect(localScope(file("logs /a"))).toEqual(scopeFiles("logs "));
    // The Space derives nothing from a path that is blank or leaves the Workspace.
    for (const path of ["../x", "logs/../x", "/../x", "   "]) {
      expect(localScope(file(path))).toBeNull();
    }
    expect(localScope(file(42, "write_file:  "))).toBeNull();
    expect(localScope({ ...shell, tool: "unknown_tool" })).toBeNull();
    expect(localScope({ ...shell, arguments: { command: "   " }, summary: "shell: " })).toBeNull();
  });

  it("derives no lasting local scope for a dangerous first word or compound command", () => {
    const command = (value: string, path_style?: Approval["path_style"]) =>
      localScope({ ...shell, path_style, arguments: { command: value } });

    for (const value of [
      "rm -rf /",
      "/bin/sh -c whoami",
      "/usr/bin/python3.12 -m http.server",
      "pwsh.exe Get-ChildItem",
      "node20 script.js",
      "FOO=bar ls",
      "sudo ls",
      "git status; rm -rf /",
      "git status && rm -rf /",
      "echo $(rm -rf /)",
      "cat <(echo hi)",
      "git status > out.txt",
      "git status\nrm -rf /",
      "git -C /repo status",
      "git --version",
      "docker compose",
      "docker compose up; rm -rf /",
      "neha task",
    ]) {
      expect(command(value), value).toBeNull();
    }
    // Windows paths are not POSIX escapes: the basename still decides.
    expect(command("C:\\Windows\\System32\\cmd.exe /c dir", "windows")).toBeNull();
    expect(command("C:\\Tools\\cargo.exe test", "windows")).toEqual(scopeShell("cargo test"));
    expect(command("/usr/bin/cargo test")).toEqual(scopeShell("cargo test"));
    expect(command("docker compose up -d")).toEqual(scopeShell("docker compose up"));
    expect(command("docker run --rm image")).toEqual(scopeShell("docker run"));
    expect(command("gh pr list")).toEqual(scopeShell("gh pr"));
    expect(command("neha task list --json")).toEqual(scopeShell("neha task list"));
    expect(command("make build")).toEqual(scopeShell("make"));
    // Quoted operators stay text, so the command still has a usable prefix.
    expect(command("echo 'a; b'")).toEqual(scopeShell("echo"));
    expect(command('printf "a; b"')).toEqual(scopeShell("printf"));
  });

  it("carries review_unavailable from a live event or audience projection", () => {
    const event = {
      seq: "11",
      kind: "neha.approval.requested",
      version: 2,
      at: "2026-01-01T00:00:11.000Z",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: {
        approval: "a11",
        run: "r11",
        bot: "b1",
        chat: "h1",
        action: "act11",
        tool: "shell",
        summary: "shell: ls",
        reason: "rule",
        review_unavailable: true,
      },
    } as unknown as RecordEvent;
    expect(approvalRequested(event)).toMatchObject({ review_unavailable: true });
    const older = {
      ...event,
      data: { ...(event.data as Record<string, unknown>) },
    } as unknown as RecordEvent;
    delete (older.data as Record<string, unknown>).review_unavailable;
    expect(approvalRequested(older)).not.toHaveProperty("review_unavailable");

    const audience = {
      ...event,
      data: {
        approval: "a11",
        conversation: "g1",
        bot: "b1",
        tool: "shell",
        summary: "shell: ls",
        reason: "rule",
        cautions: [],
        waiting_on: "u1",
        decided: null,
        can_answer: true,
        review_unavailable: true,
      },
    } as unknown as RecordEvent;
    expect(approvalAudience(audience)).toMatchObject({ review_unavailable: true });
    const olderAudience = {
      ...audience,
      data: { ...(audience.data as Record<string, unknown>) },
    } as unknown as RecordEvent;
    delete (olderAudience.data as Record<string, unknown>).review_unavailable;
    expect(approvalAudience(olderAudience)).not.toHaveProperty("review_unavailable");
  });

  it("finds the directory a path sits in", () => {
    expect(parentOf("notes.txt")).toBe(".");
    expect(parentOf("logs/deep/a.txt")).toBe("logs/deep");
    expect(parentOf("/etc/passwd")).toBe("/etc");
    expect(parentOf("/passwd")).toBe("/");
  });

  it("shows control characters as escapes and keeps whitespace", () => {
    expect(escapeControls("printf \u001b[31mred\u001b[0m\rnext")).toBe(
      "printf \\u{1b}[31mred\\u{1b}[0m\\u{d}next",
    );
    expect(escapeControls("a\u202eb.txt")).toBe("a\\u{202e}b.txt");
    expect(escapeControls("two\tlines\nand more")).toBe("two\tlines\nand more");
  });

  it("reads a Subagent's title and Thread from a Group audience Approval", () => {
    const event: RecordEvent = {
      seq: "2",
      kind: "neha.approval.requested",
      version: 1,
      at: "2026-01-01T00:00:02.000Z",
      author: { kind: "bot", id: "b1" },
      acting: "u2",
      data: {
        approval: "a2",
        conversation: "g1",
        thread: "t1",
        bot: "b1",
        tool: "shell",
        cautions: [],
        waiting_on: "u2",
        decided: null,
        can_answer: true,
        subagent_title: "Research",
        review_reason: "the request asked for this",
      },
    };
    expect(approvalAudience(event)).toMatchObject({
      conversation: "g1",
      thread: "t1",
      waiting_on: "u2",
      subagent_title: "Research",
      review_reason: "the request asked for this",
    });
    // A projection that names no Subagent shows no title rather than an
    // identifier, and one that names no Thread leaves placement to the Card.
    expect(
      approvalAudience({
        ...event,
        data: { ...event.data, subagent_title: undefined, thread: undefined },
      }),
    ).not.toHaveProperty("subagent_title");
    expect(
      approvalAudience({ ...event, data: { ...event.data, review_reason: undefined } }),
    ).not.toHaveProperty("review_reason");
  });

  it("passes a live audience projection's intent fields through to the Group card", () => {
    const event = {
      seq: "5",
      kind: "neha.approval.requested",
      version: 2,
      at: "2026-01-01T00:00:05.000Z",
      author: { kind: "bot", id: "b1" },
      acting: "u2",
      data: {
        approval: "a5",
        conversation: "g1",
        bot: "b1",
        computer: "c1",
        action: "act5",
        tool: "shell",
        arguments: { command: "rm -rf build", summary: "清理旧构建产物" },
        summary: "shell: rm -rf build",
        reason: "rule",
        ambiguous: true,
        review_reason: "the command follows external content",
        cautions: ["not_undoable"],
        lasting_scope: { shell: { prefix: "rm" } },
        cwd: "/home/ada/project",
        waiting_on: "u2",
        decided: null,
        expires_at: "2026-01-01T00:15:00.000Z",
        expired: false,
        can_answer: true,
      },
    } as unknown as RecordEvent;
    expect(approvalAudience(event)).toMatchObject({
      approval: "a5",
      conversation: "g1",
      computer: "c1",
      action: "act5",
      tool: "shell",
      arguments: { command: "rm -rf build", summary: "清理旧构建产物" },
      summary: "shell: rm -rf build",
      reason: "rule",
      // A Group card keeps an ambiguous command open, so the flag travels.
      ambiguous: true,
      review_reason: "the command follows external content",
      cautions: ["not_undoable"],
      lasting_scope: { shell: { prefix: "rm" } },
      cwd: "/home/ada/project",
      expires_at: "2026-01-01T00:15:00.000Z",
      can_answer: true,
    });
    // An older Space states no flag, and a stated `false` is not ambiguous:
    // neither may a Group card read as ambiguous.
    const older = { ...(event.data as Record<string, unknown>) };
    delete older.ambiguous;
    for (const data of [older, { ...older, ambiguous: false }]) {
      expect(approvalAudience({ ...event, data } as unknown as RecordEvent)).not.toHaveProperty(
        "ambiguous",
      );
    }

    // A malformed arguments value is ignored rather than rendered half-read;
    // a reason this client does not know is dropped like an unknown caution.
    const malformed = {
      ...event,
      data: {
        ...(event.data as Record<string, unknown>),
        arguments: ["not", "an", "object"],
        reason: "future_reason",
        expired: true,
      },
    } as unknown as RecordEvent;
    const audience = approvalAudience(malformed);
    expect(audience).not.toHaveProperty("arguments");
    expect(audience).not.toHaveProperty("reason");
    expect(audience).toMatchObject({ expired: true });
  });

  it("extracts only a trustworthy model intent phrase from approval arguments", () => {
    expect(
      approvalIntent({
        tool: "shell",
        arguments: { command: "rm -rf build", summary: "清理旧构建产物" },
      }),
    ).toBe("清理旧构建产物");
    expect(approvalIntent({ tool: "shell", arguments: { summary: "正在检查测试" } })).toBe(
      "检查测试",
    );
    expect(
      approvalIntent({ tool: "shell", arguments: { summary: "Check deployment config" } }),
    ).toBe("Check deployment config");
    expect(
      approvalIntent({
        tool: "process_start",
        arguments: { command: "npm run dev", label: "启动本地服务" },
      }),
    ).toBe("启动本地服务");
    expect(approvalIntent({ tool: "run_skill_script", arguments: { summary: "汇总周报" } })).toBe(
      "汇总周报",
    );
    expect(approvalIntent({ tool: "screen_act", arguments: { summary: "点击登录按钮" } })).toBe(
      "点击登录按钮",
    );

    // The phrase is bounded, kept to one line, and control-escaped.
    expect(approvalIntent({ tool: "shell", arguments: { summary: "检查\u202e部署\n配置" } })).toBe(
      "检查\\u{202e}部署 配置",
    );
    expect(approvalIntent({ tool: "shell", arguments: { summary: "检".repeat(100) } })).toBe(
      `${"检".repeat(79)}…`,
    );

    // Deterministic fallbacks, missing values, and external tools never
    // become the Bot's words.
    const noIntent: Parameters<typeof approvalIntent>[0][] = [
      { tool: "shell", arguments: { command: "git status", summary: "git status" } },
      { tool: "shell", arguments: { summary: "printf hi > a.txt" } },
      { tool: "shell", arguments: { summary: "./deploy.sh" } },
      { tool: "shell", arguments: { command: "ls" } },
      { tool: "shell", arguments: { summary: "正在" } },
      { tool: "run_skill_script", arguments: { summary: "weekly-report / collect.sh" } },
      { tool: "screen_act", arguments: { summary: "click → type → key" } },
      { tool: "process_start", arguments: { label: "process_start" } },
      { tool: "write_file", arguments: { summary: "write file" } },
      { tool: "shell", server: "s1", arguments: { summary: "检查配置" } },
      { tool: "shell", arguments: null },
      { tool: "shell", arguments: { summary: 42 } },
    ];
    for (const approval of noIntent) {
      expect(approvalIntent(approval)).toBeNull();
    }
  });

  it("marks cautions, boundary reasons, drafts, ambiguous forms, and missing intents as high risk", () => {
    const lowRisk = {
      tool: "shell",
      arguments: { summary: "检查配置" },
      reason: "rule" as const,
      cautions: [] as Approval["cautions"],
    };
    // Only policy and rule are low-risk, and only without any other flag.
    expect(isHighRiskApproval(lowRisk)).toBe(false);
    expect(isHighRiskApproval({ ...lowRisk, reason: "policy" })).toBe(false);

    // Every other reason, every unknown reason, and an absent reason force the
    // real command open rather than trusting a fold preference.
    for (const reason of [
      "review",
      "first_screen_use",
      "first_script_run",
      "first_mcp_call",
      "first_use_local",
      "first_app_control",
      "cross_computer_pivot",
      "ssh_action",
      "space_management",
      "grant",
      "read_grant",
      "outgoing_draft",
      "future_reason",
    ]) {
      expect(isHighRiskApproval({ ...lowRisk, reason }), reason).toBe(true);
    }
    expect(isHighRiskApproval({ ...lowRisk, reason: undefined })).toBe(true);

    for (const caution of ["not_undoable", "changes_security", "shares_data"] as const) {
      expect(isHighRiskApproval({ ...lowRisk, cautions: [caution] }), caution).toBe(true);
    }
    // A caution this client does not know still means the Space flagged risk.
    expect(
      isHighRiskApproval({
        ...lowRisk,
        cautions: ["future_caution"] as unknown as Approval["cautions"],
      }),
    ).toBe(true);

    expect(isHighRiskApproval({ ...lowRisk, outgoing_draft: { source: "email" } })).toBe(true);
    expect(isHighRiskApproval({ ...lowRisk, ambiguous: true })).toBe(true);
    expect(isHighRiskApproval({ ...lowRisk, ambiguous: false })).toBe(false);

    // No valid intent, even with no caution and an ordinary rule reason.
    expect(isHighRiskApproval({ tool: "write_file", reason: "rule", cautions: [] })).toBe(true);
    expect(
      isHighRiskApproval({
        tool: "shell",
        arguments: { command: "pytest -q", summary: "pytest -q" },
        reason: "rule",
        cautions: [],
      }),
    ).toBe(true);
  });

  it("forces screen actions, Vault secret fills, and sensitive shell commands open", () => {
    const lowRisk = {
      tool: "shell",
      arguments: { command: "git status", summary: "检查配置" },
      reason: "rule" as const,
      cautions: [] as Approval["cautions"],
    };
    expect(isHighRiskApproval(lowRisk)).toBe(false);

    // Screen actions can click or type anywhere; a Vault type_secret fill is
    // never folded behind the Bot's own note.
    const click = {
      ...lowRisk,
      tool: "screen_act",
      arguments: { actions: [{ kind: "left_click", x: 10, y: 20 }], summary: "点击保存按钮" },
    };
    expect(approvalIntent(click)).toBe("点击保存按钮");
    expect(isHighRiskApproval(click)).toBe(true);
    const vaultFill = {
      ...lowRisk,
      tool: "screen_act",
      arguments: {
        actions: [{ kind: "type_secret", entry: "bank", field: "password" }],
        summary: "填写银行密码",
      },
    };
    expect(approvalIntent(vaultFill)).toBe("填写银行密码");
    expect(isHighRiskApproval(vaultFill)).toBe(true);

    // A shell command that reads credentials or the environment stays open
    // even when the Space labels it a rule or policy.
    for (const reason of ["rule", "policy"] as const) {
      for (const command of [
        "cat ~/.ssh/id_rsa",
        "cat ~/.ssh/id_ed25519",
        "cat .env",
        "cat ~/.aws/credentials",
        "cat ~/.npmrc",
        "cat ~/.netrc",
        "cat /etc/shadow",
        "ls /run/secrets",
        "printenv",
        "env",
        "set",
      ]) {
        expect(
          isHighRiskApproval({
            ...lowRisk,
            reason,
            arguments: { command, summary: "检查配置" },
          }),
          `${reason}: ${command}`,
        ).toBe(true);
      }
    }

    // Ordinary non-sensitive commands stay low risk under policy and rule.
    for (const reason of ["rule", "policy"] as const) {
      for (const command of ["git status", "rm -rf build/cache", "echo ok"]) {
        expect(
          isHighRiskApproval({
            ...lowRisk,
            reason,
            arguments: { command, summary: "检查配置" },
          }),
          `${reason}: ${command}`,
        ).toBe(false);
      }
    }
  });

  it("remembers the low-risk fold preference in browser storage", () => {
    localStorage.removeItem(APPROVAL_EXPAND_DETAILS_KEY);
    expect(readApprovalExpandDetails()).toBe(false);
    rememberApprovalExpandDetails(true);
    expect(localStorage.getItem("neha.approval.expandDetails")).toBe("true");
    expect(readApprovalExpandDetails()).toBe(true);
    rememberApprovalExpandDetails(false);
    expect(localStorage.getItem("neha.approval.expandDetails")).toBe("false");
    expect(readApprovalExpandDetails()).toBe(false);
    localStorage.removeItem(APPROVAL_EXPAND_DETAILS_KEY);
  });

  it("leaves decided and expired audience projections to their own subset", () => {
    // A decision or an expiry projects its own smaller subset; the ask's
    // identity fields are absent, so neither becomes a full audience Card.
    const decided: RecordEvent = {
      seq: "3",
      kind: "neha.approval.decided",
      version: 1,
      at: "2026-01-01T00:00:03.000Z",
      author: { kind: "bot", id: "b1" },
      acting: "u2",
      data: {
        approval: "a3",
        conversation: "g1",
        subagent_title: null,
        thread: null,
        decided: true,
        can_answer: false,
      },
    };
    const expired: RecordEvent = {
      seq: "4",
      kind: "neha.approval.expired",
      version: 1,
      at: "2026-01-01T00:00:04.000Z",
      author: { kind: "bot", id: "b1" },
      acting: "u2",
      data: {
        approval: "a3",
        conversation: "g1",
        subagent_title: null,
        thread: null,
        expired: true,
        can_answer: false,
      },
    };
    expect(approvalAudience(decided)).toBeNull();
    expect(approvalAudience(expired)).toBeNull();
  });

  it("keeps the Subagent title a Group read adds to a waiting Card", () => {
    const shown: ApprovalAudienceView = {
      approval: "a3",
      conversation: "g1",
      bot: "b1",
      tool: "shell",
      cautions: [],
      waiting_on: "u2",
      decided: null,
      can_answer: true,
    };
    const listed = { ...shown, thread: "t1", subagent_title: "Research" };
    // The live projection carried no title; the Space's read adds the source.
    expect(mergeGroupApprovals([listed], [shown])).toEqual([
      expect.objectContaining({ subagent_title: "Research", thread: "t1" }),
    ]);
    // A verdict still replaces the waiting Card, and keeps the title with it.
    expect(mergeGroupApprovals([{ ...listed, decided: true }], [shown])[0]).toMatchObject({
      decided: true,
      subagent_title: "Research",
    });
    // Complete Acting User cards also keep the Thread placement a Group read
    // supplies so answered Subagent cards stay in their Thread after completion.
    const shownOwn: Approval = { ...shell, chat: "g1", decided: true };
    const listedOwn: Approval = {
      ...shell,
      chat: "g1",
      thread: "t1",
      subagent_title: "Research",
    };
    expect(mergeGroupApprovals([listedOwn], [shownOwn])[0]).toMatchObject({
      decided: true,
      thread: "t1",
      subagent_title: "Research",
    });
  });
});
