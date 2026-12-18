import { describe, expect, it } from "vitest";
import type { Approval, ApprovalAudienceView, RecordEvent } from "@/shared/api";
import {
  approvalAudience,
  approvalRequested,
  cautionsOf,
  localScope,
  mergeGroupApprovals,
  parentOf,
} from "@/shared/lib/approvals";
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
    ).toEqual(scopeShell("git"));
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
