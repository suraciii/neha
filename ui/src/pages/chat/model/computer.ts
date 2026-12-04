// What a Computer is called in the reader's language. The Chat header, the
// Chat's Computer panel, the Bot's details panel and the roster's Computer chip
// name the same Computer, so one rule names its kind, its sharing and its
// label wherever it appears.

import { type Bot, type Computer, type ComputerSharing, computerOffersScreen } from "@/shared/api";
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

// The desktop shell names the Computer paired to this machine. Its own screen
// is status-only here: a loopback mirror would add a viewer without giving the
// reader another way to see the desktop.
export function localComputerIsHere(
  computer: Computer | null | undefined,
  localComputerId: string | null | undefined,
): boolean {
  return (
    computer?.kind === "local" && localComputerId !== undefined && localComputerId === computer.id
  );
}

// A remote browser may watch its owner's Local Computer, read-only. The Space
// enforces the same grant; this keeps the client from offering a refused action.
export function localComputerCanWatch(
  computer: Computer | null | undefined,
  bot: Bot | null | undefined,
  accountId: string,
  localComputerId: string | null | undefined,
): boolean {
  return (
    bot?.owner === accountId &&
    computer?.kind === "local" &&
    computer.screen === true &&
    computer.supports_local_viewing === true &&
    computer.online &&
    computer.owner === accountId &&
    localComputerId !== undefined &&
    localComputerId !== computer.id
  );
}

// A remote browser may claim its owner's Local Computer only when the daemon
// also advertises control. Watching and ownership remain prerequisites, and a
// same-machine client still keeps the status-only rule above.
export function localComputerCanControl(
  computer: Computer | null | undefined,
  bot: Bot | null | undefined,
  accountId: string,
  localComputerId: string | null | undefined,
): boolean {
  return (
    computer?.supports_local_control === true &&
    localComputerCanWatch(computer, bot, accountId, localComputerId)
  );
}

// Hosted Computers keep their existing watch-and-control surface. A remote
// Local Computer joins it only when its daemon advertises verified input.
export function computerCanControl(
  computer: Computer | null | undefined,
  bot: Bot | null | undefined,
  accountId: string,
  localComputerId: string | null | undefined,
): boolean {
  return (
    computerOffersScreen(computer) ||
    localComputerCanControl(computer, bot, accountId, localComputerId)
  );
}
