// Shared access rules for the Bot Share sheet and the read-only summary:
// who the owner may name, which saved names still resolve, and whether the
// Bot's current Model is a Personal one that cannot be shared.

import type { Bot, BotAccess, Model, Provider, User } from "@/shared/api";

// Keep a snapshot independent of later reactive changes to the same record.
export function cloneAccess(access: BotAccess): BotAccess {
  return access.kind === "named"
    ? { kind: "named", users: [...access.users] }
    : { kind: access.kind };
}

// A saved range is a set of account ids, not a display order. The editor can
// additionally restrict the comparison to Members who are still present.
export function sameAccess(
  left: BotAccess,
  right: BotAccess,
  owner: string,
  knownUsers?: ReadonlySet<string>,
): boolean {
  if (left.kind !== right.kind) return false;
  if (left.kind !== "named" || right.kind !== "named") return true;
  const ids = (users: readonly string[]) =>
    new Set(users.filter((id) => id !== owner && (!knownUsers || knownUsers.has(id))));
  const a = ids(left.users);
  const b = ids(right.users);
  return a.size === b.size && [...a].every((id) => b.has(id));
}

// Current Members the owner may name: everyone in the Space but the owner,
// once per account id. Two Users who share a display name are still accounts.
export function nameableUsers(owner: string | undefined, users: readonly User[]): User[] {
  const seen = new Set<string>();
  const result: User[] = [];
  for (const known of users) {
    if (known.id === owner || seen.has(known.id)) continue;
    seen.add(known.id);
    result.push(known);
  }
  return result;
}

// The named people a saved access still resolves to current Users, never the
// owner, once per account id, in the record's order. Unknown ids are dropped
// instead of surfacing as raw identifiers.
export function namedMembers(
  access: BotAccess,
  owner: string | undefined,
  users: readonly User[],
): User[] {
  if (access.kind !== "named") return [];
  const known = new Map(users.map((user) => [user.id, user]));
  const seen = new Set<string>();
  const result: User[] = [];
  for (const id of access.users) {
    if (id === owner || seen.has(id)) continue;
    seen.add(id);
    const user = known.get(id);
    if (user !== undefined) result.push(user);
  }
  return result;
}

// Whether one Model belongs to a Personal Provider (directly or via its Provider).
export function isPersonalModel(model: Model, providers: readonly Provider[]): boolean {
  const provider = providers.find((known) => known.id === model.provider);
  return (model.scope ?? provider?.scope ?? "space") === "personal";
}

// Whether the Bot works with a Personal Model, which cannot be shared.
export function personalModelInUse(
  bot: Bot,
  models: readonly Model[],
  providers: readonly Provider[],
): boolean {
  if (bot.model === null) return bot.uses_personal_model === true;
  const model = models.find((known) => known.id === bot.model);
  if (model === undefined) return bot.uses_personal_model === true;
  return isPersonalModel(model, providers);
}
