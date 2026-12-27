// Pure shaping for the Run details reading list: a trace becomes flat rows
// (Step headers, Thinking, web activity, and calls), and long text becomes a
// bounded head/tail slice for the detail card. Nothing here touches the DOM or
// the network.

import type {
  TraceAction,
  TraceReasoning,
  TraceStep,
  Usage,
  WebActivityRecord,
} from "@/shared/api";
import { plainPreview } from "@/shared/lib/format";

export const SLICE_HEAD_LINES = 8;
export const SLICE_TAIL_LINES = 8;
export const SLICE_MAX_LINES = 200;
export const SLICE_MAX_BYTES = 12_288;
export const SLICE_MAX_LINE_CHARS = 160;

export interface SliceOptions {
  head?: number;
  tail?: number;
  maxLines?: number;
  maxBytes?: number;
  maxLineChars?: number;
}

export interface TextSlice {
  head: string[];
  tail: string[];
  omittedLines: number;
  omittedBytes: number;
  truncated: boolean;
  // The head/tail window dropped lines (as opposed to clipping one long line).
  windowed: boolean;
  clipped: boolean;
  totalLines: number;
  totalBytes: number;
}

const encoder = new TextEncoder();

export function utf8Bytes(text: string): number {
  return encoder.encode(text).length;
}

function clipLine(line: string, maxChars: number): { text: string; clipped: boolean } {
  if (line.length <= maxChars) return { text: line, clipped: false };
  let count = 0;
  let offset = 0;
  while (offset < line.length && count < maxChars) {
    const cp = line.codePointAt(offset) ?? 0;
    offset += cp > 0xffff ? 2 : 1;
    count += 1;
  }
  if (offset >= line.length) return { text: line, clipped: false };
  return { text: `${line.slice(0, offset)}…`, clipped: true };
}

function normalizeLines(text: string): string[] {
  if (text === "") return [];
  const normalized = text.replace(/\r\n/g, "\n").replace(/\r/g, "\n");
  if (normalized === "") return [];
  const body = normalized.endsWith("\n") ? normalized.slice(0, -1) : normalized;
  return body === "" ? [""] : body.split("\n");
}

// A bounded view of a long text: short input stays whole, long input becomes
// its first and last lines around one omitted-lines marker. Every rendered line
// is clipped to `maxLineChars` so one minified payload cannot widen the card.
export function sliceHeadTail(text: string, options: SliceOptions = {}): TextSlice {
  const headLines = options.head ?? SLICE_HEAD_LINES;
  const tailLines = options.tail ?? SLICE_TAIL_LINES;
  const maxLines = options.maxLines ?? SLICE_MAX_LINES;
  const maxBytes = options.maxBytes ?? SLICE_MAX_BYTES;
  const maxLineChars = options.maxLineChars ?? SLICE_MAX_LINE_CHARS;
  const lines = normalizeLines(text ?? "");
  if (lines.length === 0) {
    return {
      head: [],
      tail: [],
      omittedLines: 0,
      omittedBytes: 0,
      truncated: false,
      windowed: false,
      clipped: false,
      totalLines: 0,
      totalBytes: 0,
    };
  }
  const totalBytes = utf8Bytes(text ?? "");
  const needsWindow = lines.length > maxLines || totalBytes > maxBytes;
  let clipped = false;
  const clip = (line: string): string => {
    const result = clipLine(line, maxLineChars);
    if (result.clipped) clipped = true;
    return result.text;
  };
  if (!needsWindow) {
    return {
      head: lines.map(clip),
      tail: [],
      omittedLines: 0,
      omittedBytes: 0,
      truncated: clipped,
      windowed: false,
      clipped,
      totalLines: lines.length,
      totalBytes,
    };
  }
  const headCount = Math.min(headLines, lines.length);
  const tailCount = Math.min(tailLines, lines.length - headCount);
  const middle = lines.slice(headCount, lines.length - tailCount);
  if (middle.length === 0) {
    // Over budget only because a few lines are long: clipping already bounds
    // them, and there is no omitted middle to advertise.
    return {
      head: lines.map(clip),
      tail: [],
      omittedLines: 0,
      omittedBytes: 0,
      truncated: clipped,
      windowed: false,
      clipped,
      totalLines: lines.length,
      totalBytes,
    };
  }
  const head = lines.slice(0, headCount).map(clip);
  const tail = tailCount > 0 ? lines.slice(lines.length - tailCount).map(clip) : [];
  const omittedBytes = utf8Bytes(middle.join("\n"));
  return {
    head,
    tail,
    omittedLines: middle.length,
    omittedBytes,
    truncated: true,
    windowed: true,
    clipped,
    totalLines: lines.length,
    totalBytes,
  };
}

export interface ReasoningPreview {
  text: string;
  clipped: boolean;
}

// The row's quiet summary: the first sentence of the cleaned preview, bounded
// to 48 Latin characters or 22 CJK characters.
export function reasoningPreview(
  reasoning: TraceReasoning | undefined,
  fallback: string,
): ReasoningPreview {
  const source = reasoning?.preview?.trim() || reasoning?.text?.trim() || fallback;
  const cleaned = plainPreview(source);
  if (cleaned === "") return { text: fallback, clipped: false };
  const sentence = cleaned.split(/(?<=[.!?。！？])\s*/)[0] ?? cleaned;
  const limit = /[\u3400-\u9fff\uf900-\ufaff]/.test(sentence) ? 22 : 48;
  return clipLine(sentence, limit);
}

export function firstLine(text: string | undefined | null): string {
  if (!text) return "";
  const line = text.split(/\r?\n/, 1)[0] ?? "";
  return line.trim();
}

function stepHasContent(step: TraceStep): boolean {
  return (
    step.actions.length > 0 ||
    (step.web_activities?.length ?? 0) > 0 ||
    step.reasoning !== undefined ||
    (step.usage?.reasoning ?? 0) > 0
  );
}

export type TraceRowStatus = "succeeded" | "failed" | "timed_out" | "running" | "unknown";

export function actionRowStatus(action: TraceAction): TraceRowStatus {
  if (action.in_progress === true) return "running";
  if (action.status === "succeeded") return "succeeded";
  if (action.status === "failed") return "failed";
  if (action.status === "timed_out") return "timed_out";
  return "unknown";
}

export function isSkillTool(tool: string, server?: string | null): boolean {
  return server == null && (tool === "skill" || tool === "run_skill_script");
}

export interface StepRow {
  kind: "step";
  key: string;
  step: number;
  usage?: Usage;
}

export interface ReasoningRow {
  kind: "reasoning";
  key: string;
  step: number;
  reasoning?: TraceReasoning;
  // A Provider that returned no reasoning leaves the row quiet and inert.
  clickable: boolean;
}

export interface WebRow {
  kind: "web";
  key: string;
  step: number;
  index: number;
  activity: WebActivityRecord;
  clickable: boolean;
}

export interface ActionRow {
  kind: "action";
  key: string;
  step: number;
  action: TraceAction;
  status: TraceRowStatus;
  skill: boolean;
  clickable: true;
}

export type TraceRow = StepRow | ReasoningRow | WebRow | ActionRow;

export function contentSteps(steps: readonly TraceStep[]): TraceStep[] {
  return steps.filter(stepHasContent);
}

// The flat reading list, in order: each Step's quiet divider, its Thinking
// line, its native web activity lines, and its calls.
export function buildTraceRows(steps: readonly TraceStep[]): TraceRow[] {
  const rows: TraceRow[] = [];
  for (const step of steps) {
    if (!stepHasContent(step)) continue;
    rows.push({ kind: "step", key: `step:${step.step}`, step: step.step, usage: step.usage });
    if (step.reasoning !== undefined || (step.usage?.reasoning ?? 0) > 0) {
      rows.push({
        kind: "reasoning",
        key: `reasoning:${step.step}`,
        step: step.step,
        reasoning: step.reasoning,
        clickable: step.reasoning?.provided === true,
      });
    }
    for (const [index, activity] of (step.web_activities ?? []).entries()) {
      rows.push({
        kind: "web",
        key: `web:${step.step}:${index}`,
        step: step.step,
        index,
        activity,
        clickable: (activity.sources?.length ?? 0) > 0,
      });
    }
    for (const action of step.actions) {
      rows.push({
        kind: "action",
        key: `action:${action.action}`,
        step: step.step,
        action,
        status: actionRowStatus(action),
        skill: isSkillTool(action.tool, action.server),
        clickable: true,
      });
    }
  }
  return rows;
}
