// The Vault's small rules the page keeps for itself. The Space owns the entry
// and its value; these compare what a read says with what the page shows.
import type { VaultBots } from "@/shared/api/wire";

// Whether two Bots choices allow the same Bots. The Space keeps a chosen list
// in the order it was given, so the two are compared as sets.
export function sameVaultBots(left: VaultBots, right: VaultBots): boolean {
  if (left === "all" || right === "all") return left === right;
  if (left.chosen.length !== right.chosen.length) return false;
  const known = new Set(right.chosen);
  return left.chosen.every((id) => known.has(id));
}
