// What a Computer is called in the reader's language. The Chat header, the
// Chat's Computer panel, the Bot's details panel, the roster's Computer chip,
// and a Board Thread's Approval Card name the same Computer, so one rule names
// its kind wherever it appears.
import type { Computer } from "@/shared/api";
import { t } from "@/shared/i18n";

// Its kind: a Local Computer the User controls, a Hosted Computer the Space
// provides, or an SSH Computer the Space reaches at an account on a host.
export function computerKind(computer: Computer): string {
  if (computer.kind === "ssh") return t("chat.sshComputer");
  return computer.kind === "local" ? t("chat.localComputer") : t("chat.hostedComputer");
}
