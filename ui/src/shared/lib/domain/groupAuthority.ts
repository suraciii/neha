import type { Account, Group } from "@/shared/api";

// Group Grants are the only posting authority. The Owner has implicit Manage;
// Everyone at Post grants every User the same ability to post. An archived
// Group is read-only until restored.
export function canPostGroup(group: Group | null | undefined, account: Account): boolean {
  if (!group || group.archived === true) return false;
  if (group.owner === account.id) return true;
  const member = group.members.find(
    (known) => known.member.kind === "user" && known.member.id === account.id,
  );
  if (member?.role === "post" || member?.role === "manage") return true;
  return group.everyone === "post";
}

export function canManageGroup(group: Group | null | undefined, account: Account): boolean {
  if (!group) return false;
  if (group.owner === account.id) return true;
  const member = group.members.find(
    (known) => known.member.kind === "user" && known.member.id === account.id,
  );
  return member?.role === "manage";
}

export function canManageTask(
  group: Group | null | undefined,
  account: Account,
  task: { owner: string },
): boolean {
  return task.owner === account.id || canManageGroup(group, account);
}
