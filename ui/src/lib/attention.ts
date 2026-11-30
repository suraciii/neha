import type { AttentionEntry } from "@/shared/api/wire";

// The identifier of the item that waits: an approval's, a credential request's,
// or a takeover request's. The attention list orders its entries by it, the way
// the record orders what it holds.
export function attentionId(entry: AttentionEntry): string {
  if (entry.kind === "approval") return entry.approval.approval;
  if (entry.kind === "credential") return entry.request.request;
  return entry.wait.request ?? entry.run;
}
