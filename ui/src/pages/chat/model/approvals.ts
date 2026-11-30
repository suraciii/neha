// A Chat's approval cards: their order, the ones a read keeps, the offer
// the page gives each one time to answer, and the event that asks.

import { isWaitingApproval, knownCautions, legacyCautions } from "@/lib/approvals";
import type { Approval, ApprovalScope, RecordEvent } from "@/shared/api/wire";

// How long a waiting Approval's offer stands on this page. The record holds no
// time, so the page keeps the moment it first saw a card; past the period the
// Space allows an unattended request by default, the page closes the offer and
// offers no answer for it.
export const APPROVAL_EXPIRY_MS = 30 * 60 * 1_000;

// How often the page looks at the cards it holds, so one that ran out of time
// closes without anything else happening.
export const EXPIRY_TICK_MS = 30 * 1_000;

// Approvals arrive in order of their identifiers, which carry the time.
export function byApproval(left: Approval, right: Approval): number {
  return left.approval.localeCompare(right.approval);
}

// The cards a refresh keeps: what the Space still lists, and the ones this
// page answered, which the Space no longer lists.
export function mergeApprovals(listed: Approval[], shown: Approval[]): Approval[] {
  const merged = new Map<string, Approval>();
  for (const approval of shown) {
    if (!isWaitingApproval(approval)) merged.set(approval.approval, approval);
  }
  for (const approval of listed) {
    if (!merged.has(approval.approval)) merged.set(approval.approval, approval);
  }
  return [...merged.values()].sort(byApproval);
}

// The approval a `neha.approval.requested` event carries, when it is whole.
// The event's optional fields keep their three states: a string, null, or absent.
export function approvalRequested(event: RecordEvent): Approval | null {
  const data = event.data;
  const text = (key: string): string | null => {
    const value = data[key];
    return typeof value === "string" ? value : null;
  };
  const approval = text("approval");
  const run = text("run");
  const bot = text("bot");
  const chat = text("chat");
  const action = text("action");
  const tool = text("tool");
  const summary = text("summary");
  const reason = data.reason;
  if (!approval || !run || !bot || !chat || !action || !tool || !summary) return null;
  if (
    reason !== "first_use_local" &&
    reason !== "first_screen_use" &&
    reason !== "first_script_run" &&
    reason !== "first_mcp_call" &&
    reason !== "rule" &&
    reason !== "grant"
  )
    return null;
  const card: Approval = {
    approval,
    run,
    bot,
    chat,
    action,
    step: typeof data.step === "number" ? data.step : 0,
    tool,
    summary,
    reason,
    ambiguous: data.ambiguous === true,
    rule: text("rule"),
  };
  const arguments_ = data.arguments;
  if (arguments_ !== null && typeof arguments_ === "object" && !Array.isArray(arguments_)) {
    card.arguments = arguments_ as Record<string, unknown>;
  }
  // The cautions the Space named. A record written before the cautions list
  // carried `undoable` instead, and a catch-up replay can still send one: the
  // old `no` is the not-undoable caution and `unknown` names none. A caution
  // this client does not know is dropped.
  const cautions = knownCautions(data.cautions);
  card.cautions = cautions.length > 0 ? cautions : legacyCautions(data.undoable);
  card.cwd = text("cwd");
  // The Space names the server by identifier; a card treats a tool as the
  // server's when the record says so, whatever the tool is called.
  card.server = text("server");
  // A null here is the Space saying that no lasting rule can come from the
  // action. It must not read as silence, or the page would offer what the
  // Space refuses. The named range is data, so the card words it.
  if (data.lasting_scope === null) card.lasting_scope = null;
  else if (typeof data.lasting_scope === "string") card.lasting_scope = data.lasting_scope;
  else if (typeof data.lasting_scope === "object")
    card.lasting_scope = data.lasting_scope as ApprovalScope;
  card.computer = text("computer");
  card.acting = text("acting");
  card.call = text("call");
  card.index = typeof data.index === "number" ? data.index : null;

  return card;
}
