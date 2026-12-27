import { describe, expect, it } from "vitest";
import type { TraceAction, TraceStep } from "@/shared/api";
import {
  actionRowStatus,
  buildTraceRows,
  contentSteps,
  firstLine,
  isSkillTool,
  reasoningPreview,
  sliceHeadTail,
} from "./runTraceSlice";

function action(overrides: Partial<TraceAction> = {}): TraceAction {
  return {
    action: "a1",
    tool: "shell",
    status: "succeeded",
    summary: "printf hello",
    arguments: { text: "{}", inlined: true, bytes: 2 },
    output: { text: "hello", inlined: true, bytes: 5 },
    truncated: false,
    omitted_bytes: 0,
    ...overrides,
  };
}

function step(overrides: Partial<TraceStep> = {}): TraceStep {
  return { step: 1, omitted_actions: 0, actions: [], ...overrides };
}

describe("sliceHeadTail", () => {
  it("keeps an empty text empty", () => {
    expect(sliceHeadTail("")).toEqual({
      head: [],
      tail: [],
      omittedLines: 0,
      omittedBytes: 0,
      truncated: false,
      windowed: false,
      clipped: false,
      totalLines: 0,
      totalBytes: 0,
    });
  });

  it("keeps one short line whole", () => {
    const slice = sliceHeadTail("only one");
    expect(slice.head).toEqual(["only one"]);
    expect(slice.tail).toEqual([]);
    expect(slice.omittedLines).toBe(0);
    expect(slice.truncated).toBe(false);
    expect(slice.windowed).toBe(false);
  });

  it("does not split exactly 200 lines", () => {
    const text = Array.from({ length: 200 }, (_, index) => `line ${index}`).join("\n");
    const slice = sliceHeadTail(text);
    expect(slice.head).toHaveLength(200);
    expect(slice.omittedLines).toBe(0);
    expect(slice.truncated).toBe(false);
  });

  it("cuts 201 lines into 8 + omitted + 8", () => {
    const lines = Array.from({ length: 201 }, (_, index) => `line ${index}`);
    const slice = sliceHeadTail(lines.join("\n"));
    expect(slice.head).toEqual(lines.slice(0, 8));
    expect(slice.tail).toEqual(lines.slice(-8));
    expect(slice.omittedLines).toBe(201 - 16);
    expect(slice.totalLines).toBe(201);
    expect(slice.truncated).toBe(true);
    expect(slice.windowed).toBe(true);
  });

  it("counts the omitted middle bytes with its newlines, independently of clipping", () => {
    const head = Array.from({ length: 8 }, (_, index) => `head ${index}`);
    const middle = ["a".repeat(50), "b".repeat(50)];
    const tail = Array.from({ length: 8 }, (_, index) => `tail ${index}`);
    const lines = [...head, ...middle, ...tail];
    const slice = sliceHeadTail(lines.join("\n"), { maxLines: 10 });
    expect(slice.omittedLines).toBe(2);
    expect(slice.omittedBytes).toBe(101);
    expect(slice.omittedBytes).toBe(new TextEncoder().encode(middle.join("\n")).length);
    expect(slice.totalBytes).toBe(lines.join("\n").length);
  });

  it("clips ten long lines over the byte cap without claiming an omitted middle", () => {
    const lines = Array.from({ length: 10 }, (_, index) => `${index}:${"x".repeat(1_499)}`);
    const slice = sliceHeadTail(lines.join("\n"));
    expect(slice.totalBytes).toBeGreaterThan(12_288);
    expect(slice.windowed).toBe(false);
    expect(slice.clipped).toBe(true);
    expect(slice.omittedLines).toBe(0);
    expect(slice.omittedBytes).toBe(0);
    expect(slice.truncated).toBe(true);
    expect(slice.head).toHaveLength(10);
    expect(slice.tail).toEqual([]);
  });

  it("clips one overlong line to 160 characters and marks it", () => {
    const slice = sliceHeadTail("x".repeat(400));
    expect(slice.head).toHaveLength(1);
    expect(Array.from(slice.head[0] ?? "")).toHaveLength(161);
    expect(slice.head[0]?.endsWith("…")).toBe(true);
    expect(slice.clipped).toBe(true);
    expect(slice.truncated).toBe(true);
    expect(slice.windowed).toBe(false);
    expect(slice.omittedLines).toBe(0);
  });

  it("clips by Unicode code points without splitting surrogate pairs", () => {
    const underLimit = "😀".repeat(120);
    const intact = sliceHeadTail(underLimit);
    expect(intact.clipped).toBe(false);
    expect(intact.head).toEqual([underLimit]);

    const overLimit = "😀".repeat(200);
    const clipped = sliceHeadTail(overLimit);
    expect(clipped.clipped).toBe(true);
    expect(clipped.head[0]).toBe(`${"😀".repeat(160)}…`);
    expect(Array.from(clipped.head[0] ?? "")).toHaveLength(161);
  });

  it("counts bytes in UTF-8, not characters", () => {
    const text = "汉".repeat(20);
    const slice = sliceHeadTail(text);
    expect(slice.totalBytes).toBe(60);
    expect(slice.head[0]).toBe(text);
  });

  it("normalizes CRLF and drops one trailing newline", () => {
    const slice = sliceHeadTail("a\r\nb\r\nc\r\n");
    expect(slice.head).toEqual(["a", "b", "c"]);
    expect(slice.totalLines).toBe(3);
  });

  it("treats a lone newline as two empty lines", () => {
    expect(sliceHeadTail("\n").head).toEqual([""]);
    expect(sliceHeadTail("\n\n").head).toEqual(["", ""]);
  });
});

describe("reading rows", () => {
  it("drops a Step that only carries reply text", () => {
    expect(contentSteps([step({ step: 1 }), step({ step: 2, actions: [action()] })])).toHaveLength(
      1,
    );
  });

  it("flattens Steps into dividers, Thinking, web activity, and calls", () => {
    const rows = buildTraceRows([
      step({
        step: 2,
        reasoning: {
          provided: true,
          redacted: false,
          preview: "Started the login flow",
          inlined: false,
          bytes: 1_200,
          omitted_bytes: 0,
        },
        web_activities: [{ kind: "search", queries: ["neha"], sources: [] }],
        actions: [
          action({ action: "a1", tool: "skill", summary: "coding" }),
          action({ action: "a2", tool: "run_skill_script", summary: "coding / check.sh" }),
        ],
      }),
    ]);
    expect(rows.map((row) => row.kind)).toEqual(["step", "reasoning", "web", "action", "action"]);
    const actionRows = rows.filter((row) => row.kind === "action");
    expect(actionRows.map((row) => row.skill)).toEqual([true, true]);
    expect(actionRows.map((row) => row.status)).toEqual(["succeeded", "succeeded"]);
    const reasoningRow = rows.find((row) => row.kind === "reasoning");
    expect(reasoningRow?.clickable).toBe(true);
  });

  it("keeps a missing-reasoning row inert and unclickable", () => {
    const [reasoning] = buildTraceRows([
      step({
        step: 1,
        usage: {
          uncached_input: 0,
          cache_read: 0,
          cache_write: 0,
          output: 0,
          reasoning: 1,
          web_search_requests: 0,
        },
        reasoning: { provided: false, redacted: true, inlined: false, bytes: 0, omitted_bytes: 0 },
      }),
    ]).filter((row) => row.kind === "reasoning");
    expect(reasoning?.clickable).toBe(false);
  });

  it("marks a web activity clickable only when it carries sources and assigns sequential indices", () => {
    const rows = buildTraceRows([
      step({
        web_activities: [
          { kind: "fetch", url: "https://example.com" },
          {
            kind: "search",
            queries: ["neha"],
            sources: [{ title: "Neha", url: "https://example.com/neha" }],
          },
        ],
      }),
    ]).filter((row) => row.kind === "web");
    expect(rows.map((row) => row.clickable)).toEqual([false, true]);
    expect(rows.map((row) => row.index)).toEqual([0, 1]);
  });

  it("maps action statuses including in-progress", () => {
    expect(actionRowStatus(action({ in_progress: true, status: "unknown" }))).toBe("running");
    expect(actionRowStatus(action({ status: "failed" }))).toBe("failed");
    expect(actionRowStatus(action({ status: "timed_out" }))).toBe("timed_out");
    expect(actionRowStatus(action({ status: "unknown" }))).toBe("unknown");
  });

  it("recognizes built-in skill tool names only when not owned by an MCP server", () => {
    expect(isSkillTool("skill")).toBe(true);
    expect(isSkillTool("run_skill_script")).toBe(true);
    expect(isSkillTool("skill", null)).toBe(true);
    expect(isSkillTool("skill", "mcp-1")).toBe(false);
    expect(isSkillTool("run_skill_script", "mcp-1")).toBe(false);
    expect(isSkillTool("shell")).toBe(false);
    const [mcpRow] = buildTraceRows([
      step({ actions: [action({ tool: "skill", server: "mcp-1" })] }),
    ]).filter((row) => row.kind === "action");
    expect(mcpRow?.skill).toBe(false);
  });
});

describe("row summaries", () => {
  it("cleans the reasoning preview and caps Latin and CJK lengths", () => {
    const latin = reasoningPreview(undefined, "**" + "word ".repeat(20) + "**");
    expect(Array.from(latin.text)).toHaveLength(49);
    expect(latin.text.endsWith("…")).toBe(true);
    expect(latin.clipped).toBe(true);
    const cjk = reasoningPreview(undefined, "中".repeat(30));
    expect(Array.from(cjk.text)).toHaveLength(23);
    expect(cjk.text.endsWith("…")).toBe(true);
    const whole = reasoningPreview(undefined, "Started the login flow.");
    expect(whole).toEqual({ text: "Started the login flow.", clipped: false });
  });

  it("falls back when no reasoning text exists and keeps only the first line", () => {
    expect(reasoningPreview(undefined, "")).toEqual({ text: "", clipped: false });
    expect(firstLine("exit 101\r\nstack line")).toBe("exit 101");
    expect(firstLine(undefined)).toBe("");
  });
});
