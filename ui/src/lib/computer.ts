// What a Computer is called in the reader's language. The Chat header, the
// Chat's Computer panel, and the Bot's details panel name the same Computer, so
// one rule names its kind and its sharing wherever it appears.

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
