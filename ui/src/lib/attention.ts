import { t } from "../i18n";
import type { AttentionEntry } from "../types";

// The identifier of the item that waits: an approval's, or a credential
// request's. The attention list orders its entries by it, the way the record
// orders what it holds.
export function attentionId(entry: AttentionEntry): string {
  return entry.kind === "approval" ? entry.approval.approval : entry.request.request;
}

// How the count of waiting items reads. Approvals alone read as approvals; any
// credential request makes the count a count of requests, because the list then
// holds more than approvals.
export function attentionCountLabel(entries: AttentionEntry[]): string {
  const count = entries.length;
  const approvals = entries.every((entry) => entry.kind === "approval");
  return approvals
    ? t(count === 1 ? "attention.count.one" : "attention.count.many", { count })
    : t(count === 1 ? "attention.count.request.one" : "attention.count.request.many", { count });
}
