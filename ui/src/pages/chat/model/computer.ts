// What a Computer is called in the reader's language. The Chat header, the
// Chat's Computer panel, the Bot's details panel and the roster's Computer chip
// name the same Computer, so one rule names its kind, its sharing and its
// label wherever it appears.

import type { Computer, ComputerSharing } from "@/shared/api/wire";
import { t } from "@/shared/i18n";

// Its kind: a Local Computer the User controls, or a Hosted Computer the Space
// provides.
export function computerKind(computer: Computer): string {
  return computer.kind === "local" ? t("chat.localComputer") : t("chat.hostedComputer");
}

// Who may use it: any of its owner's Bots, or one Bot alone.
export function computerSharing(sharing: ComputerSharing): string {
  return sharing === "exclusive" ? t("computer.sharing.exclusive") : t("computer.sharing.shared");
}

// A Computer's workspace is a path on a Computer the User paired, and a paired
// record does not always name one: the identifier the Space gave it is what
// tells one Computer from another. It is the whole identifier, because the
// leading part of a time-ordered one is the time it was made, and two Computers
// paired within the same window begin it alike. A workspace it does name, and
// whether it is online, come after the identifier.
export function computerLabel(known: Computer): string {
  const kind = known.kind === "local" ? t("chat.localComputer") : t("chat.hostedComputer");
  const named = known.workspace.trim();
  const parts = [`${kind} ${known.id}`];
  if (named !== "") parts.push(named);
  if (!known.online) parts.push(t("chat.offline"));
  return parts.join(" · ");
}
