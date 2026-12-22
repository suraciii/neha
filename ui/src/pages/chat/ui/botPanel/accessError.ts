// The inline sentence for a refused access write, shared by the Share sheet's
// Save and the Primary Bot's one-press withdrawal. It keeps the Space's reason
// when the Space gave one for the reader, and names the range the Space really
// holds now, so the owner never reads a stale scope as current.

import type { BotAccess, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { namedMembers } from "./shareAccess";

// A refusal keeps the Space's reader-facing reason. An unknown key or an
// implementation code is not a reason to show beside the sharing controls.
export function specificAccessError(reason: unknown): string {
  const message = messageFor(reason).trim();
  if (
    message === "" ||
    message === "undefined" ||
    message === "null" ||
    message === t("error.generic") ||
    /^(?:Error:\s*)?[a-z][A-Za-z0-9]*(?:\.[A-Za-z][A-Za-z0-9]*)+$/i.test(message) ||
    /^(?:Error:\s*)?[A-Za-z][A-Za-z0-9]*(?:[_-][A-Za-z0-9]+)+$/i.test(message)
  ) {
    return "";
  }
  return message;
}

// The range the Space holds, in the owner's words: the owner's own private
// range is "Only you", and a shared Bot names the current Members the Space
// still lists. A departed or unknown id is never a raw fallback inside an
// error sentence, and a long list keeps its scope.
function currentAccessText(
  access: BotAccess,
  owner: string | undefined,
  users: readonly User[],
): string {
  if (access.kind === "owner_only") return t("bot.access.onlyYou");
  if (access.kind === "everyone") return t("bot.access.everyone");
  const names = namedMembers(access, owner, users).map((known) => known.display_name);
  if (names.length === 0 || names.length > 2) return t("bot.access.named");
  return t("bot.access.namedUsers", { names: names.join(", ") });
}

// `reason` is null when nothing was refused, an empty string when the Space's
// reason was not for the reader, and the Space's sentence otherwise.
export function refusedAccessMessage(
  reason: string | null,
  access: BotAccess,
  owner: string | undefined,
  users: readonly User[],
): string {
  if (reason === null) return "";
  if (reason === "") {
    return t("bot.access.save.error.fallback", { access: currentAccessText(access, owner, users) });
  }
  return t("bot.access.save.error", {
    reason,
    access: currentAccessText(access, owner, users),
  });
}
