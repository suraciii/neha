// Shared text shaping for one Run row and its detail card: the tool headline,
// a call's readable command/input, the failure line, and the process session
// a `process_start` result names. Pure: no DOM and no network.

import type { ActionDetail, ApprovalCard, TraceAction } from "@/shared/api";
import { t } from "@/shared/i18n";
import { rawApprovalDetail } from "@/shared/lib/chat";
import {
  failureLooksLikeLostComputer,
  failureLooksLikeQueueExhausted,
  failureLooksLikeWakeTimeout,
} from "@/shared/lib/errors";
import { escapeControls } from "@/shared/lib/format";
import { actionSummary, toolDisplayName } from "@/shared/lib/tools";
import {
  hidesInternalAppSummary,
  localizeActionFallback,
  localizeResultHint,
} from "../model/actionIntent";
import { firstLine } from "./runTraceSlice";

export function actionStatusLabel(action: TraceAction): string {
  if (action.in_progress === true) return t("runDetails.status.running");
  if (action.status === "succeeded") return t("runDetails.status.succeeded");
  if (action.status === "failed") return t("runDetails.status.failed");
  if (action.status === "timed_out") return t("runDetails.status.timed_out");
  return t("runDetails.status.unknown");
}

export interface ActionHeadline {
  lead: string | null;
  body: string | null;
  hint: string | null;
}

// One call's readable line: the tool's name, its human summary, and a short
// result cue, with the duplicate shapes an older Space wrote folded away.
export function actionHeadline(action: TraceAction): ActionHeadline {
  const external = action.server != null;
  const tool = toolDisplayName(action.tool, external);
  const raw = action.summary?.trim() ?? "";
  const hidden = hidesInternalAppSummary(action.tool, raw, external);
  const localized = hidden ? "" : (localizeActionFallback(action.tool, raw, external) ?? raw);
  const displaySummary = hidden ? "" : actionSummary(action.tool, localized, external).trim();
  let lead: string | null = null;
  let body: string | null = null;
  if (displaySummary === "" || displaySummary === tool || displaySummary === action.tool) {
    lead = tool;
  } else if (external) {
    body = displaySummary;
  } else if (displaySummary.startsWith(`${tool}:`) || displaySummary.startsWith(`${tool}：`)) {
    lead = tool;
    body = displaySummary.slice(tool.length + 1).trim() || null;
  } else if (
    displaySummary === t("tool.summary.computer", { tool }) ||
    displaySummary.startsWith(`${tool} `)
  ) {
    body = displaySummary;
  } else {
    lead = tool;
    body = displaySummary;
  }
  const rawHint = action.result_hint?.trim() ?? "";
  const displayHint = rawHint === "" ? null : localizeResultHint(rawHint);
  const hint =
    displayHint !== null &&
    !displaySummary.includes(rawHint) &&
    !raw.includes(rawHint) &&
    !displaySummary.includes(displayHint) &&
    !raw.includes(displayHint)
      ? escapeControls(displayHint)
      : null;
  return { lead, body, hint };
}

// The call's input in its human form: a shell command is unwrapped from its
// JSON arguments, everything else keeps its JSON or plain text.
export function argumentText(action: TraceAction, detail?: ActionDetail): string {
  const value = detail ? detail.arguments : action.arguments.text;
  const builtin = action.server == null;
  if (builtin && action.tool === "shell") {
    let candidate = value;
    if (typeof candidate === "string") {
      const source = candidate;
      try {
        candidate = JSON.parse(source) as unknown;
      } catch {
        return source;
      }
    }
    if (candidate !== null && typeof candidate === "object" && "command" in candidate) {
      const command = (candidate as { command?: unknown }).command;
      if (typeof command === "string") return command;
    }
  }
  // A file write's content is more readable as its own lines than as JSON
  // escapes, and the bounded detail body then slices it by lines.
  if (builtin && action.tool === "write_file") {
    let candidate = value;
    if (typeof candidate === "string") {
      try {
        candidate = JSON.parse(candidate) as unknown;
      } catch {
        return typeof value === "string" ? value : "";
      }
    }
    if (
      candidate !== null &&
      typeof candidate === "object" &&
      !Array.isArray(candidate) &&
      "content" in candidate
    ) {
      const content = (candidate as { content?: unknown }).content;
      if (typeof content === "string") return content;
    }
  }
  if (typeof value === "string") return value;
  if (value === undefined) return "";
  return JSON.stringify(value, null, 2);
}

// A failure row's second line: the exit code and the first error sentence,
// with known Space refusal sentences localized the same way the Run error is.
export function actionErrorLine(
  action: TraceAction,
  detail?: ActionDetail,
  computerName?: string | null,
): string {
  return formatActionError(action, detail, true, computerName);
}

// Full failure text for the detail sheet: preserves multi-line errors while
// escaping control/bidi characters, with the same exit code and fallback.
export function actionErrorDetail(
  action: TraceAction,
  detail?: ActionDetail,
  computerName?: string | null,
): string {
  return formatActionError(action, detail, false, computerName);
}

function localizedKnownActionError(error: string, computerName?: string | null): string | null {
  if (failureLooksLikeQueueExhausted(error)) {
    return t("chat.activity.queueExhausted");
  }
  if (failureLooksLikeWakeTimeout(error)) {
    const trimmed = computerName?.trim() ?? "";
    return trimmed !== ""
      ? t("chat.activity.wakeTimeoutNamed", { computer: trimmed })
      : t("chat.activity.wakeTimeout");
  }
  if (failureLooksLikeLostComputer(error)) {
    return t("chat.activity.lostComputer");
  }
  return null;
}

function stripDuplicateExitPrefix(error: string, exit: number | undefined): string {
  if (exit === undefined || exit === 0) return error;
  const trimmed = error.trim();
  const lines = trimmed.split(/\r?\n/);
  const head = (lines[0] ?? "").trim().toLowerCase();
  if (head === `exit code: ${exit}` || head === `exit ${exit}`) {
    return lines.slice(1).join("\n").trim();
  }
  return error;
}

function formatActionError(
  action: TraceAction,
  detail: ActionDetail | undefined,
  singleLine: boolean,
  computerName?: string | null,
): string {
  const error = detail?.error ?? action.error;
  const exit = detail?.exit_code ?? action.exit_code;
  const parts: string[] = [];
  if (exit !== undefined && exit !== 0) parts.push(t("runDetails.exit", { code: exit }));
  if (error !== undefined && error.trim() !== "") {
    const known = localizedKnownActionError(error, computerName);
    const cleaned = known === null ? stripDuplicateExitPrefix(error, exit) : error;
    const message =
      known !== null
        ? known
        : cleaned.trim() === ""
          ? ""
          : singleLine
            ? firstLine(escapeControls(cleaned))
            : escapeControls(cleaned.trim());
    if (message !== "" && !parts.some((part) => part.includes(message))) parts.push(message);
  }
  if (parts.length === 0 && action.result_hint !== undefined && action.result_hint.trim() !== "") {
    const hint = localizeResultHint(action.result_hint) ?? "";
    const summary = action.summary ?? "";
    if (hint !== "" && !summary.includes(hint)) parts.push(hint);
  }
  return parts.join(" · ");
}

// The readable target an approval card asks about: its summary detail, or its
// raw command/arguments when the summary is empty.
export function approvalTargetText(card: ApprovalCard | null): string {
  if (!card) return "";
  const external = card.server !== undefined && card.server !== null;
  const detail = rawApprovalDetail(card, toolDisplayName(card.tool, external)).trim();
  if (detail !== "") return detail;
  const value = card.arguments;
  if (value === undefined || value === null) return "";
  if (typeof value === "string") return escapeControls(value);
  const command = (value as { command?: unknown }).command;
  if (typeof command === "string") return escapeControls(command);
  return escapeControls(JSON.stringify(value, null, 2));
}

// The session a `process_start` answer names. Only a whole JSON object names
// one; a truncated or plain-text answer offers no conversation to open.
export { processSessionFromOutput as processStartSession } from "../model/actionIntent";
