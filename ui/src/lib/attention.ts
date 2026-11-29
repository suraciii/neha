import type { AttentionEntry } from "../types";

// The identifier of the item that waits: an approval's, or a credential
// request's. The attention list orders its entries by it, the way the record
// orders what it holds.
export function attentionId(entry: AttentionEntry): string {
  return entry.kind === "approval" ? entry.approval.approval : entry.request.request;
}
