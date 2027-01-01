// One rule decides whether a Run's failure points at the Model or Provider
// layer. Run details and the Activity card both offer Settings → Models by it,
// so the shortcut appears in both surfaces for the same reasons.

import type { RunFailureCode } from "@/generated/error";
import type { RunActivity } from "@/shared/api";
import type { MessageKey } from "@/shared/i18n";

export type { RunFailureCode };

/**
 * What kind of quota stopped a Run. The stable record code only says
 * `quota_exceeded`; the fixed refusal sentence the Space wrote is what tells
 * the reader whether their monthly Space limit or the Space's Deployment
 * credit ran out, and whether a Hosted Computer stopped with it.
 */
export type QuotaFailureKind =
  | "member_limit"
  | "member_limit_other"
  | "deployment_credit"
  | "deployment_paused"
  | "deployment_suspended"
  | "deployment_unavailable"
  | "compute_member_limit"
  | "compute_owner_limit"
  | "compute_credit"
  | "compute_paused"
  | "compute_suspended"
  | "compute_unavailable";

export type BudgetFailureDetail =
  | { kind: "wall_clock"; elapsedSeconds: number; limitSeconds: number }
  | { kind: "actions"; used: number; limit: number };

export interface LocalizedFailureCopy {
  key: MessageKey;
  params?: Record<string, string | number>;
}

const FAILURE_KEYS: Record<RunFailureCode, MessageKey> = {
  truncated: "chat.failure.truncated",
  filtered: "chat.failure.filtered",
  stream_ended: "chat.failure.stream_ended",
  empty_reply: "chat.failure.empty_reply",
  context_too_long: "chat.failure.context_too_long",
  rate_limited: "chat.failure.rate_limited",
  auth_failed: "chat.failure.auth_failed",
  provider_unavailable: "chat.failure.provider_unavailable",
  request_rejected: "chat.failure.request_rejected",
  budget_exceeded: "chat.failure.budget_exceeded",
  quota_exceeded: "chat.failure.quota_exceeded",
  interrupted: "chat.failure.interrupted",
};

const KNOWN_FAILURE_CODES = Object.keys(FAILURE_KEYS) as readonly RunFailureCode[];

const TRANSIENT_FAILURE_CODES: ReadonlySet<RunFailureCode> = new Set([
  "provider_unavailable",
  "rate_limited",
  "stream_ended",
  "empty_reply",
  "truncated",
  "interrupted",
]);

/** The copy key that explains one failure class in the reader's language. */
export function failureKey(code: RunFailureCode): MessageKey {
  return FAILURE_KEYS[code];
}

/**
 * Whether a Run failure class is a transient upstream fault (or an output-limit
 * cut) that retrying or continuing can recover from without changing settings.
 */
export function isTransientRunFailure(code: RunFailureCode | null | undefined): boolean {
  return code !== null && code !== undefined && TRANSIENT_FAILURE_CODES.has(code);
}

// Historical records carry only the English failure text the Space wrote.
// Those fixed sentences are matched whole, with only the values the Space
// itself put in fixed positions (an HTTP status, a transport kind, a budget
// count, a quota amount or date), so a successful reply that mentions one of
// the phrases inside its own prose is never rewritten. This mirrors the
// record's own `legacy_error_code` rule so a hot answer and a cold read name
// the same failure class.
const HTTP_FAILURE_LEADS: readonly [string, RunFailureCode][] = [
  ["the Provider rate-limited the call (HTTP ", "rate_limited"],
  ["the Provider rejected the credential (HTTP ", "auth_failed"],
  ["the Provider rejected the request (HTTP ", "request_rejected"],
  ["the Provider failed (HTTP ", "provider_unavailable"],
];

const FIXED_QUOTA_REFUSALS: ReadonlySet<string> = new Set([
  "this Space's Deployment hosted Model access is suspended by the Operator; switch to a Space or Personal Model or contact your Operator",
  "Deployment hosted Models are paused by the Operator; switch to a Space or Personal Model or try again later",
  "cannot verify Space spending quota right now; please try again",
]);

const TRANSPORT_KINDS: readonly string[] = [
  "dns",
  "connection_refused",
  "tls",
  "timeout",
  "policy",
  "stream",
  "other",
];

const LEADING_DIGITS = /^[0-9]+/;

function takeDigits(text: string): [digits: string, rest: string] | null {
  const match = LEADING_DIGITS.exec(text);
  if (!match) return null;
  return [match[0], text.slice(match[0].length)];
}

function hasLeadingZero(digits: string): boolean {
  return digits.length > 1 && digits.startsWith("0");
}

// Whether a Provider failure sentence continues `({status}): {detail}` with a
// numeric status and a non-empty detail to its end.
function statusDetail(rest: string): boolean {
  const split = rest.indexOf("): ");
  if (split < 0) return false;
  const status = rest.slice(0, split);
  const detail = rest.slice(split + 3);
  return status.length > 0 && /^[0-9]+$/.test(status) && detail.length > 0;
}

// Splits one amount of Model spending the quota gate writes (`$1.2345`)
// from the rest of a sentence.
function takeCredits(text: string): string | null {
  if (text.startsWith("< 1")) return text.slice(3);
  const match = /^(\d[\d,]*)/.exec(text);
  if (!match) return null;
  const token = match[1] ?? "";
  if (token.startsWith(",") || token.endsWith(",") || token.includes(",,")) return null;
  return text.slice(token.length);
}

function takeMoney(text: string): string | null {
  if (!text.startsWith("$")) return null;
  const dollars = takeDigits(text.slice(1));
  if (!dollars) return null;
  const [whole, afterWhole] = dollars;
  if (hasLeadingZero(whole)) return null;
  if (!afterWhole.startsWith(".")) return null;
  const fraction = takeDigits(afterWhole.slice(1));
  if (!fraction) return null;
  const [cents, rest] = fraction;
  if (cents.length < 2 || cents.length > 6) return null;
  return rest;
}

// Splits one calendar date the quota gate writes (`2026-12-01`) from the rest
// of a sentence.
function takeDate(text: string): string | null {
  const year = takeDigits(text);
  if (!year || !year[1].startsWith("-")) return null;
  const month = takeDigits(year[1].slice(1));
  if (!month || !month[1].startsWith("-")) return null;
  const day = takeDigits(month[1].slice(1));
  if (!day) return null;
  if (year[0].length !== 4 || month[0].length !== 2 || day[0].length !== 2) return null;
  return day[1];
}

function providerUnavailable(text: string): boolean {
  const reached = "the Provider could not be reached (";
  if (text.startsWith(reached)) {
    const rest = text.slice(reached.length);
    for (const kind of TRANSPORT_KINDS) {
      const prefix = `${kind}): `;
      if (rest.startsWith(prefix) && rest.length > prefix.length) return true;
    }
  }
  const reported = "the Provider reported an error: ";
  return text.startsWith(reported) && text.length > reported.length;
}

function parseDurationSeconds(text: string): [seconds: number, rest: string] | null {
  const seconds = takeDigits(text);
  if (!seconds) return null;
  const [digits, afterSeconds] = seconds;
  if (hasLeadingZero(digits)) return null;
  let rest = afterSeconds;
  let value = Number(digits);
  if (rest.startsWith(".")) {
    const millis = takeDigits(rest.slice(1));
    if (!millis || millis[0].length !== 3) return null;
    value += Number(millis[0]) / 1000;
    rest = millis[1];
  }
  return rest.startsWith("s") ? [value, rest.slice(1)] : null;
}

function formatBudgetDuration(seconds: number, loc: string): string {
  const whole = Math.max(1, Math.round(seconds));
  const isZh = loc.toLowerCase().startsWith("zh");
  const hours = Math.floor(whole / 3600);
  const minutes = Math.floor((whole % 3600) / 60);
  const secs = whole % 60;
  if (hours > 0) {
    if (minutes === 0) return isZh ? `${hours} 小时` : `${hours}h`;
    return isZh ? `${hours} 小时 ${minutes} 分钟` : `${hours}h ${minutes}m`;
  }
  if (minutes > 0) {
    if (secs === 0) return isZh ? `${minutes} 分钟` : `${minutes}m`;
    return isZh ? `${minutes} 分 ${secs} 秒` : `${minutes}m ${secs}s`;
  }
  return isZh ? `${whole} 秒` : `${whole}s`;
}

function parseBudgetFailure(text: string): BudgetFailureDetail | null {
  const stopped = "I stopped this run at its next safe point because it reached its ";
  if (!text.startsWith(stopped)) return null;
  const rest = text.slice(stopped.length);
  const actionLead = "Action limit: actions used: ";
  if (rest.startsWith(actionLead)) {
    const used = takeDigits(rest.slice(actionLead.length));
    if (!used || hasLeadingZero(used[0]) || !used[1].startsWith(" (limit: ")) return null;
    const limit = takeDigits(used[1].slice(" (limit: ".length));
    if (limit === null || limit[1] !== ")." || hasLeadingZero(limit[0])) return null;
    return { kind: "actions", used: Number(used[0]), limit: Number(limit[0]) };
  }
  const clockLead = "wall-clock limit: ";
  if (!rest.startsWith(clockLead)) return null;
  const elapsed = parseDurationSeconds(rest.slice(clockLead.length));
  if (elapsed === null || !elapsed[1].startsWith(" elapsed (limit: ")) return null;
  const limit = parseDurationSeconds(elapsed[1].slice(" elapsed (limit: ".length));
  if (limit === null || limit[1] !== ").") return null;
  return { kind: "wall_clock", elapsedSeconds: elapsed[0], limitSeconds: limit[0] };
}

/**
 * Extracts structured wall-clock or Action limit numbers from the canonical
 * Run budget failure sentence, when present.
 */
export function budgetFailureOf(failure: string | null | undefined): BudgetFailureDetail | null {
  if (!failure) return null;
  const text = failure.startsWith("I could not answer: ")
    ? failure.slice("I could not answer: ".length)
    : failure;
  return parseBudgetFailure(text);
}

/**
 * Returns the localized copy key and interpolation parameters for a
 * `budget_exceeded` failure, distinguishing wall-clock timeouts from Action
 * count caps so readers never confuse execution safety limits with billing
 * or credit quotas. A Subagent reports to its parent Bot, so it gets the
 * honest handoff copy instead of telling the reader to reply "continue".
 */
export function budgetFailureCopy(
  failure: string | null | undefined,
  loc: string,
  options?: { subagent?: boolean },
): LocalizedFailureCopy {
  const detail = budgetFailureOf(failure);
  if (detail?.kind === "wall_clock") {
    if (options?.subagent) {
      return {
        key: "chat.failure.subagent_budget_exceeded.wall_clock",
        params: { limit: formatBudgetDuration(detail.limitSeconds, loc) },
      };
    }
    return {
      key: "chat.failure.budget_exceeded.wall_clock",
      params: { limit: formatBudgetDuration(detail.limitSeconds, loc) },
    };
  }
  if (detail?.kind === "actions") {
    if (options?.subagent) {
      return {
        key: "chat.failure.subagent_budget_exceeded.actions",
        params: { limit: detail.limit },
      };
    }
    return {
      key: "chat.failure.budget_exceeded.actions",
      params: { limit: detail.limit },
    };
  }
  return {
    key: options?.subagent
      ? "chat.failure.subagent_budget_exceeded"
      : "chat.failure.budget_exceeded",
  };
}

function budgetExceeded(text: string): boolean {
  if (parseBudgetFailure(text) !== null) return true;
  return (
    text === "I stopped this run at its next safe point because it reached its Action limit." ||
    text === "I stopped this run at its next safe point because it reached its wall-clock limit."
  );
}

function quotaFailureKindInText(text: string): QuotaFailureKind | null {
  // A Hosted Computer refusal names the quota that stopped its Worker. These
  // sentences are written by the Space's Compute admission, not by a Model
  // call, so they carry no error code of their own.
  if (text.startsWith("this Hosted Computer reached your monthly Space spending limit (")) {
    return "compute_member_limit";
  }
  if (
    text.startsWith(
      "this Bot's Hosted Computer has reached its owner's monthly Space spending limit",
    )
  ) {
    return "compute_owner_limit";
  }
  if (
    text.startsWith("this Space's Deployment Hosted Compute credit is exhausted (") ||
    (text.startsWith("your Account credits are exhausted (") &&
      text.endsWith("; check Credits in Console or run the Bot on a Local Computer")) ||
    (text.startsWith("your Account Deployment credit is exhausted (") &&
      text.endsWith("; check Billing in Console or run the Bot on a Local Computer")) ||
    text.startsWith(
      "this Bot's Hosted Computer cannot run because its owner's Account credits are exhausted",
    ) ||
    text.startsWith(
      "this Bot's Hosted Computer cannot run because its owner's Deployment credit is exhausted",
    )
  ) {
    return "compute_credit";
  }
  if (
    text.startsWith("this Space's Deployment Hosted Compute access is suspended by the Operator") ||
    text.startsWith("your Account's Hosted Compute access is suspended by the Operator") ||
    text.startsWith(
      "your Account's Deployment Hosted Compute access is suspended by the Operator",
    ) ||
    text.startsWith("this Bot's Hosted Computer is suspended by the Deployment Operator")
  ) {
    return "compute_suspended";
  }
  if (text.startsWith("Hosted Computers are paused by the Deployment Operator")) {
    return "compute_paused";
  }
  if (text === "cannot verify Hosted Compute spending quota right now; please try again") {
    return "compute_unavailable";
  }
  if (
    text ===
    "Deployment hosted Models are paused by the Operator; switch to a Space or Personal Model or try again later"
  ) {
    return "deployment_paused";
  }
  if (
    text ===
      "this Space's Deployment hosted Model access is suspended by the Operator; switch to a Space or Personal Model or contact your Operator" ||
    text ===
      "your Account's hosted access is suspended by the Operator; switch to a Space or Personal Model or contact your Operator" ||
    text ===
      "hosted access for this request is suspended by the Operator; switch to a Space or Personal Model" ||
    text ===
      "your Account's Deployment hosted access is suspended by the Operator; switch to a Space or Personal Model or contact your Operator" ||
    text ===
      "Deployment hosted access for this request is suspended by the Operator; switch to a Space or Personal Model"
  ) {
    return "deployment_suspended";
  }
  if (text === "cannot verify Space spending quota right now; please try again") {
    return "deployment_unavailable";
  }
  const ownerAdmin =
    "; ask a Space Admin to adjust your limit or switch a private Bot to a Personal Model";
  const memberAdmin =
    "; ask a Space Admin to adjust the limit or switch a private Bot to a Personal Model";
  const legacyOperator =
    "); ask your Deployment Operator for more credit or switch to a Space or Personal Model";
  const accountOperator = "); check Billing in Console or switch to a Space or Personal Model";
  const accountCreditsOperator =
    " credits); check Credits in Console or switch to a Space or Personal Model";
  const ownerLimit = "your monthly Space Model spending limit is reached (";
  if (text.startsWith(ownerLimit)) {
    const spent = takeMoney(text.slice(ownerLimit.length));
    if (spent === null || !spent.startsWith(" / ")) return null;
    const limit = takeMoney(spent.slice(3));
    if (limit === null || !limit.startsWith(", resets ")) return null;
    const date = takeDate(limit.slice(", resets ".length));
    return date !== null && date.startsWith(")") && date.slice(1) === ownerAdmin
      ? "member_limit"
      : null;
  }
  const otherLimit = "the monthly Space Model spending limit was reached (resets ";
  if (text.startsWith(otherLimit)) {
    const date = takeDate(text.slice(otherLimit.length));
    return date !== null && date.startsWith(")") && date.slice(1) === memberAdmin
      ? "member_limit_other"
      : null;
  }
  if (
    text ===
      "Account credits for this request are exhausted; check Credits in Console or switch to a Space or Personal Model" ||
    text ===
      "Deployment hosted Model credit is exhausted; check Billing in Console or switch to a Space or Personal Model"
  ) {
    return "deployment_credit";
  }
  const accountCreditsLead = "your Account credits are exhausted (";
  if (text.startsWith(accountCreditsLead)) {
    const spent = takeCredits(text.slice(accountCreditsLead.length));
    if (spent === null || !spent.startsWith(" / ")) return null;
    const total = takeCredits(spent.slice(3));
    return total === accountCreditsOperator ? "deployment_credit" : null;
  }
  const accountCreditLead = "your Account Deployment credit is exhausted (";
  if (text.startsWith(accountCreditLead)) {
    const spent = takeMoney(text.slice(accountCreditLead.length));
    if (spent === null || !spent.startsWith(" / ")) return null;
    const total = takeMoney(spent.slice(3));
    return total === accountOperator ? "deployment_credit" : null;
  }
  const creditLead = "this Space's Deployment hosted Model credit is exhausted (";
  if (text.startsWith(creditLead)) {
    const spent = takeMoney(text.slice(creditLead.length));
    if (spent === null || !spent.startsWith(" / ")) return null;
    const total = takeMoney(spent.slice(3));
    return total === legacyOperator ? "deployment_credit" : null;
  }
  return null;
}

function quotaExceeded(text: string): boolean {
  if (quotaFailureKindInText(text) !== null) return true;
  const unpriced =
    '" has no configured price; ask a Space Admin to set its price or mark it Free ($0) in Settings -> Models';
  const unpricedLead = 'this Space enforces monthly spending limits, and Model "';
  if (text.startsWith(unpricedLead)) {
    const rest = text.slice(unpricedLead.length);
    const index = rest.indexOf(unpriced);
    if (index < 0) return false;
    const name = rest.slice(0, index);
    const tail = rest.slice(index + unpriced.length);
    return name.length > 0 && !name.includes('"') && tail.length === 0;
  }
  return false;
}

function failureSentence(failure: string): string {
  return failure.startsWith("I could not answer: ")
    ? failure.slice("I could not answer: ".length)
    : failure;
}

/**
 * The quota reason of a failed Run, when its stable code and fixed refusal
 * sentence identify one. Unknown failure text stays on the generic fallback.
 */
export function quotaFailureOf(
  errorCode: string | null | undefined,
  failure: string | null | undefined,
): QuotaFailureKind | null {
  if (
    errorCode &&
    (KNOWN_FAILURE_CODES as readonly string[]).includes(errorCode) &&
    errorCode !== "quota_exceeded"
  ) {
    return null;
  }
  if (!failure) return null;
  return quotaFailureKindInText(failureSentence(failure));
}

/**
 * The explanation for a quota failure. A Space Owner or Admin is never told
 * to ask a Space Admin for Deployment credit; a Member is told to ask the
 * Space Owner. The same distinction reaches every Chat surface.
 */
export function quotaFailureKey(kind: QuotaFailureKind, viewerIsAdmin: boolean): MessageKey {
  switch (kind) {
    case "member_limit":
      return viewerIsAdmin
        ? "chat.failure.quota.member_limit_admin"
        : "chat.failure.quota.member_limit";
    case "member_limit_other":
      return viewerIsAdmin
        ? "chat.failure.quota.member_limit_other_admin"
        : "chat.failure.quota.member_limit_other_member";
    case "deployment_credit":
      return viewerIsAdmin
        ? "chat.failure.quota.deployment_credit_admin"
        : "chat.failure.quota.deployment_credit_member";
    case "deployment_paused":
      return viewerIsAdmin
        ? "chat.failure.quota.deployment_paused_admin"
        : "chat.failure.quota.deployment_paused_member";
    case "deployment_suspended":
      return viewerIsAdmin
        ? "chat.failure.quota.deployment_suspended_admin"
        : "chat.failure.quota.deployment_suspended_member";
    case "deployment_unavailable":
      return "chat.failure.quota.deployment_unavailable";
    case "compute_member_limit":
      return viewerIsAdmin
        ? "chat.failure.quota.compute_member_limit_admin"
        : "chat.failure.quota.compute_member_limit";
    case "compute_owner_limit":
      return viewerIsAdmin
        ? "chat.failure.quota.compute_owner_limit_admin"
        : "chat.failure.quota.compute_owner_limit_member";
    case "compute_credit":
      return viewerIsAdmin
        ? "chat.failure.quota.compute_credit_admin"
        : "chat.failure.quota.compute_credit_member";
    case "compute_paused":
      return viewerIsAdmin
        ? "chat.failure.quota.compute_paused_admin"
        : "chat.failure.quota.compute_paused_member";
    case "compute_suspended":
      return viewerIsAdmin
        ? "chat.failure.quota.compute_suspended_admin"
        : "chat.failure.quota.compute_suspended_member";
    case "compute_unavailable":
      return "chat.failure.quota.compute_unavailable";
  }
}

/** Whether this failure offers the optional Operator support link. */
export function quotaFailureOffersSupport(
  kind: QuotaFailureKind,
  _viewerIsAdmin: boolean,
): boolean {
  return (
    kind === "deployment_credit" ||
    kind === "deployment_paused" ||
    kind === "deployment_suspended" ||
    kind === "compute_credit" ||
    kind === "compute_paused" ||
    kind === "compute_suspended"
  );
}

/** Which action the shared support link performs for one quota refusal. */
export function quotaSupportLabelKey(kind: QuotaFailureKind): MessageKey {
  switch (kind) {
    case "deployment_paused":
    case "deployment_suspended":
    case "compute_paused":
    case "compute_suspended":
      return "credit.contactOperator";
    default:
      return "credit.requestMore";
  }
}

function legacyFailureCode(failure: string): RunFailureCode | null {
  const text = failure.startsWith("I could not answer: ")
    ? failure.slice("I could not answer: ".length)
    : failure;
  switch (text) {
    case "The Model returned an empty reply.":
    case "the Model returned an empty reply":
      return "empty_reply";
    case "the Provider cut the reply at its output limit":
      return "truncated";
    case "the Provider filtered the reply":
      return "filtered";
    case "the Provider closed the stream before the reply was complete":
      return "stream_ended";
    case "the request is larger than the Model's context":
      return "context_too_long";
    case "the Provider's reply did not fit the protocol":
    case "the Deployment's hosted Model service is temporarily unavailable; ask your Deployment Operator to check upstream status":
      return "provider_unavailable";
  }
  if (FIXED_QUOTA_REFUSALS.has(text)) return "quota_exceeded";
  for (const [lead, code] of HTTP_FAILURE_LEADS) {
    if (text.startsWith(lead) && statusDetail(text.slice(lead.length))) return code;
  }
  if (providerUnavailable(text)) return "provider_unavailable";
  if (budgetExceeded(text)) return "budget_exceeded";
  if (quotaExceeded(text)) return "quota_exceeded";
  if (interruptedRecovery(text)) return "interrupted";
  return null;
}

const INTERRUPTED_RUN_ERROR_PREFIX = "the Space stopped before the run finished: ";
const INTERRUPTED_BUBBLE_PREFIX = "I could not continue after the interruption: ";
const INTERRUPTED_REPEATED_REASON = "the service restarted several times in a row";
const INTERRUPTED_STALE_REASON = "the service was offline for a while";

function interruptedRecovery(text: string): boolean {
  if (
    text.startsWith(INTERRUPTED_BUBBLE_PREFIX) &&
    text.slice(INTERRUPTED_BUBBLE_PREFIX.length).trim().length > 0
  ) {
    return true;
  }
  if (
    text.startsWith(INTERRUPTED_RUN_ERROR_PREFIX) &&
    text.slice(INTERRUPTED_RUN_ERROR_PREFIX.length).trim().length > 0
  ) {
    return true;
  }
  const unknown = "I stopped while an action was running. Its result is unknown: ";
  const tail = " I did not run it again.";
  if (
    text.startsWith(unknown) &&
    text.endsWith(tail) &&
    text.length >= unknown.length + tail.length
  ) {
    const detail = text.slice(unknown.length, text.length - tail.length);
    return detail.trim().length > 0;
  }
  return false;
}

/** The fixed interruption sentence a repeated-restart storm pause records. */
export const INTERRUPTED_REPEATED_FAILURE = `${INTERRUPTED_RUN_ERROR_PREFIX}${INTERRUPTED_REPEATED_REASON}`;

/** The fixed interruption sentence a stale-outage pause records. */
export const INTERRUPTED_STALE_FAILURE = `${INTERRUPTED_RUN_ERROR_PREFIX}${INTERRUPTED_STALE_REASON}`;

const INTERRUPTED_REPEATED_BUBBLE = `${INTERRUPTED_BUBBLE_PREFIX}${INTERRUPTED_REPEATED_REASON}.`;
const INTERRUPTED_STALE_BUBBLE = `${INTERRUPTED_BUBBLE_PREFIX}${INTERRUPTED_STALE_REASON}.`;

function interruptedFailureKey(failure: string | null | undefined): MessageKey {
  if (typeof failure !== "string") return "chat.failure.interrupted";
  const sentence = failureSentence(failure.trim());
  if (sentence === INTERRUPTED_REPEATED_FAILURE || sentence === INTERRUPTED_REPEATED_BUBBLE) {
    return "chat.failure.interrupted.repeated";
  }
  if (sentence === INTERRUPTED_STALE_FAILURE || sentence === INTERRUPTED_STALE_BUBBLE) {
    return "chat.failure.interrupted.stale";
  }
  return "chat.failure.interrupted";
}

/**
 * The stable failure class for a Run, preferring the record's own code and
 * falling back to the fixed English failure sentences of an older record.
 */
export function failureCodeOf(
  errorCode: string | null | undefined,
  failure: string | null | undefined,
): RunFailureCode | null {
  if (errorCode && (KNOWN_FAILURE_CODES as readonly string[]).includes(errorCode)) {
    return errorCode as RunFailureCode;
  }
  if (!failure) return null;
  return legacyFailureCode(failure);
}

/**
 * The localized copy for one recognizable Run failure sentence or stable code,
 * or `null` when the text is ordinary prose that only mentions a failure phrase.
 * Fixed Computer sentences carry no error code of their own, so they are
 * matched before the coded failure classes; the caller decides how to render
 * the returned key and parameters.
 */
export function localizedFailureCopy(
  failure: string | null | undefined,
  errorCode: string | null | undefined,
  loc: string,
  viewerIsAdmin = false,
): LocalizedFailureCopy | null {
  const trimmed = failure?.trim() ?? null;
  if (failureLooksLikeQueueExhausted(trimmed)) {
    return { key: "chat.activity.queueExhausted" };
  }
  if (failureLooksLikeWakeTimeout(trimmed)) {
    return { key: "chat.activity.wakeTimeout" };
  }
  if (failureLooksLikeLostComputer(trimmed)) {
    return { key: "chat.activity.lostComputer" };
  }
  const quota = quotaFailureOf(errorCode, trimmed);
  if (quota !== null) {
    return { key: quotaFailureKey(quota, viewerIsAdmin) };
  }
  const code = failureCodeOf(errorCode, trimmed);
  if (code === null) return null;
  if (code === "budget_exceeded") {
    return budgetFailureCopy(trimmed, loc);
  }
  if (code === "interrupted") {
    return { key: interruptedFailureKey(trimmed) };
  }
  return { key: failureKey(code) };
}

const MODEL_FAILURE_MARKERS = [
  "provider",
  "model",
  "api key",
  "credential",
  "unauthorized",
  "base url",
  "/v1",
];

/** Whether a Run failure names its Model or Provider rather than a tool. */
export function failureLooksLikeModel(failure: string | null | undefined): boolean {
  const text = (failure ?? "").toLowerCase();
  return MODEL_FAILURE_MARKERS.some((marker) => text.includes(marker));
}

const OFFLINE_COMPUTER_MARKERS = [
  "is offline, so nothing can run there now",
  "the source computer is offline, so nothing can be read there now",
];

/** Whether a Run failure is the Space refusing a Computer that is offline. */
export function failureLooksLikeOfflineComputer(failure: string | null | undefined): boolean {
  const text = (failure ?? "").toLowerCase();
  return OFFLINE_COMPUTER_MARKERS.some((marker) => text.includes(marker));
}

/**
 * The fixed English sentence the Space records when a queued Hosted Computer
 * could not start. Queued timeouts carry no error code of their own, so the
 * sentence is what tells the reader why the Run ended.
 */
export const QUEUE_EXHAUSTED_FAILURE = "the Hosted Computer is busy and could not start right now";

/** Whether a Run failure is the fixed queue-exhausted sentence. */
export function failureLooksLikeQueueExhausted(failure: string | null | undefined): boolean {
  if (typeof failure !== "string") return false;
  return failureSentence(failure.trim()) === QUEUE_EXHAUSTED_FAILURE;
}

/** The fixed English sentence the Space records when a waking Computer timed out. */
export const WAKE_TIMEOUT_FAILURE = "the Computer did not come online in time";

/** Whether a Run or Action failure is the fixed wake-timeout sentence. */
export function failureLooksLikeWakeTimeout(failure: string | null | undefined): boolean {
  if (typeof failure !== "string") return false;
  return failureSentence(failure.trim()) === WAKE_TIMEOUT_FAILURE;
}

/** The fixed English sentence the loop records when a Computer dropped mid-action. */
export const LOST_COMPUTER_FAILURE = "I lost my Computer before the action returned.";

/** Whether a Run or Message failure is the fixed lost-Computer sentence. */
export function failureLooksLikeLostComputer(failure: string | null | undefined): boolean {
  if (typeof failure !== "string") return false;
  return failureSentence(failure.trim()) === LOST_COMPUTER_FAILURE;
}

/**
 * The Computer a failed Action names, or `null` when the record has no
 * Computer (an old action, which reads as Home). A Run with no failed Action
 * returns `undefined`: its Run-level error belongs to the Home.
 */
export function failedActionComputer(activity: RunActivity): string | null | undefined {
  const failed = [...activity.actions].reverse().find((action) => action.status === "failed");
  // A Run-level error can coexist with the failed Action that produced it;
  // the Action's named Computer is the stronger fact when it exists.
  if (!failed) return undefined;
  return (failed as { computer?: string | null }).computer ?? null;
}

/**
 * Whether an offline refusal belongs to this machine. A failed Action names
 * its Computer, or the Home when the record predates per-action Computers; a
 * Run-level error with no failed Action belongs to the Home.
 */
export function offlineFailureBelongsToComputer(
  activity: RunActivity,
  homeComputerId: string | null | undefined,
  thisComputerId: string | null | undefined,
): boolean {
  if (thisComputerId === null || thisComputerId === undefined) return false;
  if (homeComputerId !== thisComputerId) return false;
  const actionComputer = failedActionComputer(activity);
  return (
    actionComputer === undefined || actionComputer === null || actionComputer === thisComputerId
  );
}

// The fixed `error` prefixes the Space writes into an action it closed as
// `unknown` after a service restart. They mirror the Rust constants in
// crates/neha-bot/src/run/recovery.rs; the wire keeps the ordinary error field.
export const RESTART_UNKNOWN_TIER1_MARKER = "[Service restarted — read-only action did not return]";
export const RESTART_UNKNOWN_TIER2_MARKER = "[Service restarted — action result unknown]";

/** Whether an action's error marks it as closed by a service restart. */
export function isRestartRecoveredError(error: string | null | undefined): boolean {
  return (
    typeof error === "string" &&
    (error.startsWith(RESTART_UNKNOWN_TIER1_MARKER) ||
      error.startsWith(RESTART_UNKNOWN_TIER2_MARKER))
  );
}
