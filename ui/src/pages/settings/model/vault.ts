// The Vault's small rules the page keeps for itself. The Space owns the entry
// and its value; these compare what a read says with what the page shows.
import type { VaultEntry } from "@/shared/api";
import { sameJson } from "@/shared/lib/primitives";
import { sameVaultBots } from "@/shared/lib/vault";

// The entries a Vault read keeps: the ones the page already shows, as long as
// the read says the same about them. The Settings rows are index-keyed, so a
// changed entry updates its row in place and an editor open on it keeps its
// draft; an unchanged entry keeps its object, and so needs no update.
// Whether two listings name the same last use. A Space written before the field
// answers no use at all, which is not the same as "never used".
function sameLastUse(left: VaultEntry["last_used"], right: VaultEntry["last_used"]): boolean {
  // Only like compares equal: an absent field is not a recorded null, and
  // neither is the same as a use that names a time.
  if (left === undefined || right === undefined) return left === right;
  if (left === null || right === null) return left === right;
  return left.at === right.at && left.bot === right.bot && left.bot_name === right.bot_name;
}

export function mergeEntries(listed: VaultEntry[], shown: VaultEntry[]): VaultEntry[] {
  const known = new Map(shown.map((entry) => [entry.entry, entry]));
  return listed.map((entry) => {
    const current = known.get(entry.entry);
    if (!current) return entry;
    const same =
      current.kind === entry.kind &&
      current.name === entry.name &&
      current.label === entry.label &&
      current.hint === entry.hint &&
      current.readable === entry.readable &&
      sameLastUse(current.last_used, entry.last_used) &&
      current.owner === entry.owner &&
      sameVaultBots(current.bots, entry.bots) &&
      (current.template ?? null) === (entry.template ?? null) &&
      (current.ephemeral_run ?? null) === (entry.ephemeral_run ?? null) &&
      sameJson(current.schema ?? null, entry.schema ?? null) &&
      sameJson(current.values ?? null, entry.values ?? null) &&
      sameJson(current.variables ?? null, entry.variables ?? null);
    return same ? current : entry;
  });
}
