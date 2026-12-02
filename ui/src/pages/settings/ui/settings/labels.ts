import type { Role } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";

// What each role is called in the User's words. Account and Members both name
// the same record role, so the wording has one owner.
const ROLE_LABEL: Record<Role, MessageKey> = {
  owner: "settings.people.role.owner",
  admin: "settings.people.role.admin",
  member: "settings.people.role.member",
};

export function roleLabel(role: Role): string {
  return t(ROLE_LABEL[role]);
}
